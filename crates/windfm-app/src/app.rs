//! 应用状态中枢：两个面板的状态、后台消息、对话框信号、任务进度。
//!
//! windui 的 `Signal` 只能在 UI 线程用，后台线程（目录读取、操作引擎）一律经
//! `App::channel` 的 `Sender<UiMsg>` 把结果送回，`on_msg` 在 UI 线程落地。

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use windui::core::EventCtx;
use windui::prelude::Sender;
use windui::prelude::*;

use windfm_core::config::{HotDirsConfig, KeymapConfig};
use windfm_core::format::{grouped, human_size};
use windfm_core::{
    sort_entries, Config, Entry, History, HotDir, Keymap, Selection, Session, SortSpec,
};
use windfm_ops::{Engine, JobEvent, JobId, JobKind, JobSpec};
use windfm_shell::Drive;
use windfm_vfs::VfsRef;

use crate::icons::IconCache;
use crate::panel::Column;

/// 后台 → UI 线程的消息。
pub enum UiMsg {
    Listing {
        pane: usize,
        gen: u64,
        path: PathBuf,
        result: Result<Vec<Entry>, String>,
    },
    Job(JobEvent),
}

/// 单个面板的全部状态。被面板控件（表头、正文）与命令分发共享。
pub struct PaneState {
    pub path: PathBuf,
    /// 已排序，含首行 `..`（根目录除外）。
    pub entries: Vec<Entry>,
    pub sel: Selection,
    pub sort: SortSpec,
    pub columns: Vec<Column>,
    pub history: History,
    /// 快速搜索：面板上直接打字累积的前缀。
    pub quick_search: String,
    /// 代际号：每次发起读目录 +1，旧结果回来时按它丢弃。
    pub gen: u64,
    pub loading: bool,
    pub error: Option<String>,
    /// 读完目录后把光标放到这个名字上（上级返回时停在来处）。
    pub pending_cursor: Option<String>,
    /// 下一帧把光标滚进视口。
    pub ensure_visible: bool,
    /// 所在卷 (总量, 可用)。
    pub volume: Option<(u64, u64)>,
}

impl PaneState {
    fn new(path: PathBuf, sort: SortSpec, columns: Vec<Column>) -> Self {
        Self {
            path,
            entries: Vec::new(),
            sel: Selection::new(),
            sort,
            columns,
            history: History::default(),
            quick_search: String::new(),
            gen: 0,
            loading: false,
            error: None,
            pending_cursor: None,
            ensure_visible: false,
            volume: None,
        }
    }

    pub fn cursor_entry(&self) -> Option<&Entry> {
        self.entries.get(self.sel.cursor)
    }

    /// 光标条目的完整路径（`..` 与空列表返回 None）。
    pub fn cursor_path(&self) -> Option<PathBuf> {
        let e = self.cursor_entry()?;
        (!e.is_parent()).then(|| self.path.join(&e.name))
    }

    /// F5/F8 的操作对象的完整路径。
    pub fn target_paths(&self) -> Vec<PathBuf> {
        self.sel
            .targets(&self.entries)
            .into_iter()
            .map(|n| self.path.join(n))
            .collect()
    }

    pub fn cursor_to_name(&mut self, name: &str) -> bool {
        if let Some(i) = self.entries.iter().position(|e| e.name == name) {
            self.sel.cursor = i;
            self.ensure_visible = true;
            true
        } else {
            false
        }
    }
}

pub type PaneRef = Rc<RefCell<PaneState>>;

/// 通用输入对话框确定后要做的事。
#[derive(Clone, Debug)]
pub enum InputKind {
    MkDir,
    NewFile,
    Rename { old: String },
    GoTo,
    Copy,
    Move,
}

/// 确认对话框确定后要做的事。
#[derive(Clone, Debug)]
pub enum ConfirmKind {
    DeleteTrash(Vec<PathBuf>),
    DeletePermanent(Vec<PathBuf>),
}

/// 对话框绑定的信号。全部是 `Copy` 句柄，构建 UI 时直接捕获。
pub struct Dialogs {
    pub input_show: Signal<bool>,
    pub input_title: Signal<String>,
    pub input_hint: Signal<String>,
    pub input_text: Signal<String>,
    pub input_kind: RefCell<Option<InputKind>>,
    pub confirm_show: Signal<bool>,
    pub confirm_title: Signal<String>,
    pub confirm_text: Signal<String>,
    pub confirm_kind: RefCell<Option<ConfirmKind>>,
    pub conflict_show: Signal<bool>,
    pub conflict_text: Signal<String>,
    pub conflict_reply: RefCell<Option<windfm_ops::ops::ConflictReply>>,
    pub help_show: Signal<bool>,
}

