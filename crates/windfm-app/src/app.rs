//! 应用状态中枢：两个面板的状态、后台消息、对话框信号、任务进度。
//!
//! windui 的 `Signal` 只能在 UI 线程用，后台线程（目录读取、操作引擎）一律经
//! `App::channel` 的 `Sender<UiMsg>` 把结果送回，`on_msg` 在 UI 线程落地。

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Instant;

use windui::core::EventCtx;
use windui::prelude::Sender;
use windui::prelude::*;

use windfm_core::config::{HotDirsConfig, KeymapConfig};
use windfm_core::format::{grouped, human_duration, human_size};
use windfm_core::{
    name_matches, sort_entries, Command, Config, Entry, History, HotDir, Keymap, MatchOpts,
    Selection, Session, SortSpec,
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
        /// 所在卷 (总量, 可用)。在读目录的线程上顺手查——`GetDiskFreeSpaceEx` 在网络盘上
        /// 也会卡，不能放回 UI 线程。
        volume: Option<(u64, u64)>,
    },
    EnterDetectedArchive {
        pane: usize,
        gen: u64,
        target: PathBuf,
    },
    /// 图标线程取回的一批（见 `icons.rs`）。
    Icons(crate::icons::IconBatch),
    /// 预览线程算好的一份（见 `preview.rs`）。`gen` 对不上就是过期结果，丢掉。
    Preview {
        gen: u64,
        preview: crate::preview::Preview,
    },
    Job(JobEvent),
    #[cfg(windows)]
    NativeDrop {
        sources: Vec<PathBuf>,
        dest: PathBuf,
        shift: bool,
    },
    /// 弹下一条排队中的"需要管理员权限"询问（上一条刚在对话框里答完）。
    AdminAsk,
    /// 新建 / 改名被拒，问要不要以管理员身份重做（见 `AppCtx::ask_elevate`）。
    AskElevate {
        text: String,
        op: ElevatedOp,
    },
    /// 后台线程经辅助进程做完了那一步（见 `commands::run_elevated`）。
    ElevatedDone {
        op: ElevatedOp,
        result: Result<(), String>,
    },
    /// 驱动器有增减（插拔 U 盘、读卡器插卡等），附新的列表。
    Drives(Vec<Drive>),
    /// 当前目录有变化（监视器合并后的通知）。
    DirChanged {
        pane: usize,
    },
    /// 显示在**主窗**上的轻提示。对话框窗口里的操作结果不能用对话框自己的 ctx 提示——
    /// 它随即关闭，提示层跟着没了；后台线程则根本没有 ctx。经通道回到主窗的 on_msg 落地。
    Toast {
        text: String,
        kind: windui::event::ToastKind,
    },
    /// 后台写好了一个文件：那一栏还停在 `dir` 就刷新并把光标放到 `name` 上。
    Reveal {
        pane: usize,
        dir: PathBuf,
        name: String,
    },
    /// 检查更新的后台结果（见 `update.rs`）。`manual` = 用户主动点的，要给明确答复。
    Update {
        manual: bool,
        result: Result<Option<windfm_update::Latest>, String>,
    },
    /// 搜索线程送回的一条消息（见 `search.rs`）。`gen` 对不上就是已被取代的旧搜索。
    Search {
        gen: u64,
        ev: windfm_size::search::Event,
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
    /// 快速搜索：面板上直接打字累积的前缀 / 过滤词。
    pub quick_search: String,
    /// 快速搜索当前是"过滤列表"（`entries` 是子集）而不是"跳到匹配项"。
    pub filtering: bool,
    /// 过滤期间的完整目录列表；不过滤时为空（`entries` 就是全量，不多存一份）。
    pub all_entries: Vec<Entry>,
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
    /// 标签的锁定方式，见 [`TabLock`]。
    pub lock: TabLock,
    /// 锁定时的"家"：[`TabLock::Roam`] 的标签被切回来时回到这里。
    /// 锁定那一刻取当前目录；未锁定时无意义。
    pub home: PathBuf,
    /// 用户给这个标签起的名字；空串 = 标题跟着目录名走。
    pub tab_name: String,
    /// 这一栏的视图模式。
    pub view: crate::view::ViewMode,
}

/// 标签的锁定方式（TC 的两种锁定）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TabLock {
    #[default]
    Off,
    /// 锁定：进别的目录时不动它，在旁边开新标签。
    Locked,
    /// 锁定但允许切换目录：在标签里照常导航；切到别的标签再切回来（以及重启后）
    /// 回到锁定时的目录。两种锁定都关不掉。
    Roam,
}

impl TabLock {
    pub fn is_locked(self) -> bool {
        self != TabLock::Off
    }

    /// 在标签设置对话框里的下标（分段控件）。
    pub fn index(self) -> usize {
        match self {
            TabLock::Off => 0,
            TabLock::Locked => 1,
            TabLock::Roam => 2,
        }
    }

    pub fn from_index(i: usize) -> Self {
        match i {
            1 => TabLock::Locked,
            2 => TabLock::Roam,
            _ => TabLock::Off,
        }
    }

    fn from_session(locked: bool, roam: bool) -> Self {
        match (locked, roam) {
            (false, _) => TabLock::Off,
            (true, false) => TabLock::Locked,
            (true, true) => TabLock::Roam,
        }
    }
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
            filtering: false,
            all_entries: Vec::new(),
            gen: 0,
            loading: false,
            error: None,
            pending_cursor: None,
            pending_path: None,
            ensure_visible: false,
            volume: None,
            lock: TabLock::Off,
            home: PathBuf::new(),
            tab_name: String::new(),
            view: crate::view::ViewMode::default(),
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

    // ---- 快速过滤 ----

    /// 目录的完整列表：过滤期间在 `all_entries`，否则就是 `entries`。
    pub fn full_entries(&self) -> &[Entry] {
        if self.filtering {
            &self.all_entries
        } else {
            &self.entries
        }
    }

    /// 读目录 / 刷新后换上新列表；过滤开着就按当前词重新筛。
    pub fn set_listing(&mut self, entries: Vec<Entry>, opts: &MatchOpts) {
        if self.filtering {
            self.all_entries = entries;
            // 新列表就是新列表：旧显示列表上算出的目录容量不往里带（与不过滤时刷新一致）
            self.rebuild_visible_inner(false, opts);
        } else {
            self.entries = entries;
        }
    }

    /// 标记集只留还存在的名字（按完整列表判断，别把被过滤掉的项的标记也丢了）。
    pub fn retain_marks(&mut self) {
        let full = if self.filtering {
            std::mem::take(&mut self.all_entries)
        } else {
            std::mem::take(&mut self.entries)
        };
        self.sel.retain_existing(&full);
        if self.filtering {
            self.all_entries = full;
        } else {
            self.entries = full;
        }
    }

    /// 进入过滤态（Ctrl+S，或配置为"打字即过滤"时的第一个字符）。已在过滤则不动。
    pub fn begin_filter(&mut self, opts: &MatchOpts) {
        if self.filtering {
            return;
        }
        self.filtering = true;
        self.all_entries = std::mem::take(&mut self.entries);
        self.rebuild_visible(opts);
    }

    /// 过滤模式下往搜索词末尾添一个字符。
    ///
    /// `stop_empty` 开着且这个字符会让列表空掉时原样拒绝，返回 `false`——打空了再退
    /// 回去要连按 Backspace，中间那几下全是白打的，不如根本不让它空（TC 的行为）。
    /// 非过滤模式下没有"结果"可言，一律接受。
    pub fn push_search(&mut self, c: char, opts: &MatchOpts, stop_empty: bool) -> bool {
        if !self.filtering || !stop_empty {
            self.quick_search.push(c);
            return true;
        }
        let probe = {
            let mut s = self.quick_search.clone();
            s.push(c);
            s
        };
        let any = self
            .all_entries
            .iter()
            .any(|e| !e.is_parent() && name_matches(e.display_name(), &probe, opts));
        if !any {
            return false;
        }
        self.quick_search = probe;
        true
    }

    /// 退出快速搜索 / 过滤：清词，恢复全量列表，光标尽量停在原条目上。
    pub fn clear_quick_search(&mut self) {
        self.quick_search.clear();
        if self.filtering {
            self.filtering = false;
            let name = self.cursor_entry().map(|e| e.name.clone());
            self.sync_sizes_back();
            self.entries = std::mem::take(&mut self.all_entries);
            match name {
                Some(n) if self.cursor_to_name(&n) => {}
                _ => self.sel.cursor = self.sel.cursor.min(self.entries.len().saturating_sub(1)),
            }
            self.ensure_visible = true;
        }
    }

    /// 过滤态下按当前词重建显示列表（`..` 永远保留；不区分大小写的子串匹配）。
    /// 光标跟着原条目走，它被筛掉了就落到第一个匹配项。
    pub fn rebuild_visible(&mut self, opts: &MatchOpts) {
        self.rebuild_visible_inner(true, opts);
    }

    fn rebuild_visible_inner(&mut self, sync_sizes: bool, opts: &MatchOpts) {
        debug_assert!(self.filtering);
        let name = self.cursor_entry().map(|e| e.name.clone());
        if sync_sizes {
            self.sync_sizes_back();
        }
        // `..` 永远留着：把回上一层的路筛没了，用户就只能靠快捷键退出去
        let q = &self.quick_search;
        self.entries = self
            .all_entries
            .iter()
            .filter(|e| e.is_parent() || name_matches(e.display_name(), q, opts))
            .cloned()
            .collect();
        let first_match = self
            .entries
            .iter()
            .position(|e| !e.is_parent())
            .unwrap_or(0);
        match name {
            Some(n) if n != ".." && self.cursor_to_name(&n) => {}
            _ => self.sel.cursor = first_match,
        }
        self.ensure_visible = true;
    }

    /// 显示列表上就地算出的目录容量同步回完整列表，免得一改过滤词就丢。
    fn sync_sizes_back(&mut self) {
        for e in self
            .entries
            .iter()
            .filter(|e| e.is_dir_like() && e.size.is_some())
        {
            if let Some(a) = self.all_entries.iter_mut().find(|a| a.name == e.name) {
                a.size = e.size;
            }
        }
    }
}

pub type PaneRef = Rc<RefCell<PaneState>>;

/// 快速预览里那张目录 / 压缩包列表的数据槽：排在两栏之后的第三个 [`PaneState`]。
///
/// 预览列表复用面板的正文与表头控件（图标、列、排序、快速搜索、拖出全都现成），
/// 它们按下标取数据，于是给预览也排一个下标。这一槽不是"栏"：没有标签、地址栏、
/// 目录监视，也永远不会成为活动栏——凡是"这一栏"语义的地方（激活、键位命令、
/// 就地改名）面板控件都对它另走一条路，见 `panel::Body::is_preview`。
pub const PREVIEW_PANE: usize = 2;

/// 测试夹具：临时目录 + 真 VFS 的 `AppCtx`。放这里而不是各测试模块自己搭，
/// 是因为构造它要凑齐配置、会话、通道三样，抄第二遍就会开始走样。
#[cfg(test)]
pub(crate) mod test_fixture {
    use super::*;
    use windfm_core::config::{Config, HotDirsConfig, KeymapConfig};

    /// 返回 (根目录, 被列目录, app)。根目录下 `files/` 是被列的，`cfg/` 放配置——
    /// 配置目录混进被列目录的话，条目里会凭空多一项。
    pub(crate) fn app_in_temp(name: &str) -> (PathBuf, PathBuf, Rc<AppCtx>) {
        let root = std::env::temp_dir().join(format!("windfm-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("files");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.txt"), b"a").unwrap();
        std::fs::write(dir.join("b.txt"), b"b").unwrap();
        let cfg_dir = root.join("cfg");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        let mut session = Session::default();
        session.panes[0].path = dir.clone();
        session.panes[1].path = dir.clone();
        // 通道只为拿到一个 Sender：测试里没有事件循环，消息不会被消费
        let mut win = windui::app::App::new("t", 300, 200);
        let tx = win.channel::<UiMsg>(|_, _| {});
        let app = AppCtx::new(
            cfg_dir,
            Config::default(),
            KeymapConfig::default(),
            HotDirsConfig::default(),
            &session,
            tx,
        );
        app.load_initial(0);
        (root, dir, app)
    }
}

#[cfg(test)]
mod job_tests {
    use super::*;
    use windfm_ops::JobSpec;

    /// 进度那一行要把「百分之多少、多快、还要多久」一次说清——只报字节数的话，
    /// 用户得自己心算，而这三样正是等待时唯一关心的。
    #[test]
    fn 进度行给出百分比_速度与剩余时间() {
        let (root, dir, app) = test_fixture::app_in_temp("job-progress");
        let id = app.submit_job(
            JobSpec {
                kind: JobKind::Copy,
                sources: vec![dir.join("a.txt")],
                dest_dir: Some(dir.clone()),
                rename: None,
            },
            "复制 1 项".into(),
        );
        let ev = JobEvent::Progress {
            id,
            current: dir.join("a.txt"),
            items_done: 3,
            total_items: 10,
            bytes_done: 25 * 1024 * 1024,
            total_bytes: 100 * 1024 * 1024,
            bytes_per_sec: 5 * 1024 * 1024,
            eta: Some(std::time::Duration::from_secs(15)),
            paused: false,
        };
        windui::testing::run_with_ctx(|ctx| app.on_msg(ctx, UiMsg::Job(ev)));
        let row = app.job_row(id).expect("应有任务行");
        let d = row.detail.get();
        assert!(d.starts_with("25%"), "开头是百分比: {d}");
        assert!(d.contains("3 / 10 项"), "项数: {d}");
        assert!(d.contains("/s"), "速度: {d}");
        assert!(d.contains("剩 15 秒"), "剩余时间: {d}");
        assert_eq!(row.state.get(), JobState::Running);
        assert!((row.progress.get() - 0.25).abs() < 1e-6);

        // 暂停：写明已暂停，且不再报剩余时间（那个数字只会越看越不对）
        let ev = JobEvent::Progress {
            id,
            current: dir.join("a.txt"),
            items_done: 3,
            total_items: 10,
            bytes_done: 25 * 1024 * 1024,
            total_bytes: 100 * 1024 * 1024,
            bytes_per_sec: 0,
            eta: None,
            paused: true,
        };
        windui::testing::run_with_ctx(|ctx| app.on_msg(ctx, UiMsg::Job(ev)));
        let row = app.job_row(id).expect("应有任务行");
        let d = row.detail.get();
        assert!(d.contains("已暂停"), "{d}");
        assert!(!d.contains("剩 "), "暂停时不报剩余时间: {d}");
        assert_eq!(row.state.get(), JobState::Paused);
        assert_eq!(app.unfinished_jobs(), 1, "暂停中的任务算未完成，退出前要拦");
        let _ = std::fs::remove_dir_all(root);
    }
}

