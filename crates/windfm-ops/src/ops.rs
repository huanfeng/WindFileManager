//! 各类操作的执行逻辑。全部以 `&dyn Vfs` 工作，本地与压缩包（后续）走同一份代码。

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windfm_vfs::walk::{self, DirStats, WalkItem};
use windfm_vfs::Vfs;

use crate::engine::JobId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    Copy,
    Move,
    /// 删除到回收站（整批一次调用，无逐项进度）。
    DeleteTrash,
    DeletePermanent,
    CalcSize,
}

impl JobKind {
    pub fn label(self) -> &'static str {
        match self {
            JobKind::Copy => "复制",
            JobKind::Move => "移动",
            JobKind::DeleteTrash => "删除到回收站",
            JobKind::DeletePermanent => "永久删除",
            JobKind::CalcSize => "计算容量",
        }
    }
}

#[derive(Clone, Debug)]
pub struct JobSpec {
    pub kind: JobKind,
    pub sources: Vec<PathBuf>,
    /// 复制 / 移动的目标目录；删除与容量计算为 `None`。
    pub dest_dir: Option<PathBuf>,
    /// 复制 / 移动顺带改名：唯一的那个源在目标目录里改叫这个名字。多个源时不生效。
    pub rename: Option<std::ffi::OsString>,
}

impl JobSpec {
    /// 源在目标目录里叫什么：改了名用新名，否则原名。
    fn dest_name<'a>(&'a self, src: &'a Path) -> Option<&'a std::ffi::OsStr> {
        match &self.rename {
            Some(n) if self.sources.len() == 1 => Some(n.as_os_str()),
            _ => src.file_name(),
        }
    }
}

/// 目标已存在时的决定。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Overwrite,
    Skip,
    /// 目标较旧才覆盖，否则跳过。
    OverwriteOlder,
    Cancel,
}

/// 冲突回信：`(决定, 是否对之后全部冲突生效)`。
pub type ConflictReply = mpsc::Sender<(Decision, bool)>;

/// 权限不够时的决定。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdminDecision {
    /// 以管理员身份重做这一步。
    Continue,
    Skip,
    Cancel,
}

/// 提权询问回信：`(决定, 是否对本任务之后被拒的项都生效)`。
pub type AdminReply = mpsc::Sender<(AdminDecision, bool)>;

#[derive(Debug)]
pub enum JobEvent {
    /// 任务开始执行、正在展开源目录树。大目录扫描要几秒，这段时间 UI 也得有指示。
    Scanning {
        id: JobId,
        kind: JobKind,
        /// 已扫完的源个数 / 总源个数。
        sources_done: usize,
        sources_total: usize,
        items_found: u64,
    },
    Started {
        id: JobId,
        kind: JobKind,
        total_items: u64,
        total_bytes: u64,
    },
    Progress {
        id: JobId,
        current: PathBuf,
        items_done: u64,
        total_items: u64,
        bytes_done: u64,
        total_bytes: u64,
        /// 最近一段的平均速度（字节 / 秒）。暂停的时间不计入，否则一恢复就显示成龟速。
        bytes_per_sec: u64,
        /// 按当前速度估的剩余时间。速度为 0 或总量未知时 `None`。
        eta: Option<Duration>,
        /// 正处于暂停中（用户按了暂停，工作线程停在两次读写之间）。
        paused: bool,
    },
    Conflict {
        id: JobId,
        /// 已存在的目标路径。
        path: PathBuf,
        source_size: u64,
        target_size: u64,
        reply: ConflictReply,
    },
    /// 普通权限被拒（系统目录等）：问要不要以管理员身份继续。语义同 `Conflict`，
    /// 工作线程阻塞等回信。
    NeedAdmin {
        id: JobId,
        path: PathBuf,
        /// 被拒的是哪种动作（"删除" / "写入" / "创建文件夹"），弹窗文案用。
        verb: &'static str,
        is_dir: bool,
        reply: AdminReply,
    },
    Error {
        id: JobId,
        path: PathBuf,
        message: String,
    },
    Finished {
        id: JobId,
        kind: JobKind,
        cancelled: bool,
        errors: usize,
        /// `CalcSize` 的结果（多个源合计）。
        stats: Option<DirStats>,
        sources: Vec<PathBuf>,
        dest_dir: Option<PathBuf>,
    },
}