impl Dialogs {
    fn new() -> Self {
        Self {
            input_show: signal(false),
            input_title: signal(String::new()),
            input_hint: signal(String::new()),
            input_text: signal(String::new()),
            input_kind: RefCell::new(None),
            confirm_show: signal(false),
            confirm_title: signal(String::new()),
            confirm_text: signal(String::new()),
            confirm_kind: RefCell::new(None),
            conflict_show: signal(false),
            conflict_text: signal(String::new()),
            conflict_reply: RefCell::new(None),
            help_show: signal(false),
        }
    }

    pub fn open_input(&self, kind: InputKind, title: &str, hint: &str, text: &str) {
        *self.input_kind.borrow_mut() = Some(kind);
        self.input_title.set(title.to_string());
        self.input_hint.set(hint.to_string());
        self.input_text.set(text.to_string());
        self.input_show.set(true);
    }

    pub fn open_confirm(&self, kind: ConfirmKind, title: &str, text: &str) {
        *self.confirm_kind.borrow_mut() = Some(kind);
        self.confirm_title.set(title.to_string());
        self.confirm_text.set(text.to_string());
        self.confirm_show.set(true);
    }
}

/// 底部任务条。
pub struct JobUi {
    pub visible: Signal<bool>,
    pub text: Signal<String>,
    pub progress: Signal<f32>,
    pub current: Cell<Option<JobId>>,
    /// 容量计算任务 → (面板, 目录路径, 条目名)，结果回来写进列表。
    pub size_jobs: RefCell<Vec<(JobId, usize, PathBuf, String)>>,
}

/// 内部剪贴板：Ctrl+C/X 记下的路径，Ctrl+V 粘贴时生成复制 / 移动任务。
#[derive(Clone, Debug, Default)]
pub struct Clipboard {
    pub paths: Vec<PathBuf>,
    pub cut: bool,
}

pub struct AppCtx {
    pub panes: [PaneRef; 2],
    pub active: Cell<usize>,
    pub config: RefCell<Config>,
    pub keymap: RefCell<Keymap>,
    pub hotdirs: RefCell<Vec<HotDir>>,
    pub config_dir: PathBuf,
    pub vfs: VfsRef,
    pub engine: Engine,
    pub tx: Sender<UiMsg>,
    pub icons: RefCell<IconCache>,
    pub dialogs: Dialogs,
    pub job: JobUi,
    pub clipboard: RefCell<Clipboard>,
    pub addr: [Signal<String>; 2],
    pub status: [Signal<String>; 2],
    pub ratio: Signal<f32>,
    pub show_hidden: Cell<bool>,
    pub single_layout: Signal<bool>,
    pub drives: RefCell<Vec<Drive>>,
    pub quick_view: Signal<bool>,
    /// 快速预览的内容（文本或图片路径），随光标变化重建。
    pub preview: Signal<Vec<crate::preview::Preview>>,
}

impl AppCtx {
    pub fn new(
        config_dir: PathBuf,
        config: Config,
        keymap_cfg: KeymapConfig,
        hotdirs: HotDirsConfig,
        session: &Session,
        tx: Sender<UiMsg>,
    ) -> Rc<AppCtx> {
        let vfs = windfm_vfs::local();
        let tx_engine = tx.clone();
        let engine = Engine::new(vfs.clone(), move |ev| {
            let _ = tx_engine.send(UiMsg::Job(ev));
        });
        let (keymap, bad) = keymap_cfg.build();
        for b in bad {
            eprintln!("[windfm] keymap: {b}");
        }
        let mk_pane = |i: usize| {
            let ps = &session.panes[i];
            let columns = Column::from_session(&ps.column_widths);
            Rc::new(RefCell::new(PaneState::new(
                session.resolved_path(i),
                ps.sort,
                columns,
            )))
        };
        let app = Rc::new(AppCtx {
            panes: [mk_pane(0), mk_pane(1)],
            active: Cell::new(session.active.min(1)),
            show_hidden: Cell::new(config.show_hidden || session.show_hidden),
            config: RefCell::new(config),
            keymap: RefCell::new(keymap),
            hotdirs: RefCell::new(hotdirs.dirs),
            config_dir,
            vfs,
            engine,
            tx,
            icons: RefCell::new(IconCache::default()),
            dialogs: Dialogs::new(),
            job: JobUi {
                visible: signal(false),
                text: signal(String::new()),
                progress: signal(0.0),
                current: Cell::new(None),
                size_jobs: RefCell::new(Vec::new()),
            },
            clipboard: RefCell::new(Clipboard::default()),
            addr: [signal(String::new()), signal(String::new())],
            status: [signal(String::new()), signal(String::new())],
            ratio: signal(session.ratio.clamp(0.1, 0.9)),
            single_layout: signal(false),
            drives: RefCell::new(windfm_shell::list_drives()),
            quick_view: signal(false),
            preview: signal(Vec::new()),
        });
        for i in 0..2 {
            let p = app.panes[i].borrow().path.clone();
            app.addr[i].set(p.to_string_lossy().into_owned());
        }
        app
    }

