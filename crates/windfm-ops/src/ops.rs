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
    },
    Conflict {
        id: JobId,
        /// 已存在的目标路径。
        path: PathBuf,
        source_size: u64,
        target_size: u64,
        reply: ConflictReply,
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
    pub report: &'a dyn Fn(JobEvent),
    pub items_done: u64,
    pub total_items: u64,
    pub bytes_done: u64,
    pub total_bytes: u64,
    pub errors: usize,
    /// "对全部应用"记下的决定。
    pub sticky: Option<Decision>,
    last_progress: Instant,
}

/// 进度上报节流：一秒二十次足够肉眼平滑，也不会把 UI 通道刷爆。
const PROGRESS_EVERY: Duration = Duration::from_millis(50);
const CHUNK: usize = 1 << 20;

impl<'a> Run<'a> {
    pub fn new(
        id: JobId,
        vfs: &'a dyn Vfs,
        cancel: &'a AtomicBool,
        report: &'a dyn Fn(JobEvent),
        size: Option<&'a dyn crate::SizeProvider>,
    ) -> Self {
        Self {
            id,
            vfs,
            cancel,
            report,
            size,
            items_done: 0,
            total_items: 0,
            bytes_done: 0,
            total_bytes: 0,
            errors: 0,
            sticky: None,
            last_progress: Instant::now() - PROGRESS_EVERY,
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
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
        (self.report)(JobEvent::Progress {
            id: self.id,
            current: current.to_path_buf(),
            items_done: self.items_done,
            total_items: self.total_items,
            bytes_done: self.bytes_done,
            total_bytes: self.total_bytes,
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
        let mut w = self.vfs.create_with(to, modified, size_hint)?;
        let mut buf = vec![0u8; CHUNK];
        let result: io::Result<()> = (|| {
            loop {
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
            let _ = self.vfs.remove_file(to);
            return Err(e);
        }
        if let Some(t) = modified {
            let _ = self.vfs.set_modified(to, t);
        }
        Ok(())
    }

    /// 复制一棵已展开的树到 `dest_dir`。返回是否被取消。
    fn copy_tree(&mut self, src_root: &Path, items: &[WalkItem], dest_dir: &Path) -> bool {
        // `src_root` 的父目录 + item.rel = 源绝对路径
        let src_base = src_root.parent().map(Path::to_path_buf).unwrap_or_default();
        for item in items {
            if self.cancelled() {
                return true;
            }
            let from = src_base.join(&item.rel);
            let to = dest_dir.join(&item.rel);
            if same_path(&from, &to) {
                self.error(&from, &io::Error::other("源与目标是同一路径，已跳过"));
                self.items_done += 1;
                self.bytes_done += item.size;
                continue;
            }
            if item.is_dir {
                if !self.vfs.exists(&to) {
                    if let Err(e) = self.vfs.mkdir(&to) {
                        self.error(&to, &e);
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
                let _ = self.vfs.set_modified(&dest_dir.join(&item.rel), t);
            }
        }
        false
    }

    /// 自底向上删除一棵已展开的树。返回是否被取消。
    fn delete_tree(&mut self, src_root: &Path, items: &[WalkItem]) -> bool {
        let src_base = src_root.parent().map(Path::to_path_buf).unwrap_or_default();
        for item in items.iter().rev() {
            if self.cancelled() {
                return true;
            }
            let p = src_base.join(&item.rel);
            let r = if item.is_dir {
                self.vfs.remove_dir(&p)
            } else {
                self.vfs.remove_file(&p)
            };
            if let Err(e) = r {
                self.error(&p, &e);
            }
            self.items_done += 1;
            self.bytes_done += item.size;
            self.progress(&p, false);
        }
        false
    }
}

/// 目标目录是否在源目录之内（把目录复制进自己的子目录会无限递归）。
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
            let Some(name) = src.file_name() else {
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
                    if run.vfs.rename(src, &to).is_ok() {
                        continue;
                    }
                }
                pending.push(src.clone());
                continue;
            }
            if run.vfs.rename(src, &to).is_err() {
                pending.push(src.clone());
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
        if run.copy_tree(src, items, dest_dir) {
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
    if let Err(e) = trash::delete_all(&spec.sources) {
        run.error(
            spec.sources
                .first()
                .map(PathBuf::as_path)
                .unwrap_or(Path::new("")),
            &io::Error::other(e.to_string()),
        );
    } else {
        run.items_done = run.total_items;
    }
    run.progress(Path::new(""), true);
    run.finished(spec, false, None);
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