/// 执行现场：把回调、取消标志、计数收在一起，各操作函数少传参数。
pub(crate) struct Run<'a> {
    /// 容量计算的快速提供者；没有就逐目录遍历。
    pub size: Option<&'a dyn crate::SizeProvider>,
    pub id: JobId,
    pub vfs: &'a dyn Vfs,
    pub cancel: &'a AtomicBool,
    /// 暂停标志：工作线程在每个分块 / 每一项之间查它，为真就原地等。
    pub pause: &'a AtomicBool,
    pub report: &'a dyn Fn(JobEvent),
    pub items_done: u64,
    pub total_items: u64,
    pub bytes_done: u64,
    pub total_bytes: u64,
    pub errors: usize,
    /// "对全部应用"记下的决定。
    pub sticky: Option<Decision>,
    /// 提权通道；`None` 表示没有（已是管理员、非 Windows），被拒就照常报错。
    pub admin: Option<&'a dyn crate::AdminFs>,
    /// "为所有当前项执行此操作"之后的提权决定。
    pub admin_sticky: Option<AdminDecision>,
    last_progress: Instant,
    /// 速度采样的上一个点：(时刻, 当时的 bytes_done)。
    last_sample: (Instant, u64),
    /// 平滑后的速度（字节 / 秒）。瞬时值抖得厉害，指数滑动平均之后才好读。
    speed: f64,
    /// 累计暂停时长——不从速度里扣掉的话，恢复后头几秒会显示成龟速。
    paused_total: Duration,
}

/// 进度上报节流：一秒二十次足够肉眼平滑，也不会把 UI 通道刷爆。
const PROGRESS_EVERY: Duration = Duration::from_millis(50);
const CHUNK: usize = 1 << 20;

