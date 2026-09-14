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
    /// 当前目录有变化（监视器合并后的通知）。
    DirChanged {
        pane: usize,
    },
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
    /// 正在读取的目标目录（`path` 要等读完才更新）。刷新、新建标签以它为准，否则会把
    /// 一次尚未完成的导航顶掉。
    pub pending_path: Option<PathBuf>,
    /// 下一帧把光标滚进视口。
    pub ensure_visible: bool,
    /// 所在卷 (总量, 可用)。
    pub volume: Option<(u64, u64)>,
}

impl PaneState {
    pub fn new(path: PathBuf, sort: SortSpec, columns: Vec<Column>) -> Self {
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
            pending_path: None,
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
    Rename {
        old: String,
    },
    GoTo,
    Copy,
    Move,
    /// 打包：文本是目标 zip 路径。
    Pack,
    /// 解包：文本是目标目录；列表是要解的压缩包。
    Unpack(Vec<PathBuf>),
    /// 拖放确认：源已定，文本是目标目录。
    Drop {
        sources: Vec<PathBuf>,
        copy: bool,
    },
}

/// 系统菜单关掉之后要做的事：菜单在 `defer_blocking` 里弹，那时没有 `EventCtx`，
/// 选中的自定义项只能记下来，下一帧由面板正文的 `on_update` 拿着 ctx 执行。
#[derive(Clone, Debug)]
pub enum PendingUi {
    Command(windfm_core::Command, usize),
    /// 弹 WindFM 自己的菜单（系统菜单里的「WindFM 菜单…」，或系统菜单弹不出来时的回退）。
    Menu {
        pane: usize,
        pos: Point,
        background: bool,
    },
}

/// 正在进行的面板内拖放。由按下的那个面板正文持有指针捕获并更新；两个面板绘制时
/// 都读它来画落点高亮与角标。
#[derive(Clone, Debug)]
pub struct DragState {
    pub from_pane: usize,
    pub sources: Vec<PathBuf>,
    pub pos: Point,
    /// 落点：(面板, 行)。行是 `Some` 且为目录时落进该目录，否则落进面板当前目录。
    pub target: Option<(usize, Option<usize>)>,
    /// 落点面板正文的可见视口（画整栏高亮用）。
    pub viewport: Rect,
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
    pub about_show: Signal<bool>,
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
            about_show: signal(false),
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
    /// 扫描阶段：进度未知，任务条显示不确定进度条。
    pub scanning: Signal<bool>,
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

/// 标签条上的一项。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabLabel {
    pub title: String,
    pub active: bool,
}

pub struct AppCtx {
    /// 每栏**当前**标签的状态。所有控件只持有这一个 Rc，切换标签是把状态换进换出，
    /// 界面树不重建。
    pub panes: [PaneRef; 2],
    /// 每栏的标签槽：当前标签那一格是 `None`（它的状态在 `panes` 里）。
    pub tabs: [RefCell<Vec<Option<PaneState>>>; 2],
    pub cur_tab: [Cell<usize>; 2],
    /// 标签条内容（外层 Vec 恒一个元素，`host_signal` 按元素建节点、标签条要整条建）。
    pub tab_labels: [Signal<Vec<Vec<TabLabel>>>; 2],
    /// 目录读取的代际号发号器：全局唯一，切换标签后旧标签的结果不会误落到新标签上。
    pub gen_counter: Cell<u64>,
    /// 工具栏配置（外层 Vec 恒一个元素，整条重建）。重新加载配置时换掉。
    pub toolbar: Signal<Vec<Vec<windfm_core::config::ToolbarItem>>>,
    /// 每栏的目录监视器。
    pub watchers: [RefCell<crate::watch::PaneWatcher>; 2],
    pub active: Cell<usize>,
    pub config: RefCell<Config>,
    pub keymap: RefCell<Keymap>,
    pub hotdirs: RefCell<Vec<HotDir>>,
    pub config_dir: PathBuf,
    pub vfs: VfsRef,
    pub engine: Engine,
    /// 目录容量服务（Everything 借力 / 并行遍历 + 缓存）。
    pub size: std::sync::Arc<windfm_size::SizeService>,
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
    /// 目录树侧栏。
    pub show_tree: Signal<bool>,
    pub tree_ratio: Signal<f32>,
    pub drives: RefCell<Vec<Drive>>,
    pub quick_view: Signal<bool>,
    /// 快速预览的内容（文本或图片路径），随光标变化重建。
    pub preview: Signal<Vec<crate::preview::Preview>>,
    /// 面板内拖放进行中的状态。
    pub drag: RefCell<Option<DragState>>,
    /// 每栏正文控件的节点 id：拖放时据此从节点树读当前几何算落点。
    pub pane_nodes: [Cell<Option<windui::core::NodeId>>; 2],
    /// 系统菜单关掉之后待执行的动作。
    pub pending_ui: RefCell<Option<PendingUi>>,
    pub settings: crate::settings::SettingsUi,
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
        let vfs = windfm_vfs::composite();
        let tx_engine = tx.clone();
        let size = std::sync::Arc::new(windfm_size::SizeService::new(
            config.size_everything,
            config.size_threads,
        ));
        let engine = Engine::with_size(vfs.clone(), Some(size.clone()), move |ev| {
            let _ = tx_engine.send(UiMsg::Job(ev));
        });
        let (keymap, bad) = keymap_cfg.build();
        for b in bad {
            eprintln!("[windfm] keymap: {b}");
        }
        let mut slots: [Vec<Option<PaneState>>; 2] = [Vec::new(), Vec::new()];
        let mut curs = [0usize; 2];
        let mut mk_pane = |i: usize, slots: &mut Vec<Option<PaneState>>| {
            let ps = &session.panes[i];
            let columns = Column::from_session(&ps.column_widths, &ps.columns);
            let (tabs, cur) = session.resolved_tabs(i);
            for (k, path) in tabs.iter().enumerate() {
                if k == cur {
                    slots.push(None);
                } else {
                    slots.push(Some(PaneState::new(path.clone(), ps.sort, columns.clone())));
                }
            }
            curs[i] = cur;
            Rc::new(RefCell::new(PaneState::new(
                tabs[cur].clone(),
                ps.sort,
                columns,
            )))
        };
        let pane0 = mk_pane(0, &mut slots[0]);
        let pane1 = mk_pane(1, &mut slots[1]);
        let [s0, s1] = slots;
        let app = Rc::new(AppCtx {
            panes: [pane0, pane1],
            tabs: [RefCell::new(s0), RefCell::new(s1)],
            cur_tab: [Cell::new(curs[0]), Cell::new(curs[1])],
            tab_labels: [signal(Vec::new()), signal(Vec::new())],
            gen_counter: Cell::new(1),
            toolbar: signal(vec![load_toolbar(&config_dir)]),
            watchers: {
                let mk = |pane: usize| {
                    let tx = tx.clone();
                    RefCell::new(crate::watch::PaneWatcher::new(pane, move || {
                        tx.send(UiMsg::DirChanged { pane }).is_ok()
                    }))
                };
                [mk(0), mk(1)]
            },
            active: Cell::new(session.active.min(1)),
            show_hidden: Cell::new(config.show_hidden || session.show_hidden),
            config: RefCell::new(config),
            keymap: RefCell::new(keymap),
            hotdirs: RefCell::new(hotdirs.dirs),
            config_dir,
            vfs,
            engine,
            size,
            tx,
            icons: RefCell::new(IconCache::default()),
            dialogs: Dialogs::new(),
            job: JobUi {
                visible: signal(false),
                text: signal(String::new()),
                progress: signal(0.0),
                scanning: signal(false),
                current: Cell::new(None),
                size_jobs: RefCell::new(Vec::new()),
            },
            clipboard: RefCell::new(Clipboard::default()),
            addr: [signal(String::new()), signal(String::new())],
            status: [signal(String::new()), signal(String::new())],
            ratio: signal(session.ratio.clamp(0.1, 0.9)),
            single_layout: signal(false),
            show_tree: signal(session.tree_show),
            tree_ratio: signal(session.tree_ratio.clamp(0.1, 0.5)),
            drives: RefCell::new(windfm_shell::list_drives()),
            quick_view: signal(false),
            preview: signal(Vec::new()),
            drag: RefCell::new(None),
            pane_nodes: [Cell::new(None), Cell::new(None)],
            pending_ui: RefCell::new(None),
            settings: crate::settings::SettingsUi::new(),
        });
        for i in 0..2 {
            let p = app.panes[i].borrow().path.clone();
            app.set_addr(i, &p);
            app.update_tab_labels(i);
        }
        app
    }