#[cfg(test)]
mod tab_tests {
    use super::*;

    /// 让一次已发起的导航"读完"：测试里没有事件循环，读目录线程的回信没人收，
    /// 这里按当前代号伪造一条空列表的回信，效果等同读完。
    fn land(app: &Rc<AppCtx>, idx: usize) {
        let (gen, path) = {
            let p = app.pane(idx).borrow();
            (p.gen, p.pending_path.clone().expect("应有在读的导航"))
        };
        let msg = UiMsg::Listing {
            pane: idx,
            gen,
            path,
            result: Ok(Vec::new()),
            volume: None,
        };
        windui::testing::run_with_ctx(|ctx| app.on_msg(ctx, msg));
    }

    /// 标签名：自定义了就显示自定义的，清空就回到目录名。
    #[test]
    fn 标签自定义名_清空后跟回目录名() {
        let (root, dir, app) = test_fixture::app_in_temp("tab-name");
        app.new_tab(0, Some(dir.join("sub")));
        let title =
            |app: &Rc<AppCtx>| app.tab_labels[0].with(|v| v[0][app.cur_tab[0].get()].title.clone());
        assert_eq!(title(&app), "sub");
        app.set_tab_props(0, "  工作区 ", TabLock::Off);
        assert_eq!(title(&app), "工作区", "名字两端空白去掉");
        app.set_tab_props(0, "", TabLock::Off);
        assert_eq!(title(&app), "sub");
        let _ = std::fs::remove_dir_all(root);
    }

    /// 「锁定但可切换目录」：在标签里导航不开新标签；切走再切回来回到锁定时的目录。
    #[test]
    fn 可切换目录的锁定_就地导航_切回来回家() {
        let (root, dir, app) = test_fixture::app_in_temp("tab-roam");
        app.new_tab(0, Some(dir.clone()));
        app.set_tab_props(0, "", TabLock::Roam);
        let roam = app.cur_tab[0].get();

        app.navigate(0, dir.join("sub"), None, true);
        assert!(
            app.pending_ui.borrow().is_empty(),
            "不该像普通锁定那样排一个开新标签"
        );
        land(&app, 0);
        assert_eq!(app.pane(0).borrow().path, dir.join("sub"), "就地进去了");
        assert_eq!(app.tab_count(0), 2);

        // 退出前记会话：记的是家，不是此刻所在处
        let s = app.session((800, 600));
        assert_eq!(s.panes[0].tabs[roam], dir, "重启后该在家里");
        assert!(s.panes[0].roam[roam] && s.panes[0].locked[roam]);

        app.switch_tab(0, 0);
        app.switch_tab(0, roam);
        assert_eq!(
            app.pane(0).borrow().pending_path.as_deref(),
            Some(dir.as_path()),
            "切回来就回家"
        );
        land(&app, 0);
        assert_eq!(app.pane(0).borrow().path, dir);
        assert_eq!(app.close_tab(0), CloseTab::Locked, "同样关不掉");
        let _ = std::fs::remove_dir_all(root);
    }

    /// 家被删了：会话记此刻所在处，不能记一个不存在的目录让重启时整个标签被剔掉；
    /// 再点一次确定就以当前目录为新家。
    #[test]
    fn 可切换目录的锁定_家被删后不丢标签() {
        let (root, dir, app) = test_fixture::app_in_temp("tab-roam-gone");
        let home = dir.join("gone");
        std::fs::create_dir(&home).unwrap();
        app.new_tab(0, Some(home.clone()));
        app.set_tab_props(0, "", TabLock::Roam);
        let roam = app.cur_tab[0].get();
        app.navigate(0, dir.clone(), None, true);
        land(&app, 0);
        std::fs::remove_dir(&home).unwrap();

        let s = app.session((800, 600));
        assert_eq!(s.panes[0].tabs[roam], dir, "家没了就记所在处");
        assert_eq!(s.resolved_tabs(0).paths.len(), 2, "重启后标签还在");

        app.set_tab_props(0, "", TabLock::Roam);
        assert_eq!(
            app.pane(0).borrow().home,
            dir,
            "家不在了，确定即以当前目录为家"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// 普通锁定不受影响：导航照旧变成"旁边开新标签"。
    #[test]
    fn 普通锁定_导航排一个新标签() {
        let (root, dir, app) = test_fixture::app_in_temp("tab-locked-nav");
        app.set_tab_props(0, "", TabLock::Locked);
        app.navigate(0, dir.join("sub"), None, true);
        assert!(matches!(
            app.pending_ui.borrow().as_slice(),
            [PendingUi::OpenTab(0, p)] if *p == dir.join("sub")
        ));
        let _ = std::fs::remove_dir_all(root);
    }

    /// 会话往返：名字与两种锁定都能原样读回来。
    #[test]
    fn 标签名与锁定方式随会话往返() {
        let (root, dir, app) = test_fixture::app_in_temp("tab-session");
        app.set_tab_props(0, "根", TabLock::Locked);
        app.new_tab(0, Some(dir.join("sub")));
        app.set_tab_props(0, "子", TabLock::Roam);
        let s = app.session((800, 600));
        let r = s.resolved_tabs(0);
        assert_eq!(r.names, vec!["根", "子"]);
        assert_eq!(r.locked, vec![true, true]);
        assert_eq!(r.roam, vec![false, true]);
        let _ = std::fs::remove_dir_all(root);
    }

    /// 锁定的标签关不掉——锁定的用意正是"别把它弄丢"，而中键、右键菜单、Ctrl+W
    /// 都通向 `close_tab`，任何一条都不该绕过它。
    #[test]
    fn 锁定的标签关不掉() {
        let (root, dir, app) = test_fixture::app_in_temp("tab-lock");
        app.new_tab(0, Some(dir.join("sub")));
        assert_eq!(app.tab_count(0), 2);
        assert!(app.toggle_tab_lock(0), "前置：当前标签已锁定");

        assert_eq!(app.close_tab(0), CloseTab::Locked);
        assert_eq!(app.tab_count(0), 2, "锁定的标签不该被关掉");

        app.toggle_tab_lock(0);
        assert_eq!(app.close_tab(0), CloseTab::Closed);
        assert_eq!(app.tab_count(0), 1);
        assert_eq!(app.close_tab(0), CloseTab::Last, "最后一个也不关");
        let _ = std::fs::remove_dir_all(root);
    }

    /// 「关闭其他标签」把锁定的留下：用户锁它就是为了它别被顺手关掉。
    #[test]
    fn 关闭其他标签时锁定的留下() {
        let (root, dir, app) = test_fixture::app_in_temp("tab-others");
        app.new_tab(0, Some(dir.join("sub")));
        assert!(app.toggle_tab_lock(0), "第 2 个标签锁定");
        app.new_tab(0, Some(dir.clone()));
        app.new_tab(0, Some(dir.clone()));
        assert_eq!(app.tab_count(0), 4);

        // 当前在第 4 个（未锁）：关掉其他，留下它自己与那个锁定的
        let closed = app.close_other_tabs(0);
        assert_eq!(closed, 2, "两个未锁的被关掉");
        assert_eq!(app.tab_count(0), 2);
        assert_eq!(
            app.tab_locked(0).iter().filter(|l| **l).count(),
            1,
            "锁定的那个还在"
        );
        let cur = app.cur_tab[0].get();
        assert!(cur < app.tab_count(0), "当前下标不能越界");
        assert!(!app.tab_locked(0)[cur], "当前仍是原来那个未锁的标签");
        let _ = std::fs::remove_dir_all(root);
    }

    /// 切走的标签要把条目表还回去：切回来本来就重读，留着只是白占内存
    /// （一个三万项的目录约 3.5 MB）。光标与标记按名字存，不受影响。
    #[test]
    fn 切走的标签释放条目表() {
        let (root, dir, app) = test_fixture::app_in_temp("tab-entries");
        app.new_tab(0, Some(dir.join("sub")));
        // 回到第一个标签：刚才那个（第 2 个）被换进槽里，它的条目表该空了
        app.switch_tab(0, 0);
        let slot_has_entries = app.tabs[0]
            .borrow()
            .iter()
            .flatten()
            .any(|st| !st.entries.is_empty());
        assert!(!slot_has_entries, "槽里的标签不该继续持有条目表");
        // 切过去会重新读目录（异步，这里只断言已发起），所以释放掉是无损的
        let p = app.pane(0).borrow();
        assert!(
            p.loading || p.pending_path.is_some() || !p.entries.is_empty(),
            "切过去应当重读目录"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// 视图属于**标签**，不属于栏：新标签从当前标签继承一次，此后各走各的。
    ///
    /// 只断言 `pane()` 会漏掉一半——切走的标签在槽里，它的视图有没有被一起换走
    /// 才是关键。`tab_views` 同时也是会话落盘用的那个出口，一并钉住。
    #[test]
    fn 视图跟着标签走() {
        use crate::view::ViewMode;
        let (root, dir, app) = test_fixture::app_in_temp("tab-view");
        app.set_view(0, ViewMode::Icons);
        app.new_tab(0, Some(dir.join("sub")));
        assert_eq!(
            app.pane(0).borrow().view,
            ViewMode::Icons,
            "新标签继承开它时那一刻的视图"
        );

        app.set_view(0, ViewMode::List);
        assert_eq!(app.tab_views(0), vec!["icons", "list"], "两个标签各记各的");

        app.switch_tab(0, 0);
        assert_eq!(
            app.pane(0).borrow().view,
            ViewMode::Icons,
            "切回去要拿回它自己的视图，而不是沿用刚才那个"
        );
        assert_eq!(app.tab_views(0), vec!["icons", "list"], "切换不改任何一个");
        let _ = std::fs::remove_dir_all(root);
    }

    /// 重开关闭的标签：没有可重开的时候不能假装成功（Ctrl+Shift+T 要据此置灰）。
    #[test]
    fn 有没有可重开的标签() {
        let (root, dir, app) = test_fixture::app_in_temp("tab-reopen");
        assert!(!app.has_closed_tabs(0));
        app.new_tab(0, Some(dir.join("sub")));
        app.close_tab(0);
        assert!(app.has_closed_tabs(0), "关掉一个后应可重开");
        assert!(app.reopen_tab(0));
        assert!(!app.has_closed_tabs(0), "重开之后栈空了");
        let _ = std::fs::remove_dir_all(root);
    }
}

#[cfg(test)]
mod quick_filter_tests {
    use super::*;
    use windfm_core::EntryKind;

    /// 这些用例考察的是过滤机制本身，不是默认匹配策略，所以显式把三条路都打开——
    /// 默认的 `MatchOpts` 只从开头匹配，"ot" 这类中间段会一个都筛不出来
    const ANY: MatchOpts = MatchOpts {
        anywhere: true,
        initials: true,
        full: true,
    };

    fn file(name: &str) -> Entry {
        Entry {
            name: name.into(),
            kind: EntryKind::File,
            size: Some(1),
            modified: None,
            created: None,
            attrs: Default::default(),
        }
    }
    fn dir(name: &str) -> Entry {
        Entry {
            kind: EntryKind::Dir,
            size: None,
            ..file(name)
        }
    }
    fn pane() -> PaneState {
        let mut p = PaneState::new(PathBuf::from("C:/x"), SortSpec::default(), Vec::new());
        p.set_listing(
            vec![
                Entry::parent(),
                dir("Docs"),
                file("Report.txt"),
                file("photo.jpg"),
                file("notes.md"),
            ],
            &ANY,
        );
        p
    }

    /// 带中文名的一份，单独放：混进 `pane()` 会让其余测试的条目数断言全都要改
    fn pane_cn() -> PaneState {
        let mut p = pane();
        let mut all = p.entries.clone();
        all.push(file("年度报告.docx"));
        p.set_listing(all, &ANY);
        p
    }

    #[test]
    fn 过滤时会筛空的那个字不收() {
        let mut p = pane();
        p.begin_filter(&ANY);
        assert!(p.push_search('d', &ANY, true));
        p.rebuild_visible(&ANY);
        assert!(p.entries.len() > 1, "d 还能筛出东西");

        // 再打下去就一个都不剩了：原样挡回去，词不动、列表不动
        assert!(!p.push_search('z', &ANY, true), "会筛空，该拒绝");
        assert_eq!(p.quick_search, "d", "被拒的字不该留在词里");

        // 关掉这个行为就照单全收，列表空掉也认
        assert!(p.push_search('z', &ANY, false));
        assert_eq!(p.quick_search, "dz");

        // 非过滤模式（打字只是跳光标）没有"结果为空"可言，一律收下
        let mut q = pane();
        assert!(q.push_search('z', &ANY, true));
        assert_eq!(q.quick_search, "z");
    }

    #[test]
    fn 过滤认拼音首字母与全拼() {
        let mut p = pane_cn();
        p.begin_filter(&ANY);

        p.quick_search.push_str("ndbg");
        p.rebuild_visible(&ANY);
        let names: Vec<_> = p.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["..", "年度报告.docx"], "首字母");

        p.quick_search.clear();
        p.quick_search.push_str("baogao");
        p.rebuild_visible(&ANY);
        let names: Vec<_> = p.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["..", "年度报告.docx"], "全拼，且不限于开头");

        p.quick_search.clear();
        p.quick_search.push_str("报告");
        p.rebuild_visible(&ANY);
        let names: Vec<_> = p.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["..", "年度报告.docx"], "直接打汉字");
    }

    #[test]
    fn 过滤只留含词的项_保留上级_退出恢复全量() {
        let mut p = pane();
        p.sel.cursor = 3; // photo.jpg
        p.begin_filter(&ANY);
        p.quick_search.push_str("ot");
        p.rebuild_visible(&ANY);
        let names: Vec<&str> = p.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["..", "photo.jpg", "notes.md"]);
        assert_eq!(
            p.cursor_entry().unwrap().name,
            "photo.jpg",
            "光标跟着原条目"
        );
        p.quick_search.push('e');
        p.rebuild_visible(&ANY);
        assert_eq!(p.entries.len(), 2);
        assert_eq!(
            p.cursor_entry().unwrap().name,
            "notes.md",
            "原条目被筛掉落到第一个匹配"
        );
        p.clear_quick_search();
        assert!(!p.filtering);
        assert_eq!(p.entries.len(), 5);
        assert!(p.all_entries.is_empty());
        assert_eq!(p.cursor_entry().unwrap().name, "notes.md");
    }