impl<'a> Run<'a> {
    pub fn new(
        id: JobId,
        vfs: &'a dyn Vfs,
        cancel: &'a AtomicBool,
        pause: &'a AtomicBool,
        report: &'a dyn Fn(JobEvent),
        size: Option<&'a dyn crate::SizeProvider>,
    ) -> Self {
        Self {
            id,
            vfs,
            cancel,
            pause,
            report,
            size,
            items_done: 0,
            total_items: 0,
            bytes_done: 0,
            total_bytes: 0,
            errors: 0,
            sticky: None,
            admin: None,
            admin_sticky: None,
            last_progress: Instant::now() - PROGRESS_EVERY,
            last_sample: (Instant::now(), 0),
            speed: 0.0,
            paused_total: Duration::ZERO,
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// 暂停期间原地等待，直到恢复或被取消。返回是否发生过等待。
    ///
    /// 轮询而不是条件变量：暂停是人按出来的、以秒计，50ms 的响应绰绰有余，
    /// 而轮询不需要在取消路径上再维护一个唤醒点——取消标志本来就在同一个循环里查。
    fn wait_while_paused(&mut self, current: &Path) -> bool {
        if !self.pause.load(Ordering::Relaxed) {
            return false;
        }
        let began = Instant::now();
        // 先报一帧"已暂停"，否则界面上停在最后一次进度上，看不出是暂停还是卡死
        self.emit_progress(current, true);
        while self.pause.load(Ordering::Relaxed) && !self.cancelled() {
            std::thread::sleep(Duration::from_millis(50));
        }
        let waited = began.elapsed();
        self.paused_total += waited;
        // 采样点跟着后移：这段时间没有传输，不能摊进速度里
        self.last_sample.0 += waited;
        true
    }

    fn error(&mut self, path: &Path, e: &io::Error) {
        self.errors += 1;
        (self.report)(JobEvent::Error {
            id: self.id,
            path: path.to_path_buf(),
            message: e.to_string(),
        });
    }

    fn progress(&mut self, current: &Path, force: bool) {
        if !force && self.last_progress.elapsed() < PROGRESS_EVERY {
            return;
        }
        self.last_progress = Instant::now();
        self.sample_speed();
        self.emit_progress(current, false);
    }

    /// 更新平滑速度。两次采样间隔太短就不动——除以一个接近 0 的时间会得到荒谬的值。
    fn sample_speed(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_sample.0).as_secs_f64();
        if dt < 0.2 {
            return;
        }
        let delta = self.bytes_done.saturating_sub(self.last_sample.1) as f64;
        let inst = delta / dt;
        // 指数滑动平均：0.3 的新样本权重在"跟得上变化"与"不乱跳"之间大致居中
        self.speed = if self.speed == 0.0 {
            inst
        } else {
            self.speed * 0.7 + inst * 0.3
        };
        self.last_sample = (now, self.bytes_done);
    }

    fn emit_progress(&self, current: &Path, paused: bool) {
        let bps = self.speed.max(0.0) as u64;
        let left = self.total_bytes.saturating_sub(self.bytes_done);
        // 暂停时不报剩余时间：那个数字只会越看越不对
        let eta = (!paused && bps > 0 && self.total_bytes > 0)
            .then(|| Duration::from_secs_f64(left as f64 / bps as f64));
        (self.report)(JobEvent::Progress {
            id: self.id,
            current: current.to_path_buf(),
            items_done: self.items_done,
            total_items: self.total_items,
            bytes_done: self.bytes_done,
            total_bytes: self.total_bytes,
            bytes_per_sec: bps,
            eta,
            paused,
        });
    }

    /// 目标已存在：按粘滞决定或问 UI。UI 那端消失（窗口已关）视为取消。
    fn ask(&mut self, target: &Path, source_size: u64) -> Decision {
        if let Some(d) = self.sticky {
            return d;
        }
        let (tx, rx) = mpsc::channel();
        let target_size = self.vfs.metadata(target).map(|m| m.size).unwrap_or(0);
        (self.report)(JobEvent::Conflict {
            id: self.id,
            path: target.to_path_buf(),
            source_size,
            target_size,
            reply: tx,
        });
        match rx.recv() {
            Ok((d, all)) => {
                if all {
                    self.sticky = Some(d);
                }
                d
            }
            Err(_) => Decision::Cancel,
        }
    }

    /// 普通权限被拒时问用户怎么办。不是权限问题、没有提权通道时返回 `Report`，
    /// 调用方照常报原错误。选了继续会先把辅助进程拉起来（UAC），拉不起来同样 `Report`
    /// 那个启动错误，并撤掉"全部继续"，免得之后每一项都再弹一次 UAC。
    fn on_denied(
        &mut self,
        path: &Path,
        verb: &'static str,
        is_dir: bool,
        e: &io::Error,
    ) -> Denied<'a> {
        let Some(admin) = self.admin else {
            return Denied::Report(None);
        };
        if !crate::needs_admin(e, path) {
            return Denied::Report(None);
        }
        let d = match self.admin_sticky {
            Some(d) => d,
            None => {
                let (tx, rx) = mpsc::channel();
                (self.report)(JobEvent::NeedAdmin {
                    id: self.id,
                    path: path.to_path_buf(),
                    verb,
                    is_dir,
                    reply: tx,
                });
                match rx.recv() {
                    Ok((d, all)) => {
                        if all {
                            self.admin_sticky = Some(d);
                        }
                        d
                    }
                    Err(_) => AdminDecision::Cancel,
                }
            }
        };
        // 等回信期间任务可能已在队列窗口里被取消：那就别再去弹 UAC
        if self.cancelled() {
            return Denied::Cancel;
        }
        match d {
            AdminDecision::Continue => match admin.start() {
                Ok(()) => Denied::Admin(admin),
                Err(e) => {
                    self.admin_sticky = None;
                    Denied::Report(Some(e))
                }
            },
            AdminDecision::Skip => Denied::Skip,
            AdminDecision::Cancel => Denied::Cancel,
        }
    }

    /// 普通权限做不了的一步：按用户的选择以管理员身份重做、跳过或取消。
    /// 没做成的都已报过错。
    fn retry_as_admin(
        &mut self,
        path: &Path,
        verb: &'static str,
        is_dir: bool,
        e: io::Error,
        op: impl FnOnce(&dyn crate::AdminFs) -> io::Result<()>,
    ) -> Retried {
        match self.on_denied(path, verb, is_dir, &e) {
            Denied::Admin(a) => match op(a) {
                Ok(()) => Retried::ByAdmin,
                Err(e) => {
                    self.error(path, &e);
                    Retried::Failed
                }
            },
            Denied::Skip => {
                self.error(path, &skipped_error());
                Retried::Failed
            }
            Denied::Cancel => Retried::Cancelled,
            Denied::Report(started) => {
                self.error(path, started.as_ref().unwrap_or(&e));
                Retried::Failed
            }
        }
    }