    /// 地址文本随路径同步（面包屑控件直接读面板路径绘制，不需要额外信号）。
    pub fn set_addr(&self, idx: usize, path: &Path) {
        self.addr[idx].set(path.to_string_lossy().into_owned());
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
            let g = self.gen_counter.get() + 1;
            self.gen_counter.set(g);
            p.gen = g;
            p.loading = true;
            p.pending_path = Some(path.clone());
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
            (
                p.pending_path.clone().unwrap_or_else(|| p.path.clone()),
                p.cursor_entry().map(|e| e.name.clone()),
            )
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

    // ---- 标签页 ----

    /// 各标签的路径（含当前，按标签顺序）。
    pub fn tab_paths(&self, idx: usize) -> Vec<PathBuf> {
        let cur = self.cur_tab[idx].get();
        self.tabs[idx]
            .borrow()
            .iter()
            .enumerate()
            .map(|(k, slot)| match slot {
                Some(st) => st.path.clone(),
                None => {
                    debug_assert_eq!(k, cur);
                    self.pane(idx).borrow().path.clone()
                }
            })
            .collect()
    }

    pub fn tab_count(&self, idx: usize) -> usize {
        self.tabs[idx].borrow().len()
    }

    pub fn update_tab_labels(&self, idx: usize) {
        let cur = self.cur_tab[idx].get();
        let labels: Vec<TabLabel> = self
            .tab_paths(idx)
            .iter()
            .enumerate()
            .map(|(k, p)| TabLabel {
                title: tab_title(p),
                active: k == cur,
            })
            .collect();
        self.tab_labels[idx].set(vec![labels]);
    }

    /// 切换到第 `to` 个标签：把状态换进换出，界面树不动。切过去顺手刷新一次——
    /// 后台标签没人监视，目录可能已经变了。
    pub fn switch_tab(self: &Rc<Self>, idx: usize, to: usize) {
        let n = self.tab_count(idx);
        if n == 0 || to >= n {
            return;
        }
        let cur = self.cur_tab[idx].get();
        if to == cur {
            return;
        }
        {
            let mut slots = self.tabs[idx].borrow_mut();
            let Some(incoming) = slots[to].take() else {
                return;
            };
            let outgoing = std::mem::replace(&mut *self.pane(idx).borrow_mut(), incoming);
            slots[cur] = Some(outgoing);
        }
        self.cur_tab[idx].set(to);
        let path = self.pane(idx).borrow().path.clone();
        self.set_addr(idx, &path);
        self.update_tab_labels(idx);
        self.update_status(idx);
        self.refresh(idx);
    }

    /// 在当前标签旁新开一个标签（复制当前目录、排序与列宽），并切过去。
    pub fn new_tab(self: &Rc<Self>, idx: usize, path: Option<PathBuf>) {
        let (path, sort, columns) = {
            let p = self.pane(idx).borrow();
            let cur = p.pending_path.clone().unwrap_or_else(|| p.path.clone());
            (path.unwrap_or(cur), p.sort, p.columns.clone())
        };
        let cur = self.cur_tab[idx].get();
        self.tabs[idx]
            .borrow_mut()
            .insert(cur + 1, Some(PaneState::new(path, sort, columns)));
        self.switch_tab(idx, cur + 1);
    }

    /// 关闭当前标签；只剩一个时不关。
    pub fn close_tab(self: &Rc<Self>, idx: usize) {
        let n = self.tab_count(idx);
        if n <= 1 {
            return;
        }
        let cur = self.cur_tab[idx].get();
        let to = if cur + 1 < n { cur + 1 } else { cur - 1 };
        self.switch_tab(idx, to);
        // 切走后原标签的状态已回到槽里，直接移除
        self.tabs[idx].borrow_mut().remove(cur);
        if to > cur {
            self.cur_tab[idx].set(to - 1);
        }
        self.update_tab_labels(idx);
    }

    pub fn next_tab(self: &Rc<Self>, idx: usize, delta: isize) {
        let n = self.tab_count(idx) as isize;
        if n <= 1 {
            return;
        }
        let cur = self.cur_tab[idx].get() as isize;
        let to = (cur + delta).rem_euclid(n) as usize;
        self.switch_tab(idx, to);
    }

    /// 显示 / 隐藏某列（名称列不可隐藏）。列顺序固定为定义顺序。
    pub fn toggle_column(&self, idx: usize, id: crate::panel::ColumnId) {
        if id == crate::panel::ColumnId::Name {
            return;
        }
        let mut p = self.pane(idx).borrow_mut();
        if let Some(pos) = p.columns.iter().position(|c| c.id == id) {
            p.columns.remove(pos);
        } else {
            let col = Column {
                id,
                width: id.default_width(),
            };
            let order = |c: crate::panel::ColumnId| {
                crate::panel::ColumnId::ALL
                    .iter()
                    .position(|x| *x == c)
                    .unwrap_or(0)
            };
            let at = p
                .columns
                .iter()
                .position(|c| order(c.id) > order(id))
                .unwrap_or(p.columns.len());
            p.columns.insert(at, col);
        }
    }

    /// 路径是否目录——经 vfs 判定，压缩包内的目录 `std::fs` 看不见。
    pub fn is_dir(&self, p: &Path) -> bool {
        self.vfs.metadata(p).map(|m| m.is_dir).unwrap_or(false)
    }

    /// 任务条后缀：队列里还排着几个。
    fn queue_suffix(&self) -> String {
        let n = self.engine.pending();
        if n > 1 {
            format!("（队列中还有 {} 个）", n - 1)
        } else {
            String::new()
        }
    }

    /// 重新读取配置文件（键位、常用目录、通用选项）。返回提示文本。
    pub fn reload_config(&self) -> String {
        use windfm_core::config::{load_toml, HotDirsConfig, KeymapConfig};
        let mut notes = Vec::new();
        match load_toml::<Config>(&self.config_dir.join("config.toml")) {
            Ok(c) => {
                self.size.set_use_everything(c.size_everything);
                *self.config.borrow_mut() = c;
            }
            Err(e) => notes.push(e),
        }
        match load_toml::<KeymapConfig>(&self.config_dir.join("keymap.toml")) {
            Ok(kc) => {
                let (km, bad) = kc.build();
                *self.keymap.borrow_mut() = km;
                notes.extend(bad);
            }
            Err(e) => notes.push(e),
        }
        match load_toml::<HotDirsConfig>(&self.config_dir.join("hotdirs.toml")) {
            Ok(h) => *self.hotdirs.borrow_mut() = h.dirs,
            Err(e) => notes.push(e),
        }
        self.toolbar.set(vec![load_toolbar(&self.config_dir)]);
        if notes.is_empty() {
            "配置已重新加载".to_string()
        } else {
            notes.join("；")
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
        self.set_addr(idx, &path);
        self.watchers[idx].borrow_mut().watch(&path);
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
                    p.pending_path = None;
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
                let cur = self.pane(pane).borrow().path.clone();
                self.set_addr(pane, &cur);
                self.watchers[pane].borrow_mut().watch(&cur);
                self.update_tab_labels(pane);
                self.update_status(pane);
                ctx.mark_layout_dirty();
                ctx.mark_dirty_all();
            }
            UiMsg::Job(ev) => self.on_job(ctx, ev),
            UiMsg::DirChanged { pane } => {
                // 正在读的话，读完的结果本就是新的；否则静默刷新（光标与标记按名字保留）。
                if !self.pane(pane).borrow().loading {
                    self.refresh(pane);
                }
            }
        }
    }

