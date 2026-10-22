//! 队列与调度。
//!
//! 并发模型有两条正交的轴：
//!
//! * **池**——传输（复制 / 移动）吃的是磁盘带宽，轻量（删除、算容量）主要动元数据。
//!   两者放一起限流的话，一个大复制会把"删掉旁边那个临时目录"也堵住，而后者本来
//!   几乎不占带宽。
//! * **卷**——限流按卷各算各的。同一块盘上两个大传输并行，总耗时往往比串行还长
//!   （磁头来回寻道 / SSD 队列争用），但 D: 上的复制不该拦住 C: 上的删除。
//!
//! 于是默认值是"同卷传输 1、同卷轻量 2"：你原地感觉到的是串行的稳，同时别处的操作
//! 立刻就能开始。两个数都可配。

use std::collections::{HashMap, VecDeque};
use std::path::{Component, Path, Prefix};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

use windfm_vfs::VfsRef;

use crate::ops::{run_job, JobEvent, JobKind, JobSpec, Run};
use crate::{AdminFs, SizeProvider};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct JobId(pub u64);

/// 任务归哪个池。见模块头。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pool {
    /// 复制 / 移动：吃磁盘带宽。
    Transfer,
    /// 删除 / 算容量：主要动元数据。
    Light,
}

impl JobKind {
    pub fn pool(self) -> Pool {
        match self {
            JobKind::Copy | JobKind::Move => Pool::Transfer,
            JobKind::DeleteTrash | JobKind::DeletePermanent | JobKind::CalcSize => Pool::Light,
        }
    }
}

/// 并发上限，**按卷各算各的**。
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// 同一个卷上同时进行的传输任务数。
    pub transfer_per_volume: usize,
    /// 同一个卷上同时进行的轻量任务数。
    pub light_per_volume: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            transfer_per_volume: 1,
            light_per_volume: 2,
        }
    }
}

impl Limits {
    fn of(&self, pool: Pool) -> usize {
        match pool {
            Pool::Transfer => self.transfer_per_volume,
            Pool::Light => self.light_per_volume,
        }
        .max(1)
    }
}

/// 一个任务占用的卷标识。
///
/// 用路径前缀而不去问系统要物理磁盘号：`D:` / `\\server\share` 这一层已经覆盖了
/// 实际会遇到的情形（含网络路径），而卷→物理盘的映射要走 IOCTL、对挂载点和网络
/// 路径又各有例外，复杂度不成比例。代价是卷内挂载点会被并到父卷，属可接受的近似。
fn volume_of(p: &Path) -> String {
    match p.components().next() {
        Some(Component::Prefix(pre)) => match pre.kind() {
            Prefix::Disk(d) | Prefix::VerbatimDisk(d) => {
                (d as char).to_ascii_uppercase().to_string()
            }
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                format!(
                    "\\\\{}\\{}",
                    server.to_string_lossy(),
                    share.to_string_lossy()
                )
            }
            _ => pre.as_os_str().to_string_lossy().to_uppercase(),
        },
        // 类 Unix：没有卷的概念，整棵树算一个。
        _ => "/".to_string(),
    }
}

/// 这个任务会碰到的卷（去重）。源与目标可能同卷，去重后才不会把同一个槽位扣两次。
fn volumes_of(spec: &JobSpec) -> Vec<String> {
    let mut v: Vec<String> = spec
        .sources
        .iter()
        .map(|p| volume_of(p))
        .chain(spec.dest_dir.iter().map(|p| volume_of(p)))
        .collect();
    v.sort();
    v.dedup();
    if v.is_empty() {
        v.push("/".to_string());
    }
    v
}

struct Queued {
    id: JobId,
    spec: JobSpec,
    flags: Flags,
    pool: Pool,
    volumes: Vec<String>,
}

/// 一个在队列里的任务的两个开关。取消是一次性的，暂停可来回切。
#[derive(Clone, Default)]
struct Flags {
    cancel: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
}

/// 调度器状态。所有变更都在同一把锁下，避免"检查空位"与"占用空位"之间被插队。
struct Sched {
    pending: VecDeque<Queued>,
    /// (卷, 池) → 正在跑的个数。
    running: HashMap<(String, Pool), usize>,
    flags: HashMap<JobId, Flags>,
    limits: Limits,
}

impl Sched {
    /// 这个任务要的每个卷在它那个池里都还有空位吗。
    fn can_run(&self, q: &Queued) -> bool {
        let cap = self.limits.of(q.pool);
        q.volumes
            .iter()
            .all(|v| *self.running.get(&(v.clone(), q.pool)).unwrap_or(&0) < cap)
    }

    fn take_slots(&mut self, q: &Queued) {
        for v in &q.volumes {
            *self.running.entry((v.clone(), q.pool)).or_insert(0) += 1;
        }
    }

    fn free_slots(&mut self, pool: Pool, volumes: &[String]) {
        for v in volumes {
            if let Some(n) = self.running.get_mut(&(v.clone(), pool)) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    self.running.remove(&(v.clone(), pool));
                }
            }
        }
    }

    /// 取出第一个能跑的任务。**跳过**跑不了的继续往后找，这正是"大复制进行中，
    /// 别处的删除立刻就能开始"的由来；FIFO 只在同一组受限任务之间成立。
    fn pop_runnable(&mut self) -> Option<Queued> {
        let idx = (0..self.pending.len()).find(|&i| self.can_run(&self.pending[i]))?;
        let q = self.pending.remove(idx)?;
        self.take_slots(&q);
        Some(q)
    }
}

/// 各工作线程共享的那份上下文。
struct Shared {
    sched: Mutex<Sched>,
    vfs: VfsRef,
    size: Option<Arc<dyn SizeProvider>>,
    /// 事件回调。加锁是因为多个任务线程会同时报事件，而调用方给的闭包（通常捕获一个
    /// 通道发送端）未必是 `Sync`。锁只在这一次调用期间持有——冲突询问的阻塞等待发生在
    /// 回调返回**之后**，不会把别的任务一起锁住。
    report: Mutex<Box<dyn FnMut(JobEvent) + Send>>,
    /// 提权通道。没设就是没有：被拒的项照常报错。
    admin: OnceLock<Arc<dyn AdminFs>>,
}

/// 任务引擎句柄。`Clone` 后各处提交的是同一条队列。
#[derive(Clone)]
pub struct Engine {
    shared: Arc<Shared>,
    next: Arc<AtomicU64>,
}

impl Engine {
    /// 建引擎。`report` 在**工作线程**上被调用，须自行把事件送回 UI 线程。
    pub fn new(vfs: VfsRef, report: impl FnMut(JobEvent) + Send + 'static) -> Engine {
        Self::with_size(vfs, None, report)
    }

    /// 带容量快速提供者的引擎。
    pub fn with_size(
        vfs: VfsRef,
        size: Option<Arc<dyn SizeProvider>>,
        report: impl FnMut(JobEvent) + Send + 'static,
    ) -> Engine {
        Engine {
            shared: Arc::new(Shared {
                sched: Mutex::new(Sched {
                    pending: VecDeque::new(),
                    running: HashMap::new(),
                    flags: HashMap::new(),
                    limits: Limits::default(),
                }),
                vfs,
                size,
                report: Mutex::new(Box::new(report)),
                admin: OnceLock::new(),
            }),
            next: Arc::new(AtomicU64::new(1)),
        }
    }