    /// 扫描所有源，累计总数。返回每个源展开后的列表。
    fn scan(&mut self, kind: JobKind, sources: &[PathBuf]) -> Vec<(PathBuf, Vec<WalkItem>)> {
        let mut out = Vec::new();
        let scanning = |run: &Run<'_>, done: usize| {
            (run.report)(JobEvent::Scanning {
                id: run.id,
                kind,
                sources_done: done,
                sources_total: sources.len(),
                items_found: run.total_items,
            });
        };
        scanning(self, 0);
        for (i, src) in sources.iter().enumerate() {
            match walk::walk(self.vfs, src, self.cancel) {
                Ok(items) => {
                    self.total_items += items.len() as u64;
                    self.total_bytes += items.iter().map(|i| i.size).sum::<u64>();
                    out.push((src.clone(), items));
                }
                Err(e) => self.error(src, &e),
            }
            if sources.len() > 1 {
                scanning(self, i + 1);
            }
        }
        out
    }

    fn started(&self, kind: JobKind) {
        (self.report)(JobEvent::Started {
            id: self.id,
            kind,
            total_items: self.total_items,
            total_bytes: self.total_bytes,
        });
    }

    fn finished(&self, spec: &JobSpec, cancelled: bool, stats: Option<DirStats>) {
        (self.report)(JobEvent::Finished {
            id: self.id,
            kind: spec.kind,
            cancelled,
            errors: self.errors,
            stats,
            sources: spec.sources.clone(),
            dest_dir: spec.dest_dir.clone(),
        });
    }

    /// 分块复制单个文件，边复制边报进度；取消或出错时删掉半成品。
    fn copy_file(
        &mut self,
        from: &Path,
        to: &Path,
        modified: Option<std::time::SystemTime>,
    ) -> io::Result<()> {
        let mut r = self.vfs.open_read(from)?;
        let size_hint = self.vfs.metadata(from).ok().map(|m| m.size);
        // 目标目录受保护时写不进去：问一次，改由管理员身份的辅助进程来写。
        // 之后清理半截文件、补修改时间也都得走它，普通权限同样碰不了这个文件。
        let (mut w, admin) = match self.vfs.create_with(to, modified, size_hint) {
            Ok(w) => (w, None),
            Err(e) => match self.on_denied(to, "写入", false, &e) {
                Denied::Admin(a) => (a.create(to)?, Some(a)),
                Denied::Skip => return Err(skipped_error()),
                Denied::Cancel => {
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"))
                }
                Denied::Report(started) => return Err(started.unwrap_or(e)),
            },
        };
        let mut buf = vec![0u8; CHUNK];
        let result: io::Result<()> = (|| {
            loop {
                self.wait_while_paused(from);
                if self.cancelled() {
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
                }
                let n = r.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                w.write_all(&buf[..n])?;
                self.bytes_done += n as u64;
                self.progress(from, false);
            }
            w.flush()
        })();
        drop(w);
        if let Err(e) = result {
            let _ = match admin {
                Some(a) => a.remove_file(to),
                None => self.vfs.remove_file(to),
            };
            return Err(e);
        }
        if let Some(t) = modified {
            let _ = match admin {
                Some(a) => a.set_modified(to, t),
                None => self.vfs.set_modified(to, t),
            };
        }
        Ok(())
    }

    /// 复制一棵已展开的树到 `dest_dir`。返回是否被取消。
    /// `rename`：根条目在目标里改叫这个名字（子项跟着落到新名字下面）。
    fn copy_tree(
        &mut self,
        src_root: &Path,
        items: &[WalkItem],
        dest_dir: &Path,
        rename: Option<&std::ffi::OsStr>,
    ) -> bool {
        // `src_root` 的父目录 + item.rel = 源绝对路径
        let src_base = src_root.parent().map(Path::to_path_buf).unwrap_or_default();
        // 由辅助进程建的目录：最后补修改时间也得交给它，普通权限设不了
        let mut admin_dirs: Vec<PathBuf> = Vec::new();
        for item in items {
            let from = src_base.join(&item.rel);
            self.wait_while_paused(&from);
            if self.cancelled() {
                return true;
            }
            let to = dest_dir.join(renamed_rel(&item.rel, rename));
            if same_path(&from, &to) {
                self.error(&from, &io::Error::other("源与目标是同一路径，已跳过"));
                self.items_done += 1;
                self.bytes_done += item.size;
                continue;
            }
            if item.is_dir {
                if !self.vfs.exists(&to) {
                    if let Err(e) = self.vfs.mkdir(&to) {
                        match self.retry_as_admin(&to, "创建文件夹", true, e, |a| a.mkdir(&to))
                        {
                            Retried::Cancelled => return true,
                            Retried::ByAdmin => admin_dirs.push(to.clone()),
                            Retried::Failed => {}
                        }
                    }
                }
            } else {
                let mut do_copy = true;
                if self.vfs.exists(&to) {
                    match self.ask(&to, item.size) {
                        Decision::Cancel => return true,
                        Decision::Skip => do_copy = false,
                        Decision::Overwrite => {}
                        Decision::OverwriteOlder => {
                            let target_mod = self.vfs.metadata(&to).ok().and_then(|m| m.modified);
                            do_copy = match (item.modified, target_mod) {
                                (Some(s), Some(t)) => s > t,
                                _ => true,
                            };
                        }
                    }
                }
                if do_copy {
                    if let Err(e) = self.copy_file(&from, &to, item.modified) {
                        if e.kind() == io::ErrorKind::Interrupted {
                            return true;
                        }
                        self.error(&from, &e);
                    }
                } else {
                    self.bytes_done += item.size;
                }
            }
            self.items_done += 1;
            self.progress(&from, false);
        }
        // 目录的修改时间最后统一补：往目录里写文件会把它的 mtime 刷成"现在"，
        // 所以只能等内容都落好再设，且自底向上（设父目录之前子目录已定型）。
        for item in items.iter().rev().filter(|i| i.is_dir) {
            if let Some(t) = item.modified {
                let to = dest_dir.join(renamed_rel(&item.rel, rename));
                let _ = match self.admin {
                    Some(a) if admin_dirs.contains(&to) => a.set_modified(&to, t),
                    _ => self.vfs.set_modified(&to, t),
                };
            }
        }
        false
    }

    /// 自底向上删除一棵已展开的树。返回是否被取消。
    fn delete_tree(&mut self, src_root: &Path, items: &[WalkItem]) -> bool {
        let src_base = src_root.parent().map(Path::to_path_buf).unwrap_or_default();
        for item in items.iter().rev() {
            let p = src_base.join(&item.rel);
            self.wait_while_paused(&p);
            if self.cancelled() {
                return true;
            }
            let is_dir = item.is_dir;
            let r = if is_dir {
                self.vfs.remove_dir(&p)
            } else {
                self.vfs.remove_file(&p)
            };
            if let Err(e) = r {
                let again = |a: &dyn crate::AdminFs| {
                    if is_dir {
                        a.remove_dir(&p)
                    } else {
                        a.remove_file(&p)
                    }
                };
                if self.retry_as_admin(&p, "删除", is_dir, e, again) == Retried::Cancelled {
                    return true;
                }
            }
            self.items_done += 1;
            self.bytes_done += item.size;
            self.progress(&p, false);
        }
        false
    }
}

