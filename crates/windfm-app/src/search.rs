//! 搜索文件窗口（Alt+F7 / Ctrl+F）：**非模态**，开着时文件栏照常可操作。
//!
//! - 引擎：自动 / Everything / 遍历。自动 = Everything 在跑、且范围不在网络位置时借它
//!   的索引，否则自己遍历（局域网共享、Everything 没索引的盘）。
//! - 边搜边出：后台线程按批经 `UiMsg::Search` 把命中送回 UI 线程追加，带进度与停止。
//!   每次搜索一个代号，旧搜索的迟到消息对不上代号就丢掉。
//! - 搜索状态（条件、结果、进度）挂在 `AppCtx` 上而不是窗口闭包里：后台线程的消息
//!   要有个固定的收件人；关掉窗口再打开，上一次的结果也还在。
//! - 点一项选中，双击 / Enter 在**活动栏**里定位到它，窗口不关，可以接着点下一个。
//!
//! 「结果送到面板」预留：全部命中原样留在 [`SearchState::hits`] 里，将来做成虚拟目录时
//! 直接取用。

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use windui::core::{EventCtx, Layout, Widget};
use windui::event::{CursorShape, Event as UiEvent, Key, MenuItem, MouseButton, PointerKind};
use windui::geometry::{Point, Rect, Size};
use windui::prelude::*;
use windui::render::{Canvas, Paint};
use windui::spec::Align as TextAlign;
use windui::style::Style;
use windui::text::{TextEngine, TextStyle};

use windfm_core::format::human_size;
use windfm_size::content::{ContentQuery, TextEncoding};
use windfm_size::search::{AttrFilter, Event, Hit, KindFilter, MatchMode, Query, Scope, Source};

use crate::app::{AppCtx, UiMsg};

/// 一次搜索最多收多少条：再多就该换个更具体的条件了。
const MAX_HITS: usize = 5000;

/// 引擎选项（与分段控件的顺序一致）。
const ENGINES: [&str; 3] = ["自动", "Everything", "遍历"];
const KINDS: [&str; 3] = ["全部", "文件", "目录"];
/// 修改时间怎么限：下标即 [`SearchState::time_mode`]。
const TIME_MODES: [&str; 3] = ["不限", "不早于", "区间"];
/// 「不早于 N 个……之前」的单位与秒数（月按 30 天、年按 365 天）。
const TIME_UNITS: [(&str, u64); 6] = [
    ("分钟", 60),
    ("小时", 3600),
    ("天", 86400),
    ("周", 7 * 86400),
    ("月", 30 * 86400),
    ("年", 365 * 86400),
];
/// 查找文本的选项（与 [`SearchState::grep_opts`] 的下标一致）。
const GREP_OPTS: [&str; 6] = [
    "区分大小写",
    "全字匹配",
    "正则",
    "十六进制",
    "不包含此文本",
    "Office 文档",
];
const G_CASE: usize = 0;
const G_WORD: usize = 1;
const G_REGEX: usize = 2;
const G_HEX: usize = 3;
const G_INVERT: usize = 4;
const G_OFFICE: usize = 5;
/// 查找文本按什么编码解（下标即 [`SearchState::grep_enc`]）。
const GREP_ENCODINGS: [&str; 4] = ["自动识别", "UTF-8", "UTF-16", "ANSI"];
/// 属性筛选的三态：下标 0 不限 / 1 是 / 2 否。
const TRI: [&str; 3] = ["不限", "是", "否"];
const DEFAULT_EXCLUDES: &str = ".git, node_modules, $RECYCLE.BIN, System Volume Information";
/// 搜索词历史留几条。
const HISTORY_MAX: usize = 20;

/// 搜索窗的全部状态。表单信号常驻，窗口重开时条件与结果都还在。
pub struct SearchState {
    pub query: Signal<String>,
    /// 位置：一个或几个目录，`;` 分隔，相对路径按活动栏当前目录算。空 = 全盘。
    pub location: Signal<String>,
    /// 只在活动栏的标记项里搜（标记的目录往下搜，标记的文件逐个核对），不看位置。
    pub only_marked: Signal<bool>,
    pub engine: Signal<usize>,
    /// 名字按正则匹配（否则是 TC 的掩码写法）。
    pub regex: Signal<bool>,
    pub case: Signal<bool>,
    pub kind: Signal<usize>,
    pub hidden: Signal<bool>,
    pub size_min: Signal<String>,
    pub size_max: Signal<String>,
    /// 修改时间：[`TIME_MODES`] 的下标。
    pub time_mode: Signal<usize>,
    /// 「不早于」的数量与单位（[`TIME_UNITS`] 的下标）。
    pub time_n: Signal<String>,
    pub time_unit: Signal<usize>,
    /// 日期区间的两端，`YYYY-MM-DD`；空 = 那一端不限。
    pub date_from: Signal<String>,
    pub date_to: Signal<String>,
    /// 属性筛选：只读、隐藏、系统、存档，各是 [`TRI`] 的下标。
    pub attrs: [Signal<usize>; 4],
    /// 查找文本（按文件内容找）：开关、文本、各选项（[`GREP_OPTS`]）、编码（[`GREP_ENCODINGS`]）。
    pub grep_on: Signal<bool>,
    pub grep_text: Signal<String>,
    pub grep_opts: [Signal<bool>; 6],
    pub grep_enc: Signal<usize>,
    pub excludes: Signal<String>,
    /// 最大深度；0 = 不限。
    pub depth: Signal<f64>,
    pub show_opts: Signal<bool>,

    pub rows: Signal<Vec<Row>>,
    pub sel: Signal<usize>,
    pub running: Signal<bool>,
    pub status: Signal<String>,
    /// 正在看的目录（运行中才有）。
    pub current: Signal<String>,

    gen: Cell<u64>,
    cancel: RefCell<Option<Arc<AtomicBool>>>,
    started: Cell<Option<Instant>>,
    /// (目录数, 条目数, 读过内容的文件数)。
    progress: Cell<(u64, u64, u64)>,
    /// 本次搜索的全部命中，按发现顺序。预留给「送到面板」。
    pub hits: RefCell<Vec<Hit>>,
    /// 上次开始搜索时的条件（[`SearchState::form_key`]）：Enter 时条件没变就改为定位。
    last_key: RefCell<String>,
    /// 搜过的词，新的在前。随会话保存。
    pub history: RefCell<Vec<String>>,
    /// 结果按哪一列排（[`columns`] 的下标）、是否倒序；`None` = 发现顺序。
    pub sort: Cell<Option<(usize, bool)>>,
    /// Shift 范围选的起点。
    anchor: Cell<usize>,
}

impl SearchState {
    pub fn new() -> Self {
        Self {
            query: signal(String::new()),
            location: signal(String::new()),
            only_marked: signal(false),
            engine: signal(0),
            regex: signal(false),
            case: signal(false),
            kind: signal(0),
            hidden: signal(true),
            size_min: signal(String::new()),
            size_max: signal(String::new()),
            time_mode: signal(0),
            time_n: signal("7".to_string()),
            time_unit: signal(2),
            date_from: signal(String::new()),
            date_to: signal(String::new()),
            attrs: [signal(0), signal(0), signal(0), signal(0)],
            grep_on: signal(false),
            grep_text: signal(String::new()),
            // Office 文档默认也找：在 docx 里找字是最常见的用法之一
            grep_opts: [
                signal(false),
                signal(false),
                signal(false),
                signal(false),
                signal(false),
                signal(true),
            ],
            grep_enc: signal(0),
            excludes: signal(DEFAULT_EXCLUDES.to_string()),
            depth: signal(0.0),
            show_opts: signal(false),
            rows: signal(Vec::new()),
            sel: signal(0),
            running: signal(false),
            status: signal("输入文件名的一部分，Enter 搜索".to_string()),
            current: signal(String::new()),
            gen: Cell::new(0),
            cancel: RefCell::new(None),
            started: Cell::new(None),
            progress: Cell::new((0, 0, 0)),
            hits: RefCell::new(Vec::new()),
            last_key: RefCell::new(String::new()),
            history: RefCell::new(Vec::new()),
            sort: Cell::new(None),
            anchor: Cell::new(0),
        }
    }

    pub fn with_history(history: Vec<String>) -> Self {
        let st = Self::new();
        *st.history.borrow_mut() = history;
        st
    }

    /// 把这个词记进历史：挪到最前，去重，限长。
    fn remember(&self, word: &str) {
        let word = word.trim();
        if word.is_empty() {
            return;
        }
        let mut h = self.history.borrow_mut();
        h.retain(|w| w != word);
        h.insert(0, word.to_string());
        h.truncate(HISTORY_MAX);
    }

    /// 表单此刻的全部条件拼成一个键（范围按活动栏路径算，由调用方带进来）。
    /// `here` 只在它影响范围时才进键（仅搜标记项、位置里有相对路径）：否则 Enter 定位
    /// 让活动栏换了目录，下一次 Enter 就因"条件变了"而重搜，结果全没了。
    fn form_key(&self, here: &Path) -> String {
        let scope = if self.only_marked.get() {
            here.display().to_string()
        } else {
            format!("{:?}", parse_location(&self.location.get(), here))
        };
        [
            self.query.get().trim().to_string(),
            self.location.get().trim().to_string(),
            self.only_marked.get().to_string(),
            self.engine.get().to_string(),
            self.regex.get().to_string(),
            self.case.get().to_string(),
            self.kind.get().to_string(),
            self.hidden.get().to_string(),
            self.size_min.get(),
            self.size_max.get(),
            self.time_mode.get().to_string(),
            self.time_n.get(),
            self.time_unit.get().to_string(),
            self.date_from.get(),
            self.date_to.get(),
            format!("{:?}", self.attrs.map(|a| a.get())),
            format!(
                "{}/{}/{:?}/{}",
                self.grep_on.get(),
                self.grep_text.get(),
                self.grep_opts.map(|o| o.get()),
                self.grep_enc.get()
            ),
            self.excludes.get(),
            self.depth.get().to_string(),
            scope,
        ]
        .join("|")
    }

