//! 队列与工作线程。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

use windfm_vfs::VfsRef;

use crate::ops::{run_job, JobEvent, JobSpec, Run};
use crate::SizeProvider;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct JobId(pub u64);

struct Queued {
    id: JobId,
    spec: JobSpec,
    cancel: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
}

/// 一个在队列里的任务的两个开关。取消是一次性的，暂停可来回切。
#[derive(Clone, Default)]
struct Flags {
    cancel: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
}

/// 任务引擎句柄。`Clone` 后各处提交的是同一条队列。
#[derive(Clone)]
pub struct Engine {
    tx: mpsc::Sender<Queued>,
    next: Arc<AtomicU64>,
    flags: Arc<Mutex<HashMap<JobId, Flags>>>,
}

impl Engine {
    /// 启动工作线程。`report` 在工作线程上被调用，须自行把事件送回 UI 线程。
    pub fn new(vfs: VfsRef, report: impl Fn(JobEvent) + Send + 'static) -> Engine {
        Self::with_size(vfs, None, report)
    }

    /// 带容量快速提供者的引擎。
    pub fn with_size(
        vfs: VfsRef,
        size: Option<Arc<dyn SizeProvider>>,
        report: impl Fn(JobEvent) + Send + 'static,
    ) -> Engine {
        let (tx, rx) = mpsc::channel::<Queued>();
        let flags: Arc<Mutex<HashMap<JobId, Flags>>> = Default::default();
        let flags_w = flags.clone();
        thread::Builder::new()
            .name("windfm-ops".into())
            .spawn(move || {
                for q in rx {
                    {
                        let mut run = Run::new(
                            q.id,
                            vfs.as_ref(),
                            &q.cancel,
                            &q.pause,
                            &report,
                            size.as_deref(),
                        );
                        run_job(&mut run, &q.spec);
                    }
                    flags_w.lock().unwrap().remove(&q.id);
                }
            })
            .expect("spawn ops thread");
        Engine {
            tx,
            next: Arc::new(AtomicU64::new(1)),
            flags,
        }
    }

    pub fn submit(&self, spec: JobSpec) -> JobId {
        let id = JobId(self.next.fetch_add(1, Ordering::Relaxed));
        let f = Flags::default();
        self.flags.lock().unwrap().insert(id, f.clone());
        let _ = self.tx.send(Queued {
            id,
            spec,
            cancel: f.cancel,
            pause: f.pause,
        });
        id
    }

    /// 取消一个任务：进行中的尽快停下，排队中的启动即结束。
    ///
    /// 同时解除暂停：暂停中的任务停在 `wait_while_paused` 的轮询里，只置取消标志的话
    /// 那个循环确实会退出（它也查取消），但先解暂停能让它立刻走，不必等下一次轮询。
    pub fn cancel(&self, id: JobId) {
        if let Some(f) = self.flags.lock().unwrap().get(&id) {
            f.pause.store(false, Ordering::Relaxed);
            f.cancel.store(true, Ordering::Relaxed);
        }
    }

    pub fn cancel_all(&self) {
        for f in self.flags.lock().unwrap().values() {
            f.pause.store(false, Ordering::Relaxed);
            f.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// 暂停 / 恢复一个任务。进行中的停在两次读写之间，排队中的等轮到它再停。
    pub fn set_paused(&self, id: JobId, on: bool) {
        if let Some(f) = self.flags.lock().unwrap().get(&id) {
            f.pause.store(on, Ordering::Relaxed);
        }
    }

    pub fn is_paused(&self, id: JobId) -> bool {
        self.flags
            .lock()
            .unwrap()
            .get(&id)
            .is_some_and(|f| f.pause.load(Ordering::Relaxed))
    }

    /// 队列里（含进行中）还有多少任务。
    pub fn pending(&self) -> usize {
        self.flags.lock().unwrap().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{Decision, JobKind};
    use crate::DirStats;
    use std::fs;
    use std::path::PathBuf;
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
        });
        let (_, n, errs) = drain(&rx, |_| (Decision::Skip, false));
        assert_eq!(n, 0, "{errs:?}");
        assert!(!moved.exists());
        let _ = fs::remove_dir_all(&d);
    }

    /// 组合 provider：整棵树复制进 zip（打包）、冲突覆盖、再从包里移出、包内自底向上删除。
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
        });
        let (_, n, errs) = drain(&rx, |_| (Decision::Skip, false));
        assert_eq!(n, 1);
        assert!(errs[0].contains("源目录之内"));
        let _ = fs::remove_dir_all(&d);
    }
}