/// 目标目录是否在源目录之内（把目录复制进自己的子目录会无限递归）。
/// [`move_by_rename`] 的结果。
enum Moved {
    Done,
    /// 用户选了跳过或提权没成，错误已报，这一项不再走复制 + 删除。
    Skipped,
    Cancelled,
    /// 改名做不了（跨卷等），交给复制 + 删除。
    Fallback,
}

/// 移动先试同卷改名。在受保护目录里被拒时问一次，以管理员身份改名——否则会退化成
/// 经管道逐块复制再删除，又慢又丢 ACL / 备用数据流，还要多问一次。
fn move_by_rename(run: &mut Run<'_>, src: &Path, to: &Path, is_dir: bool) -> Moved {
    let e = match run.vfs.rename(src, to) {
        Ok(()) => return Moved::Done,
        Err(e) => e,
    };
    match run.on_denied(src, "移动", is_dir, &e) {
        Denied::Admin(a) => match a.rename(src, to) {
            Ok(()) => Moved::Done,
            Err(_) => Moved::Fallback,
        },
        Denied::Skip => {
            run.error(src, &skipped_error());
            Moved::Skipped
        }
        Denied::Cancel => Moved::Cancelled,
        // 辅助进程拉不起来：报这个原因，别再进复制路径重问一遍
        Denied::Report(Some(started)) => {
            run.error(src, &started);
            Moved::Skipped
        }
        Denied::Report(None) => Moved::Fallback,
    }
}

/// [`Run::retry_as_admin`] 的结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Retried {
    /// 辅助进程做成了。
    ByAdmin,
    /// 没做成（跳过、提权失败、本就不是权限问题），错误已报。
    Failed,
    /// 用户取消了任务。
    Cancelled,
}