    #[test]
    fn 刷新时过滤保持_目录容量不丢() {
        let mut p = pane();
        p.begin_filter(&ANY);
        p.quick_search.push('d');
        p.rebuild_visible(&ANY);
        p.entries
            .iter_mut()
            .find(|e| e.name == "Docs")
            .unwrap()
            .size = Some(42);
        p.set_listing(vec![Entry::parent(), dir("Docs"), file("new.doc")], &ANY);
        let names: Vec<&str> = p.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["..", "Docs", "new.doc"]);
        p.quick_search.clear();
        p.rebuild_visible(&ANY);
        assert_eq!(
            p.entries.iter().find(|e| e.name == "Docs").unwrap().size,
            None,
            "刷新后的新列表不带旧容量（那是刷新语义），但过滤词变化不会自己丢"
        );
        p.entries
            .iter_mut()
            .find(|e| e.name == "Docs")
            .unwrap()
            .size = Some(7);
        p.quick_search.push('d');
        p.rebuild_visible(&ANY);
        assert_eq!(
            p.entries.iter().find(|e| e.name == "Docs").unwrap().size,
            Some(7)
        );
    }
}

/// 交给读目录线程的一次请求。
struct LoadReq {
    gen: u64,
    path: PathBuf,
    show_hidden: bool,
    sort: SortSpec,
}

/// 起某一栏的读目录线程：常驻、按请求读、结果经通道回 UI。
///
/// 连着来的几次请求**只读最后一次**：按住 Backspace 往上跳、连按方向键翻标签时，中间
/// 那些目录没人看，读了也只是被代际号丢掉；网络盘上每次读要几秒，排着队读会让面板在
/// 用户停手之后还一个个地翻过去。
fn spawn_loader(pane: usize, vfs: VfsRef, tx: Sender<UiMsg>) -> mpsc::Sender<LoadReq> {
    let (req_tx, req_rx) = mpsc::channel::<LoadReq>();
    let trace = std::env::var_os("WINDFM_TRACE").is_some();
    std::thread::Builder::new()
        .name(format!("windfm-list-{pane}"))
        .spawn(move || {
            while let Ok(mut req) = req_rx.recv() {
                while let Ok(newer) = req_rx.try_recv() {
                    req = newer;
                }
                let t0 = Instant::now();
                let result = vfs.list(&req.path, req.show_hidden).map(|mut v| {
                    if has_parent_entry(&req.path) {
                        v.push(Entry::parent());
                    }
                    sort_entries(&mut v, &req.sort);
                    v
                });
                let t_list = t0.elapsed();
                let volume = windfm_shell::drives::volume_space(&req.path);
                if trace {
                    eprintln!(
                        "[windfm] list pane{pane} {} → {} 项，读取 {:?}，卷信息 {:?}",
                        req.path.display(),
                        result.as_ref().map(|v| v.len()).unwrap_or(0),
                        t_list,
                        t0.elapsed() - t_list
                    );
                }
                let msg = UiMsg::Listing {
                    pane,
                    gen: req.gen,
                    path: req.path,
                    result: result.map_err(|e| e.to_string()),
                    volume,
                };
                if tx.send(msg).is_err() {
                    break;
                }
            }
        })
        .expect("spawn listing thread");
    req_tx
}

/// 输入框里那条路径的**目标目录**该怎么处理——决定要不要挂快捷目标区，
/// 以及点中一个目录之后怎么写回输入框。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DestMode {
    /// 不是路径（新建、重命名）：不挂快捷区。
    None,
    /// 整条就是目录：点中即整条替换。
    Dir,
    /// 「目录 + 文件名」（压缩的目标包路径、单项复制时的新名字）：只换目录段，末尾
    /// 文件名留着——否则点一下就把刚起好的包名冲掉了。
    FileIn,
}

/// 通用输入对话框确定后要做的事。
#[derive(Clone, Debug)]
pub enum InputKind {
    MkDir,
    NewFile,
    Rename {
        old: String,
    },
    GoTo,
    /// 拖放确认：源已定，文本是目标目录。
    Drop {
        sources: Vec<PathBuf>,
        copy: bool,
    },
}

impl InputKind {
    /// 这个输入框要不要快捷目标区，以及写回时的语义。
    ///
    /// 复制 / 移动、压缩 / 解压缩走的是专门的对话框，不在这张表里。
    pub fn dest_mode(&self) -> DestMode {
        match self {
            InputKind::GoTo | InputKind::Drop { .. } => DestMode::Dir,
            InputKind::MkDir | InputKind::NewFile | InputKind::Rename { .. } => DestMode::None,
        }
    }
}

/// 系统菜单关掉之后要做的事：菜单在 `defer_blocking` 里弹，那时没有 `EventCtx`，
/// 选中的自定义项只能记下来，下一帧由面板正文的 `on_update` 拿着 ctx 执行。
#[derive(Clone, Debug)]
pub enum PendingUi {
    Command(windfm_core::Command, usize),
    /// 刷新正在显示这些目录的面板（拖出到外部程序、对方做了移动之后）。
    Refresh(Vec<PathBuf>),
    /// 锁定标签上发生了导航：下一帧在它旁边开一个新标签去那个目录。
    OpenTab(usize, PathBuf),
    /// 运行外部工具（命令面板选中的）。
    Tool(String, usize),
    /// 焦点丢在 chrome 上时敲的字符：照样喂给面板的快速搜索。
    Type(char, usize),
    /// 弹 WindFM 自己的菜单（系统菜单里的「WindFM 菜单…」，或系统菜单弹不出来时的回退）。
    Menu {
        pane: usize,
        pos: Point,
        background: bool,
    },
    /// 弹系统菜单（WindFM 菜单里的「系统菜单…」）。
    ShellMenu {
        pane: usize,
        pos: Point,
        background: bool,
    },
}

/// 正在进行的面板内拖放。由按下的那个面板正文持有指针捕获并更新；两个面板绘制时
/// 都读它来画落点高亮与角标。
#[derive(Clone, Debug)]
pub struct DragState {
    #[cfg(windows)]
    pub native_pos: Option<Point>,
    #[cfg(windows)]
    pub native_viewports: DragViewports,
    pub from_pane: usize,
    pub sources: Vec<PathBuf>,
    pub pos: Point,
    /// 落点：(面板, 行)。行是 `Some` 且为目录时落进该目录，否则落进面板当前目录。
    pub target: Option<(usize, Option<usize>)>,
    /// 落点面板正文的可见视口（画整栏高亮用）。
    pub viewport: Rect,
    /// 指针正停在某个标签上：(面板, 标签下标)。此时松手放进该标签的目录；
    /// 停够 [`DRAG_TAB_SWITCH_MS`] 还会切到它（来源那一栏除外）。
    pub tab: Option<(usize, usize)>,
    /// 开始停在 `tab` 上的时刻（帧时钟 ms）。
    pub tab_since_ms: u64,
}

/// 拖动中在别栏的标签上停留多久切过去。太短了路过就切，太长了要干等。
pub const DRAG_TAB_SWITCH_MS: u64 = 600;

/// 确认对话框确定后要做的事。
#[derive(Clone, Debug)]
pub enum ConfirmKind {
    DeleteTrash(Vec<PathBuf>),
    DeletePermanent(Vec<PathBuf>),
    /// 取消一个后台任务（`None` = 队列里全部）。
    CancelJob(Option<JobId>),
    /// 退出时还有任务在跑，问一次要不要连任务一起放弃。
    QuitWithJobs,
    /// 压缩包内的条目要交给别的程序，解出来的量较大，问一次再解到临时目录。
    ExtractToClipboard(Vec<PathBuf>),
    /// 新建 / 重命名被拒（系统目录），问要不要以管理员身份重做。
    Elevate(ElevatedOp),
}

/// 在界面线程上同步做、被拒后可交给提权辅助进程重做的操作。
/// 后台任务（删除 / 复制 / 移动）不走这里，它们在工作线程上问（`JobEvent::NeedAdmin`）。
#[derive(Clone, Debug)]
pub enum ElevatedOp {
    Create {
        pane: usize,
        dir: PathBuf,
        mkdir: bool,
        text: String,
    },
    Rename {
        pane: usize,
        dir: PathBuf,
        /// 条目名（普通目录里是文件名，搜索结果里是完整路径），标记跟过去要用。
        old: String,
        new_name: String,
        from: PathBuf,
        to: PathBuf,
    },
}

/// 后台任务发来的一条"需要管理员权限"询问，排队逐个弹。
pub struct AdminAsk {
    pub path: PathBuf,
    pub verb: &'static str,
    pub is_dir: bool,
    pub reply: windfm_ops::ops::AdminReply,
}

impl ConfirmKind {
    /// 确认框的 (确定按钮, 取消按钮) 文字。取消任务时"取消"二字有歧义，按钮改叫"返回"。
    pub fn labels(&self) -> (&'static str, &'static str) {
        match self {
            ConfirmKind::DeleteTrash(_) | ConfirmKind::DeletePermanent(_) => ("删除", "取消"),
            ConfirmKind::CancelJob(_) => ("取消任务", "返回"),
            ConfirmKind::QuitWithJobs => ("仍然退出", "留下"),
            ConfirmKind::ExtractToClipboard(_) => ("解压", "取消"),
            ConfirmKind::Elevate(_) => ("以管理员身份继续", "取消"),
        }
    }

    /// 确定按钮要不要标成危险色（红）。解压只是多占点临时空间，提权重做的是用户
    /// 本来就要做的新建 / 改名，都不算。
    pub fn destructive(&self) -> bool {
        !matches!(
            self,
            ConfirmKind::ExtractToClipboard(_) | ConfirmKind::Elevate(_)
        )
    }
}

/// 后台任务在队列窗口里的状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobState {
    Queued,
    Scanning,
    Running,
    Paused,
    Done,
    Failed,
    Cancelled,
}

impl JobState {
    pub fn label(self) -> &'static str {
        match self {
            JobState::Queued => "排队中",
            JobState::Scanning => "扫描中",
            JobState::Running => "进行中",
            JobState::Paused => "已暂停",
            JobState::Done => "已完成",
            JobState::Failed => "有错误",
            JobState::Cancelled => "已取消",
        }
    }
    pub fn is_finished(self) -> bool {
        matches!(
            self,
            JobState::Done | JobState::Failed | JobState::Cancelled
        )
    }
}

/// 队列窗口里的一行。进度与状态是各自的信号：任务事件很密，只改行内信号不重建列表；
/// `JobUi::rows` 只在增删行时整体重设。
#[derive(Clone, Debug, PartialEq)]
pub struct JobRow {
    pub id: JobId,
    pub kind: JobKind,
    /// "复制 3 项 → D:\x" 这类一句话描述。
    pub title: String,
    pub state: Signal<JobState>,
    pub progress: Signal<f32>,
    pub detail: Signal<String>,
    pub errors: Signal<usize>,
}

/// 对话框绑定的状态。对话框是独立的模态窗口（`ui::open_input` 等打开），内容从这些
/// 信号读；`*_kind` / `conflict_reply` 记"确定之后要做什么"。全部是 `Copy` 句柄或 `RefCell`。
pub struct Dialogs {
    /// 复制 / 移动对话框：目标路径正文。
    pub transfer_dest: Signal<String>,
    /// 这次是复制还是移动（标题、按钮文字与提交分支都看它）。
    pub transfer_copy: Cell<bool>,
    /// 这次要搬的东西。对话框弹出时定下，期间面板的选择再变也不影响。
    pub transfer_targets: RefCell<Vec<PathBuf>>,
    /// 只搬一项时预选的那段（新名字的主名，字符索引）；`None` 全选。
    pub transfer_select: Cell<Option<(usize, usize)>>,
    /// 带目标路径的对话框里「← 左栏 | 右栏 →」开关：0 左、1 右。同一时刻只有一个
    /// 模态对话框，共用一份。
    pub dest_side: Signal<usize>,
    /// 压缩 / 解压缩对话框。
    pub archive: crate::archive_dlg::ArchiveState,
    pub input_hint: Signal<String>,
    pub input_text: Signal<String>,
    /// 输入框打开时的预置选区（字符索引）；`None` 全选。重命名只选主名用。
    pub input_select: std::cell::Cell<Option<(usize, usize)>>,
    pub input_kind: RefCell<Option<InputKind>>,
    pub confirm_text: Signal<String>,
    pub confirm_ok_label: Signal<String>,
    pub confirm_cancel_label: Signal<String>,
    pub confirm_kind: RefCell<Option<ConfirmKind>>,
    pub conflict_text: Signal<String>,
    pub conflict_reply: RefCell<Option<windfm_ops::ops::ConflictReply>>,
    /// "需要管理员权限"询问的队列：几个任务可能同时被拒，一次只弹一个，队首即正在显示的。
    pub admin_queue: RefCell<std::collections::VecDeque<AdminAsk>>,
    /// 队首那条正在对话框里显示（等用户按钮）。
    pub admin_showing: Cell<bool>,
    pub admin_text: Signal<String>,
    /// "为所有当前项执行此操作"。默认勾上，与 TC 一致：系统目录里被拒往往是一大片。
    pub admin_all: Signal<bool>,
    /// 标签设置对话框：改的是哪一栏的**当前**标签（对话框是模态的，期间换不了标签）。
    pub tab_pane: Cell<usize>,
    pub tab_name: Signal<String>,
    /// 输入框的占位：留空时标签会显示的目录名。
    pub tab_dir_name: Signal<String>,
    /// [`TabLock::index`]。
    pub tab_lock: Signal<usize>,
    /// 「粘贴为文件」对话框（剪贴板上是文本 / 图像时的 Ctrl+V）。
    pub paste: crate::paste_file::PasteState,
}