    /// 接上提权通道：此后普通权限被拒的项会发 [`JobEvent::NeedAdmin`] 询问。只认第一次。
    pub fn set_admin(&self, admin: Arc<dyn AdminFs>) {
        let _ = self.shared.admin.set(admin);
    }

    /// 改并发上限。对已在跑的任务无影响，只作用于此后的调度。
    pub fn set_limits(&self, limits: Limits) {
        self.shared.sched.lock().unwrap().limits = limits;
        pump(&self.shared);
    }

    pub fn submit(&self, spec: JobSpec) -> JobId {
        let id = JobId(self.next.fetch_add(1, Ordering::Relaxed));
        let f = Flags::default();
        {
            let mut s = self.shared.sched.lock().unwrap();
            s.flags.insert(id, f.clone());
            s.pending.push_back(Queued {
                id,
                pool: spec.kind.pool(),
                volumes: volumes_of(&spec),
                spec,
                flags: f,
            });
        }
        pump(&self.shared);
        id
    }

    /// 取消一个任务：进行中的尽快停下，排队中的启动即结束。
    ///
    /// 同时解除暂停：暂停中的任务停在 `wait_while_paused` 的轮询里，只置取消标志的话
    /// 那个循环确实会退出（它也查取消），但先解暂停能让它立刻走，不必等下一次轮询。
    pub fn cancel(&self, id: JobId) {
        if let Some(f) = self.shared.sched.lock().unwrap().flags.get(&id) {
            f.pause.store(false, Ordering::Relaxed);
            f.cancel.store(true, Ordering::Relaxed);
        }
    }