/// [`Run::on_denied`] 的结果。
enum Denied<'a> {
    Admin(&'a dyn crate::AdminFs),
    Skip,
    Cancel,
    /// 照常报错；带着的是辅助进程启动失败的原因（有的话就报它而不是原错误）。
    Report(Option<io::Error>),
}

fn skipped_error() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "需要管理员权限，已跳过")
}

/// 回收站接口失败时不说原因，这里探一下是不是缺删除权限：以 DELETE 访问打开，
/// 被拒就是。目录要带 BACKUP_SEMANTICS 才打得开。
fn delete_denied(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const DELETE: u32 = 0x0001_0000;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        std::fs::OpenOptions::new()
            .access_mode(DELETE)
            .share_mode(7)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

/// 把 `rel` 的第一段（根条目名）换成 `rename`。
fn renamed_rel(rel: &Path, rename: Option<&std::ffi::OsStr>) -> PathBuf {
    let Some(name) = rename else {
        return rel.to_path_buf();
    };
    let mut it = rel.components();
    it.next();
    let mut out = PathBuf::from(name);
    // 推空路径会在末尾补一个分隔符（`a.txt\`），文件就被当成目录了
    if !it.as_path().as_os_str().is_empty() {
        out.push(it.as_path());
    }
    out
}

fn dest_inside_source(src: &Path, dest_dir: &Path) -> bool {
    dest_dir.starts_with(src)
}

/// 两个路径是否指同一文件（Windows 大小写不敏感、`/` 与 `\` 等价）。
///
/// 复制到自己所在目录时源与目标同路径：`open_read(from)` 之后 `create(to)` 会把正在
/// 读的文件截断成空——用户按"覆盖"就是数据丢失。必须在打开之前拦住。
fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let s = p.to_string_lossy().replace('/', "\\");
        let s = s.trim_end_matches('\\').to_string();
        if cfg!(windows) {
            s.to_lowercase()
        } else {
            s
        }
    };
    norm(a) == norm(b)
}

pub(crate) fn run_job(run: &mut Run<'_>, spec: &JobSpec) {
    match spec.kind {
        JobKind::Copy | JobKind::Move => run_copy_move(run, spec),
        JobKind::DeletePermanent => run_delete(run, spec),
        JobKind::DeleteTrash => run_trash(run, spec),
        JobKind::CalcSize => run_calc(run, spec),
    }
}

fn run_copy_move(run: &mut Run<'_>, spec: &JobSpec) {
    let Some(dest_dir) = spec.dest_dir.as_deref() else {
        run.error(Path::new(""), &io::Error::other("缺少目标目录"));
        run.finished(spec, false, None);
        return;
    };
    let is_move = spec.kind == JobKind::Move;
    // 移动：先试直接 rename（同卷瞬间完成），只有失败的才走复制+删除。
    let mut pending: Vec<PathBuf> = Vec::new();
    if is_move {
        (run.report)(JobEvent::Scanning {
            id: run.id,
            kind: spec.kind,
            sources_done: 0,
            sources_total: spec.sources.len(),
            items_found: 0,
        });
        for src in &spec.sources {
            let Some(name) = spec.dest_name(src) else {
                continue;
            };
            let to = dest_dir.join(name);
            if same_path(src, &to) {
                continue;
            }
            if run.vfs.exists(&to) {
                // 目标已存在：目录交给复制路径逐项合并；文件问一次再 rename。
                let is_dir = run.vfs.metadata(src).map(|m| m.is_dir).unwrap_or(false);
                if !is_dir {
                    let size = run.vfs.metadata(src).map(|m| m.size).unwrap_or(0);
                    match run.ask(&to, size) {
                        Decision::Cancel => {
                            run.finished(spec, true, None);
                            return;
                        }
                        Decision::Skip => continue,
                        Decision::Overwrite => {
                            let _ = run.vfs.remove_file(&to);
                        }
                        Decision::OverwriteOlder => {
                            let s = run.vfs.metadata(src).ok().and_then(|m| m.modified);
                            let t = run.vfs.metadata(&to).ok().and_then(|m| m.modified);
                            if matches!((s, t), (Some(s), Some(t)) if s <= t) {
                                continue;
                            }
                            let _ = run.vfs.remove_file(&to);
                        }
                    }
                    match move_by_rename(run, src, &to, false) {
                        Moved::Done | Moved::Skipped => continue,
                        Moved::Cancelled => {
                            run.finished(spec, true, None);
                            return;
                        }
                        Moved::Fallback => {}
                    }
                }
                pending.push(src.clone());
                continue;
            }
            let is_dir = run.vfs.metadata(src).is_ok_and(|m| m.is_dir);
            match move_by_rename(run, src, &to, is_dir) {
                Moved::Done | Moved::Skipped => {}
                Moved::Cancelled => {
                    run.finished(spec, true, None);
                    return;
                }
                Moved::Fallback => pending.push(src.clone()),
            }
        }
        if pending.is_empty() {
            run.total_items = spec.sources.len() as u64;
            run.items_done = run.total_items;
            run.started(spec.kind);
            run.progress(dest_dir, true);
            run.finished(spec, false, None);
            return;
        }
    } else {
        pending = spec.sources.clone();
    }

    let trees = run.scan(spec.kind, &pending);
    run.started(spec.kind);
    let mut cancelled = false;
    for (src, items) in &trees {
        if dest_inside_source(src, dest_dir) {
            run.error(src, &io::Error::other("目标目录在源目录之内，已跳过"));
            continue;
        }
        let rename = spec.rename.as_deref().filter(|_| spec.sources.len() == 1);
        if run.copy_tree(src, items, dest_dir, rename) {
            cancelled = true;
            break;
        }
        if is_move && run.errors == 0 {
            // 只在整棵树都复制成功时才删源，否则宁可留两份。
            if run.delete_tree(src, items) {
                cancelled = true;
                break;
            }
        }
    }
    run.progress(dest_dir, true);
    run.finished(spec, cancelled, None);
}