    pub fn pane(&self, idx: usize) -> &PaneRef {
        &self.panes[idx.min(1)]
    }

    pub fn other(idx: usize) -> usize {
        1 - idx.min(1)
    }

    pub fn active_pane(&self) -> usize {
        self.active.get()
    }

    /// 导航到目录：发起后台读取。`cursor_on` 指定读完后光标落在哪个名字上。
    pub fn navigate(
        &self,
        idx: usize,
        path: PathBuf,
        cursor_on: Option<String>,
        push_history: bool,
    ) {
        let show_hidden = self.show_hidden.get();
        let (gen, sort) = {
            let mut p = self.pane(idx).borrow_mut();
            if push_history && p.path != path {
                let leaving = p.path.clone();
                p.history.visit(leaving);
            }
            p.gen += 1;
            p.loading = true;
            p.pending_cursor = cursor_on;
            p.quick_search.clear();
            if p.path != path {
                p.sel.clear();
            }
            (p.gen, p.sort)
        };
        let tx = self.tx.clone();
        let vfs = self.vfs.clone();
        std::thread::spawn(move || {
            let result = vfs.list(&path, show_hidden).map(|mut v| {
                if path.parent().is_some() {
                    v.push(Entry::parent());
                }
                sort_entries(&mut v, &sort);
                v
            });
            let _ = tx.send(UiMsg::Listing {
                pane: idx,
                gen,
                path,
                result: result.map_err(|e| e.to_string()),
            });
        });
    }

    /// 重新读取当前目录，光标留在原名字上。
    pub fn refresh(&self, idx: usize) {
        let (path, name) = {
            let p = self.pane(idx).borrow();
            (p.path.clone(), p.cursor_entry().map(|e| e.name.clone()))
        };
        self.navigate(idx, path, name, false);
    }

    pub fn refresh_both(&self) {
        self.refresh(0);
        self.refresh(1);
    }

    /// 刷新所有"当前目录与 `dirs` 之一相同"的面板——操作完成后源与目标都可能变了。
    pub fn refresh_showing(&self, dirs: &[PathBuf]) {
        for i in 0..2 {
            let cur = self.pane(i).borrow().path.clone();
            if dirs.iter().any(|d| same_dir(d, &cur)) {
                self.refresh(i);
            }
        }
    }

    /// 改排序后就地重排，光标跟着原条目走。
    pub fn resort(&self, idx: usize) {
        let mut p = self.pane(idx).borrow_mut();
        let name = p.cursor_entry().map(|e| e.name.clone());
        let sort = p.sort;
        sort_entries(&mut p.entries, &sort);
        if let Some(n) = name {
            p.cursor_to_name(&n);
        }
    }

    /// 状态行：`已选 3 / 128 项，12.4 MB · 可用 120 GB`。
    pub fn update_status(self: &Rc<Self>, idx: usize) {
        let p = self.pane(idx).borrow();
        let total = p.entries.iter().filter(|e| !e.is_parent()).count();
        let (bytes, n) = p.sel.marked_stats(&p.entries);
        let mut s = if n > 0 {
            format!("已选 {n} / {total} 项，{}", human_size(bytes))
        } else {
            let all: u64 = p.entries.iter().filter_map(|e| e.size).sum();
            format!("{total} 项，{}", human_size(all))
        };
        if let Some((_, free)) = p.volume {
            s.push_str(&format!(" · 可用 {}", human_size(free)));
        }
        if !p.quick_search.is_empty() {
            s.push_str(&format!("   搜索: {}", p.quick_search));
        }
        if let Some(e) = &p.error {
            s = format!("无法读取: {e}");
        }
        drop(p);
        self.status[idx].set(s);
        if idx == self.active.get() {
            crate::preview::maybe_refresh(self);
        }
    }