    fn on_job(self: &Rc<Self>, ctx: &mut EventCtx, ev: JobEvent) {
        match ev {
            JobEvent::Scanning {
                id,
                kind,
                sources_done,
                sources_total,
                items_found,
            } => {
                if kind != JobKind::CalcSize {
                    self.job.current.set(Some(id));
                    self.job.visible.set(true);
                    self.job.scanning.set(true);
                    self.job.progress.set(0.0);
                    let mut t = format!("{}：正在扫描…", kind.label());
                    if sources_total > 1 {
                        t.push_str(&format!(" {sources_done} / {sources_total} 个源"));
                    }
                    if items_found > 0 {
                        t.push_str(&format!("，已找到 {items_found} 项"));
                    }
                    t.push_str(&self.queue_suffix());
                    self.job.text.set(t);
                }
            }
            JobEvent::Started {
                id,
                kind,
                total_items,
                ..
            } => {
                if kind != JobKind::CalcSize {
                    self.job.current.set(Some(id));
                    self.job.visible.set(true);
                    self.job.scanning.set(false);
                    self.job.progress.set(0.0);
                    self.job.text.set(format!(
                        "{}：共 {total_items} 项{}",
                        kind.label(),
                        self.queue_suffix()
                    ));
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
                        "{items_done} / {total_items} 项  {} / {}  {name}{}",
                        human_size(bytes_done),
                        human_size(total_bytes),
                        self.queue_suffix()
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
                    self.job.scanning.set(false);
                    // 队列里还有别的任务时条不收起，下一条 Scanning 会接着更新它。
                    if self.engine.pending() <= 1 {
                        self.job.visible.set(false);
                    }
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
                // 动过的目录，容量缓存作废
                for d in &dirs {
                    self.size.invalidate(d);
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
            tree_show: self.show_tree.get(),
            tree_ratio: self.tree_ratio.get(),
            window_w: window.0,
            window_h: window.1,
            ..Session::default()
        };
        for i in 0..2 {
            let p = self.pane(i).borrow();
            s.panes[i].path = p.path.clone();
            s.panes[i].tabs = self.tab_paths(i);
            s.panes[i].tab = self.cur_tab[i].get();
            s.panes[i].sort = p.sort;
            s.panes[i].column_widths = p
                .columns
                .iter()
                .map(|c| (c.id.id().to_string(), c.width))
                .collect();
            s.panes[i].columns = p.columns.iter().map(|c| c.id.id().to_string()).collect();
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

/// 读工具栏配置；文件不存在或坏了都用内置默认。
fn load_toolbar(dir: &Path) -> Vec<windfm_core::config::ToolbarItem> {
    match windfm_core::config::load_toml::<windfm_core::config::ToolbarConfig>(
        &dir.join("toolbar.toml"),
    ) {
        Ok(t) if !t.items.is_empty() => t.items,
        Ok(_) => windfm_core::config::ToolbarConfig::default().items,
        Err(e) => {
            eprintln!("[windfm] {e}，使用默认工具栏");
            windfm_core::config::ToolbarConfig::default().items
        }
    }
}

/// 标签标题：目录名，根目录用盘符 / `/`。
fn tab_title(p: &Path) -> String {
    match p.file_name() {
        Some(n) => n.to_string_lossy().into_owned(),
        None => {
            let s = p.to_string_lossy();
            let t = s.trim_end_matches(['\\', '/']);
            if t.is_empty() {
                "/".into()
            } else {
                t.to_string()
            }
        }
    }
}

/// 两个目录路径是否指同一目录（忽略末尾分隔符与大小写差异——Windows 上盘符大小写常不一致）。
impl AppCtx {
    /// 指针位置对应的拖放落点：哪一栏、哪一行、该栏正文的可见视口。单栏布局只认活动栏。
    /// 几何直接从节点树读（上次布局的结果），不依赖某一帧记下来的缓存。
    pub fn drag_target_at(
        &self,
        ctx: &mut EventCtx,
        pos: Point,
    ) -> Option<(usize, Option<usize>, Rect)> {
        for i in 0..2 {
            if self.single_layout.get() && i != self.active.get() {
                continue;
            }
            let Some(id) = self.pane_nodes[i].get() else {
                continue;
            };
            let tree = ctx.tree_mut();
            let Some(node) = tree.get(id) else { continue };
            // 节点里的 bounds 是相对父节点的，落点判定要窗口坐标
            let body_top = tree.abs_bounds(id).y;
            // 落区是滚动容器的可见矩形，不是正文内容矩形（内容可能比视口矮或高）
            let mut cur = node.parent;
            let mut viewport = None;
            while let Some(pid) = cur {
                let Some(p) = tree.get(pid) else { break };
                if matches!(p.layout, windui::core::Layout::Scroll) {
                    viewport = Some(tree.abs_bounds(pid));
                    break;
                }
                cur = p.parent;
            }
            let Some(vp) = viewport else { continue };
            if vp.w <= 0 || !vp.contains(pos) {
                continue;
            }
            let n = self.pane(i).borrow().entries.len();
            let row = ((pos.y - body_top) / crate::panel::ROW_H) as usize;
            return Some((i, (pos.y >= body_top && row < n).then_some(row), vp));
        }
        None
    }
}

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