fn run_delete(run: &mut Run<'_>, spec: &JobSpec) {
    let trees = run.scan(spec.kind, &spec.sources);
    run.started(spec.kind);
    let mut cancelled = false;
    for (src, items) in &trees {
        if run.delete_tree(src, items) {
            cancelled = true;
            break;
        }
    }
    run.progress(Path::new(""), true);
    run.finished(spec, cancelled, None);
}

fn run_trash(run: &mut Run<'_>, spec: &JobSpec) {
    run.total_items = spec.sources.len() as u64;
    run.started(spec.kind);
    let mut cancelled = false;
    if let Err(e) = trash::delete_all(&spec.sources) {
        let e = io::Error::other(e.to_string());
        // 整批一次调用，失败时可能已删掉一部分。还在的逐个看：缺权限的问要不要提权，
        // 其余的报原错误。
        let left: Vec<&PathBuf> = spec
            .sources
            .iter()
            .filter(|p| std::fs::symlink_metadata(p).is_ok())
            .collect();
        if left.is_empty() {
            run.error(
                spec.sources
                    .first()
                    .map(PathBuf::as_path)
                    .unwrap_or(Path::new("")),
                &e,
            );
        }
        for p in left {
            if !delete_denied(p) {
                run.error(p, &e);
                continue;
            }
            let denied = io::Error::new(io::ErrorKind::PermissionDenied, e.to_string());
            let is_dir = p.is_dir();
            let again = |a: &dyn crate::AdminFs| a.trash(std::slice::from_ref(p));
            if run.retry_as_admin(p, "删除", is_dir, denied, again) == Retried::Cancelled {
                cancelled = true;
                break;
            }
        }
    }
    run.items_done = run.total_items;
    run.progress(Path::new(""), true);
    run.finished(spec, cancelled, None);
}

fn run_calc(run: &mut Run<'_>, spec: &JobSpec) {
    run.total_items = spec.sources.len() as u64;
    run.started(spec.kind);
    let mut total = DirStats::default();
    let mut cancelled = false;
    for src in &spec.sources {
        // 先问快速提供者（Everything / 并行遍历），不适用再逐目录走 vfs
        let fast = run.size.and_then(|p| p.dir_stats(src, run.cancel));
        let r = match fast {
            Some(st) => Ok(st),
            None if run.cancelled() => Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled")),
            None => walk::dir_stats(run.vfs, src, run.cancel),
        };
        match r {
            Ok(st) => {
                total.bytes += st.bytes;
                total.files += st.files;
                total.dirs += st.dirs;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                cancelled = true;
                break;
            }
            Err(e) => run.error(src, &e),
        }
        run.items_done += 1;
        run.progress(src, false);
    }
    run.finished(spec, cancelled, Some(total));
}