    /// 停掉正在跑的搜索（没有就什么也不做）。
    pub fn stop(&self) {
        if let Some(c) = self.cancel.borrow().as_ref() {
            c.store(true, Ordering::Relaxed);
        }
    }
}

impl Default for SearchState {
    fn default() -> Self {
        Self::new()
    }
}

/// 结果列表的一行：命中 + 预先格式化好的显示文字（画的时候不再格式化）。
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub hit: Hit,
    /// 被标记（多选）。跟着行走，排序后不乱。
    pub marked: bool,
    name: String,
    dir: String,
    size: String,
    time: String,
}

impl Row {
    fn new(hit: Hit, date_fmt: &str) -> Self {
        let name = hit
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| hit.path.display().to_string());
        let dir = hit
            .path
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let size = if hit.is_dir {
            String::new()
        } else {
            human_size(hit.size)
        };
        let time = hit
            .modified
            .map(|t| windfm_core::format::format_time(t, date_fmt))
            .unwrap_or_default();
        Self {
            hit,
            marked: false,
            name,
            dir,
            size,
            time,
        }
    }
}

pub fn open(app: &Rc<AppCtx>, ctx: &mut EventCtx) {
    // 每次打开，位置都从活动栏当前目录起（TC 也是这样）；要别处再改。活动栏正显示
    // 搜索结果时它不是目录，位置沿用上一次的
    if let Some(here) = real_dir(app) {
        app.search.location.set(here.display().to_string());
    }
    // 面板上已经打了快速搜索的字再按 Ctrl+F：把那几个字带进来直接搜子树，
    // "当前目录里没有、那就往下找"一气呵成。
    let initial = app.pane(app.active_pane()).borrow().quick_search.clone();
    if !initial.trim().is_empty() {
        app.search.query.set(initial);
        start(app);
    }
    let app2 = app.clone();
    let app_key = app.clone();
    ctx.open_window(
        Window::new("搜索文件", 860, 600)
            .icon(crate::svg_icons::window_icon())
            .resizable(true)
            .centered(true)
            .single("windfm.search")
            .on_shortcut(move |_sc, ev| on_window_key(&app_key, &ev))
            .content(move || content(app2)),
    );
}

/// 解析大小输入：`1500`、`10K`、`2.5M`、`1G`（不分大小写，可带 `B`）。空 = 不限。
fn parse_size(s: &str) -> Result<Option<u64>, String> {
    let t = s.trim().to_uppercase();
    let t = t.trim_end_matches('B');
    if t.is_empty() {
        return Ok(None);
    }
    let (num, mul) = match t.chars().last() {
        Some('K') => (&t[..t.len() - 1], 1u64 << 10),
        Some('M') => (&t[..t.len() - 1], 1 << 20),
        Some('G') => (&t[..t.len() - 1], 1 << 30),
        Some('T') => (&t[..t.len() - 1], 1 << 40),
        _ => (t, 1),
    };
    let v: f64 = num
        .trim()
        .parse()
        .map_err(|_| format!("大小写成 10K、2.5M、1G 这样：「{}」看不懂", s.trim()))?;
    if v < 0.0 {
        return Err("大小不能是负数".into());
    }
    Ok(Some((v * mul as f64) as u64))
}

/// 解析日期 `2026-01-31`（也认 `/` 和 `.` 分隔）。`end` 为真取当天最后一刻，否则取零点，
/// 都按本地时区。空 = 不限。
fn parse_date(s: &str, end: bool) -> Result<Option<SystemTime>, String> {
    use chrono::{Local, NaiveDate, NaiveTime, TimeZone};
    let t = s.trim();
    if t.is_empty() {
        return Ok(None);
    }
    let d = ["%Y-%m-%d", "%Y/%m/%d", "%Y.%m.%d"]
        .iter()
        .find_map(|f| NaiveDate::parse_from_str(t, f).ok())
        .ok_or_else(|| format!("日期写成 2026-01-31 这样：「{t}」看不懂"))?;
    let time = if end {
        NaiveTime::from_hms_milli_opt(23, 59, 59, 999)
    } else {
        NaiveTime::from_hms_opt(0, 0, 0)
    }
    .expect("合法的时刻");
    let local = Local
        .from_local_datetime(&d.and_time(time))
        .earliest()
        .ok_or_else(|| format!("本地时间里没有「{t}」这一刻"))?;
    Ok(Some(local.into()))
}

/// 修改时间的上下界。
fn time_bounds(st: &SearchState) -> Result<(Option<SystemTime>, Option<SystemTime>), String> {
    match st.time_mode.get() {
        1 => {
            let n: u64 = st
                .time_n
                .get()
                .trim()
                .parse()
                .map_err(|_| "「不早于」要填一个整数".to_string())?;
            let unit = TIME_UNITS.get(st.time_unit.get()).map_or(86400, |u| u.1);
            let ago = Duration::from_secs(n.saturating_mul(unit));
            Ok((SystemTime::now().checked_sub(ago), None))
        }
        2 => {
            let from = parse_date(&st.date_from.get(), false)?;
            let to = parse_date(&st.date_to.get(), true)?;
            if let (Some(a), Some(b)) = (from, to) {
                if a > b {
                    return Err("起始日期比结束日期还晚".into());
                }
            }
            Ok((from, to))
        }
        _ => Ok((None, None)),
    }
}

fn attr_filter(st: &SearchState) -> AttrFilter {
    let tri = |i: usize| match st.attrs[i].get() {
        1 => Some(true),
        2 => Some(false),
        _ => None,
    };
    AttrFilter {
        readonly: tri(0),
        hidden: tri(1),
        system: tri(2),
        archive: tri(3),
    }
}

/// 查找文本的条件；没勾「查找文本」时为 `None`。
fn content_query(st: &SearchState) -> Result<Option<ContentQuery>, String> {
    if !st.grep_on.get() {
        return Ok(None);
    }
    let text = st.grep_text.get();
    if text.is_empty() {
        return Err("勾了「查找文本」，但要找的文字是空的".into());
    }
    let opt = |i: usize| st.grep_opts[i].get();
    Ok(Some(ContentQuery {
        text,
        case_sensitive: opt(G_CASE),
        whole_word: opt(G_WORD),
        regex: opt(G_REGEX),
        hex: opt(G_HEX),
        invert: opt(G_INVERT),
        encoding: match st.grep_enc.get() {
            1 => TextEncoding::Utf8,
            2 => TextEncoding::Utf16,
            3 => TextEncoding::Ansi,
            _ => TextEncoding::Auto,
        },
        office: opt(G_OFFICE),
    }))
}

/// 由表单拼出查询条件。
fn build_query(st: &SearchState) -> Result<Query, String> {
    let size_min = parse_size(&st.size_min.get())?;
    let size_max = parse_size(&st.size_max.get())?;
    if let (Some(a), Some(b)) = (size_min, size_max) {
        if a > b {
            return Err("大小下限比上限还大".into());
        }
    }
    let (modified_after, modified_before) = time_bounds(st)?;
    let depth = st.depth.get().round() as u32;
    Ok(Query {
        pattern: st.query.get().trim().to_string(),
        mode: if st.regex.get() {
            MatchMode::Regex
        } else {
            MatchMode::Mask
        },
        case_sensitive: st.case.get(),
        kind: match st.kind.get() {
            1 => KindFilter::Files,
            2 => KindFilter::Dirs,
            _ => KindFilter::Any,
        },
        include_hidden: st.hidden.get(),
        size_min,
        size_max,
        modified_after,
        modified_before,
        attrs: attr_filter(st),
        excludes: st
            .excludes
            .get()
            .split([',', ';', '，', '；'])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        max_depth: (depth > 0).then_some(depth),
        max_hits: MAX_HITS,
        content: content_query(st)?,
    })
}

/// 拆位置输入：`;` 分隔，可带引号；相对路径按 `here` 补全。
fn parse_location(s: &str, here: &Path) -> Result<Vec<PathBuf>, String> {
    let results = windfm_vfs::results::is_results(here);
    split_location(s)
        .into_iter()
        .map(|p| {
            let p = PathBuf::from(p);
            if results && p.is_relative() {
                Err(format!(
                    "活动栏正显示搜索结果，相对路径「{}」没有基准目录",
                    p.display()
                ))
            } else {
                Ok(here.join(p))
            }
        })
        .collect()
}