impl Dialogs {
    fn new() -> Self {
        Self {
            transfer_dest: signal(String::new()),
            transfer_copy: Cell::new(true),
            transfer_targets: RefCell::new(Vec::new()),
            transfer_select: Cell::new(None),
            dest_side: signal(1),
            archive: crate::archive_dlg::ArchiveState::new(),
            input_hint: signal(String::new()),
            input_text: signal(String::new()),
            input_select: std::cell::Cell::new(None),
            input_kind: RefCell::new(None),
            confirm_text: signal(String::new()),
            confirm_ok_label: signal("确定".into()),
            confirm_cancel_label: signal("取消".into()),
            confirm_kind: RefCell::new(None),
            conflict_text: signal(String::new()),
            conflict_reply: RefCell::new(None),
            admin_queue: RefCell::new(std::collections::VecDeque::new()),
            admin_showing: Cell::new(false),
            admin_text: signal(String::new()),
            admin_all: signal(true),
            tab_pane: Cell::new(0),
            tab_name: signal(String::new()),
            tab_dir_name: signal(String::new()),
            tab_lock: signal(0),
            paste: crate::paste_file::PasteState::new(),
        }
    }
}

/// 底部任务条。
pub struct JobUi {
    pub visible: Signal<bool>,
    pub text: Signal<String>,
    pub progress: Signal<f32>,
    /// 扫描阶段：进度未知，任务条显示不确定进度条。
    pub scanning: Signal<bool>,
    /// 任务条当前**跟踪**的那个任务。并发之后同时可能有多个在跑，条上只跟一个
    /// （最早开始的那个）；它收工就交棒给下一个。逐个的控制在队列窗口里。
    pub current: Cell<Option<JobId>>,
    /// 所有在跑的任务（不含容量计算），按开始顺序。条的显隐与"另有几个在跑"看它。
    pub running: RefCell<Vec<JobId>>,
    /// 队列窗口的行（容量计算不进队列窗口）。
    pub rows: Signal<Vec<JobRow>>,
    /// 容量计算任务 → (面板, 目录路径, 条目名)，结果回来写进列表。
    pub size_jobs: RefCell<Vec<(JobId, usize, PathBuf, String)>>,
    /// 正在把压缩包内的条目解到临时目录、解完要放上系统剪贴板的那个任务。
    /// 只记最近一个：再复制一次，前一次的结果就不该再去占剪贴板了。
    pub clip_extract: RefCell<Option<ClipExtract>>,
}

/// 见 [`JobUi::clip_extract`]。
pub struct ClipExtract {
    pub id: JobId,
    /// 解完之后顶层各项的路径，放上剪贴板的就是它们。
    pub outputs: Vec<PathBuf>,
    /// 提交时系统剪贴板的版本号。解完时变了，说明用户已经复制了别的，不去覆盖。
    pub seq: u32,
}

/// 内部剪贴板：只装系统剪贴板装不下的东西——压缩包里的路径，别的程序不认，只能记在这儿。
/// 普通文件走系统剪贴板（`CF_HDROP`），与资源管理器互通。
///
/// `seq` 是记下时系统剪贴板的版本号。之后谁动过剪贴板（用户又复制了别的），这份就作废，
/// 免得 Ctrl+V 粘出一份早被"覆盖"掉的旧内容。
#[derive(Clone, Debug, Default)]
pub struct Clipboard {
    pub paths: Vec<PathBuf>,
    pub cut: bool,
    pub seq: u32,
}

impl Clipboard {
    pub fn valid(&self) -> bool {
        !self.paths.is_empty() && self.seq == windfm_shell::clipboard_sequence()
    }
}

/// `close_tab` 的结果：用于给出准确的提示，而不是静默什么都不做。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseTab {
    Closed,
    /// 标签锁定，拒绝关闭。
    Locked,
    /// 只剩这一个了。
    Last,
}

/// 正在就地重命名的那一行。用 `Signal<Vec<_>>` 而不是 `Signal<Option<_>>`：
/// 编辑框靠 `host_signal` 在状态变化时**整块重建**，行号与位置因此是重建那一刻的
/// 常量，不必再有随行滚动的动态偏移。空 = 没在编辑。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineRename {
    pub pane: usize,
    pub old: String,
    /// 名字在面板内容坐标里的位置与宽（由面板绘制时记下，见 `AppCtx::name_cell`）。
    ///
    /// 记 y 而不是行号：网格模式下"第几项"乘行高已经不是纵坐标了。
    pub x: i32,
    pub y: i32,
    pub w: i32,
}

/// 标签条上的一项。
/// 传输目标历史的上限。再多就该去常用目录里找了。
const DEST_HISTORY: usize = 12;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabLabel {
    pub title: String,
    pub active: bool,
    pub lock: TabLock,
}