    /// 每帧一次的收尾：冲突框被 Esc / 遮罩外点击关掉而没按按钮时，工作线程还在等回信，
    /// 替用户回一个"取消"，否则任务卡死。
    pub fn tick(&self) {
        if !self.dialogs.conflict_show.get() {
            if let Some(tx) = self.dialogs.conflict_reply.borrow_mut().take() {
                let _ = tx.send((windfm_ops::Decision::Cancel, false));
            }
        }
    }

    /// 启动时同步读首屏：第一帧就该有内容，离屏截图也才截得到东西。
    pub fn load_initial(self: &Rc<Self>, idx: usize) {
        let (path, sort) = {
            let p = self.pane(idx).borrow();
            (p.path.clone(), p.sort)
        };
        let show_hidden = self.show_hidden.get();
        let result = self.vfs.list(&path, show_hidden).map(|mut v| {
            if path.parent().is_some() {
                v.push(Entry::parent());
            }
            sort_entries(&mut v, &sort);
            v
        });
        {
            let mut p = self.pane(idx).borrow_mut();
            match result {
                Ok(entries) => {
                    p.entries = entries;
                    p.error = None;
                    p.volume = windfm_shell::drives::volume_space(&path);
                }
                Err(e) => p.error = Some(e.to_string()),
            }
        }
        self.addr[idx].set(path.to_string_lossy().into_owned());
        self.update_status(idx);
    }

    /// UI 线程收到后台消息。
    pub fn on_msg(self: &Rc<Self>, ctx: &mut EventCtx, msg: UiMsg) {
        match msg {
            UiMsg::Listing {
                pane,
                gen,
                path,
                result,
            } => {
                {
                    let mut p = self.pane(pane).borrow_mut();
                    if gen != p.gen {
                        return;
                    }
                    p.loading = false;
                    match result {
                        Ok(entries) => {
                            p.error = None;
                            p.path = path.clone();
                            p.entries = entries;
                            let pending = p.pending_cursor.take();
                            let entries_snapshot = std::mem::take(&mut p.entries);
                            p.sel.retain_existing(&entries_snapshot);
                            p.entries = entries_snapshot;
                            match pending {
                                Some(name) if p.cursor_to_name(&name) => {}
                                _ => {
                                    if p.sel.cursor >= p.entries.len() {
                                        p.sel.cursor = 0;
                                    }
                                }
                            }
                            p.ensure_visible = true;
                            p.volume = windfm_shell::drives::volume_space(&path);
                        }
                        Err(e) => {
                            // 读不到：保留旧列表，状态行报错。目录被删的情况回到上级。
                            p.error = Some(e);
                        }
                    }
                }
                let err = self.pane(pane).borrow().error.clone();
                if let Some(e) = err {
                    ctx.toast_err(format!("无法打开 {}: {e}", path.display()));
                }
                self.addr[pane].set(self.pane(pane).borrow().path.to_string_lossy().into_owned());
                self.update_status(pane);
                ctx.mark_layout_dirty();
                ctx.mark_dirty_all();
            }
            UiMsg::Job(ev) => self.on_job(ctx, ev),
        }
    }