    pub fn cancel_all(&self) {
        for f in self.shared.sched.lock().unwrap().flags.values() {
            f.pause.store(false, Ordering::Relaxed);
            f.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// 暂停 / 恢复一个任务。进行中的停在两次读写之间，排队中的等轮到它再停。
    pub fn set_paused(&self, id: JobId, on: bool) {
        if let Some(f) = self.shared.sched.lock().unwrap().flags.get(&id) {
            f.pause.store(on, Ordering::Relaxed);
        }
    }

    pub fn is_paused(&self, id: JobId) -> bool {
        self.shared
            .sched
            .lock()
            .unwrap()
            .flags
            .get(&id)
            .is_some_and(|f| f.pause.load(Ordering::Relaxed))
    }

    /// 队列里（含进行中）还有多少任务。
    pub fn pending(&self) -> usize {
        self.shared.sched.lock().unwrap().flags.len()
    }

    /// 正在跑的任务数（不含排队的）。
    pub fn running(&self) -> usize {
        let s = self.shared.sched.lock().unwrap();
        s.flags.len() - s.pending.len()
    }
}

/// 把当下能跑的任务都放出去。提交完、上限改动、以及每个任务结束后各调一次。
fn pump(shared: &Arc<Shared>) {
    loop {
        let Some(q) = shared.sched.lock().unwrap().pop_runnable() else {
            return;
        };
        // 先留一份收尾要用的账目：线程起失败时  已经被闭包吃掉了，拿不回来。
        let (id, pool) = (q.id, q.pool);
        let volumes = q.volumes.clone();
        let sh = shared.clone();
        let spawned = thread::Builder::new()
            .name(format!("windfm-ops-{}", id.0))
            .spawn(move || {
                run_one(&sh, &q);
                finish(&sh, q.id, q.pool, &q.volumes);
            });
        if let Err(e) = spawned {
            // 起不了线程（资源耗尽）：把槽位还回去并丢弃这个任务，否则它会永远占着
            // 槽位、把同卷后续任务一起卡死。
            eprintln!("[windfm-ops] 无法为任务 {} 起线程: {e}", id.0);
            finish(shared, id, pool, &volumes);
            return;
        }
    }
}

fn run_one(shared: &Arc<Shared>, q: &Queued) {
    let report = |ev: JobEvent| (shared.report.lock().unwrap())(ev);
    let mut run = Run::new(
        q.id,
        shared.vfs.as_ref(),
        &q.flags.cancel,
        &q.flags.pause,
        &report,
        shared.size.as_deref(),
    );
    run.admin = shared.admin.get().map(|a| a.as_ref());
    run_job(&mut run, &q.spec);
}

/// 任务收尾：还槽位、销账，再看看有没有因此能开跑的。
fn finish(shared: &Arc<Shared>, id: JobId, pool: Pool, volumes: &[String]) {
    {
        let mut s = shared.sched.lock().unwrap();
        s.free_slots(pool, volumes);
        s.flags.remove(&id);
    }
    pump(shared);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{Decision, JobKind};
    use crate::DirStats;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc;
    use std::sync::mpsc::Receiver;
    use std::time::Duration;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("windfm-ops-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn engine() -> (Engine, Receiver<JobEvent>) {
        let (tx, rx) = mpsc::channel();
        let e = Engine::new(windfm_vfs::local(), move |ev| {
            let _ = tx.send(ev);
        });
        (e, rx)
    }

    /// 收事件直到 Finished；冲突按 `decide` 回复。
    fn drain(
        rx: &Receiver<JobEvent>,
        mut decide: impl FnMut(&std::path::Path) -> (Decision, bool),
    ) -> (bool, usize, Vec<String>) {
        let mut errors = Vec::new();
        loop {
            let ev = rx.recv_timeout(Duration::from_secs(10)).expect("事件超时");
            match ev {
                JobEvent::Conflict { path, reply, .. } => {
                    let _ = reply.send(decide(&path));
                }
                JobEvent::Error { message, .. } => errors.push(message),
                JobEvent::Finished {
                    cancelled,
                    errors: n,
                    ..
                } => return (cancelled, n, errors),
                _ => {}
            }
        }
    }

    fn tree(base: &std::path::Path) {
        fs::create_dir_all(base.join("src/sub")).unwrap();
        fs::write(base.join("src/a.txt"), b"aaaa").unwrap();
        fs::write(base.join("src/sub/b.txt"), b"bb").unwrap();
    }

    #[test]
    fn 复制整棵树并保留修改时间() {
        let d = temp("copy");
        tree(&d);
        fs::create_dir(d.join("dst")).unwrap();
        let (e, rx) = engine();
        e.submit(JobSpec {
            kind: JobKind::Copy,
            sources: vec![d.join("src")],
            dest_dir: Some(d.join("dst")),
            rename: None,
        });
        let (cancelled, n, _) = drain(&rx, |_| (Decision::Skip, false));
        assert!(!cancelled);
        assert_eq!(n, 0);
        assert_eq!(fs::read(d.join("dst/src/a.txt")).unwrap(), b"aaaa");
        assert_eq!(fs::read(d.join("dst/src/sub/b.txt")).unwrap(), b"bb");
        let m1 = fs::metadata(d.join("src/a.txt"))
            .unwrap()
            .modified()
            .unwrap();
        let m2 = fs::metadata(d.join("dst/src/a.txt"))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(m1, m2, "复制保留修改时间");
        // 源还在
        assert!(d.join("src/a.txt").exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn 单个源复制移动可顺带改名() {
        let d = temp("rename-on-copy");
        tree(&d);
        fs::create_dir(d.join("dst")).unwrap();
        let (e, rx) = engine();
        // 目录复制改名：子项跟着落到新名字下
        e.submit(JobSpec {
            kind: JobKind::Copy,
            sources: vec![d.join("src")],
            dest_dir: Some(d.join("dst")),
            rename: Some("copy".into()),
        });
        let (cancelled, n, _) = drain(&rx, |_| (Decision::Skip, false));
        assert!(!cancelled && n == 0);
        assert_eq!(fs::read(d.join("dst/copy/sub/b.txt")).unwrap(), b"bb");
        assert!(!d.join("dst/src").exists());
        // 同目录复制成另一个名字（"复制一份改个名"）
        e.submit(JobSpec {
            kind: JobKind::Copy,
            sources: vec![d.join("src/a.txt")],
            dest_dir: Some(d.join("src")),
            rename: Some("a2.txt".into()),
        });
        drain(&rx, |_| (Decision::Skip, false));
        assert_eq!(fs::read(d.join("src/a2.txt")).unwrap(), b"aaaa");
        // 文件移动改名
        e.submit(JobSpec {
            kind: JobKind::Move,
            sources: vec![d.join("src/a2.txt")],
            dest_dir: Some(d.join("dst")),
            rename: Some("moved.txt".into()),
        });
        drain(&rx, |_| (Decision::Skip, false));
        assert_eq!(fs::read(d.join("dst/moved.txt")).unwrap(), b"aaaa");
        assert!(!d.join("src/a2.txt").exists());
        // 多个源时改名不生效
        e.submit(JobSpec {
            kind: JobKind::Copy,
            sources: vec![d.join("src/a.txt"), d.join("src/sub")],
            dest_dir: Some(d.join("dst")),
            rename: Some("x".into()),
        });
        drain(&rx, |_| (Decision::Skip, false));
        assert!(d.join("dst/a.txt").exists() && d.join("dst/sub/b.txt").exists());
        assert!(!d.join("dst/x").exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn 复制目录保留目录自身的修改时间() {
        let d = temp("copy-dir-mtime");
        tree(&d);
        let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        windfm_vfs::local()
            .set_modified(&d.join("src/sub"), old)
            .expect("目录可设修改时间");
        windfm_vfs::local()
            .set_modified(&d.join("src"), old)
            .expect("目录可设修改时间");
        fs::create_dir(d.join("dst")).unwrap();
        let (e, rx) = engine();
        e.submit(JobSpec {
            kind: JobKind::Copy,
            sources: vec![d.join("src")],
            dest_dir: Some(d.join("dst")),
            rename: None,
        });
        let (cancelled, n, _) = drain(&rx, |_| (Decision::Skip, false));
        assert!(!cancelled);
        assert_eq!(n, 0);
        for p in ["dst/src", "dst/src/sub"] {
            let m = fs::metadata(d.join(p)).unwrap().modified().unwrap();
            assert_eq!(m, old, "{p} 的修改时间应与源目录一致（TC 的 CopyDirDate）");
        }
        let _ = fs::remove_dir_all(&d);
    }

    /// 暂停要真的把传输停住（而不是只改个标志），恢复后接着传完；
    /// 暂停中取消也要能退出来——否则任务会卡在轮询里出不去。
    #[test]
    fn 暂停停住传输_恢复后继续_暂停中可取消() {
        let d = temp("pause");
        fs::create_dir(d.join("dst")).unwrap();
        // 几个大文件：分块循环里才有机会查到暂停标志
        for i in 0..4 {
            fs::write(d.join(format!("big{i}.bin")), vec![7u8; 3 << 20]).unwrap();
        }
        let sources: Vec<PathBuf> = (0..4).map(|i| d.join(format!("big{i}.bin"))).collect();
        let (e, rx) = engine();
        let id = e.submit(JobSpec {
            kind: JobKind::Copy,
            sources: sources.clone(),
            dest_dir: Some(d.join("dst")),
            rename: None,
        });

        // 等它真的开始搬，再按暂停
        let mut seen_progress = false;
        while !seen_progress {
            match rx.recv_timeout(Duration::from_secs(10)).expect("事件超时") {
                JobEvent::Progress { bytes_done, .. } if bytes_done > 0 => seen_progress = true,
                JobEvent::Finished { .. } => panic!("还没来得及暂停就复制完了，样本要更大"),
                _ => {}
            }
        }
        e.set_paused(id, true);
        assert!(e.is_paused(id));

        // 暂停后应当收到一帧 paused=true，且此后字节数不再增长
        let mut at_pause = None;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(300)) {
                Ok(JobEvent::Progress {
                    paused, bytes_done, ..
                }) => {
                    if paused {
                        at_pause = Some(bytes_done);
                        break;
                    }
                }
                Ok(JobEvent::Finished { .. }) => panic!("暂停没生效，任务跑完了"),
                Ok(_) => {}
                Err(_) => {}
            }
        }
        let at_pause = at_pause.expect("应收到 paused=true 的进度");
        std::thread::sleep(Duration::from_millis(300));
        // 静默期内不应再有新的字节进度
        while let Ok(ev) = rx.try_recv() {
            if let JobEvent::Progress {
                bytes_done, paused, ..
            } = ev
            {
                assert!(
                    paused || bytes_done == at_pause,
                    "暂停期间不该继续传输：{bytes_done} > {at_pause}"
                );
            }
        }

        // 恢复，跑到完
        e.set_paused(id, false);
        assert!(!e.is_paused(id));
        let (cancelled, errs, _) = drain(&rx, |_| (Decision::Overwrite, true));
        assert!(!cancelled);
        assert_eq!(errs, 0);
        for i in 0..4 {
            assert_eq!(
                fs::metadata(d.join(format!("dst/big{i}.bin")))
                    .unwrap()
                    .len(),
                3 << 20
            );
        }

        // 暂停中取消：不能卡在轮询里
        let id2 = e.submit(JobSpec {
            kind: JobKind::Copy,
            sources,
            dest_dir: Some(d.join("dst")),
            rename: None,
        });
        e.set_paused(id2, true);
        e.cancel(id2);
        let (cancelled, _, _) = drain(&rx, |_| (Decision::Overwrite, true));
        assert!(cancelled, "暂停中取消应当能退出来");
        assert!(!e.is_paused(id2), "取消时要顺手解掉暂停");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn 冲突_跳过与覆盖() {
        let d = temp("conflict");
        fs::write(d.join("a.txt"), b"new").unwrap();
        fs::create_dir(d.join("dst")).unwrap();
        fs::write(d.join("dst/a.txt"), b"old").unwrap();
        let (e, rx) = engine();
        let spec = JobSpec {
            kind: JobKind::Copy,
            sources: vec![d.join("a.txt")],
            dest_dir: Some(d.join("dst")),
            rename: None,
        };
        e.submit(spec.clone());
        let mut asked = 0;
        drain(&rx, |_| {
            asked += 1;
            (Decision::Skip, false)
        });
        assert_eq!(asked, 1);
        assert_eq!(fs::read(d.join("dst/a.txt")).unwrap(), b"old", "跳过不覆盖");
        e.submit(spec);
        drain(&rx, |_| (Decision::Overwrite, true));
        assert_eq!(fs::read(d.join("dst/a.txt")).unwrap(), b"new");
        let _ = fs::remove_dir_all(&d);
    }

    fn set_mtime(p: &std::path::Path, secs: u64) {
        let t = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
        windfm_vfs::local().set_modified(p, t).unwrap();
    }

    /// "仅覆盖较旧"的方向一旦写反就是旧文件静默盖掉新文件。两个方向各验一次，
    /// 复制（copy_tree 分支）与同卷移动（rename 前询问的分支）都走。
    #[test]
    fn 冲突_仅覆盖较旧_两个方向_复制与移动() {
        let d = temp("overwrite-older");
        fs::create_dir(d.join("dst")).unwrap();
        // newer.txt：源比目标新 → 应覆盖；older.txt：源比目标旧 → 应保留目标
        for (name, src_t, dst_t) in [("newer.txt", 2_000, 1_000), ("older.txt", 1_000, 2_000)] {
            fs::write(d.join(name), b"src").unwrap();
            fs::write(d.join("dst").join(name), b"dst").unwrap();
            set_mtime(&d.join(name), src_t);
            set_mtime(&d.join("dst").join(name), dst_t);
        }
        let (e, rx) = engine();
        e.submit(JobSpec {
            kind: JobKind::Copy,
            sources: vec![d.join("newer.txt"), d.join("older.txt")],
            dest_dir: Some(d.join("dst")),
            rename: None,
        });
        let (cancelled, n, _) = drain(&rx, |_| (Decision::OverwriteOlder, true));
        assert!(!cancelled);
        assert_eq!(n, 0);
        assert_eq!(
            fs::read(d.join("dst/newer.txt")).unwrap(),
            b"src",
            "源更新：覆盖"
        );
        assert_eq!(
            fs::read(d.join("dst/older.txt")).unwrap(),
            b"dst",
            "源更旧：保留目标"
        );
        assert!(d.join("newer.txt").exists(), "复制不动源");

        // 移动：同卷 rename 前的询问分支
        for (name, src_t, dst_t) in [("newer.txt", 2_000, 1_000), ("older.txt", 1_000, 2_000)] {
            fs::write(d.join(name), b"src2").unwrap();
            fs::write(d.join("dst").join(name), b"dst2").unwrap();
            set_mtime(&d.join(name), src_t);
            set_mtime(&d.join("dst").join(name), dst_t);
        }
        e.submit(JobSpec {
            kind: JobKind::Move,
            sources: vec![d.join("newer.txt"), d.join("older.txt")],
            dest_dir: Some(d.join("dst")),
            rename: None,
        });
        let (cancelled, n, _) = drain(&rx, |_| (Decision::OverwriteOlder, true));
        assert!(!cancelled);
        assert_eq!(n, 0);
        assert_eq!(
            fs::read(d.join("dst/newer.txt")).unwrap(),
            b"src2",
            "源更新：移过去"
        );
        assert!(!d.join("newer.txt").exists(), "移动后源消失");
        assert_eq!(
            fs::read(d.join("dst/older.txt")).unwrap(),
            b"dst2",
            "源更旧：目标不动"
        );
        assert!(d.join("older.txt").exists(), "被跳过的源仍在原地，不能丢");
        let _ = fs::remove_dir_all(&d);
    }

    /// 取消：已处理的留下、未处理的原样、事件报 cancelled，且不能有半成品。
    #[test]
    fn 冲突_取消_已复制的保留_其余不动() {
        let d = temp("cancel");
        fs::create_dir(d.join("dst")).unwrap();
        fs::write(d.join("a.txt"), b"a").unwrap(); // 无冲突，先复制
        fs::write(d.join("b.txt"), b"b-new").unwrap(); // 冲突 → 取消
        fs::write(d.join("dst/b.txt"), b"b-old").unwrap();
        fs::write(d.join("c.txt"), b"c").unwrap(); // 排在取消之后，不该被碰
        let (e, rx) = engine();
        e.submit(JobSpec {
            kind: JobKind::Copy,
            sources: vec![d.join("a.txt"), d.join("b.txt"), d.join("c.txt")],
            dest_dir: Some(d.join("dst")),
            rename: None,
        });
        let mut asked = 0;
        let (cancelled, n, _) = drain(&rx, |_| {
            asked += 1;
            (Decision::Cancel, false)
        });
        assert!(cancelled, "应报取消");
        assert_eq!(n, 0, "取消不是错误");
        assert_eq!(asked, 1, "取消后不再询问");
        assert_eq!(
            fs::read(d.join("dst/a.txt")).unwrap(),
            b"a",
            "取消前已复制的保留"
        );
        assert_eq!(
            fs::read(d.join("dst/b.txt")).unwrap(),
            b"b-old",
            "冲突项目标不动"
        );
        assert!(!d.join("dst/c.txt").exists(), "取消之后的源不再处理");
        assert!(
            d.join("b.txt").exists() && d.join("c.txt").exists(),
            "源全在"
        );

        // 移动的取消：同卷 rename 询问分支；取消后不能有一半移走一半留下之外的怪状态
        e.submit(JobSpec {
            kind: JobKind::Move,
            sources: vec![d.join("b.txt"), d.join("c.txt")],
            dest_dir: Some(d.join("dst")),
            rename: None,
        });
        let (cancelled, _, _) = drain(&rx, |_| (Decision::Cancel, false));
        assert!(cancelled);
        assert_eq!(
            fs::read(d.join("b.txt")).unwrap(),
            b"b-new",
            "取消：冲突的源原地不动"
        );
        assert_eq!(fs::read(d.join("dst/b.txt")).unwrap(), b"b-old");
        assert!(d.join("c.txt").exists() && !d.join("dst/c.txt").exists());
        let _ = fs::remove_dir_all(&d);
    }

    /// 回复通道断开（对话框被关掉、UI 退出）等价于取消，任务不能卡死也不能继续覆盖。
    #[test]
    fn 冲突_询问方消失视为取消() {
        let d = temp("conflict-dropped");
        fs::create_dir(d.join("dst")).unwrap();
        fs::write(d.join("a.txt"), b"new").unwrap();
        fs::write(d.join("dst/a.txt"), b"old").unwrap();
        let (e, rx) = engine();
        e.submit(JobSpec {
            kind: JobKind::Copy,
            sources: vec![d.join("a.txt")],
            dest_dir: Some(d.join("dst")),
            rename: None,
        });
        let cancelled = loop {
            match rx.recv_timeout(Duration::from_secs(10)).expect("事件超时") {
                JobEvent::Conflict { reply, .. } => drop(reply),
                JobEvent::Finished { cancelled: c, .. } => break c,
                _ => {}
            }
        };
        assert!(cancelled);
        assert_eq!(fs::read(d.join("dst/a.txt")).unwrap(), b"old");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn 移动同卷走重命名_跨目录后源消失() {
        let d = temp("move");
        tree(&d);
        fs::create_dir(d.join("dst")).unwrap();
        let (e, rx) = engine();
        e.submit(JobSpec {
            kind: JobKind::Move,
            sources: vec![d.join("src")],
            dest_dir: Some(d.join("dst")),
            rename: None,
        });
        let (cancelled, n, _) = drain(&rx, |_| (Decision::Skip, false));
        assert!(!cancelled && n == 0);
        assert!(!d.join("src").exists());
        assert!(d.join("dst/src/sub/b.txt").exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn 永久删除自底向上() {
        let d = temp("delete");
        tree(&d);
        let (e, rx) = engine();
        e.submit(JobSpec {
            kind: JobKind::DeletePermanent,
            sources: vec![d.join("src")],
            dest_dir: None,
            rename: None,
        });
        let (_, n, errs) = drain(&rx, |_| (Decision::Skip, false));
        assert_eq!(n, 0, "{errs:?}");
        assert!(!d.join("src").exists());
        let _ = fs::remove_dir_all(&d);
    }

    /// 复制到自己所在目录：源与目标同路径，必须跳过而不是把源截断成空。
    #[test]
    fn 复制到同一路径不会截断源文件() {
        let d = temp("same");
        fs::write(d.join("a.txt"), b"keep me").unwrap();
        let (e, rx) = engine();
        e.submit(JobSpec {
            kind: JobKind::Copy,
            sources: vec![d.join("a.txt")],
            dest_dir: Some(d.clone()),
            rename: None,
        });
        let (_, n, errs) = drain(&rx, |_| (Decision::Overwrite, true));
        assert_eq!(n, 1, "{errs:?}");
        assert!(errs[0].contains("同一路径"));
        assert_eq!(fs::read(d.join("a.txt")).unwrap(), b"keep me");
        let _ = fs::remove_dir_all(&d);
    }

    /// 组合 provider：复制 / 移动 / 删除 **zip 文件本身**必须按文件走——拖一个 zip 到
    /// 另一栏曾经得到一个同名目录（包被展开），移动还会把源包逐条掏空。
    #[test]
    fn 压缩包文件本身按文件复制移动删除() {
        use std::io::Write as _;
        let d = temp("zipfile");
        let z = d.join("a.zip");
        {
            let f = fs::File::create(&z).unwrap();
            let mut w = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            w.start_file("src/main.rs", opts).unwrap();
            w.write_all(b"fn main() {}").unwrap();
            w.finish().unwrap();
        }
        let raw = fs::read(&z).unwrap();
        fs::create_dir(d.join("out")).unwrap();
        fs::create_dir(d.join("moved")).unwrap();
        let (tx, rx) = mpsc::channel();
        let e = Engine::new(windfm_vfs::composite(), move |ev| {
            let _ = tx.send(ev);
        });

        // 复制：目标是同名文件、字节一致，不是目录
        e.submit(JobSpec {
            kind: JobKind::Copy,
            sources: vec![z.clone()],
            dest_dir: Some(d.join("out")),
            rename: None,
        });
        let (_, n, errs) = drain(&rx, |_| (Decision::Skip, false));
        assert_eq!(n, 0, "{errs:?}");
        let copied = d.join("out/a.zip");
        assert!(copied.is_file(), "复制 zip 得到的应是文件，不是目录");
        assert_eq!(fs::read(&copied).unwrap(), raw);

        // 覆盖同名 zip：仍是文件替换
        fs::write(&z, b"PK\x05\x06junk").unwrap();
        e.submit(JobSpec {
            kind: JobKind::Copy,
            sources: vec![z.clone()],
            dest_dir: Some(d.join("out")),
            rename: None,
        });
        let (_, n, errs) = drain(&rx, |_| (Decision::Overwrite, true));
        assert_eq!(n, 0, "{errs:?}");
        assert_eq!(fs::read(&copied).unwrap(), b"PK\x05\x06junk");
        fs::write(&z, &raw).unwrap();

        // 移动：走 rename，源消失、目标完整
        e.submit(JobSpec {
            kind: JobKind::Move,
            sources: vec![z.clone()],
            dest_dir: Some(d.join("moved")),
            rename: None,
        });
        let (_, n, errs) = drain(&rx, |_| (Decision::Skip, false));
        assert_eq!(n, 0, "{errs:?}");
        assert!(!z.exists());
        let moved = d.join("moved/a.zip");
        assert!(moved.is_file());
        assert_eq!(fs::read(&moved).unwrap(), raw);

        // 永久删除：删文件，不是钻进去逐条删
        e.submit(JobSpec {
            kind: JobKind::DeletePermanent,
            sources: vec![moved.clone()],
            dest_dir: None,
            rename: None,
        });
        let (_, n, errs) = drain(&rx, |_| (Decision::Skip, false));
        assert_eq!(n, 0, "{errs:?}");
        assert!(!moved.exists());
        let _ = fs::remove_dir_all(&d);
    }

    /// 「压缩后删除源」= 移动进 zip：rename 跨不进包，走复制 + 删源；单项还能顺带改名。
    #[test]
    fn 移动进压缩包后源被删除() {
        let d = temp("zipmove");
        tree(&d);
        let z = d.join("out.zip");
        windfm_vfs::create_empty_zip(&z).unwrap();
        let (tx, rx) = mpsc::channel();
        let e = Engine::new(windfm_vfs::composite(), move |ev| {
            let _ = tx.send(ev);
        });
        e.submit(JobSpec {
            kind: JobKind::Move,
            sources: vec![d.join("src")],
            dest_dir: Some(z.clone()),
            rename: Some("renamed".into()),
        });
        let (_, n, errs) = drain(&rx, |_| (Decision::Skip, false));
        assert_eq!(n, 0, "{errs:?}");
        assert!(!d.join("src").exists(), "源应已删除");
        let vfs = windfm_vfs::composite();
        let mut s = String::new();
        vfs.open_read(&z.join("renamed/sub/b.txt"))
            .unwrap()
            .read_to_string(&mut s)
            .unwrap();
        assert_eq!(s, "bb");
        let _ = fs::remove_dir_all(&d);
    }

    /// 组合 provider：整棵树复制进 zip（压缩）、冲突覆盖、再从包里移出、包内自底向上删除。
    #[test]
    fn 复制进压缩包再移出与删除() {
        let d = temp("zipw");
        tree(&d);
        let z = d.join("out.zip");
        windfm_vfs::create_empty_zip(&z).unwrap();
        let (tx, rx) = mpsc::channel();
        let e = Engine::new(windfm_vfs::composite(), move |ev| {
            let _ = tx.send(ev);
        });
        let vfs = windfm_vfs::composite();

        // 打包：src 整棵进去
        e.submit(JobSpec {
            kind: JobKind::Copy,
            sources: vec![d.join("src")],
            dest_dir: Some(z.clone()),
            rename: None,
        });
        let (_, n, errs) = drain(&rx, |_| (Decision::Skip, false));
        assert_eq!(n, 0, "{errs:?}");
        let mut s = String::new();
        vfs.open_read(&z.join("src/sub/b.txt"))
            .unwrap()
            .read_to_string(&mut s)
            .unwrap();
        assert_eq!(s, "bb");
        let names = |dir: &std::path::Path| {
            let mut v: Vec<String> = vfs
                .list(dir, true)
                .unwrap()
                .into_iter()
                .map(|e| e.name)
                .collect();
            v.sort();
            v
        };
        assert_eq!(names(&z.join("src")), vec!["a.txt", "sub"]);

        // 再复制一次：冲突 → 覆盖，内容换新
        fs::write(d.join("src/a.txt"), b"AAAA-new").unwrap();
        e.submit(JobSpec {
            kind: JobKind::Copy,
            sources: vec![d.join("src/a.txt")],
            dest_dir: Some(z.join("src")),
            rename: None,
        });
        let (_, n, errs) = drain(&rx, |_| (Decision::Overwrite, false));
        assert_eq!(n, 0, "{errs:?}");
        s.clear();
        vfs.open_read(&z.join("src/a.txt"))
            .unwrap()
            .read_to_string(&mut s)
            .unwrap();
        assert_eq!(s, "AAAA-new");
        assert_eq!(
            names(&z.join("src")),
            vec!["a.txt", "sub"],
            "覆盖不该留重名条目"
        );

        // 从包里移出：本地出现，包内消失
        fs::create_dir(d.join("dst")).unwrap();
        e.submit(JobSpec {
            kind: JobKind::Move,
            sources: vec![z.join("src/a.txt")],
            dest_dir: Some(d.join("dst")),
            rename: None,
        });
        let (_, n, errs) = drain(&rx, |_| (Decision::Skip, false));
        assert_eq!(n, 0, "{errs:?}");
        assert_eq!(fs::read(d.join("dst/a.txt")).unwrap(), b"AAAA-new");
        assert_eq!(names(&z.join("src")), vec!["sub"]);

        // 包内永久删除目录：自底向上，最后包里空了
        e.submit(JobSpec {
            kind: JobKind::DeletePermanent,
            sources: vec![z.join("src")],
            dest_dir: None,
            rename: None,
        });
        let (_, n, errs) = drain(&rx, |_| (Decision::Skip, false));
        assert_eq!(n, 0, "{errs:?}");
        assert!(names(&z).is_empty());
        // 包仍是合法 zip
        assert_eq!(
            zip::ZipArchive::new(fs::File::open(&z).unwrap())
                .unwrap()
                .len(),
            0
        );
        let _ = fs::remove_dir_all(&d);
    }

    /// 带快速提供者：本地目录问提供者，压缩包内退回 vfs 遍历。
    #[test]
    fn 容量计算走快速提供者() {
        struct Fake;
        impl crate::SizeProvider for Fake {
            fn dir_stats(&self, path: &std::path::Path, _c: &AtomicBool) -> Option<DirStats> {
                (windfm_vfs::split_archive_path(path).is_none()).then_some(DirStats {
                    bytes: 4242,
                    files: 7,
                    dirs: 1,
                })
            }
        }
        let d = temp("calcfast");
        tree(&d);
        let (tx, rx) = mpsc::channel();
        let e = Engine::with_size(windfm_vfs::composite(), Some(Arc::new(Fake)), move |ev| {
            let _ = tx.send(ev);
        });
        e.submit(JobSpec {
            kind: JobKind::CalcSize,
            sources: vec![d.join("src")],
            dest_dir: None,
            rename: None,
        });
        loop {
            if let JobEvent::Finished { stats, .. } = rx.recv().unwrap() {
                assert_eq!(stats.unwrap().bytes, 4242, "应采用提供者的结果");
                break;
            }
        }
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn 容量计算汇总() {
        let d = temp("calc");
        tree(&d);
        let (e, rx) = engine();
        e.submit(JobSpec {
            kind: JobKind::CalcSize,
            sources: vec![d.join("src")],
            dest_dir: None,
            rename: None,
        });
        loop {
            if let JobEvent::Finished { stats, .. } = rx.recv().unwrap() {
                let st = stats.unwrap();
                assert_eq!((st.bytes, st.files, st.dirs), (6, 2, 1));
                break;
            }
        }
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn 复制进自己的子目录被拒() {
        let d = temp("self");
        tree(&d);
        let (e, rx) = engine();
        e.submit(JobSpec {
            kind: JobKind::Copy,
            sources: vec![d.join("src")],
            dest_dir: Some(d.join("src/sub")),
            rename: None,
        });
        let (_, n, errs) = drain(&rx, |_| (Decision::Skip, false));
        assert_eq!(n, 1);
        assert!(errs[0].contains("源目录之内"));
        let _ = fs::remove_dir_all(&d);
    }

    // ------------------------------------------------------------ 调度语义

    #[test]
    fn 卷标识_盘符大小写归一_unc_取到共享名() {
        assert_eq!(volume_of(Path::new(r"D:\a\b")), "D");
        assert_eq!(volume_of(Path::new(r"d:\a")), "D");
        assert_eq!(
            volume_of(Path::new(r"\\srv\share\x")),
            r"\\srv\share",
            "网络路径按共享算一个卷，而不是按服务器"
        );
    }

    #[test]
    fn 同卷的源与目标只占一个槽位() {
        // 去重前会把同一个卷扣两次，默认上限 1 时任务就永远排不进去——死锁。
        let spec = JobSpec {
            kind: JobKind::Copy,
            sources: vec![PathBuf::from(r"D:\a")],
            dest_dir: Some(PathBuf::from(r"D:\b")),
            rename: None,
        };
        assert_eq!(volumes_of(&spec), vec!["D".to_string()]);

        let cross = JobSpec {
            kind: JobKind::Copy,
            sources: vec![PathBuf::from(r"D:\a")],
            dest_dir: Some(PathBuf::from(r"E:\b")),
            rename: None,
        };
        assert_eq!(volumes_of(&cross), vec!["D".to_string(), "E".to_string()]);
    }

    #[test]
    fn 传输与轻量分属两池_互不占用() {
        assert_eq!(JobKind::Copy.pool(), Pool::Transfer);
        assert_eq!(JobKind::Move.pool(), Pool::Transfer);
        assert_eq!(JobKind::DeleteTrash.pool(), Pool::Light);
        assert_eq!(JobKind::DeletePermanent.pool(), Pool::Light);
        assert_eq!(JobKind::CalcSize.pool(), Pool::Light);
    }

    /// 造一个只有调度状态、不真跑任务的 `Sched`，直接验放行判定。
    fn sched(limits: Limits) -> Sched {
        Sched {
            pending: VecDeque::new(),
            running: HashMap::new(),
            flags: HashMap::new(),
            limits,
        }
    }

    fn queued(id: u64, kind: JobKind, src: &str, dst: Option<&str>) -> Queued {
        let spec = JobSpec {
            kind,
            sources: vec![PathBuf::from(src)],
            dest_dir: dst.map(PathBuf::from),
            rename: None,
        };
        Queued {
            id: JobId(id),
            pool: kind.pool(),
            volumes: volumes_of(&spec),
            spec,
            flags: Flags::default(),
        }
    }

    #[test]
    fn 同卷传输排队_别卷的传输与同卷的轻量都照跑() {
        // 这条钉的正是这次改动的由来：大复制进行中，别处的删除不该被堵住。
        let mut s = sched(Limits::default()); // 同卷传输 1、轻量 2
        s.pending
            .push_back(queued(1, JobKind::Copy, r"D:\big", Some(r"E:\")));
        s.pending
            .push_back(queued(2, JobKind::Copy, r"D:\other", Some(r"E:\")));
        s.pending
            .push_back(queued(3, JobKind::DeleteTrash, r"D:\tmp", None));
        s.pending
            .push_back(queued(4, JobKind::Copy, r"F:\x", Some(r"G:\")));

        let a = s.pop_runnable().expect("首个传输应放行");
        assert_eq!(a.id, JobId(1));
        // 2 号与 1 号同卷同池 → 跳过；3 号是轻量池 → 放行
        let b = s.pop_runnable().expect("同卷的轻量任务不该被传输堵住");
        assert_eq!(b.id, JobId(3), "跳过排在前面但跑不了的 2 号，先放 3 号");
        // 4 号在完全不同的卷 → 放行
        let c = s.pop_runnable().expect("别的卷上的传输应并行");
        assert_eq!(c.id, JobId(4));
        // 只剩 2 号，D: 的传输槽仍被 1 号占着
        assert!(s.pop_runnable().is_none(), "同卷第二个传输必须等");

        // 1 号收工，2 号立刻能上
        s.free_slots(Pool::Transfer, &a.volumes);
        assert_eq!(s.pop_runnable().map(|q| q.id), Some(JobId(2)));
    }

    #[test]
    fn 轻量池同卷放行两个_第三个才等() {
        let mut s = sched(Limits::default());
        for i in 1..=3 {
            s.pending
                .push_back(queued(i, JobKind::DeleteTrash, r"D:\t", None));
        }
        assert!(s.pop_runnable().is_some());
        assert!(s.pop_runnable().is_some());
        assert!(s.pop_runnable().is_none(), "轻量池默认同卷上限是 2");
    }

    #[test]
    fn 上限调高后同卷传输可并行() {
        let mut s = sched(Limits {
            transfer_per_volume: 2,
            light_per_volume: 2,
        });
        s.pending
            .push_back(queued(1, JobKind::Copy, r"D:\a", Some(r"E:\")));
        s.pending
            .push_back(queued(2, JobKind::Copy, r"D:\b", Some(r"E:\")));
        assert!(s.pop_runnable().is_some());
        assert!(s.pop_runnable().is_some(), "上限放到 2 就该都放行");
    }

    #[test]
    fn 上限为零按一处理_不得把队列锁死() {
        let mut s = sched(Limits {
            transfer_per_volume: 0,
            light_per_volume: 0,
        });
        s.pending
            .push_back(queued(1, JobKind::Copy, r"D:\a", Some(r"E:\")));
        assert!(
            s.pop_runnable().is_some(),
            "配成 0 也必须能跑，否则任务永远出不去且毫无提示"
        );
    }

    #[test]
    fn 两个任务真并发_互不阻塞() {
        // 端到端：一个大复制跑着的同时，另一个卷上的复制也要能开工并完成。
        let d = temp("concurrent");
        fs::create_dir_all(d.join("s1")).unwrap();
        fs::create_dir_all(d.join("s2")).unwrap();
        fs::write(d.join("s1/a.bin"), vec![7u8; 512 * 1024]).unwrap();
        fs::write(d.join("s2/b.bin"), vec![9u8; 512 * 1024]).unwrap();
        fs::create_dir_all(d.join("dst1")).unwrap();
        fs::create_dir_all(d.join("dst2")).unwrap();

        let (e, rx) = engine();
        // 同一个临时目录必然同卷；把传输上限放到 2 才谈得上并发。
        e.set_limits(Limits {
            transfer_per_volume: 2,
            light_per_volume: 2,
        });
        e.submit(JobSpec {
            kind: JobKind::Copy,
            sources: vec![d.join("s1")],
            dest_dir: Some(d.join("dst1")),
            rename: None,
        });
        e.submit(JobSpec {
            kind: JobKind::Copy,
            sources: vec![d.join("s2")],
            dest_dir: Some(d.join("dst2")),
            rename: None,
        });

        // 两个都得完成（各自发一次 Finished）
        let mut done = 0;
        while done < 2 {
            match rx.recv_timeout(Duration::from_secs(20)).expect("事件超时") {
                JobEvent::Conflict { reply, .. } => {
                    let _ = reply.send((Decision::Skip, false));
                }
                JobEvent::Finished { .. } => done += 1,
                _ => {}
            }
        }
        assert!(d.join("dst1/s1/a.bin").exists());
        assert!(d.join("dst2/s2/b.bin").exists());

        // Finished 是工作线程在**销账之前**发的：`pump` 里是 `run_one(..)` 跑完
        // （事件在它内部发出）才轮到 `finish(..)` 去 free_slots + flags.remove。
        // 所以收到最后一个 Finished 的那一刻，账目可能还差一手没销完。
        //
        // 这个窗口在开发机上窄到撞不上，在 CI 那种核少的机器上会稳定命中——本地
        // 全绿了十几次，第一次上 CI 就红在这里。
        //
        // 不是放宽断言：仍然要求账目必须销干净，只是允许它比事件晚一点到。真没销掉
        // 的话，五秒后照样失败。
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while e.pending() != 0 && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(e.pending(), 0, "收尾后账目应销干净");
    }

    /// 路径里带 `locked` 的写操作一律"拒绝访问"，模拟受保护的系统目录。
    struct Guarded;

    fn guard(p: &Path) -> std::io::Result<()> {
        if p.to_string_lossy().contains("locked") {
            Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
        } else {
            Ok(())
        }
    }

    impl windfm_vfs::Vfs for Guarded {
        fn list(&self, dir: &Path, h: bool) -> std::io::Result<Vec<windfm_core::Entry>> {
            windfm_vfs::local::LocalFs.list(dir, h)
        }
        fn metadata(&self, p: &Path) -> std::io::Result<windfm_vfs::Meta> {
            windfm_vfs::local::LocalFs.metadata(p)
        }
        fn mkdir(&self, p: &Path) -> std::io::Result<()> {
            guard(p).and_then(|_| windfm_vfs::local::LocalFs.mkdir(p))
        }
        fn rename(&self, a: &Path, b: &Path) -> std::io::Result<()> {
            guard(a).and(guard(b))?;
            windfm_vfs::local::LocalFs.rename(a, b)
        }
        fn remove_file(&self, p: &Path) -> std::io::Result<()> {
            guard(p).and_then(|_| windfm_vfs::local::LocalFs.remove_file(p))
        }
        fn remove_dir(&self, p: &Path) -> std::io::Result<()> {
            guard(p).and_then(|_| windfm_vfs::local::LocalFs.remove_dir(p))
        }
        fn open_read(&self, p: &Path) -> std::io::Result<Box<dyn std::io::Read + Send>> {
            windfm_vfs::local::LocalFs.open_read(p)
        }
        fn create(&self, p: &Path) -> std::io::Result<Box<dyn std::io::Write + Send>> {
            guard(p)?;
            windfm_vfs::local::LocalFs.create(p)
        }
        fn set_modified(&self, p: &Path, t: std::time::SystemTime) -> std::io::Result<()> {
            guard(p).and_then(|_| windfm_vfs::local::LocalFs.set_modified(p, t))
        }
    }

    /// 假的提权通道：直接动磁盘，记下被拉起几次；`refuse` 模拟用户在 UAC 上点了"否"。
    #[derive(Default)]
    struct FakeAdmin {
        starts: AtomicU64,
        refuse: bool,
    }

    impl AdminFs for FakeAdmin {
        fn start(&self) -> std::io::Result<()> {
            self.starts.fetch_add(1, Ordering::Relaxed);
            if self.refuse {
                Err(std::io::Error::other("用户拒绝了管理员授权"))
            } else {
                Ok(())
            }
        }
        fn mkdir(&self, p: &Path) -> std::io::Result<()> {
            fs::create_dir(p)
        }
        fn mkdir_all(&self, p: &Path) -> std::io::Result<()> {
            fs::create_dir_all(p)
        }
        fn rename(&self, a: &Path, b: &Path) -> std::io::Result<()> {
            fs::rename(a, b)
        }
        fn remove_file(&self, p: &Path) -> std::io::Result<()> {
            fs::remove_file(p)
        }
        fn remove_dir(&self, p: &Path) -> std::io::Result<()> {
            fs::remove_dir(p)
        }
        fn create(&self, p: &Path) -> std::io::Result<Box<dyn std::io::Write + Send>> {
            Ok(Box::new(fs::File::create(p)?))
        }
        fn create_new(&self, p: &Path) -> std::io::Result<()> {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(p)
                .map(|_| ())
        }
        fn set_modified(&self, p: &Path, t: std::time::SystemTime) -> std::io::Result<()> {
            use windfm_vfs::Vfs as _;
            windfm_vfs::local::LocalFs.set_modified(p, t)
        }
        fn trash(&self, _: &[PathBuf]) -> std::io::Result<()> {
            unreachable!("测试不走回收站")
        }
    }

    fn guarded_engine(admin: Option<Arc<FakeAdmin>>) -> (Engine, Receiver<JobEvent>) {
        let (tx, rx) = mpsc::channel();
        let e = Engine::new(Arc::new(Guarded), move |ev| {
            let _ = tx.send(ev);
        });
        if let Some(a) = admin {
            e.set_admin(a);
        }
        (e, rx)
    }

    /// 收事件直到 Finished；提权询问按 `decide` 回复。返回 (取消, 错误数, 询问次数)。
    fn drain_admin(
        rx: &Receiver<JobEvent>,
        decide: (crate::AdminDecision, bool),
    ) -> (bool, usize, usize) {
        let mut asks = 0;
        loop {
            match rx.recv_timeout(Duration::from_secs(10)).expect("事件超时") {
                JobEvent::NeedAdmin { reply, .. } => {
                    asks += 1;
                    let _ = reply.send(decide);
                }
                JobEvent::Finished {
                    cancelled, errors, ..
                } => return (cancelled, errors, asks),
                _ => {}
            }
        }
    }

    fn locked_tree(d: &Path) -> PathBuf {
        let root = d.join("locked");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("a.txt"), b"a").unwrap();
        fs::write(root.join("sub/b.txt"), b"b").unwrap();
        root
    }

    fn delete(e: &Engine, p: PathBuf) {
        e.submit(JobSpec {
            kind: JobKind::DeletePermanent,
            sources: vec![p],
            dest_dir: None,
            rename: None,
        });
    }

    #[test]
    fn 删除被拒_选全部继续_只问一次并由管理员删完() {
        let d = temp("admin-del");
        let root = locked_tree(&d);
        let admin = Arc::new(FakeAdmin::default());
        let (e, rx) = guarded_engine(Some(admin.clone()));
        delete(&e, root.clone());
        let (cancelled, errors, asks) = drain_admin(&rx, (crate::AdminDecision::Continue, true));
        assert!(!cancelled);
        assert_eq!(errors, 0);
        assert_eq!(asks, 1, "勾了全部之后不再逐项问");
        assert!(!root.exists());
        assert!(admin.starts.load(Ordering::Relaxed) >= 1);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn 删除被拒_逐项跳过_报错且原样保留() {
        let d = temp("admin-skip");
        let root = locked_tree(&d);
        let (e, rx) = guarded_engine(Some(Arc::new(FakeAdmin::default())));
        delete(&e, root.clone());
        let (cancelled, errors, asks) = drain_admin(&rx, (crate::AdminDecision::Skip, false));
        assert!(!cancelled);
        // a.txt、sub/b.txt、sub、locked 四项各问一次、各报一次
        assert_eq!(asks, 4);
        assert_eq!(errors, 4);
        assert!(root.join("sub/b.txt").exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn 删除被拒_选取消_任务取消() {
        let d = temp("admin-cancel");
        let root = locked_tree(&d);
        let (e, rx) = guarded_engine(Some(Arc::new(FakeAdmin::default())));
        delete(&e, root.clone());
        let (cancelled, _, asks) = drain_admin(&rx, (crate::AdminDecision::Cancel, false));
        assert!(cancelled);
        assert_eq!(asks, 1);
        assert!(root.exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn 没有提权通道_照常报错不询问() {
        let d = temp("admin-none");
        let root = locked_tree(&d);
        let (e, rx) = guarded_engine(None);
        delete(&e, root.clone());
        let (cancelled, errors, asks) = drain_admin(&rx, (crate::AdminDecision::Continue, true));
        assert!(!cancelled);
        assert_eq!(asks, 0);
        assert_eq!(errors, 4);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn 拒绝授权_报启动错误且撤掉全部继续() {
        let d = temp("admin-refuse");
        let root = locked_tree(&d);
        let admin = Arc::new(FakeAdmin {
            refuse: true,
            ..Default::default()
        });
        let (e, rx) = guarded_engine(Some(admin.clone()));
        delete(&e, root.clone());
        let (_, errors, asks) = drain_admin(&rx, (crate::AdminDecision::Continue, true));
        // 每次被拒都重新问，而不是凭"全部继续"一路弹 UAC
        assert_eq!(asks, 4);
        assert_eq!(errors, 4);
        assert_eq!(admin.starts.load(Ordering::Relaxed), 4);
        assert!(root.exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn 复制进受保护目录_由管理员建目录写文件并保留时间() {
        let d = temp("admin-copy");
        fs::create_dir_all(d.join("src/sub")).unwrap();
        fs::write(d.join("src/a.txt"), b"aaaa").unwrap();
        fs::write(d.join("src/sub/b.txt"), b"bb").unwrap();
        // 目录时间钉成一个旧值：刚写完内容的目录，NTFS 可能稍后才刷新它的 mtime
        let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        windfm_vfs::local()
            .set_modified(&d.join("src/sub"), old)
            .unwrap();
        fs::create_dir_all(d.join("locked")).unwrap();
        let (e, rx) = guarded_engine(Some(Arc::new(FakeAdmin::default())));
        e.submit(JobSpec {
            kind: JobKind::Copy,
            sources: vec![d.join("src")],
            dest_dir: Some(d.join("locked")),
            rename: None,
        });
        let (cancelled, errors, asks) = drain_admin(&rx, (crate::AdminDecision::Continue, true));
        assert!(!cancelled);
        assert_eq!(errors, 0);
        assert_eq!(asks, 1);
        assert_eq!(fs::read(d.join("locked/src/a.txt")).unwrap(), b"aaaa");
        assert_eq!(fs::read(d.join("locked/src/sub/b.txt")).unwrap(), b"bb");
        let m = |p: &str| fs::metadata(d.join(p)).unwrap().modified().unwrap();
        assert_eq!(
            m("src/a.txt"),
            m("locked/src/a.txt"),
            "管理员写的文件也保留修改时间"
        );
        assert_eq!(
            m("src/sub"),
            m("locked/src/sub"),
            "管理员建的目录也补上修改时间"
        );
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn 移动被拒_由管理员直接改名而不是复制再删() {
        let d = temp("admin-move");
        let root = locked_tree(&d);
        fs::create_dir_all(d.join("dst")).unwrap();
        let (e, rx) = guarded_engine(Some(Arc::new(FakeAdmin::default())));
        e.submit(JobSpec {
            kind: JobKind::Move,
            sources: vec![root.clone()],
            dest_dir: Some(d.join("dst")),
            rename: None,
        });
        let (cancelled, errors, asks) = drain_admin(&rx, (crate::AdminDecision::Continue, true));
        assert!(!cancelled);
        assert_eq!(errors, 0);
        // 走复制 + 删除的话，删源那一步还会对每一项再问 / 再提权
        assert_eq!(asks, 1);
        assert!(!root.exists());
        assert_eq!(fs::read(d.join("dst/locked/sub/b.txt")).unwrap(), b"b");
        let _ = fs::remove_dir_all(&d);
    }
}