pub struct AppCtx {
    /// 每栏**当前**标签的状态。所有控件只持有这一个 Rc，切换标签是把状态换进换出，
    /// 界面树不重建。
    /// 两栏 + 预览列表（[`PREVIEW_PANE`]）。
    pub panes: [PaneRef; 3],
    /// 每栏的标签槽：当前标签那一格是 `None`（它的状态在 `panes` 里）。
    pub tabs: [RefCell<Vec<Option<PaneState>>>; 2],
    pub cur_tab: [Cell<usize>; 2],
    /// 标签条内容（外层 Vec 恒一个元素，`host_signal` 按元素建节点、标签条要整条建）。
    pub tab_labels: [Signal<Vec<Vec<TabLabel>>>; 2],
    /// 目录读取的代际号发号器：全局唯一，切换标签后旧标签的结果不会误落到新标签上。
    pub gen_counter: Cell<u64>,
    /// 工具栏配置（外层 Vec 恒一个元素，整条重建）。重新加载配置时换掉。
    pub toolbar: Signal<Vec<Vec<windfm_core::config::ToolbarItem>>>,
    /// 双栏之间的竖向快捷栏配置（同上，整条重建）。
    pub vbar: Signal<Vec<Vec<windfm_core::config::ToolbarItem>>>,
    /// 每栏的目录监视器。
    pub watchers: [RefCell<crate::watch::PaneWatcher>; 2],
    /// 每栏一个读目录线程（见 `spawn_loader`）。
    loaders: [mpsc::Sender<LoadReq>; 2],
    pub active: Cell<usize>,
    pub config: RefCell<Config>,
    pub keymap: RefCell<Keymap>,
    pub hotdirs: RefCell<Vec<HotDir>>,
    pub config_dir: PathBuf,
    pub vfs: VfsRef,
    pub engine: Engine,
    /// 提权辅助进程的通道；已是管理员或平台不支持时为 `None`。
    pub admin: Option<std::sync::Arc<dyn windfm_ops::AdminFs>>,
    /// 目录容量服务（Everything 借力 / 并行遍历 + 缓存）。
    pub size: std::sync::Arc<windfm_size::SizeService>,
    pub tx: Sender<UiMsg>,
    pub icons: RefCell<IconCache>,
    pub dialogs: Dialogs,
    pub job: JobUi,
    pub clipboard: RefCell<Clipboard>,
    /// 最近一次从压缩包拖出：(临时目录里的占位路径, 对应的包内路径)。拖了一圈又落回
    /// WindFM 自己时，落下的是占位路径，据此换回包内路径直接从包里复制，不必先解压。
    ///
    /// 拖放结束后不清：落回自己时 WM_DROPFILES 可能在 `DoDragDrop` 返回之后才到。
    /// 占位路径每次都在新目录里，旧的这份不会被误认。
    pub archive_drag: RefCell<Option<(Vec<PathBuf>, Vec<PathBuf>)>>,
    pub addr: [Signal<String>; 2],
    /// 两栏的状态行 + 预览列表的（它显示在预览里，不在底部）。
    pub status: [Signal<String>; 3],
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
    /// 预览请求的代号：滚动很快时多个请求在路上，回来对不上号的丢掉。
    pub preview_gen: Cell<u64>,
    /// 预览当前显示的是哪个路径。列表里的每一行拼完整路径要用它。
    pub preview_at: RefCell<Option<PathBuf>>,
    /// 用户在预览里点进去的路径。
    ///
    /// `Some` 时预览显示它而不是面板光标指向的东西——这就是"在预览里往下翻"。
    /// 面板光标一动就清空，回到跟着光标走：那时用户的注意力已经回到面板上了。
    pub preview_browse: RefCell<Option<PathBuf>>,
    /// Markdown 预览看的是源码而不是排版结果。跨文件保持：习惯看源码的人不想每换一个
    /// 文件都再点一次。
    pub preview_md_source: Cell<bool>,
    /// 预览里正在放（或暂停着）的音频。换掉预览、关掉预览即停（见 `audio_view`）。
    pub audio: RefCell<Option<crate::audio_view::AudioSession>>,
    pub preview_worker: crate::preview::PreviewWorker,
    /// 面板内拖放进行中的状态。
    pub drag: RefCell<Option<DragState>>,
    /// 每栏标签条上各标签的窗口矩形（标签条绘制时写入、隐藏时清空），拖放时据此
    /// 判断指针是不是停在某个标签上。
    pub tab_rects: [RefCell<Vec<(Rect, usize)>>; 2],
    /// 每栏正文控件的节点 id：拖放时据此从节点树读当前几何算落点。
    pub pane_nodes: [Cell<Option<windui::core::NodeId>>; 2],
    /// 系统菜单关掉之后待执行的动作。
    pub pending_ui: RefCell<Vec<PendingUi>>,
    pub settings: crate::settings::SettingsUi,
    /// 宿主的主题句柄：设置里改明暗 / 强调色时热切换。`main` 建好窗口后放进来。
    pub theme: RefCell<Option<ThemeHandle>>,
    /// 每栏最近关闭的标签目录（Ctrl+Shift+T 重开），最多留 20 个。
    pub closed_tabs: [RefCell<Vec<PathBuf>>; 2],
    /// 最近用过的复制 / 移动目标（新的在前，去重，上限 [`DEST_HISTORY`]）。
    /// 搬东西常常是"再往同一个地方搬一次"，这份表比重新翻目录快得多。
    pub dest_history: RefCell<Vec<PathBuf>>,
    /// 提交时就定好冲突怎么处理的任务（解压缩对话框选了覆盖 / 跳过）：它们的冲突
    /// 不弹窗，直接按这里答。任务结束即移除。
    pub conflict_presets: RefCell<std::collections::HashMap<JobId, windfm_ops::Decision>>,
    /// 全局最近去过的目录（两栏、所有标签共用，存 `state/recent_dirs.toml`），供历史菜单。
    pub recent_dirs: RefCell<windfm_core::history::RecentDirs>,
    /// 搜索窗的条件、结果与进度（窗口关了也留着，重开接着看）。
    pub search: crate::search::SearchState,
    /// 检查更新：安装渠道、已发现的新版、节流记忆。
    pub update: crate::update::UpdateCtl,
    /// 就地重命名（F2）：见 [`InlineRename`]。同一时刻只可能有一处。
    pub inline_rename: Signal<Vec<InlineRename>>,
    /// 下一帧把键盘焦点交给这一栏。面板的 `on_update` 认领它。
    ///
    /// 为什么要这么绕：windui 里按钮按下时无条件 `request_focus`（`focusable(false)`
    /// 只退出 Tab 遍历，挡不住鼠标），焦点一落到工具栏按钮上，面板的打字快速搜索
    /// 就整个失效了。拦不住就还回去。
    pub focus_pane: Cell<Option<usize>>,
    /// 就地重命名输入框的正文。
    pub rename_text: Signal<String>,
    /// 地址栏就地编辑中（Ctrl+L / 点地址栏空白处）：非空即在编辑，元素是进入时的路径。
    ///
    /// 用 `Vec` 而不是 `bool`，同 [`InlineRename`]：输入框靠 `host_signal` 整块重建，
    /// `autofocus` 才会重新兑现——只靠 `visible_when` 显隐的话，第二次唤起时
    /// 焦点不会自动落进去（见 windui `honor_autofocus` 的一次性标志）。
    pub edit_path: [Signal<Vec<String>>; 2],
    /// 地址栏输入框的正文。
    pub path_text: [Signal<String>; 2],
    /// 各栏**光标那一项**名字的 (x, y, 宽)，内容坐标；面板每帧绘制时记下，
    /// 就地重命名据此对齐上去。记 y 是因为网格模式下"第几项"乘行高不再是纵坐标。
    pub name_cell: [Cell<(i32, i32, i32)>; 2],
    /// 就地编辑结束后要把焦点还给面板：输入框消失那一帧焦点会变成 `None`，
    /// 而没有焦点时 windui 的按键分发无处可去，快捷键会整个失灵。
    pub refocus_panel: Cell<bool>,
    /// 用户已确认"带着未完成的任务退出"：下一次关窗请求直接放行，不再问第二遍。
    pub quit_confirmed: Cell<bool>,
    /// 文件着色规则（`colors.toml`）。
    pub colors: RefCell<windfm_core::colors::ColorsConfig>,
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
        // 存档坏了 / 没有都当空表：历史丢了不碍事，别为它启动失败
        let recent_dirs =
            windfm_core::config::load_toml(&recent_dirs_path(&config_dir)).unwrap_or_default();
        let update = crate::update::UpdateCtl::new(&config_dir);
        let vfs = windfm_vfs::composite();
        // 上几次拖出 / 复制留下的临时解压目录，放一天就清掉
        std::thread::spawn(crate::temp_extract::sweep_old);
        {
            let tx = tx.clone();
            windfm_shell::watch_drives(std::time::Duration::from_secs(10), move |d| {
                tx.send(UiMsg::Drives(d)).is_ok()
            });
        }
        let tx_engine = tx.clone();
        let size = std::sync::Arc::new(windfm_size::SizeService::new(
            config.size_everything,
            config.size_threads,
        ));
        let engine = Engine::with_size(vfs.clone(), Some(size.clone()), move |ev| {
            let _ = tx_engine.send(UiMsg::Job(ev));
        });
        // 提权通道：此时只是个空壳，第一次有人在"需要管理员权限"上点继续才拉起辅助进程
        let admin = windfm_elevate::admin().map(|a| a as std::sync::Arc<dyn windfm_ops::AdminFs>);
        if let Some(a) = &admin {
            engine.set_admin(a.clone());
        }
        // 预览工要在 vfs / tx 被移进结构体之前建好。
        let preview_worker = crate::preview::PreviewWorker::new(vfs.clone(), {
            let tx = tx.clone();
            move |gen, preview| tx.send(UiMsg::Preview { gen, preview }).is_ok()
        });
        // 并发上限按卷算，见 windfm_ops::Limits 与配置项上的说明。
        engine.set_limits(windfm_ops::Limits {
            transfer_per_volume: config.jobs_transfer_per_volume,
            light_per_volume: config.jobs_light_per_volume,
        });
        let (keymap, bad) = keymap_cfg.build();
        for b in bad {
            eprintln!("[windfm] keymap: {b}");
        }
        let mut slots: [Vec<Option<PaneState>>; 2] = [Vec::new(), Vec::new()];
        let mut curs = [0usize; 2];
        // 会话里没记视图模式（新装、或刚升上来）就用配置里的默认值
        let default_view = crate::view::ViewMode::from_id(&config.default_view).unwrap_or_default();
        let mut mk_pane = |i: usize, slots: &mut Vec<Option<PaneState>>| {
            let ps = &session.panes[i];
            let columns = Column::from_session(&ps.column_widths, &ps.columns);
            let r = session.resolved_tabs_with(i, |path| restorable_dir(&*vfs, path));
            // 每个标签各记各的视图；会话里没写（老会话、新装）就落到配置的默认值
            let view_of = |k: usize| {
                crate::view::ViewMode::from_id(r.views.get(k).map_or("", String::as_str))
                    .unwrap_or(default_view)
            };
            for (k, path) in r.paths.iter().enumerate() {
                if k == r.cur {
                    slots.push(None);
                } else {
                    let mut st = PaneState::new(path.clone(), ps.sort, columns.clone());
                    st.lock = TabLock::from_session(r.locked[k], r.roam[k]);
                    st.home = path.clone();
                    st.tab_name = r.names[k].clone();
                    st.view = view_of(k);
                    slots.push(Some(st));
                }
            }
            curs[i] = r.cur;
            let mut st = PaneState::new(r.paths[r.cur].clone(), ps.sort, columns);
            st.lock = TabLock::from_session(r.locked[r.cur], r.roam[r.cur]);
            st.home = r.paths[r.cur].clone();
            st.tab_name = r.names[r.cur].clone();
            st.view = view_of(r.cur);
            Rc::new(RefCell::new(st))
        };
        let pane0 = mk_pane(0, &mut slots[0]);
        let pane1 = mk_pane(1, &mut slots[1]);
        // 预览列表的列与排序取右栏的作底：起初总得有一套，之后在预览里点表头改了就各管各的
        let preview_pane = {
            let p1 = pane1.borrow();
            let mut st = PaneState::new(PathBuf::new(), p1.sort, p1.columns.clone());
            st.view = crate::view::ViewMode::Details;
            Rc::new(RefCell::new(st))
        };
        let [s0, s1] = slots;
        let app = Rc::new(AppCtx {
            panes: [pane0, pane1, preview_pane],
            tabs: [RefCell::new(s0), RefCell::new(s1)],
            cur_tab: [Cell::new(curs[0]), Cell::new(curs[1])],
            tab_labels: [signal(Vec::new()), signal(Vec::new())],
            gen_counter: Cell::new(1),
            colors: RefCell::new(load_colors(&config_dir)),
            toolbar: signal(vec![load_toolbar(&config_dir).items]),
            vbar: signal(vec![load_toolbar(&config_dir).vertical]),
            watchers: {
                let mk = |pane: usize| {
                    let tx = tx.clone();
                    RefCell::new(crate::watch::PaneWatcher::new(pane, move || {
                        tx.send(UiMsg::DirChanged { pane }).is_ok()
                    }))
                };
                [mk(0), mk(1)]
            },
            loaders: [
                spawn_loader(0, vfs.clone(), tx.clone()),
                spawn_loader(1, vfs.clone(), tx.clone()),
            ],
            icons: RefCell::new(IconCache::new({
                let tx = tx.clone();
                move |batch| tx.send(UiMsg::Icons(batch)).is_ok()
            })),
            active: Cell::new(session.active.min(1)),
            show_hidden: Cell::new(config.show_hidden || session.show_hidden),
            config: RefCell::new(config),
            keymap: RefCell::new(keymap),
            hotdirs: RefCell::new(hotdirs.dirs),
            config_dir,
            vfs,
            engine,
            admin,
            size,
            tx,
            dialogs: Dialogs::new(),
            job: JobUi {
                visible: signal(false),
                text: signal(String::new()),
                progress: signal(0.0),
                scanning: signal(false),
                current: Cell::new(None),
                running: RefCell::new(Vec::new()),
                rows: signal(Vec::new()),
                size_jobs: RefCell::new(Vec::new()),
                clip_extract: RefCell::new(None),
            },
            clipboard: RefCell::new(Clipboard::default()),
            archive_drag: RefCell::new(None),
            addr: [signal(String::new()), signal(String::new())],
            status: [
                signal(String::new()),
                signal(String::new()),
                signal(String::new()),
            ],
            ratio: signal(session.ratio.clamp(0.1, 0.9)),
            single_layout: signal(false),
            show_tree: signal(session.tree_show),
            tree_ratio: signal(session.tree_ratio.clamp(0.1, 0.5)),
            drives: RefCell::new(windfm_shell::list_drives()),
            quick_view: signal(session.quick_view),
            // 不能是空表：host_signal 按元素建界面，空表就是一片空白（开着预览启动、光标停在
            // `..` 上时 maybe_refresh 认为目标没变，不会补一次）
            preview: signal(vec![crate::preview::Preview::Empty]),
            preview_gen: Cell::new(0),
            preview_at: RefCell::new(None),
            preview_browse: RefCell::new(None),
            preview_md_source: Cell::new(false),
            audio: RefCell::new(None),
            preview_worker,
            drag: RefCell::new(None),
            tab_rects: Default::default(),
            pane_nodes: [Cell::new(None), Cell::new(None)],
            pending_ui: RefCell::new(Vec::new()),
            settings: crate::settings::SettingsUi::new(),
            theme: RefCell::new(None),
            closed_tabs: [RefCell::new(Vec::new()), RefCell::new(Vec::new())],
            dest_history: RefCell::new(Vec::new()),
            conflict_presets: RefCell::new(std::collections::HashMap::new()),
            search: crate::search::SearchState::with_history(session.search_history.clone()),
            update,
            recent_dirs: RefCell::new(recent_dirs),
            inline_rename: signal(Vec::new()),
            // 一启动就把焦点放到活动栏上，不用先点一下才能打字
            focus_pane: Cell::new(Some(session.active.min(1))),
            rename_text: signal(String::new()),
            edit_path: [signal(Vec::new()), signal(Vec::new())],
            path_text: [signal(String::new()), signal(String::new())],
            name_cell: [Cell::new((0, 0, 200)), Cell::new((0, 0, 200))],
            refocus_panel: Cell::new(false),
            quit_confirmed: Cell::new(false),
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

    /// 这一栏"所在的真实目录"：一般就是当前路径；显示搜索结果时没有这样的目录，取光标项
    /// 所在的目录（没有光标项就取第一项的）。外部工具的 %P / %T、打开终端、解包 / 打包
    /// 的目标这类必须落到磁盘上的地方用它。
    pub fn work_dir(&self, idx: usize) -> PathBuf {
        let p = self.pane(idx).borrow();
        if !windfm_vfs::results::is_results(&p.path) {
            return p.path.clone();
        }
        let item = p
            .cursor_entry()
            .or_else(|| p.entries.first())
            .map(|e| PathBuf::from(&e.name));
        item.and_then(|i| i.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| p.path.clone())
    }

    pub fn pane(&self, idx: usize) -> &PaneRef {
        &self.panes[idx.min(PREVIEW_PANE)]
    }

    pub fn other(idx: usize) -> usize {
        1 - idx.min(1)
    }

    pub fn active_pane(&self) -> usize {
        self.active.get()
    }

    /// 把键盘焦点还给活动栏（下一帧生效）。
    ///
    /// 工具栏、竖栏、功能键栏的按钮点完都该调它。**就地编辑正开着时不还**——地址栏
    /// 和重命名框也是键盘焦点的正主，把它们的焦点抢走，用户就只能对着一个亮着光标
    /// 却收不到字的输入框发呆。命令是先跑完再调这里的，所以那时状态已经有痕迹了。
    pub fn refocus_panel(&self) {
        if self.inline_rename.with(|v| !v.is_empty()) {
            return;
        }
        if self.edit_path.iter().any(|s| s.with(|v| !v.is_empty())) {
            return;
        }
        self.focus_pane.set(Some(self.active_pane()));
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
        // 换目录了，留着一个指向旧位置的就地编辑框没有意义
        self.end_inline_edit();
        // 锁定的标签：用户导航（push_history）到别的目录时不动它，下一帧在旁边开新标签。
        // 刷新 / 历史回退（push_history=false）照常。允许切换目录的那种锁定不拦。
        {
            let p = self.pane(idx).borrow();
            let target = p.pending_path.clone().unwrap_or_else(|| p.path.clone());
            if p.lock == TabLock::Locked && push_history && target != path {
                drop(p);
                self.pending_ui
                    .borrow_mut()
                    .push(PendingUi::OpenTab(idx, path));
                return;
            }
        }
        log::info!(
            "navigate pane{idx} → {} (history={push_history})",
            path.display()
        );
        let (gen, sort, changed) = {
            let mut p = self.pane(idx).borrow_mut();
            let changed = p.path != path;
            if push_history && changed {
                let leaving = p.path.clone();
                let cursor = p.cursor_entry().map(|e| e.name.clone());
                p.history.visit(leaving, cursor);
            }
            let g = self.gen_counter.get() + 1;
            self.gen_counter.set(g);
            p.gen = g;
            p.loading = true;
            p.pending_path = Some(path.clone());
            p.pending_cursor = cursor_on;
            // 过滤态的词要留着：同目录刷新（监视器、重命名后、切标签）回来还得按它筛；
            // 换目录的清理在读完回调里做（clear_quick_search）
            if !p.filtering {
                p.quick_search.clear();
            }
            if changed {
                p.sel.clear();
            }
            (p.gen, p.sort, changed)
        };
        // 换目录时状态行先报"正在读取"：慢盘上列表要等几秒，得让人知道点下去了。
        // 同目录刷新不报，免得监视器每次触发都闪一下。
        if changed {
            self.status[idx].set(format!("正在读取 {} …", path.display()));
        }
        let _ = self.loaders[idx.min(1)].send(LoadReq {
            gen,
            path,
            show_hidden,
            sort,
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
    /// 显示搜索结果的面板一律刷新：结果散在各处，哪个目录变了都可能有它的份。
    pub fn refresh_showing(&self, dirs: &[PathBuf]) {
        for i in 0..2 {
            let cur = self.pane(i).borrow().path.clone();
            if windfm_vfs::results::is_results(&cur) || dirs.iter().any(|d| same_dir(d, &cur)) {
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
        if p.filtering {
            sort_entries(&mut p.all_entries, &sort);
        }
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
        if p.filtering {
            let full = p.full_entries().iter().filter(|e| !e.is_parent()).count();
            s.push_str(&format!(
                "   过滤: {}  （{total} / {full}，Esc 退出）",
                p.quick_search
            ));
        } else if !p.quick_search.is_empty() {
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

    /// 收掉所有就地编辑框（提交 / 取消 / 换目录都经这里），并安排把焦点还给面板。
    pub fn end_inline_edit(&self) {
        let mut any = false;
        if self.inline_rename.with(|v| !v.is_empty()) {
            self.inline_rename.set(Vec::new());
            any = true;
        }
        for s in &self.edit_path {
            if s.with(|v| !v.is_empty()) {
                s.set(Vec::new());
                any = true;
            }
        }
        if any {
            self.refocus_panel.set(true);
        }
    }

    /// 暂停 / 恢复一个任务；`None` = 当前那个。返回操作后是否处于暂停。
    pub fn toggle_pause(&self, id: Option<JobId>) -> bool {
        let Some(id) = id.or_else(|| self.job.current.get()) else {
            return false;
        };
        let on = !self.engine.is_paused(id);
        self.engine.set_paused(id, on);
        // 状态即时反映在行上：暂停期间没有新的进度事件，等它来更新就太迟了
        if let Some(r) = self.job_row(id) {
            r.state.set(if on {
                JobState::Paused
            } else {
                JobState::Running
            });
        }
        on
    }

    /// 记一个用过的传输目标。同一个地方再用就提到最前，不堆重复项。
    pub fn remember_dest(&self, p: &Path) {
        let mut v = self.dest_history.borrow_mut();
        v.retain(|x| x != p);
        v.insert(0, p.to_path_buf());
        v.truncate(DEST_HISTORY);
    }

    /// 还在跑（未完成）的任务数——退出前据此拦一下。
    pub fn unfinished_jobs(&self) -> usize {
        self.job
            .rows
            .with(|rows| rows.iter().filter(|r| !r.state.get().is_finished()).count())
    }

    /// 有没有可以重开的已关闭标签（Ctrl+Shift+T 置灰用）。
    pub fn has_closed_tabs(&self, idx: usize) -> bool {
        !self.closed_tabs[idx].borrow().is_empty()
    }

    pub fn tab_count(&self, idx: usize) -> usize {
        self.tabs[idx].borrow().len()
    }

    pub fn update_tab_labels(&self, idx: usize) {
        let cur = self.cur_tab[idx].get();
        let names = self.tab_names(idx);
        let labels: Vec<TabLabel> = self
            .tab_paths(idx)
            .iter()
            .enumerate()
            .zip(self.tab_locks(idx))
            .map(|((k, p), lock)| TabLabel {
                title: match names.get(k) {
                    Some(n) if !n.is_empty() => n.clone(),
                    _ => tab_title(p),
                },
                active: k == cur,
                lock,
            })
            .collect();
        self.tab_labels[idx].set(vec![labels]);
    }

    /// 各标签的锁定方式（与 `tab_paths` 对齐）。
    pub fn tab_locks(&self, idx: usize) -> Vec<TabLock> {
        self.tabs[idx]
            .borrow()
            .iter()
            .map(|slot| match slot {
                Some(st) => st.lock,
                None => self.pane(idx).borrow().lock,
            })
            .collect()
    }

    /// 各标签的自定义名（与 `tab_paths` 对齐；空串 = 用目录名）。
    pub fn tab_names(&self, idx: usize) -> Vec<String> {
        self.tabs[idx]
            .borrow()
            .iter()
            .map(|slot| match slot {
                Some(st) => st.tab_name.clone(),
                None => self.pane(idx).borrow().tab_name.clone(),
            })
            .collect()
    }

    /// 会话里记的各标签路径：可切换目录的锁定标签记它的"家"而不是此刻所在处——
    /// 重启后它本就该在家里，这与切回它时回家是同一条规矩。
    fn tab_session_homes(&self, idx: usize) -> Vec<Option<PathBuf>> {
        let home = |st: &PaneState| {
            (st.lock == TabLock::Roam && !st.home.as_os_str().is_empty()).then(|| st.home.clone())
        };
        self.tabs[idx]
            .borrow()
            .iter()
            .map(|slot| match slot {
                Some(st) => home(st),
                None => home(&self.pane(idx).borrow()),
            })
            .collect()
    }

    /// 改当前标签的名字与锁定方式（标签设置对话框）。锁定方式变了的话，"家"取
    /// 此刻所在的目录。
    pub fn set_tab_props(&self, idx: usize, name: &str, lock: TabLock) {
        {
            let mut p = self.pane(idx).borrow_mut();
            p.tab_name = name.trim().to_string();
            // 换了锁定方式，或原来的家已经不在了：以此刻所在处为家
            if p.lock != lock || (lock == TabLock::Roam && !p.home.is_dir()) {
                p.lock = lock;
                p.home = p.pending_path.clone().unwrap_or_else(|| p.path.clone());
            }
        }
        self.update_tab_labels(idx);
    }

    /// 各标签的视图模式 id（与 `tab_paths` 对齐）。
    pub fn tab_views(&self, idx: usize) -> Vec<String> {
        self.tabs[idx]
            .borrow()
            .iter()
            .map(|slot| match slot {
                Some(st) => st.view,
                None => self.pane(idx).borrow().view,
            })
            .map(|v| v.id().to_string())
            .collect()
    }

    /// 各标签是否锁定（任一种锁定都算；与 `tab_paths` 对齐）。
    #[cfg(test)]
    pub fn tab_locked(&self, idx: usize) -> Vec<bool> {
        self.tab_locks(idx)
            .into_iter()
            .map(TabLock::is_locked)
            .collect()
    }

    /// 锁定 / 解锁当前标签（快捷键、菜单的开关项）。已锁定——不论哪种——一律解开；
    /// 未锁定则上普通锁。另一种锁定从标签设置对话框里选。
    pub fn toggle_tab_lock(&self, idx: usize) -> bool {
        let mut p = self.pane(idx).borrow_mut();
        p.lock = if p.lock.is_locked() {
            TabLock::Off
        } else {
            TabLock::Locked
        };
        p.home = p.pending_path.clone().unwrap_or_else(|| p.path.clone());
        let on = p.lock.is_locked();
        drop(p);
        self.update_tab_labels(idx);
        on
    }

    /// 在当前标签旁复制一个同目录的标签并切过去。
    pub fn duplicate_tab(self: &Rc<Self>, idx: usize) {
        self.new_tab(idx, None);
    }

    /// 关掉除当前之外的全部标签，锁定的留下。返回关掉了几个。
    pub fn close_other_tabs(self: &Rc<Self>, idx: usize) -> usize {
        let cur = self.cur_tab[idx].get();
        let mut closed = 0;
        {
            let mut slots = self.tabs[idx].borrow_mut();
            let keep = slots.remove(cur);
            let mut kept: Vec<Option<PaneState>> = Vec::new();
            for st in slots.drain(..) {
                match st {
                    // 锁定的留下；当前标签的槽是 None，上面已经取走
                    Some(st) if st.lock.is_locked() => kept.push(Some(st)),
                    Some(st) => {
                        self.remember_closed(idx, st.path);
                        closed += 1;
                    }
                    None => {}
                }
            }
            // 当前标签排在留下来的那些之后，位置不重要，但 cur_tab 要对得上
            kept.push(keep);
            *slots = kept;
        }
        let n = self.tab_count(idx);
        self.cur_tab[idx].set(n.saturating_sub(1));
        self.update_tab_labels(idx);
        closed
    }

    /// 把第 `from` 个标签挪到第 `to` 个位置（拖拽换序）。当前标签跟着走。
    pub fn move_tab(&self, idx: usize, from: usize, to: usize) {
        let n = self.tab_count(idx);
        if from >= n || to >= n || from == to {
            return;
        }
        {
            let mut slots = self.tabs[idx].borrow_mut();
            let item = slots.remove(from);
            slots.insert(to, item);
            // 当前标签的槽位是 None：它挪到哪，cur_tab 就指哪
            if let Some(cur) = slots.iter().position(|s| s.is_none()) {
                self.cur_tab[idx].set(cur);
            }
        }
        self.update_tab_labels(idx);
    }

    /// 快速预览此刻占着哪一栏（活动栏的另一侧）；没开预览时为 `None`。
    pub fn preview_pane(&self) -> Option<usize> {
        self.quick_view.get().then(|| 1 - self.active.get().min(1))
    }

    /// 关掉快速预览，那一栏回到自己的文件列表。
    pub fn close_quick_view(self: &Rc<Self>) {
        if !self.quick_view.get() {
            return;
        }
        self.quick_view.set(false);
        crate::preview::refresh(self);
        self.refresh_chrome();
    }

    /// 用户在某一栏的外框上（标签条、盘符条、地址栏、导航钮）动手时激活它。
    ///
    /// 动的若正是预览占着的那一栏，说明注意力回到了那一栏本身：先关掉预览。不关的话
    /// 激活一换，预览会"跳"到原来那一栏去，刚切的标签也被列表之外的预览挡着看不见。
    pub fn activate_pane(self: &Rc<Self>, idx: usize) {
        if self.preview_pane() == Some(idx) {
            self.close_quick_view();
        }
        self.active.set(idx);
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
            let mut outgoing = std::mem::replace(&mut *self.pane(idx).borrow_mut(), incoming);
            // 切走的标签把条目表还给系统：切回来时下面那句 `refresh` 本来就要重读，
            // 留着只是白占内存——一个三万项的目录约 3.5 MB，访问过几个就很可观。
            // 光标与标记按**名字**存（`Selection`），不受影响。
            outgoing.entries = Vec::new();
            outgoing.all_entries = Vec::new();
            slots[cur] = Some(outgoing);
        }
        self.cur_tab[idx].set(to);
        let (path, home) = {
            let p = self.pane(idx).borrow();
            let home = (p.lock == TabLock::Roam
                && !p.home.as_os_str().is_empty()
                && !same_dir(&p.path, &p.home))
            .then(|| p.home.clone());
            (p.path.clone(), home)
        };
        self.set_addr(idx, &path);
        self.update_tab_labels(idx);
        self.update_status(idx);
        match home {
            // 可切换目录的锁定标签：离开期间走到哪都不算数，切回来就回家。
            // 记进历史，想回刚才那处按一下后退就行。家还在不在不在这里查：那是一次
            // 同步的磁盘访问，家在断开的网络盘上会卡住界面；交给读目录线程，读不到
            // 就照常报错、留在原处。
            Some(home) => self.navigate(idx, home, None, true),
            None => self.refresh(idx),
        }
    }

    /// 在当前标签旁新开一个标签（复制当前目录、排序与列宽），并切过去。
    pub fn new_tab(self: &Rc<Self>, idx: usize, path: Option<PathBuf>) {
        let (path, sort, columns, view) = {
            let p = self.pane(idx).borrow();
            let cur = p.pending_path.clone().unwrap_or_else(|| p.path.clone());
            (path.unwrap_or(cur), p.sort, p.columns.clone(), p.view)
        };
        let cur = self.cur_tab[idx].get();
        // 视图跟着当前标签走，与排序、列宽一样：刚把这一栏调成大图标就开个新标签，
        // 新标签弹回详细模式的话，用户要为每个标签再调一遍。
        let mut st = PaneState::new(path, sort, columns);
        st.view = view;
        self.tabs[idx].borrow_mut().insert(cur + 1, Some(st));
        self.switch_tab(idx, cur + 1);
    }

    fn remember_closed(&self, idx: usize, path: PathBuf) {
        let mut v = self.closed_tabs[idx].borrow_mut();
        v.push(path);
        if v.len() > 20 {
            v.remove(0);
        }
    }

    /// 重开最近关闭的标签（浏览器的 Ctrl+Shift+T）。
    pub fn reopen_tab(self: &Rc<Self>, idx: usize) -> bool {
        let path = self.closed_tabs[idx].borrow_mut().pop();
        match path {
            Some(p) if p.is_dir() => {
                self.new_tab(idx, Some(p));
                true
            }
            Some(_) => self.reopen_tab(idx),
            None => false,
        }
    }

    /// 关闭当前标签；只剩一个时不关。
    /// 关闭当前标签。**锁定的标签关不掉**——锁定的用意正是"别把它弄丢"，
    /// 而中键、右键菜单、Ctrl+W 都通向这里，任何一条都不该绕过它。
    pub fn close_tab(self: &Rc<Self>, idx: usize) -> CloseTab {
        let n = self.tab_count(idx);
        if n <= 1 {
            return CloseTab::Last;
        }
        if self.pane(idx).borrow().lock.is_locked() {
            return CloseTab::Locked;
        }
        let closing = self.pane(idx).borrow().path.clone();
        self.remember_closed(idx, closing);
        let cur = self.cur_tab[idx].get();
        let to = if cur + 1 < n { cur + 1 } else { cur - 1 };
        self.switch_tab(idx, to);
        if self.cur_tab[idx].get() != to {
            // 没切成（槽位异常），不能再移除——否则 cur_tab 会越界
            return CloseTab::Last;
        }
        // 切走后原标签的状态已回到槽里，直接移除
        self.tabs[idx].borrow_mut().remove(cur);
        if to > cur {
            self.cur_tab[idx].set(to - 1);
        }
        self.update_tab_labels(idx);
        CloseTab::Closed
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

    /// `pane` 还停在 `dir` 就重读目录、光标落到 `name` 上；已经去了别处就不打扰。
    pub fn reveal(&self, pane: usize, dir: &Path, name: String) {
        if self.pane(pane).borrow().path == dir {
            self.navigate(pane, dir.to_path_buf(), Some(name), false);
        }
    }

    /// 往主窗发轻提示（见 [`UiMsg::Toast`]）。对话框窗口里、以及拿不到 ctx 的地方用它。
    pub fn toast(&self, text: impl Into<String>) {
        self.send_toast(text.into(), windui::event::ToastKind::Info);
    }

    pub fn toast_ok(&self, text: impl Into<String>) {
        self.send_toast(text.into(), windui::event::ToastKind::Success);
    }

    pub fn toast_err(&self, text: impl Into<String>) {
        self.send_toast(text.into(), windui::event::ToastKind::Error);
    }

    fn send_toast(&self, text: String, kind: windui::event::ToastKind) {
        let _ = self.tx.send(UiMsg::Toast { text, kind });
    }

    /// 任务条后缀：队列里还排着几个。
    /// 记下一个刚开跑的任务；条没在跟谁时由它接手。
    fn note_running(&self, id: JobId) {
        let mut r = self.job.running.borrow_mut();
        if !r.contains(&id) {
            r.push(id);
        }
        if self.job.current.get().is_none() {
            self.job.current.set(Some(id));
        }
    }

    /// 一个任务收工：从在跑表里去掉；条正跟着它就交棒给下一个。
    /// 返回条是否还该显示。
    fn drop_running(&self, id: JobId) -> bool {
        let mut r = self.job.running.borrow_mut();
        r.retain(|x| *x != id);
        if self.job.current.get() == Some(id) {
            self.job.current.set(r.first().copied());
        }
        !r.is_empty()
    }

    fn queue_suffix(&self) -> String {
        // 排队的（还没开跑的）与并发在跑的分开说：两者含义不同，混成一个数字
        // 会让人以为"还有 3 个"是都在动。
        let running = self.job.running.borrow().len();
        let waiting = self.engine.pending().saturating_sub(self.engine.running());
        let mut s = String::new();
        if running > 1 {
            s.push_str(&format!("（另有 {} 个在跑", running - 1));
            if waiting > 0 {
                s.push_str(&format!("，{waiting} 个排队"));
            }
            s.push('）');
        } else if waiting > 0 {
            s.push_str(&format!("（队列中还有 {waiting} 个）"));
        }
        s
    }

    /// 重新读取配置文件（键位、常用目录、通用选项）。返回提示文本。
    pub fn reload_config(&self) -> String {
        use windfm_core::config::{load_toml, HotDirsConfig, KeymapConfig};
        let mut notes = Vec::new();
        {
            let (c, bad) = windfm_core::config::load_config_layered(&self.config_dir);
            notes.extend(bad);
            self.size.set_use_everything(c.size_everything);
            windfm_vfs::set_archive_extensions(c.archive_exts.clone());
            *self.config.borrow_mut() = c;
        }
        *self.colors.borrow_mut() = load_colors(&self.config_dir);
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
        let tb = load_toolbar(&self.config_dir);
        self.toolbar.set(vec![tb.items]);
        self.vbar.set(vec![tb.vertical]);
        self.apply_theme();
        if notes.is_empty() {
            "配置已重新加载".to_string()
        } else {
            notes.join("；")
        }
    }

    /// 翻转一个界面元素的显隐（Alt+数字）并写回 `config.toml`——与设置对话框同一份真相。
    /// 返回翻转后的值。
    pub fn toggle_ui(&self, which: Command) -> bool {
        let mut cfg = self.config.borrow_mut();
        let before_all = cfg.clone();
        let slot: &mut bool = match which {
            Command::ToggleToolbar => &mut cfg.show_toolbar,
            Command::ToggleDriveBar => &mut cfg.show_drive_bar,
            Command::ToggleTabBar => &mut cfg.tabs_always_show,
            Command::ToggleVbar => &mut cfg.show_vbar,
            Command::ToggleFkeyBar => &mut cfg.show_fkey_bar,
            _ => return false,
        };
        *slot = !*slot;
        let on = *slot;
        let snapshot = cfg.clone();
        drop(cfg);
        if let Err(e) =
            windfm_core::config::save_main_config(&self.config_dir, &before_all, &snapshot)
        {
            log::warn!("写回 config.toml 失败: {e}");
        }
        on
    }

    /// 重建随状态着色的外壳（工具栏图标的开关态、着色随主题）。工具栏是 `host_signal`
    /// 整条建的，重设一次同样的配置就是一次重建。
    pub fn refresh_chrome(&self) {
        let items = self.toolbar.get();
        self.toolbar.set(items);
        let v = self.vbar.get();
        self.vbar.set(v);
    }

    /// 按当前配置热切换主题（明暗 + 强调色），并重建按主题着色的外壳。
    pub fn apply_theme(&self) {
        let t = crate::theme::build(&self.config.borrow());
        if let Some(h) = self.theme.borrow().as_ref() {
            h.set(t);
        }
        self.refresh_chrome();
    }

    /// 冲突窗口被 Esc / 标题栏 × 关掉而没按按钮时，工作线程还在等回信：替用户回一个
    /// "取消"，否则任务卡死。按了按钮的路径 `conflict_reply` 已把回信取走，这里是空操作。
    pub fn conflict_abandoned(&self) {
        if let Some(tx) = self.dialogs.conflict_reply.borrow_mut().take() {
            let _ = tx.send((windfm_ops::Decision::Cancel, false));
        }
    }

    /// 这个失败换成管理员身份有没有可能做成，且有提权通道可用。
    pub fn can_elevate(&self, e: &std::io::Error, path: &Path) -> bool {
        self.admin.is_some() && windfm_ops::needs_admin(e, path)
    }

    /// 界面线程上的新建 / 改名被拒：经通道回到主窗再弹确认框。调用处多半在输入对话框
    /// 的回调里，那个窗口正在关，不能用它的 ctx 开新窗口。
    pub fn ask_elevate(&self, text: String, op: ElevatedOp) {
        let _ = self.tx.send(UiMsg::AskElevate { text, op });
    }

    /// 弹队首的"需要管理员权限"询问。已在显示或队列空时什么也不做。
    fn show_admin_ask(self: &Rc<Self>, ctx: &mut EventCtx) {
        let d = &self.dialogs;
        if d.admin_showing.get() {
            return;
        }
        let text = {
            let q = d.admin_queue.borrow();
            let Some(a) = q.front() else { return };
            let what = if a.is_dir { "文件夹" } else { "文件" };
            format!(
                "你需要提供管理员权限才能{}此{what}：\n{}",
                a.verb,
                a.path.display()
            )
        };
        d.admin_text.set(text);
        d.admin_all.set(true);
        d.admin_showing.set(true);
        crate::ui::open_need_admin(self, ctx);
    }

    /// 回答队首那条询问（"全部"由工作线程自己记住）。还有别的任务的询问在排队，
    /// 就经通道回主窗再弹下一个——这里的调用方多半在正关着的询问窗里，不能用它的 ctx。
    pub fn answer_admin(&self, decision: windfm_ops::AdminDecision) {
        let d = &self.dialogs;
        if !d.admin_showing.replace(false) {
            return;
        }
        let mut q = d.admin_queue.borrow_mut();
        let Some(first) = q.pop_front() else { return };
        let _ = first.reply.send((decision, d.admin_all.get()));
        if !q.is_empty() {
            let _ = self.tx.send(UiMsg::AdminAsk);
        }
    }

    /// 询问窗被 Esc / × 关掉：按取消任务处理，同冲突窗。按了按钮的路径已经答过，这里空操作。
    pub fn admin_abandoned(&self) {
        self.answer_admin(windfm_ops::AdminDecision::Cancel);
    }

    /// 启动时同步读首屏：第一帧就该有内容，离屏截图也才截得到东西。
    pub fn load_initial(self: &Rc<Self>, idx: usize) {
        let (path, sort) = {
            let p = self.pane(idx).borrow();
            (p.path.clone(), p.sort)
        };
        let show_hidden = self.show_hidden.get();
        let opts = self.config.borrow().match_opts();
        let result = self.vfs.list(&path, show_hidden).map(|mut v| {
            if has_parent_entry(&path) {
                v.push(Entry::parent());
            }
            sort_entries(&mut v, &sort);
            v
        });
        {
            let mut p = self.pane(idx).borrow_mut();
            match result {
                Ok(entries) => {
                    p.set_listing(entries, &opts);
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
            UiMsg::EnterDetectedArchive { pane, gen, target } => {
                let still_selected = {
                    let p = self.pane(pane).borrow();
                    p.gen == gen && p.cursor_path().as_ref() == Some(&target)
                };
                if still_selected {
                    self.navigate(pane, target, None, true);
                    ctx.mark_dirty_all();
                }
            }
            #[cfg(windows)]
            UiMsg::NativeDrop {
                sources,
                dest,
                shift,
            } => {
                ctx.mark_dirty_all();
                crate::commands::start_drop(self, ctx, sources, dest, !shift);
            }
            UiMsg::Listing {
                pane,
                gen,
                path,
                result,
                volume,
            } => {
                let opts = self.config.borrow().match_opts();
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
                            let changed = p.path != path;
                            p.path = path.clone();
                            // 换了目录，上一个目录的过滤词 / 搜索前缀不带过去
                            if changed {
                                p.clear_quick_search();
                                // 记进全局历史：在读成功之后记，打不开的路径不会混进去；
                                // 切标签、同目录刷新路径没变，也不会被误记。搜索结果不记：
                                // 它只在本次运行有效，重启后编号会重复
                                if !windfm_vfs::results::is_results(&path) {
                                    self.recent_dirs.borrow_mut().touch(&path);
                                }
                            }
                            p.set_listing(entries, &opts);
                            let pending = p.pending_cursor.take();
                            p.retain_marks();
                            match pending {
                                Some(name) if p.cursor_to_name(&name) => {}
                                // 进了别的目录又没指定停在谁上：光标回到第一项（`..`）。
                                // 沿用旧索引会停在一个毫不相干的位置——那是上个目录的行号。
                                _ if changed => p.sel.cursor = 0,
                                // 同目录刷新：名字没了就钳到末尾之内
                                _ => {
                                    if p.sel.cursor >= p.entries.len() {
                                        p.sel.cursor = p.entries.len().saturating_sub(1);
                                    }
                                }
                            }
                            p.ensure_visible = true;
                            p.volume = volume;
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
            UiMsg::Icons(batch) => {
                if self.icons.borrow_mut().deliver(batch) {
                    ctx.mark_dirty_all();
                }
            }
            UiMsg::Preview { gen, preview } => {
                // 代号对不上 = 光标早就挪开了，这是一份过期结果。
                if gen == self.preview_gen.get() {
                    crate::preview::deliver(self, preview);
                    ctx.mark_layout_dirty();
                    ctx.mark_dirty_all();
                }
            }
            UiMsg::Job(ev) => self.on_job(ctx, ev),
            UiMsg::AdminAsk => self.show_admin_ask(ctx),
            UiMsg::ElevatedDone { op, result } => crate::commands::elevated_done(self, op, result),
            UiMsg::AskElevate { text, op } => crate::ui::open_confirm(
                self,
                ctx,
                ConfirmKind::Elevate(op),
                "文件访问被拒绝",
                &text,
            ),
            UiMsg::Toast { text, kind } => match kind {
                windui::event::ToastKind::Success => ctx.toast_ok(text),
                windui::event::ToastKind::Error => ctx.toast_err(text),
                windui::event::ToastKind::Info => ctx.toast(text),
            },
            UiMsg::Reveal { pane, dir, name } => self.reveal(pane, &dir, name),
            UiMsg::Update { manual, result } => crate::update::on_result(self, ctx, manual, result),
            UiMsg::Search { gen, ev } => crate::search::on_event(self, gen, ev),
            UiMsg::Drives(drives) => {
                *self.drives.borrow_mut() = drives;
                // 所在的盘没了（U 盘被拔）：留在原地只会一直报错，退到第一个本地盘
                let fallback = self
                    .drives
                    .borrow()
                    .iter()
                    .find(|d| d.kind == windfm_shell::DriveKind::Fixed)
                    .map(|d| d.path.clone());
                for pane in 0..2 {
                    let path = self.pane(pane).borrow().path.clone();
                    let gone = !self
                        .drives
                        .borrow()
                        .iter()
                        .any(|d| path.starts_with(&d.path));
                    // 搜索结果不在任何盘上，本来就"不存在"，不能当成盘被拔掉
                    if gone && !path.exists() && !windfm_vfs::results::is_results(&path) {
                        if let Some(f) = &fallback {
                            self.navigate(pane, f.clone(), None, true);
                        }
                    }
                }
                ctx.mark_dirty_all();
            }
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
                if let Some(r) = self.job_row(id) {
                    r.state.set(JobState::Scanning);
                    r.detail.set(format!("正在扫描… 已找到 {items_found} 项"));
                }
                if kind != JobKind::CalcSize {
                    self.note_running(id);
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
                if let Some(r) = self.job_row(id) {
                    r.state.set(JobState::Running);
                    r.detail.set(format!("共 {total_items} 项"));
                }
                if kind != JobKind::CalcSize {
                    self.note_running(id);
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
                bytes_per_sec,
                eta,
                paused,
            } => {
                let frac = if total_bytes > 0 {
                    bytes_done as f32 / total_bytes as f32
                } else if total_items > 0 {
                    items_done as f32 / total_items as f32
                } else {
                    0.0
                };
                let name = current
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let pct = (frac.clamp(0.0, 1.0) * 100.0).round() as u32;
                let rate = if paused {
                    "已暂停".to_string()
                } else {
                    format!("{}/s", human_size(bytes_per_sec))
                };
                let left = match eta {
                    Some(d) if !paused => format!("  剩 {}", human_duration(d)),
                    _ => String::new(),
                };
                if let Some(r) = self.job_row(id) {
                    r.progress.set(frac.clamp(0.0, 1.0));
                    r.state.set(if paused {
                        JobState::Paused
                    } else {
                        JobState::Running
                    });
                    r.detail.set(format!(
                        "{pct}%  {items_done} / {total_items} 项  {} / {}  {rate}{left}  {name}",
                        human_size(bytes_done),
                        human_size(total_bytes)
                    ));
                }
                if self.job.current.get() == Some(id) {
                    self.job.progress.set(frac.clamp(0.0, 1.0));
                    self.job.text.set(format!(
                        "{pct}%  {items_done} / {total_items} 项  {} / {}  {rate}{left}  {name}{}",
                        human_size(bytes_done),
                        human_size(total_bytes),
                        self.queue_suffix()
                    ));
                }
            }
            JobEvent::Conflict {
                id,
                path,
                source_size,
                target_size,
                reply,
            } => {
                // 提交时就定好了怎么处理冲突（解压缩对话框里选的覆盖 / 跳过）：不问
                if let Some(d) = self.conflict_presets.borrow().get(&id) {
                    let _ = reply.send((*d, true));
                    return;
                }
                *self.dialogs.conflict_reply.borrow_mut() = Some(reply);
                self.dialogs.conflict_text.set(format!(
                    "目标已存在：\n{}\n\n源 {}，目标 {}",
                    path.display(),
                    grouped(source_size),
                    grouped(target_size)
                ));
                crate::ui::open_conflict(self, ctx);
            }
            JobEvent::NeedAdmin {
                path,
                verb,
                is_dir,
                reply,
                ..
            } => {
                self.dialogs.admin_queue.borrow_mut().push_back(AdminAsk {
                    path,
                    verb,
                    is_dir,
                    reply,
                });
                self.show_admin_ask(ctx);
            }
            JobEvent::Error { id, path, message } => {
                if let Some(r) = self.job_row(id) {
                    r.errors.set(r.errors.get() + 1);
                    r.detail.set(format!("{}: {message}", path.display()));
                }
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
                self.conflict_presets.borrow_mut().remove(&id);
                if kind == JobKind::CalcSize {
                    self.finish_size_job(ctx, id, stats);
                    return;
                }
                let clip = {
                    let mut c = self.job.clip_extract.borrow_mut();
                    if c.as_ref().is_some_and(|c| c.id == id) {
                        c.take()
                    } else {
                        None
                    }
                };
                if let Some(r) = self.job_row(id) {
                    r.state.set(if cancelled {
                        JobState::Cancelled
                    } else if errors > 0 {
                        JobState::Failed
                    } else {
                        JobState::Done
                    });
                    if !cancelled && errors == 0 {
                        r.progress.set(1.0);
                        r.detail.set("完成".into());
                    }
                }
                // 从在跑表里销账；条正跟着它就交棒给下一个在跑的。
                // 还有别的在跑 / 在排队时条不收起，下一条事件会接着更新它。
                let still = self.drop_running(id);
                if !still && self.engine.pending() <= 1 {
                    self.job.scanning.set(false);
                    self.job.visible.set(false);
                }
                // 解到临时目录是复制的手段而非用户要的操作：不进操作历史、不刷面板
                if let Some(c) = clip {
                    self.finish_clip_extract(ctx, c, cancelled, errors);
                    return;
                }
                crate::history::append(
                    &self.config_dir,
                    kind,
                    cancelled,
                    errors,
                    &sources,
                    dest_dir.as_deref(),
                );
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
                crate::preview::reload_if_showing(self, &dirs, kind);
            }
        }
    }

    /// 压缩包内条目解到临时目录完成：放上系统剪贴板，别的程序就能粘贴了。
    fn finish_clip_extract(
        &self,
        ctx: &mut EventCtx,
        c: ClipExtract,
        cancelled: bool,
        errors: usize,
    ) {
        if cancelled {
            ctx.toast("已取消解压");
        } else if errors > 0 {
            ctx.toast_err(format!("解压到临时目录时 {errors} 项出错，没有放到剪贴板"));
        } else if windfm_shell::clipboard_sequence() != c.seq {
            ctx.toast("已解压到临时目录，但剪贴板已换成别的内容，没有覆盖它");
        } else if windfm_shell::set_clipboard_files(&c.outputs, false) {
            *self.clipboard.borrow_mut() = Clipboard::default();
            ctx.toast_ok("已解压到临时目录，可以粘贴到其他程序了");
        } else {
            ctx.toast_err("系统剪贴板被占用，没能放上去");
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
        // 过滤态下那一项可能已被筛掉：直接写进全量表，换词回来时还在
        if let Some(e) = p.all_entries.iter_mut().find(|e| e.name == name) {
            e.size = Some(st.bytes);
        }
        drop(p);
        self.update_status(pane);
        ctx.mark_dirty_all();
    }

    /// 当前路径所在驱动器在 `drives` 里的下标（最长前缀匹配）。
    pub fn drive_index_of(&self, path: &Path) -> Option<usize> {
        let p = path.to_string_lossy().to_lowercase().replace('/', "\\");
        let drives = self.drives.borrow();
        let mut best: Option<(usize, usize)> = None;
        for (i, d) in drives.iter().enumerate() {
            let root = d.path.to_string_lossy().to_lowercase().replace('/', "\\");
            let root_t = root.trim_end_matches('\\');
            let hit = p == root_t
                || p.starts_with(&root)
                || (p.starts_with(root_t) && p[root_t.len()..].starts_with('\\'));
            if hit && best.is_none_or(|(_, l)| root_t.len() > l) {
                best = Some((i, root_t.len()));
            }
        }
        best.map(|(i, _)| i)
    }

    /// 循环切到上一个 / 下一个驱动器的根（Shift+← / →）。
    pub fn cycle_drive(&self, idx: usize, delta: isize) {
        let n = self.drives.borrow().len() as isize;
        if n == 0 {
            return;
        }
        let cur_path = self.pane(idx).borrow().path.clone();
        let cur = self
            .drive_index_of(&cur_path)
            .map(|i| i as isize)
            .unwrap_or(0);
        let next = (cur + delta).rem_euclid(n) as usize;
        let path = self.drives.borrow()[next].path.clone();
        self.navigate(idx, path, None, true);
    }

    /// 提交一个文件操作任务并在队列窗口里登记一行。`title` 是给人看的一句话。
    pub fn submit_job(&self, spec: JobSpec, title: String) -> JobId {
        let kind = spec.kind;
        let id = self.engine.submit(spec);
        let row = JobRow {
            id,
            kind,
            title,
            state: signal(JobState::Queued),
            progress: signal(0.0),
            detail: signal(String::new()),
            errors: signal(0),
        };
        let mut rows = self.job.rows.get();
        rows.push(row);
        // 行内那四个信号建在任何 `SignalScope` 之外，**故意不回收**。
        //
        // 回收是能做的（`SignalScope` 析构即还槽位），但代价不成比例：被回收的句柄
        // 一读就 panic（`Signal::get` 的语义），而队列窗口的行元素每帧都在读它们
        // ——`label_signal`、`Element::progress`、`visible_when` 全都是 windui 控件
        // **内部**在读，而 `src/ui/` 里没有一处用 `try_get`。也就是说要安全回收，
        // 得先让整套控件对失效信号容错。实测 1000 次任务也只漏 3 MB（每行约 200 B），
        // 拿崩溃风险换这点内存不划算。
        //
        // 真正兜底的是行数封顶：超了先丢最老的已完成行。
        const MAX_ROWS: usize = 100;
        while rows.len() > MAX_ROWS {
            match rows.iter().position(|r| r.state.get().is_finished()) {
                Some(i) => {
                    rows.remove(i);
                }
                None => break,
            }
        }
        self.job.rows.set(rows);
        id
    }

    fn job_row(&self, id: JobId) -> Option<JobRow> {
        self.job
            .rows
            .with(|v| v.iter().find(|r| r.id == id).cloned())
    }

    /// 取消一个任务（`None` = 全部未完成的）。
    pub fn cancel_jobs(&self, id: Option<JobId>) {
        match id {
            Some(id) => self.engine.cancel(id),
            // 只取消队列窗口里的行：容量计算不在窗口里、也不在"全部 N 个"里
            None => {
                let ids: Vec<JobId> = self.job.rows.with(|v| {
                    v.iter()
                        .filter(|r| !r.state.get().is_finished())
                        .map(|r| r.id)
                        .collect()
                });
                for id in ids {
                    self.engine.cancel(id);
                }
            }
        }
    }

    /// 把已完成 / 失败 / 取消的行从队列窗口清掉。
    pub fn clear_finished_jobs(&self) {
        let rows: Vec<JobRow> = self.job.rows.with(|v| {
            v.iter()
                .filter(|r| !r.state.get().is_finished())
                .cloned()
                .collect()
        });
        self.job.rows.set(rows);
    }

    /// 队列里还没完成的行数。
    pub fn active_job_count(&self) -> usize {
        self.job
            .rows
            .with(|v| v.iter().filter(|r| !r.state.get().is_finished()).count())
    }

    /// 提交一个容量计算任务并登记回写目标。
    pub fn calc_size(&self, pane: usize, name: &str) {
        let dir = self.pane(pane).borrow().path.clone();
        let target = dir.join(name);
        let id = self.engine.submit(JobSpec {
            kind: JobKind::CalcSize,
            sources: vec![target],
            dest_dir: None,
            rename: None,
        });
        self.job
            .size_jobs
            .borrow_mut()
            .push((id, pane, dir, name.to_string()));
    }

    pub fn session_snapshot(&self, window: (i32, i32)) -> crate::session_save::SessionSnapshot {
        let mut s = Session {
            active: self.active.get(),
            ratio: self.ratio.get(),
            show_hidden: self.show_hidden.get(),
            quick_view: self.quick_view.get(),
            tree_show: self.show_tree.get(),
            tree_ratio: self.tree_ratio.get(),
            window_w: window.0,
            window_h: window.1,
            search_history: self.search.history.borrow().clone(),
            ..Session::default()
        };
        for i in 0..2 {
            let p = self.pane(i).borrow();
            s.panes[i].path = p.path.clone();
            let locks = self.tab_locks(i);
            s.panes[i].tabs = self.tab_paths(i);
            s.panes[i].locked = locks.iter().map(|l| l.is_locked()).collect();
            s.panes[i].roam = locks.iter().map(|l| *l == TabLock::Roam).collect();
            s.panes[i].names = self.tab_names(i);
            s.panes[i].tab = self.cur_tab[i].get();
            s.panes[i].sort = p.sort;
            s.panes[i].column_widths = p
                .columns
                .iter()
                .map(|c| (c.id.id().to_string(), c.width))
                .collect();
            s.panes[i].columns = p.columns.iter().map(|c| c.id.id().to_string()).collect();
            s.panes[i].view = p.view.id().to_string();
            s.panes[i].views = self.tab_views(i);
        }
        crate::session_save::SessionSnapshot {
            session: s,
            roam_homes: [self.tab_session_homes(0), self.tab_session_homes(1)],
        }
    }

    #[cfg(test)]
    pub fn session(&self, window: (i32, i32)) -> Session {
        self.session_snapshot(window).into_session()
    }

    /// 换这一栏的视图模式。
    ///
    /// 换模式会改变"一屏能看见多少项"，光标很可能因此跑到视口外，所以顺带请求一次
    /// 滚动归位；布局也必须重算（内容高度变了，滚动条量程跟着变）。
    pub fn set_view(&self, pane: usize, mode: crate::view::ViewMode) {
        {
            let mut p = self.pane(pane).borrow_mut();
            if p.view == mode {
                return;
            }
            p.view = mode;
            p.ensure_visible = true;
        }
    }

    /// 常用目录菜单的完整结构：用户自己的项 + 内置系统目录。
    ///
    /// 每次现算而不缓存：这张表最多几十项，而缓存要处理"用户刚加了一项"与
    /// "U 盘插上了"两种失效，代价远高于重算。
    pub fn hotdirs_tree(&self) -> Vec<windfm_core::HotNode> {
        windfm_core::config::HotDirsConfig {
            dirs: self.hotdirs.borrow().clone(),
        }
        .menu_tree()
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
fn load_toolbar(dir: &Path) -> windfm_core::config::ToolbarConfig {
    use windfm_core::config::ToolbarConfig;
    match windfm_core::config::load_toml::<ToolbarConfig>(&dir.join("toolbar.toml")) {
        Ok(mut t) => {
            // 两条各自缺省：只写了顶部工具栏的文件不该把中间快捷栏弄没
            if t.items.is_empty() {
                t.items = ToolbarConfig::default().items;
            }
            if t.vertical.is_empty() {
                t.vertical = ToolbarConfig::default_vertical();
            }
            t
        }
        Err(e) => {
            eprintln!("[windfm] {e}，使用默认工具栏");
            ToolbarConfig::default()
        }
    }
}

/// `colors.toml`：没有就写出一份预置规则（用户看得见、改得动），解析失败用预置并提示。
fn load_colors(dir: &Path) -> windfm_core::colors::ColorsConfig {
    use windfm_core::colors::ColorsConfig;
    let path = dir.join("colors.toml");
    if !path.exists() {
        let c = ColorsConfig::defaults();
        if let Err(e) = windfm_core::config::save_toml(&path, &c) {
            eprintln!("[windfm] 写 colors.toml 失败: {e}");
        }
        return c;
    }
    match windfm_core::config::load_toml::<ColorsConfig>(&path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[windfm] {e}，使用预置着色规则");
            ColorsConfig::defaults()
        }
    }
}

/// 列表首行要不要 `..`：根目录没有上级；搜索结果的虚拟目录也没有（上级键改作后退）。
fn has_parent_entry(p: &Path) -> bool {
    p.parent().is_some() && !windfm_vfs::results::is_results(p)
}

/// 标签标题：目录名，根目录用盘符 / `/`，搜索结果用它的名字。
pub(crate) fn tab_title(p: &Path) -> String {
    if windfm_vfs::results::is_results(p) {
        return windfm_vfs::results::label(p).unwrap_or_else(|| "搜索结果".into());
    }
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
    /// 拖动时指针下的标签：(面板, 标签下标)。单栏模式下藏起来的那一栏不算。
    pub fn drag_tab_at(&self, pos: Point) -> Option<(usize, usize)> {
        (0..2)
            .filter(|&i| !self.single_layout.get() || i == self.active.get())
            .find_map(|i| {
                self.tab_rects[i]
                    .borrow()
                    .iter()
                    .find(|(r, _)| r.contains(pos))
                    .map(|&(_, k)| (i, k))
            })
    }

    pub fn drag_viewports(&self, ctx: &mut EventCtx) -> DragViewports {
        std::array::from_fn(|i| {
            if self.single_layout.get() && i != self.active.get() {
                return None;
            }
            // 被预览盖住的那一栏：它的列表节点隐藏着，布局停在上次可见时的位置——恰好
            // 就是预览此刻所在的那块。不跳过的话，落在预览上会被当成放进那一栏的目录
            if self.preview_pane() == Some(i) {
                return None;
            }
            let id = self.pane_nodes[i].get()?;
            let tree = ctx.tree_mut();
            let node = tree.get(id)?;
            // 节点里的 bounds 是相对父节点的，落点判定要窗口坐标
            let body_top = tree.abs_bounds(id).y;
            // 落区是滚动容器的可见矩形，不是正文内容矩形（内容可能比视口矮或高）
            let mut cur = node.parent;
            while let Some(pid) = cur {
                let p = tree.get(pid)?;
                if matches!(p.layout, windui::core::Layout::Scroll) {
                    return Some((tree.abs_bounds(pid), body_top));
                }
                cur = p.parent;
            }
            None
        })
    }

    pub fn drag_target_at(
        &self,
        viewports: DragViewports,
        pos: Point,
    ) -> Option<(usize, Option<usize>, Rect)> {
        for (i, viewport) in viewports.into_iter().enumerate() {
            let Some((vp, body_top)) = viewport else {
                continue;
            };
            if vp.w <= 0 || !vp.contains(pos) {
                continue;
            }
            // 命中要按这一栏当前的视图几何算：图标模式下一行有好几个格子
            let row = {
                let p = self.pane(i).borrow();
                crate::view::Grid::new(p.view, p.entries.len(), vp.w)
                    .index_at(pos.x - vp.x, pos.y - body_top)
            };
            return Some((i, row.filter(|_| pos.y >= body_top), vp));
        }
        None
    }
}

/// 两栏的可见落区与列表正文起点，原生拖放回调可以据此命中，无须重入控件树。
pub type DragViewports = [Option<(Rect, i32)>; 2];

/// 恢复会话时允许真实目录、压缩包根和仍然存在的包内目录。
fn restorable_dir(vfs: &dyn windfm_vfs::Vfs, path: &Path) -> bool {
    if path.is_dir() {
        return true;
    }
    let Some(archive) = path.ancestors().find(|ancestor| ancestor.is_file()) else {
        return false;
    };
    windfm_vfs::probe_archive(archive).is_ok_and(|format| format.is_some())
        && (archive == path || vfs.metadata(path).is_ok_and(|meta| meta.is_dir))
}

/// 全局历史目录的存档位置。
pub fn recent_dirs_path(config_dir: &Path) -> PathBuf {
    config_dir.join("state").join("recent_dirs.toml")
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