    fn on_job(self: &Rc<Self>, ctx: &mut EventCtx, ev: JobEvent) {
        match ev {
            JobEvent::Started {
                id,
                kind,
                total_items,
                ..
            } => {
                if kind != JobKind::CalcSize {
                    self.job.current.set(Some(id));
                    self.job.visible.set(true);
                    self.job.progress.set(0.0);
                    self.job
                        .text
                        .set(format!("{}：共 {total_items} 项", kind.label()));
                }
            }
            JobEvent::Progress {
                id,
                current,
                items_done,
                total_items,
                bytes_done,
                total_bytes,
            } => {
                if self.job.current.get() == Some(id) {
                    let frac = if total_bytes > 0 {
                        bytes_done as f32 / total_bytes as f32
                    } else if total_items > 0 {
                        items_done as f32 / total_items as f32
                    } else {
                        0.0
                    };
                    self.job.progress.set(frac.clamp(0.0, 1.0));
                    let name = current
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    self.job.text.set(format!(
                        "{items_done} / {total_items} 项  {} / {}  {name}",
                        human_size(bytes_done),
                        human_size(total_bytes)
                    ));
                }
            }
            JobEvent::Conflict {
                path,
                source_size,
                target_size,
                reply,
                ..
            } => {
                *self.dialogs.conflict_reply.borrow_mut() = Some(reply);
                self.dialogs.conflict_text.set(format!(
                    "目标已存在：\n{}\n\n源 {}，目标 {}",
                    path.display(),
                    grouped(source_size),
                    grouped(target_size)
                ));
                self.dialogs.conflict_show.set(true);
            }
            JobEvent::Error { path, message, .. } => {
                ctx.toast_err(format!("{}: {message}", path.display()));
            }
            JobEvent::Finished {
                id,
                kind,
                cancelled,
                errors,
                stats,
                sources,
                dest_dir,
            } => {
                if kind == JobKind::CalcSize {
                    self.finish_size_job(ctx, id, stats);
                    return;
                }
                if self.job.current.get() == Some(id) {
                    self.job.current.set(None);
                    self.job.visible.set(false);
                }
                let label = kind.label();
                if cancelled {
                    ctx.toast(format!("{label}已取消"));
                } else if errors > 0 {
                    ctx.toast_err(format!("{label}完成，{errors} 项出错"));
                } else {
                    ctx.toast_ok(format!("{label}完成"));
                }
                // 源目录与目标目录都可能变了
                let mut dirs: Vec<PathBuf> = sources
                    .iter()
                    .filter_map(|s| s.parent().map(Path::to_path_buf))
                    .collect();
                if let Some(d) = dest_dir {
                    dirs.push(d);
                }
                // 操作完成后源面板取消标记（TC 行为）
                for i in 0..2 {
                    let is_src = {
                        let p = self.pane(i).borrow();
                        dirs.iter().any(|d| same_dir(d, &p.path))
                    };
                    if is_src && matches!(kind, JobKind::Copy | JobKind::Move) {
                        self.pane(i).borrow_mut().sel.clear();
                    }
                }
                self.refresh_showing(&dirs);
            }
        }
    }

    /// 容量计算结束：把结果写回对应面板的条目。
    fn finish_size_job(
        self: &Rc<Self>,
        ctx: &mut EventCtx,
        id: JobId,
        stats: Option<windfm_ops::DirStats>,
    ) {
        let hit = {
            let mut jobs = self.job.size_jobs.borrow_mut();
            jobs.iter()
                .position(|(jid, ..)| *jid == id)
                .map(|i| jobs.remove(i))
        };
        let (Some((_, pane, dir, name)), Some(st)) = (hit, stats) else {
            return;
        };
        let mut p = self.pane(pane).borrow_mut();
        if !same_dir(&p.path, &dir) {
            return;
        }
        if let Some(e) = p.entries.iter_mut().find(|e| e.name == name) {
            e.size = Some(st.bytes);
        }
        drop(p);
        self.update_status(pane);
        ctx.mark_dirty_all();
    }

    /// 提交一个容量计算任务并登记回写目标。
    pub fn calc_size(&self, pane: usize, name: &str) {
        let dir = self.pane(pane).borrow().path.clone();
        let target = dir.join(name);
        let id = self.engine.submit(JobSpec {
            kind: JobKind::CalcSize,
            sources: vec![target],
            dest_dir: None,
        });
        self.job
            .size_jobs
            .borrow_mut()
            .push((id, pane, dir, name.to_string()));
    }

    pub fn session(&self, window: (i32, i32)) -> Session {
        let mut s = Session {
            active: self.active.get(),
            ratio: self.ratio.get(),
            show_hidden: self.show_hidden.get(),
            window_w: window.0,
            window_h: window.1,
            ..Session::default()
        };
        for i in 0..2 {
            let p = self.pane(i).borrow();
            s.panes[i].path = p.path.clone();
            s.panes[i].sort = p.sort;
            s.panes[i].column_widths = p
                .columns
                .iter()
                .map(|c| (c.id.id().to_string(), c.width))
                .collect();
        }
        s
    }

    pub fn save_hotdirs(&self) {
        let cfg = HotDirsConfig {
            dirs: self.hotdirs.borrow().clone(),
        };
        if let Err(e) = windfm_core::config::save_toml(&self.config_dir.join("hotdirs.toml"), &cfg)
        {
            eprintln!("[windfm] 保存常用目录失败: {e}");
        }
    }

    /// 便于在闭包里拿 `..` 之外的光标条目名。
    pub fn cursor_name(&self, idx: usize) -> Option<String> {
        self.pane(idx)
            .borrow()
            .cursor_entry()
            .filter(|e| !e.is_parent())
            .map(|e| e.name.clone())
    }
}

/// 两个目录路径是否指同一目录（忽略末尾分隔符与大小写差异——Windows 上盘符大小写常不一致）。
pub fn same_dir(a: &Path, b: &Path) -> bool {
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