/// 按 `;` 拆位置，引号里的 `;` 不算（目录名里可以有分号）。
fn split_location(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in s.chars() {
        match c {
            '"' => quoted = !quoted,
            ';' | '；' if !quoted => out.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    out.push(cur);
    out.into_iter()
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

/// 活动栏当前目录；正显示搜索结果（不是真实目录）时为 `None`。
fn real_dir(app: &AppCtx) -> Option<PathBuf> {
    let p = app.pane(app.active_pane()).borrow().path.clone();
    (!windfm_vfs::results::is_results(&p)).then_some(p)
}

/// 由表单定这次搜哪里。
fn resolve_scope(app: &AppCtx, here: &Path) -> Result<Scope, String> {
    let st = &app.search;
    if !st.only_marked.get() {
        let dirs = parse_location(&st.location.get(), here)?;
        return Ok(if dirs.is_empty() {
            Scope::All
        } else {
            Scope::dirs(dirs)
        });
    }
    let p = app.pane(app.active_pane()).borrow();
    let names = p.sel.marked_in_order(&p.entries);
    if names.is_empty() {
        return Err("活动栏里没有标记项".into());
    }
    let (mut dirs, mut files) = (Vec::new(), Vec::new());
    for n in names {
        let Some(e) = p.entries.iter().find(|e| e.name == n) else {
            continue;
        };
        let path = p.path.join(&e.name);
        if matches!(e.kind, windfm_core::EntryKind::Dir) {
            dirs.push(path);
        } else {
            files.push(path);
        }
    }
    Ok(Scope::Paths { dirs, files })
}

/// 范围是否在网络位置上（UNC 路径或映射的网络盘）——Everything 一般不索引这些。
fn is_remote(app: &AppCtx, p: &Path) -> bool {
    p.to_string_lossy().starts_with(r"\\")
        || app
            .drives
            .borrow()
            .iter()
            .any(|d| d.kind == windfm_shell::DriveKind::Network && p.starts_with(&d.path))
}

/// 按引擎选项与范围定这次走哪条路。
fn pick_source(app: &AppCtx, scope: &Scope) -> Source {
    match app.search.engine.get() {
        1 => Source::Everything,
        2 => Source::Walk,
        _ => {
            let allowed = app.config.borrow().size_everything;
            let remote = match scope {
                Scope::All => false,
                Scope::Paths { dirs, files } => dirs.iter().chain(files).any(|d| is_remote(app, d)),
            };
            if allowed && !remote {
                Source::Everything
            } else {
                Source::Walk
            }
        }
    }
}

/// 按表单开始一次新搜索（正在跑的那次先停掉）。
pub fn start(app: &Rc<AppCtx>) {
    let st = &app.search;
    st.stop();
    let q = match build_query(st) {
        Ok(q) => q,
        Err(e) => {
            st.status.set(e);
            return;
        }
    };
    if q.pattern.is_empty()
        && q.size_min.is_none()
        && q.size_max.is_none()
        && q.modified_after.is_none()
        && q.modified_before.is_none()
        && q.attrs == AttrFilter::default()
        && q.content.is_none()
    {
        st.status
            .set("输入文件名的一部分；也可以只按大小、修改时间、属性或文件内容找".into());
        return;
    }
    let here = app.pane(app.active_pane()).borrow().path.clone();
    let scope = match resolve_scope(app, &here) {
        Ok(s) => s,
        Err(e) => {
            st.status.set(e);
            return;
        }
    };
    st.remember(&q.pattern);
    *st.last_key.borrow_mut() = st.form_key(&here);
    let source = pick_source(app, &scope);
    let gen = st.gen.get() + 1;
    st.gen.set(gen);
    let cancel = Arc::new(AtomicBool::new(false));
    *st.cancel.borrow_mut() = Some(cancel.clone());
    st.started.set(Some(Instant::now()));
    st.progress.set((0, 0, 0));
    st.hits.borrow_mut().clear();
    st.rows.set(Vec::new());
    st.sel.set(0);
    st.anchor.set(0);
    st.running.set(true);
    st.current.set(String::new());
    st.status.set(match source {
        Source::Everything => "正在问 Everything…".into(),
        Source::Walk => "正在遍历…".into(),
    });
    let tx = app.tx.clone();
    std::thread::Builder::new()
        .name("windfm-search".into())
        .spawn(move || {
            let mut sink = |ev| {
                let _ = tx.send(UiMsg::Search { gen, ev });
            };
            // 位置是手打的，写错了要明说，别默默搜出零条（在后台查：网络路径可能要等）
            if let Scope::Paths { dirs, .. } = &scope {
                if let Some(d) = dirs.iter().find(|d| !d.is_dir()) {
                    sink(Event::Done {
                        source,
                        truncated: false,
                        cancelled: false,
                        error: Some(format!("位置不是一个能进入的目录：{}", d.display())),
                    });
                    return;
                }
            }
            windfm_size::search::run(&scope, &q, source, &cancel, &mut sink);
        })
        .ok();
}

/// 后台线程送回的一条消息，在 UI 线程上落地。代号对不上（已经开始了新的搜索）就丢掉。
pub fn on_event(app: &AppCtx, gen: u64, ev: Event) {
    let st = &app.search;
    if gen != st.gen.get() {
        return;
    }
    let elapsed = st.started.get().map(|t| t.elapsed()).unwrap_or_default();
    match ev {
        Event::Hits(hits) => {
            let fmt = app.config.borrow().date_format.clone();
            let new: Vec<Row> = hits.iter().cloned().map(|h| Row::new(h, &fmt)).collect();
            st.hits.borrow_mut().extend(hits);
            st.rows.update(|v| v.extend(new));
            resort(st);
            st.status.set(running_text(st, elapsed));
        }
        Event::Progress {
            dirs,
            entries,
            scanned,
            current,
        } => {
            st.progress.set((dirs, entries, scanned));
            if st.running.get() {
                st.current.set(current.display().to_string());
                st.status.set(running_text(st, elapsed));
            }
        }
        Event::Done {
            source,
            truncated,
            cancelled,
            error,
        } => {
            st.running.set(false);
            st.current.set(String::new());
            *st.cancel.borrow_mut() = None;
            if let Some(e) = error {
                st.status.set(e);
                return;
            }
            let n = st.rows.with(|v| v.len());
            let src = match source {
                Source::Everything => "Everything".to_string(),
                Source::Walk => {
                    let (dirs, _, _) = st.progress.get();
                    format!("遍历 {dirs} 个目录")
                }
            };
            let (_, _, scanned) = st.progress.get();
            let src = if scanned > 0 {
                format!("{src}、读 {scanned} 个文件")
            } else {
                src
            };
            let mut s = format!("{n} 项 · {src} · 用时 {}", fmt_elapsed(elapsed));
            if cancelled {
                s.push_str(" · 已停止");
            } else if truncated {
                s.push_str(&format!(" · 已到上限 {MAX_HITS} 条，结果不完整"));
            }
            st.status.set(s);
        }
    }
}

fn running_text(st: &SearchState, elapsed: Duration) -> String {
    let n = st.rows.with(|v| v.len());
    let (dirs, entries, scanned) = st.progress.get();
    let read = if scanned > 0 {
        format!("、读 {scanned} 个文件")
    } else {
        String::new()
    };
    if dirs == 0 && entries == 0 {
        format!("正在搜索… 命中 {n}{read} · {}", fmt_elapsed(elapsed))
    } else if dirs == 0 {
        format!(
            "正在搜索… 候选 {entries} 个{read} · 命中 {n} · {}",
            fmt_elapsed(elapsed)
        )
    } else {
        format!(
            "正在搜索… 已看 {dirs} 个目录、{entries} 项{read} · 命中 {n} · {}",
            fmt_elapsed(elapsed)
        )
    }
}

fn fmt_elapsed(d: Duration) -> String {
    if d < Duration::from_secs(1) {
        format!("{} ms", d.as_millis())
    } else {
        format!("{:.1} s", d.as_secs_f32())
    }
}

/// 在活动栏里定位到这一项：进它所在的目录，光标落在它上面。窗口不关。
fn go_to(app: &Rc<AppCtx>, row: &Row) {
    let pane = app.active_pane();
    let Some(parent) = row.hit.path.parent() else {
        return;
    };
    app.navigate(pane, parent.to_path_buf(), Some(row.name.clone()), true);
}

/// 按列排：名称、所在目录（同目录再按名称）、大小、修改时间。稳定排序，相同的保持发现顺序。
fn sort_rows(rows: &mut [Row], col: usize, desc: bool) {
    use windfm_core::natural_cmp;
    rows.sort_by(|a, b| {
        let o = match col {
            1 => natural_cmp(&a.dir, &b.dir).then_with(|| natural_cmp(&a.name, &b.name)),
            2 => a.hit.size.cmp(&b.hit.size),
            3 => a.hit.modified.cmp(&b.hit.modified),
            _ => natural_cmp(&a.name, &b.name),
        };
        if desc {
            o.reverse()
        } else {
            o
        }
    });
}

/// 按当前排序重排（没排序就不动），光标跟着原来那一项。
fn resort(st: &SearchState) {
    let Some((col, desc)) = st.sort.get() else {
        return;
    };
    // 光标与 Shift 范围选的起点各自按路径跟着原来那一项走（边搜边出时这里每批都会进来，
    // 起点要是被改成光标，两次 Shift+点之间来一批结果，范围就错了）
    let path_at = |i: usize| st.rows.with(|v| v.get(i).map(|r| r.hit.path.clone()));
    let (cur, anchor) = (path_at(st.sel.get()), path_at(st.anchor.get()));
    st.rows.update(|v| sort_rows(v, col, desc));
    let index_of = |p: &PathBuf| st.rows.with(|v| v.iter().position(|r| &r.hit.path == p));
    if let Some(i) = cur.as_ref().and_then(index_of) {
        st.sel.set(i);
    }
    if let Some(i) = anchor.as_ref().and_then(index_of) {
        st.anchor.set(i);
    }
}

/// 点表头：换列从升序起（修改时间从新到旧起），同一列再点翻转。
fn sort_by_column(st: &SearchState, col: usize) {
    let next = match st.sort.get() {
        Some((c, desc)) if c == col => (col, !desc),
        _ => (col, col == 3),
    };
    st.sort.set(Some(next));
    resort(st);
}

/// 要操作的那些项：有标记用标记，否则用光标所在的一项（与面板的 F5/F8 同一口径）。
fn target_rows(st: &SearchState) -> Vec<Row> {
    st.rows.with(|v| {
        let marked: Vec<Row> = v.iter().filter(|r| r.marked).cloned().collect();
        if marked.is_empty() {
            v.get(st.sel.get()).cloned().into_iter().collect()
        } else {
            marked
        }
    })
}

fn marked_count(st: &SearchState) -> usize {
    st.rows.with(|v| v.iter().filter(|r| r.marked).count())
}

/// 鼠标点到第 `i` 行：Ctrl 切换这一项的标记，Shift 从起点到这里整段标记，都不按就只移光标
/// 并清掉标记（资源管理器的口径）。
fn click_row(st: &SearchState, i: usize, ctrl: bool, shift: bool) {
    if shift {
        let a = st.anchor.get();
        let (lo, hi) = (a.min(i), a.max(i));
        st.rows.update(|v| {
            for (k, r) in v.iter_mut().enumerate() {
                r.marked = (lo..=hi).contains(&k);
            }
        });
    } else if ctrl {
        let sel = st.sel.get();
        st.rows.update(|v| {
            // 头一次 Ctrl+点：原先光标那项算作已选，一并标上
            if !v.iter().any(|r| r.marked) && sel != i {
                if let Some(r) = v.get_mut(sel) {
                    r.marked = true;
                }
            }
            if let Some(r) = v.get_mut(i) {
                r.marked = !r.marked;
            }
        });
        st.anchor.set(i);
    } else {
        if marked_count(st) > 0 {
            st.rows
                .update(|v| v.iter_mut().for_each(|r| r.marked = false));
        }
        st.anchor.set(i);
    }
    st.sel.set(i);
}

/// Insert：切换光标项的标记并下移一行（TC 的手感）。
fn toggle_and_down(st: &SearchState) {
    let n = st.rows.with(|v| v.len());
    if n == 0 {
        return;
    }
    let i = st.sel.get().min(n - 1);
    st.rows.update(|v| v[i].marked = !v[i].marked);
    let next = (i + 1).min(n - 1);
    st.sel.set(next);
    st.anchor.set(next);
}

/// 全部标记 / 全部取消。
fn mark_all(st: &SearchState, on: bool) {
    st.rows.update(|v| v.iter_mut().for_each(|r| r.marked = on));
}

/// 搜索窗口里没被控件消费的键：F3 查看、F4 编辑、Insert 标记。焦点多半在输入框里，
/// 这几个键它不用，会冒泡到这里。
fn on_window_key(app: &Rc<AppCtx>, ev: &windui::event::KeyEvent) -> bool {
    if !ev.pressed {
        return false;
    }
    let st = &app.search;
    match ev.key {
        Key::F(3) | Key::F(4) => {
            let Some(row) = selected_row(app) else {
                return true;
            };
            if row.hit.is_dir {
                st.status
                    .set("目录没法查看 / 编辑；Enter 到活动栏里去看".into());
                return true;
            }
            if let Err(e) =
                crate::commands::view_or_edit_disk(app, &row.hit.path, ev.key == Key::F(4))
            {
                st.status.set(format!("打不开：{e}"));
            }
            true
        }
        Key::Insert => {
            toggle_and_down(st);
            true
        }
        _ => false,
    }
}

/// 送到面板：全部结果（按列表此刻的顺序）登记成一个虚拟目录，在活动栏里打开。
/// 有标记时只送标记的那些。返回是否送出。
pub fn feed_to_panel(app: &Rc<AppCtx>) -> bool {
    let st = &app.search;
    let paths: Vec<PathBuf> = st.rows.with(|v| {
        let marked: Vec<PathBuf> = v
            .iter()
            .filter(|r| r.marked)
            .map(|r| r.hit.path.clone())
            .collect();
        if marked.is_empty() {
            v.iter().map(|r| r.hit.path.clone()).collect()
        } else {
            marked
        }
    });
    if paths.is_empty() {
        return false;
    }
    let q = st.query.get();
    let label = if q.trim().is_empty() {
        "按条件".to_string()
    } else {
        q.trim().to_string()
    };
    let dir = windfm_vfs::results::register(label, paths);
    let pane = app.active_pane();
    app.navigate(pane, dir, None, true);
    app.refocus_panel();
    true
}

fn selected_row(app: &AppCtx) -> Option<Row> {
    let st = &app.search;
    st.rows.with(|v| v.get(st.sel.get()).cloned())
}

// ---------------------------------------------------------------------------
// 窗口内容
// ---------------------------------------------------------------------------

fn content(app: Rc<AppCtx>) -> Element {
    let st = &app.search;
    let (query, running) = (st.query, st.running);

    let app_enter = app.clone();
    let app_key = app.clone();
    let input = Element::text_input(
        query,
        r"名字的一部分或掩码：*.txt *.md   | 之后排除：*.bak temp\",
    )
    .width_match()
    .autofocus()
    .on_submit(move |ctx| {
        // 条件没变、已有结果时 Enter = 定位选中项；否则重新搜
        let st = &app_enter.search;
        let here = app_enter
            .pane(app_enter.active_pane())
            .borrow()
            .path
            .clone();
        let same = *st.last_key.borrow() == st.form_key(&here);
        match selected_row(&app_enter) {
            Some(row) if same && !st.running.get() => go_to(&app_enter, &row),
            _ => start(&app_enter),
        }
        ctx.mark_layout_dirty();
        ctx.mark_dirty_all();
    })
    .on_nav_key(move |ctx, ev| {
        let st = &app_key.search;
        let n = st.rows.with(|v| v.len());
        let step = |to: usize, shift: bool| {
            if shift {
                click_row(st, to, false, true);
            } else {
                st.sel.set(to);
                st.anchor.set(to);
            }
        };
        match ev.key {
            Key::Down if n > 0 => {
                step((st.sel.get() + 1).min(n - 1), ev.shift);
                ctx.mark_dirty_all();
                true
            }
            Key::Up if n > 0 => {
                step(st.sel.get().saturating_sub(1), ev.shift);
                ctx.mark_dirty_all();
                true
            }
            Key::Escape if st.running.get() => {
                st.stop();
                true
            }
            _ => false,
        }
    });
    let app_go = app.clone();
    let app_stop = app.clone();
    // 搜索 / 停止共用一个位置：跑着时显示停止
    let action = Element::stack()
        .child(
            Element::button("搜索")
                .small()
                .width(76)
                .on_click(move |ctx| {
                    start(&app_go);
                    ctx.mark_layout_dirty();
                    ctx.mark_dirty_all();
                })
                .visible_when(move || !running.get()),
        )
        .child(
            Element::button("停止")
                .small()
                .width(76)
                .on_click(move |_| app_stop.search.stop())
                .visible_when(move || running.get()),
        );
    let top = Element::row()
        .width_match()
        .spacing(8)
        .cross(Align::Center)
        .child(input.weight(1.0))
        .child(history_button(&app))
        .child(Element::checkbox("正则", st.regex))
        .child(action);

    let show_opts = st.show_opts;
    let only_marked = st.only_marked;
    let location_row = Element::row()
        .width_match()
        .spacing(8)
        .cross(Align::Center)
        .child(
            Element::label("位置")
                .font_size(12.5)
                .fg_role(Role::TextMuted),
        )
        .child(
            Element::text_input(
                st.location,
                "目录，多个用 ; 分隔；留空 = 全盘（需要 Everything）",
            )
            .weight(1.0)
            .height(28)
            .enabled_when(move || !only_marked.get()),
        )
        .child(location_buttons(&app));
    let scope_row = Element::row()
        .width_match()
        .spacing(8)
        .cross(Align::Center)
        .child(Element::checkbox(
            "仅搜活动栏的标记项（忽略位置）",
            st.only_marked,
        ))
        .child(Element::flex_spacer())
        .child(
            Element::label("引擎")
                .font_size(12.0)
                .fg_role(Role::TextMuted),
        )
        .child(Element::segmented(ENGINES.to_vec(), st.engine).font_size(12.0))
        .child(
            Element::button(show_opts.map(|on| {
                if *on {
                    "收起选项".to_string()
                } else {
                    "更多选项".to_string()
                }
            }))
            .small()
            .on_click(move |ctx| {
                show_opts.set(!show_opts.get());
                ctx.mark_layout_dirty();
                ctx.mark_dirty_all();
            }),
        );

    let list = Element::scroll().fill().weight(1.0).child(
        Element::leaf()
            .widget(ResultList::new(app.clone()))
            .width_match()
            .reactive(),
    );
    let results = Element::col()
        .fill()
        .weight(1.0)
        .bg_role(Role::Surface)
        .border_role(Role::Divider, 1)
        .corner(6.0)
        .child(result_header(app.clone()))
        .child(list);

    let grep_on = st.grep_on;
    let match_line = Element::leaf()
        .widget(MatchLine { app: app.clone() })
        .width_match()
        .height(20)
        .visible_when(move || grep_on.get());

    let rows = st.rows;
    let app_feed = app.clone();
    let status = Element::row()
        .width_match()
        .spacing(10)
        .cross(Align::Center)
        .child(
            Element::label_signal(st.status)
                .max_lines(1)
                .font_size(12.0)
                .fg_role(Role::TextMuted),
        )
        .child(
            Element::label_signal(st.current)
                .weight(1.0)
                .max_lines(1)
                .font_size(12.0)
                .fg_role(Role::TextSubtle),
        )
        .child(
            Element::button("送到面板")
                .small()
                .tooltip("把结果作为一个列表在活动栏打开，可直接复制、移动、删除、打包")
                .on_click(move |ctx| {
                    if feed_to_panel(&app_feed) {
                        ctx.request_close();
                    }
                })
                .enabled_when(move || rows.with(|v| !v.is_empty())),
        );

    Element::col()
        .fill()
        .padding(14)
        .spacing(8)
        .bg_role(Role::Bg)
        .child(top)
        .child(location_row)
        .child(scope_row)
        .child(grep_row(st))
        .child(grep_options(st).visible_when(move || grep_on.get()))
        .child(options(st).visible_when(move || show_opts.get()))
        .child(results)
        .child(match_line)
        .child(status)
}

/// 「查找文本」一行：开关、要找的文字、编码。
fn grep_row(st: &SearchState) -> Element {
    let on = st.grep_on;
    let hex = st.grep_opts[G_HEX];
    Element::row()
        .width_match()
        .spacing(8)
        .cross(Align::Center)
        .child(Element::checkbox("查找文本", on))
        .child(
            Element::text_input(
                st.grep_text,
                "要在文件内容里找的文字（十六进制写成 4D 5A 90）",
            )
            .weight(1.0)
            .height(28)
            .enabled_when(move || on.get()),
        )
        .child(
            Element::label("编码")
                .font_size(12.0)
                .fg_role(Role::TextMuted),
        )
        .child(
            Element::dropdown(GREP_ENCODINGS.to_vec(), st.grep_enc)
                .width(104)
                .enabled_when(move || on.get() && !hex.get()),
        )
}

/// 查找文本的选项。十六进制按字节找：大小写、全字、正则、编码对它都没有意义。
fn grep_options(st: &SearchState) -> Element {
    let hex = st.grep_opts[G_HEX];
    let mut row = Element::row()
        .width_match()
        .spacing(14)
        .cross(Align::Center)
        .padding_xy(24, 0);
    for (i, label) in GREP_OPTS.iter().enumerate() {
        let cb = Element::checkbox(*label, st.grep_opts[i]);
        row = row.child(match i {
            G_CASE | G_WORD | G_REGEX => cb.enabled_when(move || !hex.get()),
            G_OFFICE => cb
                .tooltip("docx / xlsx / pptx / odt 等：解开包在正文里找")
                .enabled_when(move || !hex.get()),
            _ => cb,
        });
    }
    row
}

/// 结果列表下面一行：光标所在那一项的命中处（第几行、那一行的内容）。
struct MatchLine {
    app: Rc<AppCtx>,
}

impl Widget for MatchLine {
    fn measure(&self, avail: Size, _s: &Style, _t: &mut dyn TextEngine) -> Size {
        Size::new(avail.w, 20)
    }

    fn paint(
        &self,
        bounds: Rect,
        _content: Rect,
        _focused: bool,
        _enabled: bool,
        canvas: &mut dyn Canvas,
        _style: &Style,
    ) {
        let th = windui::theme::current();
        let st = &self.app.search;
        let text = st.rows.with(|v| {
            v.get(st.sel.get())
                .and_then(|r| r.hit.found.as_ref())
                .map(|f| match (f.line, f.text.is_empty()) {
                    (_, true) => "（不包含要找的文字）".to_string(),
                    (0, false) => f.text.clone(),
                    (n, false) => format!("第 {n} 行：{}", f.text),
                })
                .unwrap_or_default()
        });
        crate::panel::draw_cell_text_styled(
            canvas,
            Rect::new(
                bounds.x - crate::panel::CELL_PAD,
                bounds.y,
                bounds.w,
                bounds.h,
            ),
            &text,
            th.palette.text_muted,
            TextAlign::Start,
            &TextStyle::new(12.5),
        );
    }
}

/// 位置框右边的三个按钮：`>>` 选目录（可多选，追加）、驱动器（追加盘符）、当前目录（复位）。
fn location_buttons(app: &Rc<AppCtx>) -> Element {
    let loc = app.search.location;
    let only_marked = app.search.only_marked;
    let append = move |p: &Path| {
        let cur = loc.get();
        let add = p.display().to_string();
        let has = split_location(&cur)
            .iter()
            .any(|s| s.eq_ignore_ascii_case(&add));
        if has {
            return;
        }
        // 目录名里带分号就加引号，免得被拆成两段
        let add = if add.contains([';', '；']) {
            format!("\"{add}\"")
        } else {
            add
        };
        let cur = cur.trim().trim_end_matches([';', '；']).trim().to_string();
        loc.set(if cur.is_empty() {
            add
        } else {
            format!("{cur}; {add}")
        });
    };
    let app_pick = app.clone();
    let pick = Element::button(">>")
        .small()
        .tooltip("选择目录追加到位置（可多选）")
        .on_click(move |ctx| {
            let mut dlg = windui::platform::PickDialog::new().title("选择搜索位置");
            if let Some(start) = real_dir(&app_pick) {
                dlg = dlg.directory(&start);
            }
            ctx.request_pick_folders(dlg, move |picked| {
                for p in picked.unwrap_or_default() {
                    append(&p);
                }
            });
        })
        .enabled_when(move || !only_marked.get());
    let app_drv = app.clone();
    let drives = Element::button("驱动器")
        .small()
        .on_click(move |ctx| {
            let list = app_drv.drives.borrow().clone();
            let fixed: Vec<PathBuf> = list
                .iter()
                .filter(|d| d.kind == windfm_shell::DriveKind::Fixed)
                .map(|d| d.path.clone())
                .collect();
            let mut items = vec![MenuItem::run(
                "所有本地硬盘",
                move |_| {
                    loc.set(
                        fixed
                            .iter()
                            .map(|p| p.display().to_string())
                            .collect::<Vec<_>>()
                            .join("; "),
                    )
                },
                false,
            )];
            items.push(MenuItem::separator());
            for d in list {
                let label = if d.label.is_empty() {
                    d.path.display().to_string()
                } else {
                    format!("{}  {}", d.path.display(), d.label)
                };
                items.push(MenuItem::run(label, move |_| append(&d.path), false));
            }
            let bounds = ctx.bounds();
            ctx.show_dropdown_menu(bounds, items);
        })
        .enabled_when(move || !only_marked.get());
    let app_here = app.clone();
    let here = Element::button("当前目录")
        .small()
        .tooltip("位置复位为活动栏当前目录")
        .on_click(move |_| match real_dir(&app_here) {
            Some(p) => loc.set(p.display().to_string()),
            None => app_here
                .search
                .status
                .set("活动栏正显示搜索结果，没有当前目录".into()),
        })
        .enabled_when(move || !only_marked.get());
    Element::row()
        .spacing(6)
        .cross(Align::Center)
        .child(pick)
        .child(drives)
        .child(here)
}

/// 输入框旁的「历史」：点开列出搜过的词，选中即填回并搜索。
fn history_button(app: &Rc<AppCtx>) -> Element {
    let th = windui::theme::current();
    let Some(icon) = crate::svg_icons::content("history", th.palette.text_muted) else {
        return Element::leaf().width(0).height(0);
    };
    let app = app.clone();
    Element::icon_button_content(icon)
        .size(30, 28)
        .corner(6.0)
        .focusable(false)
        .tooltip("搜索历史")
        .on_click(move |ctx| {
            let words = app.search.history.borrow().clone();
            let items: Vec<MenuItem> = if words.is_empty() {
                vec![MenuItem::run("（还没有搜索历史）", |_| {}, false).enabled(false)]
            } else {
                words
                    .into_iter()
                    .map(|w| {
                        let app = app.clone();
                        MenuItem::run(
                            w.clone(),
                            move |ctx| {
                                app.search.query.set(w.clone());
                                start(&app);
                                ctx.mark_layout_dirty();
                                ctx.mark_dirty_all();
                            },
                            false,
                        )
                    })
                    .collect()
            };
            let bounds = ctx.bounds();
            ctx.show_dropdown_menu(bounds, items);
        })
}

/// 「更多选项」那一块：两列网格，每格「标签 + 控件」。
fn options(st: &SearchState) -> Element {
    let label = |s: &str| {
        Element::label(s)
            .width(64)
            .font_size(12.5)
            .fg_role(Role::TextMuted)
    };
    let cell = |l: &str, c: Element| {
        Element::row()
            .weight(1.0)
            .spacing(8)
            .cross(Align::Center)
            .child(label(l))
            .child(c)
    };
    let line = |a: Element, b: Element| {
        Element::row()
            .width_match()
            .spacing(16)
            .cross(Align::Center)
            .child(a)
            .child(b)
    };
    let small_input =
        |sig: Signal<String>, ph: &str| Element::text_input(sig, ph).width(84).height(26);
    let match_row = line(
        cell(
            "匹配",
            Element::row()
                .spacing(10)
                .cross(Align::Center)
                .child(Element::checkbox("区分大小写", st.case)),
        ),
        cell(
            "类型",
            Element::row()
                .spacing(10)
                .cross(Align::Center)
                .child(Element::segmented(KINDS.to_vec(), st.kind).font_size(12.0))
                .child(Element::checkbox("含隐藏和系统", st.hidden)),
        ),
    );
    let size = Element::row()
        .spacing(6)
        .cross(Align::Center)
        .child(small_input(st.size_min, "不限"))
        .child(
            Element::label("到")
                .font_size(12.0)
                .fg_role(Role::TextMuted),
        )
        .child(small_input(st.size_max, "不限"))
        .child(
            Element::label("如 10K、2.5M、1G")
                .font_size(12.0)
                .fg_role(Role::TextSubtle),
        );
    let depth = st.depth;
    let depth_ctl = Element::row()
        .spacing(8)
        .cross(Align::Center)
        .child(Element::stepper(depth, 0.0, 64.0, 1.0).width(110))
        .child(
            Element::label_signal(depth.map(|d| {
                if *d < 0.5 {
                    "不限".to_string()
                } else {
                    "层".to_string()
                }
            }))
            .font_size(12.0)
            .fg_role(Role::TextMuted),
        );
    let size_row = line(cell("大小", size), cell("最大深度", depth_ctl));
    let mode = st.time_mode;
    let time_ctl = Element::row()
        .spacing(6)
        .cross(Align::Center)
        .child(Element::dropdown(TIME_MODES.to_vec(), mode).width(96))
        .child(
            Element::row()
                .spacing(6)
                .cross(Align::Center)
                .child(Element::text_input(st.time_n, "7").width(48).height(26))
                .child(
                    Element::dropdown(
                        TIME_UNITS.iter().map(|u| u.0).collect::<Vec<_>>(),
                        st.time_unit,
                    )
                    .width(72),
                )
                .child(
                    Element::label("之内")
                        .font_size(12.0)
                        .fg_role(Role::TextMuted),
                )
                .visible_when(move || mode.get() == 1),
        )
        .child(
            Element::row()
                .spacing(6)
                .cross(Align::Center)
                .child(
                    Element::text_input(st.date_from, "2026-01-01")
                        .width(100)
                        .height(26),
                )
                .child(
                    Element::label("到")
                        .font_size(12.0)
                        .fg_role(Role::TextMuted),
                )
                .child(
                    Element::text_input(st.date_to, "不限")
                        .width(100)
                        .height(26),
                )
                .visible_when(move || mode.get() == 2),
        );
    let age_row = line(
        cell("修改时间", time_ctl),
        cell(
            "排除",
            Element::text_input(st.excludes, "逗号分隔的名字，可带 * ?")
                .weight(1.0)
                .height(26),
        ),
    );
    Element::col()
        .width_match()
        .padding_xy(12, 10)
        .spacing(8)
        .bg_role(Role::Surface)
        .border_role(Role::Divider, 1)
        .corner(6.0)
        .child(match_row)
        .child(size_row)
        .child(age_row)
        .child(attr_row(st))
}

/// 属性那一行：只读 / 隐藏 / 系统 / 存档，各自 不限 / 是 / 否。
fn attr_row(st: &SearchState) -> Element {
    let mut row = Element::row()
        .width_match()
        .spacing(8)
        .cross(Align::Center)
        .child(
            Element::label("属性")
                .width(64)
                .font_size(12.5)
                .fg_role(Role::TextMuted),
        );
    for (i, name) in ["只读", "隐藏", "系统", "存档"].iter().enumerate() {
        row = row
            .child(
                Element::label(*name)
                    .font_size(12.0)
                    .fg_role(Role::TextMuted),
            )
            .child(Element::dropdown(TRI.to_vec(), st.attrs[i]).width(76));
    }
    row.child(
        Element::label("只筛结果")
            .font_size(12.0)
            .fg_role(Role::TextSubtle),
    )
}

// ---------------------------------------------------------------------------
// 结果列表：自绘，只画视口里的行。
//
// 不用 `list_signal`：它每次数据变化都整表重建子元素，而这里结果是一批批追加的，
// 几千条时每来一批就重建几千行，越搜越卡。自绘只按行高算位置，追加只是 Vec 变长。
// ---------------------------------------------------------------------------

const ROW_H: i32 = 26;
const FONT: f32 = 13.0;
const ICON: i32 = 16;
const COL_NAME: i32 = 240;
const COL_SIZE: i32 = 84;
const COL_TIME: i32 = 132;
const PAD_L: i32 = 8;

/// 右侧给浮在内容上的滚动条让出的空位：时间列不被它盖住。
const RIGHT_GUTTER: i32 = 12;

/// 一行里四列的 (x, 宽)：名称（含图标）、所在目录（弹性）、大小、修改时间。
/// 表头与行共用这一份，两边才对得齐。
fn columns(x: i32, w: i32) -> [(i32, i32); 4] {
    let w = w - RIGHT_GUTTER;
    let time = (x + w - COL_TIME, COL_TIME);
    let size = (time.0 - COL_SIZE, COL_SIZE);
    let name_w = COL_NAME.min((w - COL_SIZE - COL_TIME) / 2).max(80);
    let name = (x, name_w);
    let dir = (x + name_w, (size.0 - x - name_w).max(0));
    [name, dir, size, time]
}

fn result_header(app: Rc<AppCtx>) -> Element {
    let h = |s: &str| {
        Element::label(s)
            .font_size(12.0)
            .fg_role(Role::TextMuted)
            .max_lines(1)
    };
    Element::row()
        .width_match()
        .height(28)
        .cross(Align::Center)
        .border_role(Role::Divider, 1)
        .border_edges(Edges::BOTTOM)
        .child(
            Element::leaf()
                .widget(HeaderProbe { app })
                .width_match()
                .height(28),
        )
        .child(h(""))
}

/// 表头：与行同一套列宽计算画出来，免得两边各算各的对不齐。点一列按它排序。
struct HeaderProbe {
    app: Rc<AppCtx>,
}

impl Widget for HeaderProbe {
    fn on_event(&mut self, ctx: &mut EventCtx, ev: &UiEvent) -> bool {
        let UiEvent::Pointer(p) = ev else {
            return false;
        };
        if p.kind != PointerKind::Down || p.button != MouseButton::Left {
            return false;
        }
        let b = ctx.bounds();
        let Some(col) = columns(b.x, b.w)
            .iter()
            .position(|(x, w)| p.pos.x >= *x && p.pos.x < x + w)
        else {
            return false;
        };
        sort_by_column(&self.app.search, col);
        ctx.mark_layout_dirty();
        ctx.mark_dirty_all();
        true
    }

    fn cursor(&self) -> CursorShape {
        CursorShape::Hand
    }

    fn measure(&self, avail: Size, _s: &Style, _t: &mut dyn TextEngine) -> Size {
        Size::new(avail.w, 28)
    }

    fn paint(
        &self,
        bounds: Rect,
        _content: Rect,
        _focused: bool,
        _enabled: bool,
        canvas: &mut dyn Canvas,
        _style: &Style,
    ) {
        let th = windui::theme::current();
        let ts = TextStyle::new(12.0);
        let cols = columns(bounds.x, bounds.w);
        let sort = self.app.search.sort.get();
        for (k, ((x, cw), (text, align))) in cols
            .iter()
            .zip([
                ("名称", TextAlign::Start),
                ("所在目录", TextAlign::Start),
                ("大小", TextAlign::End),
                ("修改时间", TextAlign::Start),
            ])
            .enumerate()
        {
            let text = match sort {
                Some((c, desc)) if c == k => format!("{text} {}", if desc { "▼" } else { "▲" }),
                _ => text.to_string(),
            };
            let x = if *x == bounds.x {
                x + PAD_L + ICON + 6
            } else {
                *x
            };
            crate::panel::draw_cell_text_styled(
                canvas,
                Rect::new(x - crate::panel::CELL_PAD, bounds.y, *cw, bounds.h),
                &text,
                th.palette.text_muted,
                align,
                &ts,
            );
        }
    }
}

struct ResultList {
    app: Rc<AppCtx>,
    hover: Option<usize>,
    /// 上次布局时的行数与选中项：变了就重新布局 / 把选中项滚进视口。
    seen_len: usize,
    seen_sel: usize,
}

impl ResultList {
    fn new(app: Rc<AppCtx>) -> Self {
        Self {
            app,
            hover: None,
            seen_len: usize::MAX,
            seen_sel: usize::MAX,
        }
    }

    fn row_at(&self, ctx: &EventCtx, pos: Point) -> Option<usize> {
        let b = ctx.bounds();
        if pos.y < b.y {
            return None;
        }
        let i = ((pos.y - b.y) / ROW_H) as usize;
        (i < self.app.search.rows.with(|v| v.len())).then_some(i)
    }

    /// 把选中行滚进视口（键盘上下移动时）。
    fn scroll_to_sel(&self, ctx: &mut EventCtx) {
        let sel = self.app.search.sel.get() as i32;
        let me = ctx.id();
        let tree = ctx.tree_mut();
        let mut cur = tree.get(me).and_then(|n| n.parent);
        while let Some(id) = cur {
            let Some(n) = tree.get_mut(id) else { return };
            if matches!(n.layout, Layout::Scroll) {
                let view_h = (n.bounds.h - n.padding.vertical()).max(0);
                let (top, bottom) = (sel * ROW_H, sel * ROW_H + ROW_H);
                let mut sy = n.scroll_y;
                if top < sy {
                    sy = top;
                } else if bottom > sy + view_h {
                    sy = bottom - view_h;
                }
                if sy != n.scroll_y {
                    n.scroll_y = sy.max(0);
                    ctx.mark_layout_dirty();
                }
                return;
            }
            cur = n.parent;
        }
    }

    fn context_menu(&self, ctx: &mut EventCtx, row: Row, pos: Point) {
        let st = &self.app.search;
        let targets = target_rows(st);
        let n = targets.len();
        let app = self.app.clone();
        let r1 = row.clone();
        let r2 = row.clone();
        let paths = targets
            .iter()
            .map(|r| r.hit.path.display().to_string())
            .collect::<Vec<_>>()
            .join("\r\n");
        let names = targets
            .iter()
            .map(|r| r.name.clone())
            .collect::<Vec<_>>()
            .join("\r\n");
        let (app_v, app_e) = (self.app.clone(), self.app.clone());
        let (rv, re) = (row.clone(), row.clone());
        let (app_all, app_none) = (self.app.clone(), self.app.clone());
        let app_feed = self.app.clone();
        let many = |s: &str| {
            if n > 1 {
                format!("{s}（{n} 项）")
            } else {
                s.to_string()
            }
        };
        let file = !row.hit.is_dir;
        let items = vec![
            MenuItem::run("在活动栏中定位", move |_| go_to(&app, &r1), false),
            MenuItem::run(
                "打开",
                move |ctx| {
                    if let Err(e) = windfm_shell::open_default(&r2.hit.path) {
                        ctx.toast(format!("打不开：{e}"));
                    }
                },
                false,
            ),
            MenuItem::run(
                "查看\tF3",
                move |ctx| crate::commands::view_or_edit(&app_v, ctx, &rv.hit.path, false),
                false,
            )
            .enabled(file),
            MenuItem::run(
                "编辑\tF4",
                move |ctx| crate::commands::view_or_edit(&app_e, ctx, &re.hit.path, true),
                false,
            )
            .enabled(file),
            MenuItem::separator(),
            MenuItem::run(
                many("复制完整路径"),
                move |ctx| ctx.clipboard_set(&paths),
                false,
            ),
            MenuItem::run(
                many("复制名称"),
                move |ctx| ctx.clipboard_set(&names),
                false,
            ),
            MenuItem::run(
                if marked_count(st) > 0 {
                    "标记项送到面板"
                } else {
                    "全部送到面板"
                },
                move |ctx| {
                    if feed_to_panel(&app_feed) {
                        ctx.request_close();
                    }
                },
                false,
            ),
            MenuItem::separator(),
            MenuItem::run("全部标记", move |_| mark_all(&app_all.search, true), false),
            MenuItem::run(
                "取消标记",
                move |_| mark_all(&app_none.search, false),
                false,
            )
            .enabled(marked_count(st) > 0),
        ];
        ctx.show_context_menu(pos, items);
    }
}

impl Widget for ResultList {
    fn wants_right_click(&self) -> bool {
        true
    }

    fn measure(&self, avail: Size, _s: &Style, _t: &mut dyn TextEngine) -> Size {
        let n = self.app.search.rows.with(|v| v.len()) as i32;
        Size::new(avail.w, (n * ROW_H).max(ROW_H))
    }

    fn on_update(&mut self, ctx: &mut EventCtx) {
        let st = &self.app.search;
        let n = st.rows.with(|v| v.len());
        if n != self.seen_len {
            self.seen_len = n;
            ctx.mark_layout_dirty();
        }
        let sel = st.sel.get();
        if sel != self.seen_sel {
            self.seen_sel = sel;
            self.scroll_to_sel(ctx);
        }
    }

    fn paint(
        &self,
        bounds: Rect,
        _content: Rect,
        _focused: bool,
        _enabled: bool,
        canvas: &mut dyn Canvas,
        _style: &Style,
    ) {
        let th = windui::theme::current();
        let pal = &th.palette;
        let st = &self.app.search;
        let ts = TextStyle::new(FONT);
        let small = TextStyle::new(12.0);
        let sel = st.sel.get();
        st.rows.with(|rows| {
            if rows.is_empty() {
                let msg = if st.running.get() {
                    "正在搜索…"
                } else {
                    "没有结果"
                };
                crate::panel::draw_cell_text_styled(
                    canvas,
                    Rect::new(bounds.x + PAD_L, bounds.y, bounds.w, ROW_H),
                    msg,
                    pal.text_subtle,
                    TextAlign::Start,
                    &ts,
                );
                return;
            }
            let cull = canvas.cull_rect().unwrap_or(bounds);
            let first = ((cull.y - bounds.y).max(0) / ROW_H) as usize;
            let last = (((cull.bottom() - bounds.y).max(0) / ROW_H) as usize + 1).min(rows.len());
            let cols = columns(bounds.x, bounds.w);
            let pad = crate::panel::CELL_PAD;
            for (i, r) in rows.iter().enumerate().take(last).skip(first) {
                let y = bounds.y + i as i32 * ROW_H;
                let line = Rect::new(bounds.x, y, bounds.w, ROW_H);
                if r.marked {
                    canvas.fill_rect(
                        line.x as f32,
                        line.y as f32,
                        line.w as f32,
                        line.h as f32,
                        &Paint::fill(pal.accent.scale_alpha(0.10)),
                    );
                }
                if i == sel {
                    canvas.fill_round_rect(
                        line.x as f32 + 2.0,
                        line.y as f32 + 1.0,
                        line.w as f32 - 4.0,
                        line.h as f32 - 2.0,
                        4.0,
                        &Paint::fill(pal.accent.scale_alpha(0.16)),
                    );
                } else if self.hover == Some(i) {
                    canvas.fill_round_rect(
                        line.x as f32 + 2.0,
                        line.y as f32 + 1.0,
                        line.w as f32 - 4.0,
                        line.h as f32 - 2.0,
                        4.0,
                        &Paint::fill(pal.text.scale_alpha(0.05)),
                    );
                }
                let icon = if r.hit.is_dir { "folder" } else { "file" };
                let color = if r.hit.is_dir {
                    pal.accent
                } else {
                    pal.text_muted
                };
                if let Some(img) = crate::svg_icons::image(icon, color, ICON as u32) {
                    canvas.draw_image(
                        &img,
                        Rect::new(bounds.x + PAD_L, y + (ROW_H - ICON) / 2, ICON, ICON),
                        windui::render::image::Fit::Contain,
                        0.0,
                        1.0,
                    );
                }
                let (nx, nw) = cols[0];
                let name_x = nx + PAD_L + ICON + 6;
                let cell = |x: i32, w: i32| Rect::new(x - pad, y, w + pad, ROW_H);
                crate::panel::draw_cell_text_styled(
                    canvas,
                    cell(name_x, nx + nw - name_x),
                    &r.name,
                    if r.marked { pal.accent } else { pal.text },
                    TextAlign::Start,
                    &ts,
                );
                crate::panel::draw_cell_text_styled(
                    canvas,
                    cell(cols[1].0, cols[1].1),
                    &r.dir,
                    pal.text_subtle,
                    TextAlign::Start,
                    &small,
                );
                crate::panel::draw_cell_text_styled(
                    canvas,
                    Rect::new(cols[2].0, y, cols[2].1, ROW_H),
                    &r.size,
                    pal.text_muted,
                    TextAlign::End,
                    &small,
                );
                crate::panel::draw_cell_text_styled(
                    canvas,
                    cell(cols[3].0, cols[3].1),
                    &r.time,
                    pal.text_muted,
                    TextAlign::Start,
                    &small,
                );
            }
        });
    }

    fn on_event(&mut self, ctx: &mut EventCtx, ev: &UiEvent) -> bool {
        let UiEvent::Pointer(p) = ev else {
            return false;
        };
        match p.kind {
            PointerKind::Move | PointerKind::Enter => {
                let h = self.row_at(ctx, p.pos);
                if h != self.hover {
                    self.hover = h;
                    ctx.mark_dirty();
                }
                true
            }
            PointerKind::Leave => {
                self.hover = None;
                ctx.mark_dirty();
                true
            }
            PointerKind::Down => {
                let Some(i) = self.row_at(ctx, p.pos) else {
                    return false;
                };
                let st = &self.app.search;
                if p.button == MouseButton::Right {
                    // 右键点在已标记的行上：对整组操作；点在别处：只对这一行
                    let on_marked = st.rows.with(|v| v.get(i).is_some_and(|r| r.marked));
                    if !on_marked {
                        click_row(st, i, false, false);
                    } else {
                        st.sel.set(i);
                    }
                } else {
                    click_row(st, i, p.mods.ctrl, p.mods.shift);
                }
                self.seen_sel = i;
                ctx.mark_dirty_all();
                let Some(row) = selected_row(&self.app) else {
                    return true;
                };
                if p.button == MouseButton::Right {
                    self.context_menu(ctx, row, p.pos);
                } else if p.button == MouseButton::Left
                    && p.click_count >= 2
                    && !p.mods.ctrl
                    && !p.mods.shift
                {
                    go_to(&self.app, &row);
                }
                true
            }
            _ => false,
        }
    }

    fn cursor(&self) -> CursorShape {
        CursorShape::Arrow
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 大小输入() {
        assert_eq!(parse_size("").unwrap(), None);
        assert_eq!(parse_size("1500").unwrap(), Some(1500));
        assert_eq!(parse_size("10k").unwrap(), Some(10 * 1024));
        assert_eq!(parse_size("2.5M").unwrap(), Some((2.5 * 1048576.0) as u64));
        assert_eq!(parse_size(" 1 GB ").unwrap(), Some(1 << 30));
        assert!(parse_size("abc").is_err());
        assert!(parse_size("-1").is_err());
    }

    #[test]
    fn 表单拼查询() {
        let st = SearchState::new();
        st.query.set("  foo bar ".into());
        st.regex.set(true);
        st.kind.set(1);
        st.excludes.set("a, b；c".into());
        st.depth.set(3.0);
        st.time_mode.set(1);
        st.attrs[0].set(1);
        st.attrs[3].set(2);
        let q = build_query(&st).unwrap();
        assert_eq!(q.attrs.readonly, Some(true));
        assert_eq!(q.attrs.archive, Some(false));
        assert_eq!(q.attrs.hidden, None);
        assert_eq!(q.pattern, "foo bar");
        assert_eq!(q.mode, MatchMode::Regex);
        assert_eq!(q.kind, KindFilter::Files);
        assert_eq!(q.excludes, vec!["a", "b", "c"]);
        assert_eq!(q.max_depth, Some(3));
        assert!(q.modified_after.is_some());
        st.size_min.set("2M".into());
        st.size_max.set("1M".into());
        assert!(build_query(&st).is_err(), "下限大于上限要报错");
    }

    #[test]
    fn 查找文本表单() {
        let st = SearchState::new();
        assert!(build_query(&st).unwrap().content.is_none(), "没勾就没有");
        st.grep_on.set(true);
        assert!(build_query(&st).is_err(), "勾了但没写字");
        st.grep_text.set("TODO".into());
        st.grep_opts[G_WORD].set(true);
        st.grep_enc.set(3);
        let c = build_query(&st).unwrap().content.unwrap();
        assert_eq!(c.text, "TODO");
        assert!(c.whole_word && c.office && !c.hex);
        assert_eq!(c.encoding, TextEncoding::Ansi);
    }

    #[test]
    fn 时间条件() {
        let st = SearchState::new();
        st.time_mode.set(1);
        st.time_n.set("2".into());
        st.time_unit.set(1);
        let (a, b) = time_bounds(&st).unwrap();
        let ago = SystemTime::now().duration_since(a.unwrap()).unwrap();
        assert!((ago.as_secs() as i64 - 7200).abs() < 5, "两小时之内");
        assert!(b.is_none());
        st.time_n.set("x".into());
        assert!(time_bounds(&st).is_err());

        st.time_mode.set(2);
        st.date_from.set("2026/01/02".into());
        st.date_to.set("2026-01-02".into());
        let (a, b) = time_bounds(&st).unwrap();
        let span = b.unwrap().duration_since(a.unwrap()).unwrap();
        assert_eq!(span.as_millis(), 86_400_000 - 1, "同一天：零点到最后一刻");
        st.date_from.set("2026-02-01".into());
        assert!(time_bounds(&st).is_err(), "起始晚于结束");
        st.date_to.set(String::new());
        assert!(time_bounds(&st).unwrap().1.is_none(), "结束留空 = 不限");
        st.date_from.set("明天".into());
        assert!(time_bounds(&st).is_err());
    }

    #[test]
    fn 位置拆分() {
        let here = Path::new(r"D:\work");
        assert_eq!(
            parse_location(r#" C:\a ; "D:\b;c";；sub "#, here).unwrap(),
            vec![
                PathBuf::from(r"C:\a"),
                PathBuf::from(r"D:\b;c"),
                PathBuf::from(r"D:\work\sub"),
            ]
        );
        assert!(
            parse_location("  ;  ", here).unwrap().is_empty(),
            "空 = 全盘"
        );
        let res = windfm_vfs::results::register("x", Vec::new());
        assert!(
            parse_location("sub", &res).is_err(),
            "搜索结果里没有相对路径的基准"
        );
        assert_eq!(
            parse_location(r"C:\a", &res).unwrap(),
            vec![PathBuf::from(r"C:\a")]
        );
    }

    #[test]
    fn 历史_新的在前_去重_限长() {
        let st = SearchState::with_history(vec!["a".into(), "b".into()]);
        st.remember(" b ");
        st.remember("");
        assert_eq!(*st.history.borrow(), vec!["b", "a"]);
        for i in 0..30 {
            st.remember(&i.to_string());
        }
        assert_eq!(st.history.borrow().len(), HISTORY_MAX);
        assert_eq!(st.history.borrow()[0], "29");
    }

    #[test]
    fn 迟到的消息被丢掉() {
        let (_root, _dir, app) = crate::app::test_fixture::app_in_temp("searchgen");
        app.search.gen.set(2);
        on_event(
            &app,
            1,
            Event::Hits(vec![Hit {
                path: PathBuf::from("x"),
                is_dir: false,
                size: 0,
                modified: None,
                found: None,
            }]),
        );
        assert!(
            app.search.rows.with(|v| v.is_empty()),
            "旧代号的命中不能混进来"
        );
        on_event(
            &app,
            2,
            Event::Hits(vec![Hit {
                path: PathBuf::from("y"),
                is_dir: false,
                size: 0,
                modified: None,
                found: None,
            }]),
        );
        assert_eq!(app.search.rows.with(|v| v.len()), 1);
    }

    fn rows_of(names: &[(&str, u64)]) -> Vec<Row> {
        names
            .iter()
            .enumerate()
            .map(|(k, (n, size))| {
                Row::new(
                    Hit {
                        path: PathBuf::from(format!("d{k}")).join(n),
                        is_dir: false,
                        size: *size,
                        modified: None,
                        found: None,
                    },
                    "%Y-%m-%d",
                )
            })
            .collect()
    }

    #[test]
    fn 点选_ctrl_shift_insert() {
        let st = SearchState::new();
        st.rows
            .set(rows_of(&[("a", 1), ("b", 2), ("c", 3), ("d", 4)]));
        let marked = |st: &SearchState| -> Vec<String> {
            st.rows.with(|v| {
                v.iter()
                    .filter(|r| r.marked)
                    .map(|r| r.name.clone())
                    .collect()
            })
        };
        click_row(&st, 1, false, false);
        assert!(marked(&st).is_empty());
        assert_eq!(target_rows(&st).len(), 1, "没标记时操作光标项");
        click_row(&st, 3, true, false);
        assert_eq!(
            marked(&st),
            vec!["b", "d"],
            "头一次 Ctrl+点把原光标项一并标上"
        );
        click_row(&st, 0, false, true);
        assert_eq!(marked(&st), vec!["a", "b", "c", "d"], "Shift 从起点 d 到 a");
        click_row(&st, 2, false, false);
        assert!(marked(&st).is_empty(), "普通点击清标记");
        toggle_and_down(&st);
        toggle_and_down(&st);
        assert_eq!(marked(&st), vec!["c", "d"]);
        assert_eq!(st.sel.get(), 3, "到底不越界");
        assert_eq!(target_rows(&st).len(), 2);
    }

    #[test]
    fn 表头排序_光标跟着走() {
        let st = SearchState::new();
        st.rows.set(rows_of(&[("b", 30), ("a10", 10), ("a9", 20)]));
        st.sel.set(0); // b
        sort_by_column(&st, 0);
        let names = |st: &SearchState| -> Vec<String> {
            st.rows.with(|v| v.iter().map(|r| r.name.clone()).collect())
        };
        assert_eq!(names(&st), vec!["a9", "a10", "b"], "自然序");
        assert_eq!(st.sel.get(), 2, "光标还在 b 上");
        sort_by_column(&st, 0);
        assert_eq!(names(&st), vec!["b", "a10", "a9"], "再点翻转");
        sort_by_column(&st, 2);
        assert_eq!(names(&st), vec!["a10", "a9", "b"], "按大小升序");
        assert_eq!(st.sort.get(), Some((2, false)));
    }

    #[test]
    fn 送到面板_名字是完整路径_操作对象是真实文件() {
        let (root, dir, app) = crate::app::test_fixture::app_in_temp("feed");
        let mk = |p: &Path| {
            Row::new(
                Hit {
                    path: p.to_path_buf(),
                    is_dir: p.is_dir(),
                    size: 0,
                    modified: None,
                    found: None,
                },
                "%Y-%m-%d",
            )
        };
        app.search
            .rows
            .set(vec![mk(&dir.join("a.txt")), mk(&dir.join("sub"))]);
        app.search.query.set("a sub".into());
        assert!(feed_to_panel(&app));
        // navigate 是异步读的；测试里没有事件循环，改用同步读取
        let v = app
            .pane(0)
            .borrow()
            .pending_path
            .clone()
            .expect("已发起导航");
        assert!(windfm_vfs::results::is_results(&v));
        app.pane(0).borrow_mut().path = v.clone();
        app.load_initial(0);
        let p = app.pane(0).borrow();
        assert!(p.entries.iter().all(|e| !e.is_parent()), "没有 ..");
        assert_eq!(p.entries.len(), 2);
        let mut all: Vec<PathBuf> = p.entries.iter().map(|e| p.path.join(&e.name)).collect();
        all.sort();
        assert_eq!(all, vec![dir.join("a.txt"), dir.join("sub")]);
        assert_eq!(crate::app::tab_title(&v), "a sub");
        assert_eq!(
            crate::menubar::crumbs_of(&v)[0].label,
            "搜索结果：a sub",
            "地址栏只一段"
        );
        drop(p);

        // 没有自己的目录：需要真实目录的地方取光标项所在目录
        assert_eq!(app.work_dir(0), dir);

        // 改名只给文件名，落在原文件旁边；登记表跟着换，重列后还在
        let old = dir.join("a.txt").to_string_lossy().into_owned();
        crate::commands::do_rename(&app, 0, &old, "c.txt");
        assert!(dir.join("c.txt").is_file() && !dir.join("a.txt").exists());
        app.load_initial(0);
        let p = app.pane(0).borrow();
        let c = dir.join("c.txt").to_string_lossy().into_owned();
        assert!(
            p.entries.iter().any(|e| e.name == c),
            "改名后的项还在结果里：{:?}",
            p.entries.iter().map(|e| &e.name).collect::<Vec<_>>()
        );
        // 快速搜索按文件名匹配，不按路径前缀
        let opts = app.config.borrow().match_opts();
        let hits: Vec<&str> = p
            .entries
            .iter()
            .filter(|e| windfm_core::name_matches(e.display_name(), "c", &opts))
            .map(|e| e.display_name())
            .collect();
        assert_eq!(hits, vec!["c.txt"]);
        drop(p);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn 定位换了活动栏目录_不算条件变了() {
        let st = SearchState::new();
        st.query.set("x".into());
        st.location.set(r"C:\data".into());
        assert_eq!(
            st.form_key(Path::new(r"D:\a")),
            st.form_key(Path::new(r"D:\b")),
            "位置是绝对路径时与活动栏无关"
        );
        st.location.set("sub".into());
        assert_ne!(
            st.form_key(Path::new(r"D:\a")),
            st.form_key(Path::new(r"D:\b")),
            "相对路径的范围随活动栏变"
        );
    }

    #[test]
    fn 列宽() {
        let c = columns(0, 800);
        assert_eq!(
            c[3].0 + c[3].1,
            800 - RIGHT_GUTTER,
            "时间列靠右，让出滚动条"
        );
        assert_eq!(c[1].0, c[0].0 + c[0].1, "目录列紧接名称列");
        assert_eq!(c[2].0, c[1].0 + c[1].1, "大小列紧接目录列");
    }
}
