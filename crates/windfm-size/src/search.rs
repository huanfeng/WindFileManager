//! 文件名搜索：Everything 索引（整卷、毫秒级、可搜全盘）或自己遍历（局域网共享、
//! Everything 没索引的位置）。两条路吃同一份 [`Query`]、产出同一种 [`Event`] 流。
//!
//! 结果是**流式**交出的：遍历每攒一批命中、或每隔一小段时间，就经回调交出一批，
//! 外加进度（看过几个目录、正在看哪个）。调用方把它转回 UI 线程追加显示，于是
//! 慢速位置（网络盘上一层层列目录）也能边搜边出，而且随时可停（`cancel`）。
//!
//! Everything 那条路一次问完：它本来就快，没必要流式；但名字以外的条件（大小、
//! 时间、隐藏、排除、深度）由这里统一再筛一遍，两条路的口径因此一致。
//!
//! 带「查找文本」时（[`Query::content`]，见 [`crate::content`]），名字等条件筛过的候选文件
//! 再交给几个工作线程读内容，读出命中才算数；这一步慢，所以 Everything 那条路也改为流式交出。

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use crate::content::{ContentMatcher, ContentQuery, Found};

/// 名字怎么匹配。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MatchMode {
    /// TC 的掩码写法（见 [`Masks::parse`]）：空格或 `;` 分隔的掩码**任一**命中即可；
    /// 不带 `*` / `?` 的掩码按包含（等于 `*x*`），带的要匹配整个名字；`|` 之后是排除。
    #[default]
    Mask,
    /// 整个输入是一条正则，在名字里查找（不要求整名匹配，需要的话自己写 `^…$`）。
    Regex,
}

/// 要文件、目录还是都要。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KindFilter {
    #[default]
    Any,
    Files,
    Dirs,
}

/// 在哪里搜。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    /// 全盘：只有 Everything 能做。
    #[default]
    All,
    /// 这些目录及其子目录；`files` 是另外逐个核对的单个文件或目录本身
    /// （「仅搜标记项」里标记的文件）。
    Paths {
        dirs: Vec<PathBuf>,
        files: Vec<PathBuf>,
    },
}

impl Scope {
    pub fn dirs(dirs: Vec<PathBuf>) -> Self {
        Scope::Paths {
            dirs,
            files: Vec::new(),
        }
    }

    /// 去掉重复的、以及落在另一个目录之下的目录：不然同一处会被搜两遍。
    /// 规范化后去重：手打的位置可能大小写与磁盘上不同、带 `.` / `..`，而 Everything 返回
    /// 的是真实路径，按前缀归属时对不上就全被丢掉（遍历那条路却正常，两边结果不一致）。
    /// 会碰磁盘（取真实大小写），只在搜索线程上调。
    fn normalized(&self) -> Self {
        match self {
            Scope::All => Scope::All,
            Scope::Paths { dirs, files } => {
                let dirs: Vec<PathBuf> = dirs.iter().map(|d| canonical_dir(d)).collect();
                let mut out: Vec<PathBuf> = Vec::new();
                for d in &dirs {
                    if !dirs.iter().any(|o| o != d && d.starts_with(o)) && !out.contains(d) {
                        out.push(d.clone());
                    }
                }
                Scope::Paths {
                    dirs: out,
                    files: files.clone(),
                }
            }
        }
    }
}

/// 目录的规范写法：本地盘取磁盘上的真实大小写并消掉 `.` / `..`；取不到（不存在、没权限）
/// 或是网络路径时只在字面上消掉 `.` / `..`——映射盘 canonicalize 出来是 UNC，换了写法
/// 反而与 Everything 索引里的盘符路径对不上。
fn canonical_dir(p: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(p) {
        #[cfg(windows)]
        {
            let s = c.to_string_lossy();
            if let Some(rest) = s.strip_prefix(r"\\?\") {
                if !rest.starts_with(r"UNC\") {
                    return PathBuf::from(rest);
                }
            }
        }
        #[cfg(not(windows))]
        return c;
    }
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            c => out.push(c.as_os_str()),
        }
    }
    out
}

/// 按属性筛：每一项 `None` = 不限，`Some(true)` = 必须有，`Some(false)` = 必须没有。
/// 只筛结果，不影响往哪些目录里走（那是 [`Query::include_hidden`] 的事）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AttrFilter {
    pub readonly: Option<bool>,
    pub hidden: Option<bool>,
    pub system: Option<bool>,
    pub archive: Option<bool>,
}

impl AttrFilter {
    fn is_any(&self) -> bool {
        *self != AttrFilter::default()
    }

    fn accepts(&self, bits: u32) -> bool {
        [
            (self.readonly, ATTR_READONLY),
            (self.hidden, ATTR_HIDDEN),
            (self.system, ATTR_SYSTEM),
            (self.archive, ATTR_ARCHIVE),
        ]
        .iter()
        .all(|(want, bit)| want.is_none_or(|w| w == (bits & bit != 0)))
    }
}

/// 属性位，取 Windows 的值；别的平台由 [`attr_bits`] 折算。
const ATTR_READONLY: u32 = 0x1;
const ATTR_HIDDEN: u32 = 0x2;
const ATTR_SYSTEM: u32 = 0x4;
const ATTR_ARCHIVE: u32 = 0x20;

/// 用哪条路搜。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Everything,
    Walk,
}

/// 一次搜索的全部条件。
#[derive(Clone, Debug)]
pub struct Query {
    pub pattern: String,
    pub mode: MatchMode,
    pub case_sensitive: bool,
    pub kind: KindFilter,
    /// 是否列出带「隐藏」或「系统」属性的项（非 Windows 上是以 `.` 开头的名字）。
    /// 不列时，被隐藏的目录也不往下走。
    pub include_hidden: bool,
    /// 文件大小下限 / 上限（字节，含端点）。目录没有大小，设了任一界限就不列目录。
    pub size_min: Option<u64>,
    pub size_max: Option<u64>,
    /// 修改时间不早于 / 不晚于此刻（含端点）。
    pub modified_after: Option<SystemTime>,
    pub modified_before: Option<SystemTime>,
    pub attrs: AttrFilter,
    /// 名字等于其中之一（不分大小写，可带通配符）的项不列、也不往下走。
    pub excludes: Vec<String>,
    /// 最多往下几层：1 = 只看范围目录本身的直接子项。`None` = 不限。
    pub max_depth: Option<u32>,
    /// 命中到此为止，报"结果不完整"。
    pub max_hits: usize,
    /// 查找文本：有它时只列文件，且文件内容要合条件。
    pub content: Option<ContentQuery>,
}

impl Default for Query {
    fn default() -> Self {
        Self {
            pattern: String::new(),
            mode: MatchMode::default(),
            case_sensitive: false,
            kind: KindFilter::default(),
            include_hidden: true,
            size_min: None,
            size_max: None,
            modified_after: None,
            modified_before: None,
            attrs: AttrFilter::default(),
            excludes: Vec::new(),
            max_depth: None,
            max_hits: 2000,
            content: None,
        }
    }
}

/// 命中的一项。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// 查找文本时的命中处（行号与那一行）。
    pub found: Option<Found>,
}

/// 搜索过程中交给调用方的消息。
#[derive(Clone, Debug)]
pub enum Event {
    /// 新的一批命中（按发现顺序）。
    Hits(Vec<Hit>),
    /// 进度：看过的目录数、条目数、读过内容的文件数，以及正在看的目录（读内容时是正在读的文件）。
    Progress {
        dirs: u64,
        entries: u64,
        scanned: u64,
        current: PathBuf,
    },
    /// 结束（不论原因，最后一条一定是它）。
    Done {
        source: Source,
        /// 命中数到了上限：还有没列出来的。
        truncated: bool,
        cancelled: bool,
        /// 搜不了的原因（正则写错、Everything 没回应、全盘却没有 Everything）。
        error: Option<String>,
    },
}

/// 一批最多攒多少条、最久攒多久就交出去：太碎 UI 线程忙着追加，太整就不像"边搜边出"。
const BATCH_MAX: usize = 64;
const BATCH_EVERY: Duration = Duration::from_millis(120);

/// Everything 那条路的超时。
const EVERYTHING_TIMEOUT: Duration = Duration::from_secs(5);

/// 读内容的工作线程数：再多磁盘也跟不上，机械盘上反而来回寻道。
const CONTENT_WORKERS: usize = 4;
/// 排队等着读内容的候选最多几个：遍历跑得比读快，不设上限会把整棵树的候选都堆在内存里。
const CONTENT_QUEUE: usize = 256;
/// 带查找文本走 Everything（全盘）时最多要多少个候选。
const CONTENT_CANDIDATES: u32 = 200_000;

/// 名字匹配器：由 [`Query`] 编出来，正则写错在这一步报。
pub struct Matcher {
    kind: MatcherKind,
    /// 排除的目录名（`|` 后以 `\` 结尾的掩码）：不列、也不往下走。已按大小写要求预处理。
    dir_excludes: Vec<Vec<char>>,
    case_sensitive: bool,
}

enum MatcherKind {
    /// 掩码：`include` 任一命中（空 = 都算命中），且不中 `exclude` 任一。
    Masks {
        include: Vec<Word>,
        exclude: Vec<Vec<char>>,
    },
    Regex(regex::Regex),
}

enum Word {
    Contains(String),
    Glob(Vec<char>),
}

/// 把 TC 掩码写法拆开。`|` 之前是要找的，之后是排除的；掩码之间用空格或 `;` 分隔，
/// 引号括起来的整段算一个（名字里带空格时用）。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Masks {
    pub include: Vec<String>,
    /// 排除的文件掩码。按通配整名匹配，不带通配符就是名字恰好等于它。
    pub exclude_files: Vec<String>,
    /// 排除的目录（掩码以 `\` 或 `/` 结尾，已去掉结尾的斜杠）。
    pub exclude_dirs: Vec<String>,
}

impl Masks {
    pub fn parse(s: &str) -> Self {
        let (inc, exc) = s.split_once('|').unwrap_or((s, ""));
        let mut m = Masks {
            include: split_masks(inc),
            ..Default::default()
        };
        for e in split_masks(exc) {
            match e.strip_suffix(['\\', '/']) {
                Some(d) if !d.is_empty() => m.exclude_dirs.push(d.to_string()),
                Some(_) => {}
                None => m.exclude_files.push(e),
            }
        }
        m
    }
}

fn split_masks(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in s.chars() {
        match c {
            '"' => quoted = !quoted,
            ' ' | '\t' | ';' if !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

impl Matcher {
    pub fn new(q: &Query) -> Result<Self, String> {
        let fold = |s: &str| {
            if q.case_sensitive {
                s.to_string()
            } else {
                s.to_lowercase()
            }
        };
        let (kind, dir_excludes) = match q.mode {
            MatchMode::Regex => {
                let re = regex::RegexBuilder::new(q.pattern.trim())
                    .case_insensitive(!q.case_sensitive)
                    .build()
                    .map_err(|e| format!("正则写得不对：{e}"))?;
                (MatcherKind::Regex(re), Vec::new())
            }
            MatchMode::Mask => {
                let m = Masks::parse(&q.pattern);
                let include = m
                    .include
                    .iter()
                    .map(|w| {
                        let w = fold(w);
                        if w.contains(['*', '?']) {
                            Word::Glob(w.chars().collect())
                        } else {
                            Word::Contains(w)
                        }
                    })
                    .collect();
                let chars = |v: &[String]| v.iter().map(|e| fold(e).chars().collect()).collect();
                (
                    MatcherKind::Masks {
                        include,
                        exclude: chars(&m.exclude_files),
                    },
                    chars(&m.exclude_dirs),
                )
            }
        };
        Ok(Self {
            kind,
            dir_excludes,
            case_sensitive: q.case_sensitive,
        })
    }

    fn fold<'a>(&self, name: &'a str) -> std::borrow::Cow<'a, str> {
        if self.case_sensitive {
            name.into()
        } else {
            name.to_lowercase().into()
        }
    }

    /// 名字是否满足。空的搜索词匹配一切（只按其他条件筛）。排除的文件掩码只对文件
    /// 起作用，排除的目录见 [`Matcher::dir_excluded`]。
    pub fn name_matches(&self, name: &str, is_dir: bool) -> bool {
        match &self.kind {
            MatcherKind::Regex(re) => re.is_match(name),
            MatcherKind::Masks { include, exclude } => {
                let name = self.fold(name);
                let chars: Vec<char> = name.chars().collect();
                let hit = include.is_empty()
                    || include.iter().any(|w| match w {
                        Word::Contains(s) => name.contains(s.as_str()),
                        Word::Glob(p) => glob_match(p, &chars),
                    });
                hit && (is_dir || !exclude.iter().any(|p| glob_match(p, &chars)))
            }
        }
    }

    /// 这个目录是否被 `|` 后的 `名字\` 排除：它本身不列，也不往下走。
    pub fn dir_excluded(&self, name: &str) -> bool {
        if self.dir_excludes.is_empty() {
            return false;
        }
        let chars: Vec<char> = self.fold(name).chars().collect();
        self.dir_excludes.iter().any(|p| glob_match(p, &chars))
    }

    /// 有没有 `|` 之后的排除：Everything 那条路据此多要一些结果再筛。
    fn has_excludes(&self) -> bool {
        !self.dir_excludes.is_empty()
            || matches!(&self.kind, MatcherKind::Masks { exclude, .. } if !exclude.is_empty())
    }
}

/// `*` 任意串、`?` 任一字符，整名匹配。回溯只记最近一个 `*`，线性时间。
fn glob_match(p: &[char], s: &[char]) -> bool {
    let (mut pi, mut si) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while si < s.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, si));
            pi += 1;
        } else if let Some((sp, ss)) = star {
            pi = sp + 1;
            si = ss + 1;
            star = Some((sp, ss + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

/// 名字是否落在排除表里（不分大小写，表项可带通配符）。
fn excluded(name: &str, excludes: &[Vec<char>]) -> bool {
    if excludes.is_empty() {
        return false;
    }
    let n: Vec<char> = name.to_lowercase().chars().collect();
    excludes.iter().any(|p| glob_match(p, &n))
}

fn compile_excludes(q: &Query) -> Vec<Vec<char>> {
    q.excludes
        .iter()
        .map(|e| e.trim())
        .filter(|e| !e.is_empty())
        .map(|e| e.to_lowercase().chars().collect())
        .collect()
}

/// 除名字之外的条件（类型、大小、时间、属性）。`bits` 见 [`attr_bits`]。
fn attrs_match(
    q: &Query,
    is_dir: bool,
    size: u64,
    modified: Option<SystemTime>,
    bits: u32,
) -> bool {
    match q.kind {
        KindFilter::Files if is_dir => return false,
        KindFilter::Dirs if !is_dir => return false,
        _ => {}
    }
    // 目录没有内容可查
    if is_dir && q.content.is_some() {
        return false;
    }
    if q.size_min.is_some() || q.size_max.is_some() {
        if is_dir {
            return false;
        }
        if q.size_min.is_some_and(|m| size < m) || q.size_max.is_some_and(|m| size > m) {
            return false;
        }
    }
    if q.modified_after.is_some() || q.modified_before.is_some() {
        let Some(m) = modified else {
            return false;
        };
        if q.modified_after.is_some_and(|a| m < a) || q.modified_before.is_some_and(|b| m > b) {
            return false;
        }
    }
    q.attrs.accepts(bits)
}

/// 属性位（Windows 的取值）。非 Windows 上：以 `.` 开头算隐藏，没有写权限算只读。
fn attr_bits(name: &str, meta: &std::fs::Metadata) -> u32 {
    #[cfg(windows)]
    {
        let _ = name;
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes()
    }
    #[cfg(not(windows))]
    {
        let mut b = 0;
        if name.starts_with('.') {
            b |= ATTR_HIDDEN;
        }
        if meta.permissions().readonly() {
            b |= ATTR_READONLY;
        }
        b
    }
}

/// 隐藏 / 系统项。
fn is_hidden(name: &str, meta: &std::fs::Metadata) -> bool {
    attr_bits(name, meta) & (ATTR_HIDDEN | ATTR_SYSTEM) != 0
}

/// 名字条件之外，是否还要逐项读元数据（大小 / 时间 / 属性）。
fn needs_meta(q: &Query) -> bool {
    q.size_min.is_some()
        || q.size_max.is_some()
        || q.modified_after.is_some()
        || q.modified_before.is_some()
        || q.attrs.is_any()
        || !q.include_hidden
}

/// 搜。全盘（[`Scope::All`]）只有 Everything 能做。`source` 由调用方定（它知道范围是不是
/// 网络位置、设置里是否允许借力 Everything）；选了 Everything 但它没在跑 / 没回应，
/// 在有范围时退回遍历。
///
/// 回调在**本线程**上被调用；最后一定以一条 [`Event::Done`] 收尾。
pub fn run(
    scope: &Scope,
    q: &Query,
    source: Source,
    cancel: &AtomicBool,
    sink: &mut dyn FnMut(Event),
) {
    let matcher = match Matcher::new(q) {
        Ok(m) => m,
        Err(e) => {
            sink(Event::Done {
                source,
                truncated: false,
                cancelled: false,
                error: Some(e),
            });
            return;
        }
    };
    let content = match q.content.as_ref().map(ContentMatcher::new).transpose() {
        Ok(c) => c.map(Arc::new),
        Err(e) => {
            sink(Event::Done {
                source,
                truncated: false,
                cancelled: false,
                error: Some(e),
            });
            return;
        }
    };
    let scope = scope.normalized();
    let ev_dirs = match &scope {
        Scope::All => Some(None),
        // 带查找文本时时间都花在读文件上，省下的遍历时间无关紧要，而自己遍历能边走边读
        Scope::Paths { .. } if content.is_some() => None,
        // 只有单个文件要核对：用不着问 Everything
        Scope::Paths { dirs, files } if files.is_empty() && !dirs.is_empty() => {
            Some(Some(dirs.as_slice()))
        }
        Scope::Paths { .. } => None,
    };
    if let (Source::Everything, Some(dirs)) = (source, ev_dirs) {
        match everything_search(dirs, q, &matcher, cancel) {
            // 不查内容：Everything 本来就快，一次问完、大批交出（逐条走 Collector 只会把
            // 几万条命中拆成几百批，UI 线程忙着追加）
            Some((hits, full)) if content.is_none() => {
                let truncated = hits.len() >= q.max_hits || full;
                let hits: Vec<Hit> = hits.into_iter().take(q.max_hits).collect();
                for chunk in hits.chunks(BATCH_MAX * 8) {
                    sink(Event::Hits(chunk.to_vec()));
                }
                sink(Event::Done {
                    source: Source::Everything,
                    truncated,
                    cancelled: cancel.load(Ordering::Relaxed),
                    error: None,
                });
                return;
            }
            Some((hits, full)) => {
                let mut col = Collector::new(q.max_hits, content, cancel, sink);
                for (i, h) in hits.into_iter().enumerate() {
                    if col.truncated || col.cancelled() {
                        break;
                    }
                    col.offer(h);
                    col.tick(0, i as u64 + 1, Path::new(""));
                }
                let cancelled = col.finish(0, 0, Path::new(""));
                // 收满了上限，或 Everything 交满了（筛掉一部分后不够数，也还有没取到的）
                let truncated = col.truncated || full;
                sink(Event::Done {
                    source: Source::Everything,
                    truncated,
                    cancelled,
                    error: None,
                });
                return;
            }
            None if dirs.is_none() => {
                sink(Event::Done {
                    source,
                    truncated: false,
                    cancelled: false,
                    error: Some("全盘搜索需要 Everything 正在运行".into()),
                });
                return;
            }
            // 有范围：退回自己遍历
            None => {}
        }
    }
    let Scope::Paths { dirs, files } = &scope else {
        sink(Event::Done {
            source: Source::Walk,
            truncated: false,
            cancelled: false,
            error: Some("全盘搜索需要 Everything；请选定一个目录作为范围".into()),
        });
        return;
    };
    walk(dirs, files, q, &matcher, content, cancel, sink);
}

/// 收命中：攒成批交出去，到上限就停。有查找文本时候选先交给工作线程读内容，读出命中
/// 才收——遍历与读文件并行，遍历不必等慢文件。
struct Collector<'a> {
    sink: &'a mut dyn FnMut(Event),
    cancel: &'a AtomicBool,
    batch: Vec<Hit>,
    hits: usize,
    max: usize,
    /// 收满了上限。
    truncated: bool,
    last_flush: Instant,
    pipe: Option<Pipe>,
}

/// 读内容的工作线程与它们的进出通道。
struct Pipe {
    jobs: Option<SyncSender<Hit>>,
    results: Receiver<Hit>,
    /// 工作线程看的停止标志：调用方取消、或收满了上限时置上。
    stop: Arc<AtomicBool>,
    scanned: Arc<AtomicU64>,
    /// 最近开始读的文件，进度里显示。
    reading: Arc<Mutex<PathBuf>>,
    workers: Vec<JoinHandle<()>>,
}

impl Pipe {
    fn new(m: Arc<ContentMatcher>) -> Self {
        let (jobs, job_rx) = mpsc::sync_channel::<Hit>(CONTENT_QUEUE);
        let job_rx = Arc::new(Mutex::new(job_rx));
        let (res_tx, results) = mpsc::channel::<Hit>();
        let stop = Arc::new(AtomicBool::new(false));
        let scanned = Arc::new(AtomicU64::new(0));
        let reading = Arc::new(Mutex::new(PathBuf::new()));
        let workers = (0..CONTENT_WORKERS)
            .filter_map(|i| {
                let (job_rx, res_tx, m) = (job_rx.clone(), res_tx.clone(), m.clone());
                let (stop, scanned, reading) = (stop.clone(), scanned.clone(), reading.clone());
                std::thread::Builder::new()
                    .name(format!("windfm-grep-{i}"))
                    .spawn(move || loop {
                        let job = job_rx.lock().unwrap_or_else(|e| e.into_inner()).recv();
                        let Ok(mut hit) = job else {
                            break; // 投递端关了：没有更多候选
                        };
                        // 停了也要把队列取空，投递端才不会卡住
                        if stop.load(Ordering::Relaxed) {
                            continue;
                        }
                        if let Ok(mut r) = reading.lock() {
                            r.clone_from(&hit.path);
                        }
                        let found = m.check(&hit.path, &stop);
                        scanned.fetch_add(1, Ordering::Relaxed);
                        if let Some(f) = found {
                            hit.found = Some(f);
                            if res_tx.send(hit).is_err() {
                                break;
                            }
                        }
                    })
                    .ok()
            })
            .collect();
        Self {
            jobs: Some(jobs),
            results,
            stop,
            scanned,
            reading,
            workers,
        }
    }
}

impl<'a> Collector<'a> {
    fn new(
        max: usize,
        content: Option<Arc<ContentMatcher>>,
        cancel: &'a AtomicBool,
        sink: &'a mut dyn FnMut(Event),
    ) -> Self {
        Self {
            sink,
            cancel,
            batch: Vec::new(),
            hits: 0,
            max,
            truncated: false,
            last_flush: Instant::now(),
            pipe: content.map(Pipe::new),
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// 一个名字、属性都合格的候选：没有查找文本就直接收；有就排队等读内容
    /// （队列满了边等边收已读出的命中，并照看取消）。
    fn offer(&mut self, hit: Hit) {
        if self.truncated {
            return;
        }
        let Some(tx) = self.pipe.as_ref().and_then(|p| p.jobs.clone()) else {
            self.accept(hit);
            return;
        };
        let mut job = hit;
        loop {
            match tx.try_send(job) {
                Ok(()) => return,
                // 工作线程全没了（不该发生）：剩下的候选读不了，至少别报"结果完整"
                Err(TrySendError::Disconnected(_)) => {
                    self.truncated = true;
                    return;
                }
                Err(TrySendError::Full(h)) => {
                    job = h;
                    self.pump();
                    if self.truncated || self.cancelled() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
        }
    }

    fn accept(&mut self, hit: Hit) {
        if self.truncated {
            return;
        }
        self.batch.push(hit);
        self.hits += 1;
        if self.hits >= self.max {
            self.truncated = true;
            if let Some(p) = &self.pipe {
                p.stop.store(true, Ordering::Relaxed);
            }
        }
        if self.batch.len() >= BATCH_MAX {
            self.flush();
        }
    }

    /// 把工作线程已读出的命中收进来；取消了就让它们停手。
    fn pump(&mut self) {
        if self.cancelled() {
            if let Some(p) = &self.pipe {
                p.stop.store(true, Ordering::Relaxed);
            }
        }
        let got: Vec<Hit> = match &self.pipe {
            Some(p) => p.results.try_iter().collect(),
            None => return,
        };
        for h in got {
            self.accept(h);
        }
    }

    fn flush(&mut self) {
        if !self.batch.is_empty() {
            (self.sink)(Event::Hits(std::mem::take(&mut self.batch)));
        }
        self.last_flush = Instant::now();
    }

    fn progress(&mut self, dirs: u64, entries: u64, current: &Path) {
        let (scanned, current) = match &self.pipe {
            Some(p) => (
                p.scanned.load(Ordering::Relaxed),
                p.reading
                    .lock()
                    .map(|r| r.clone())
                    .unwrap_or_else(|_| current.to_path_buf()),
            ),
            None => (0, current.to_path_buf()),
        };
        (self.sink)(Event::Progress {
            dirs,
            entries,
            scanned,
            current,
        });
    }

    /// 隔一小段时间交一次批、报一次进度。
    fn tick(&mut self, dirs: u64, entries: u64, current: &Path) {
        self.pump();
        if self.last_flush.elapsed() >= BATCH_EVERY {
            self.flush();
            self.progress(dirs, entries, current);
        }
    }

    /// 候选投完了：等工作线程把排着的读完（照样边收边报进度、照看取消），最后交出剩下的。
    /// 返回是否被取消。
    fn finish(&mut self, dirs: u64, entries: u64, current: &Path) -> bool {
        if let Some(p) = &mut self.pipe {
            p.jobs = None; // 关掉投递端：工作线程读完排着的就退出
        }
        loop {
            self.pump();
            let Some(p) = &self.pipe else { break };
            match p.results.recv_timeout(Duration::from_millis(50)) {
                Ok(h) => self.accept(h),
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
            if self.last_flush.elapsed() >= BATCH_EVERY {
                self.flush();
                self.progress(dirs, entries, current);
            }
        }
        if let Some(p) = &mut self.pipe {
            for w in p.workers.drain(..) {
                let _ = w.join();
            }
        }
        self.flush();
        self.progress(dirs, entries, current);
        self.cancelled()
    }
}

/// 单独核对一个路径（「仅搜标记项」里标记的文件）：不往下走，只看它本身合不合条件。
fn check_one(path: &Path, q: &Query, m: &Matcher, excludes: &[Vec<char>]) -> Option<Hit> {
    let md = std::fs::metadata(path).ok()?;
    let name = path.file_name()?.to_string_lossy();
    let is_dir = md.is_dir();
    if excluded(&name, excludes) || (is_dir && m.dir_excluded(&name)) {
        return None;
    }
    if !q.include_hidden && is_hidden(&name, &md) {
        return None;
    }
    if !m.name_matches(&name, is_dir) {
        return None;
    }
    let size = if is_dir { 0 } else { md.len() };
    let modified = md.modified().ok();
    attrs_match(q, is_dir, size, modified, attr_bits(&name, &md)).then(|| Hit {
        path: path.to_path_buf(),
        is_dir,
        size,
        modified,
        found: None,
    })
}

fn walk(
    roots: &[PathBuf],
    files: &[PathBuf],
    q: &Query,
    m: &Matcher,
    content: Option<Arc<ContentMatcher>>,
    cancel: &AtomicBool,
    sink: &mut dyn FnMut(Event),
) {
    let excludes = compile_excludes(q);
    let meta_needed = needs_meta(q);
    let mut col = Collector::new(q.max_hits, content, cancel, sink);
    for f in files {
        if let Some(h) = check_one(f, q, m, &excludes) {
            col.offer(h);
        }
    }
    let (mut dirs, mut entries) = (0u64, 0u64);
    // 广度优先：浅层的结果先出来，用户多半要找的就在附近。几个范围目录一起排进队列
    let mut queue: VecDeque<(PathBuf, u32)> = roots.iter().map(|r| (r.clone(), 0)).collect();
    'outer: while let Some((dir, depth)) = queue.pop_front() {
        if col.truncated || col.cancelled() {
            break;
        }
        dirs += 1;
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            entries += 1;
            if entries % 256 == 0 && col.cancelled() {
                break 'outer;
            }
            let Ok(ft) = e.file_type() else { continue };
            let name_os = e.file_name();
            let name = name_os.to_string_lossy();
            if excluded(&name, &excludes) {
                continue;
            }
            let is_dir = ft.is_dir();
            if is_dir && m.dir_excluded(&name) {
                continue;
            }
            let meta = if meta_needed || m.name_matches(&name, is_dir) {
                e.metadata().ok()
            } else {
                None
            };
            if !q.include_hidden && meta.as_ref().is_some_and(|md| is_hidden(&name, md)) {
                continue;
            }
            // 符号链接 / 联接点不跟进：成环的话会一直转下去
            if is_dir && !ft.is_symlink() && q.max_depth.is_none_or(|d| depth + 1 < d) {
                queue.push_back((e.path(), depth + 1));
            }
            if !m.name_matches(&name, is_dir) {
                continue;
            }
            let size = if is_dir {
                0
            } else {
                meta.as_ref().map_or(0, |md| md.len())
            };
            let modified = meta.as_ref().and_then(|md| md.modified().ok());
            let bits = meta.as_ref().map_or(0, |md| attr_bits(&name, md));
            if !attrs_match(q, is_dir, size, modified, bits) {
                continue;
            }
            col.offer(Hit {
                path: e.path(),
                is_dir,
                size,
                modified,
                found: None,
            });
            if col.truncated {
                break 'outer;
            }
        }
        col.tick(dirs, entries, &dir);
    }
    let cancelled = col.finish(dirs, entries, roots.first().map_or(Path::new(""), |r| r));
    let truncated = col.truncated;
    sink(Event::Done {
        source: Source::Walk,
        truncated,
        cancelled,
        error: None,
    });
}

/// 问 Everything，再按这里的口径补筛。`scope` 为 `None` 是全盘。
/// 返回 `None` = 没在跑 / 没回应 / 非 Windows。
#[cfg(windows)]
/// 返回 (命中, Everything 是否交满了要的条数——满了就说明还有没取到的)。
/// 拿到结果后逐个读元数据补筛，几十万个候选时要好一会儿：每隔一些看一眼取消，
/// 取消了就交出已筛好的部分。
fn everything_search(
    scope: Option<&[PathBuf]>,
    q: &Query,
    m: &Matcher,
    cancel: &AtomicBool,
) -> Option<(Vec<Hit>, bool)> {
    if !crate::everything::available() {
        return None;
    }
    let search = everything_query(scope, q);
    // 名字以外的条件在这边筛，会筛掉一部分：多要一些，免得筛完不够数却报"完整"。
    // 带查找文本时绝大多数候选会被内容筛掉，要得更多
    let want = if q.content.is_some() {
        CONTENT_CANDIDATES
    } else if needs_meta(q) || !q.excludes.is_empty() || m.has_excludes() || q.max_depth.is_some() {
        (q.max_hits.saturating_mul(4)).min(50_000) as u32
    } else {
        q.max_hits as u32
    };
    let raw = crate::everything::search_raw(&search, want, EVERYTHING_TIMEOUT)?;
    let full = raw.len() >= want as usize;
    let excludes = compile_excludes(q);
    let mut out = Vec::new();
    for (i, h) in raw.into_iter().enumerate() {
        if i % 256 == 0 && cancel.load(Ordering::Relaxed) {
            break;
        }
        // 落在哪个范围目录下（全盘时没有）
        let root: Option<&Path> = match scope {
            None => None,
            Some(dirs) => match dirs.iter().find(|d| h.path.starts_with(d)) {
                Some(d) => Some(d),
                None => continue,
            },
        };
        let base_depth = root.map_or(0, |s| s.components().count());
        let name = h
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        // 名字再核一遍：Everything 的通配 / 正则方言与这里不尽相同，以这里为准
        if !m.name_matches(&name, h.is_dir) {
            continue;
        }
        if let Some(d) = q.max_depth {
            if h.path.components().count().saturating_sub(base_depth) > d as usize {
                continue;
            }
        }
        if !excludes.is_empty() || m.has_excludes() {
            let rel = root
                .and_then(|s| h.path.strip_prefix(s).ok())
                .unwrap_or(&h.path);
            let n = rel.components().count();
            // 路径上的每一层目录（命中本身是目录时连它一起）都不能落在排除里
            if rel.components().enumerate().any(|(i, c)| {
                let c = c.as_os_str().to_string_lossy();
                excluded(&c, &excludes) || ((i + 1 < n || h.is_dir) && m.dir_excluded(&c))
            }) {
                continue;
            }
        }
        let meta = std::fs::metadata(&h.path).ok();
        if !q.include_hidden && meta.as_ref().is_some_and(|md| is_hidden(&name, md)) {
            continue;
        }
        let modified = meta.as_ref().and_then(|md| md.modified().ok());
        let bits = meta.as_ref().map_or(0, |md| attr_bits(&name, md));
        if !attrs_match(q, h.is_dir, h.size, modified, bits) {
            continue;
        }
        out.push(Hit {
            path: h.path,
            is_dir: h.is_dir,
            size: h.size,
            modified,
            found: None,
        });
    }
    Some((out, full))
}

#[cfg(not(windows))]
fn everything_search(
    _: Option<&[PathBuf]>,
    _: &Query,
    _: &Matcher,
    _: &AtomicBool,
) -> Option<(Vec<Hit>, bool)> {
    None
}

/// 拼 Everything 查询串。用户输入每个词整体加引号：不让 `|`、`!`、`<>` 这些查询语言
/// 符号把范围之外的结果带出来（Windows 文件名不含 `"`）。引号里通配符照样生效。
#[cfg(windows)]
fn everything_query(scope: Option<&[PathBuf]>, q: &Query) -> String {
    let mut parts: Vec<String> = Vec::new();
    match scope {
        Some([d]) => parts.push(crate::everything::dir_term(d)),
        Some(dirs) if !dirs.is_empty() => {
            let terms: Vec<String> = dirs
                .iter()
                .map(|d| crate::everything::dir_term(d))
                .collect();
            parts.push(format!("<{}>", terms.join("|")));
        }
        _ => {}
    }
    if q.case_sensitive {
        parts.push("case:".into());
    }
    // 查找文本只看文件：目录别来占候选名额
    match (q.kind, q.content.is_some()) {
        (KindFilter::Files, _) | (_, true) => parts.push("file:".into()),
        (KindFilter::Dirs, false) => parts.push("folder:".into()),
        (KindFilter::Any, false) => {}
    }
    match q.mode {
        MatchMode::Regex => {
            let p = q.pattern.trim().replace('"', "");
            if !p.is_empty() {
                parts.push(format!("regex:\"{p}\""));
            }
        }
        // 只送要找的那部分，几个掩码用 `<a|b>` 取「或」；排除在这边筛
        MatchMode::Mask => {
            let words: Vec<String> = Masks::parse(&q.pattern)
                .include
                .into_iter()
                .map(|w| format!("\"{}\"", w.replace('"', "")))
                .collect();
            match words.len() {
                0 => {}
                1 => parts.extend(words),
                _ => parts.push(format!("<{}>", words.join("|"))),
            }
        }
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("windfm-search-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("sub/deep")).unwrap();
        std::fs::create_dir_all(d.join("node_modules/pkg")).unwrap();
        std::fs::write(d.join("Report-2026.txt"), b"").unwrap();
        std::fs::write(d.join("sub/report-old.md"), vec![0u8; 3000]).unwrap();
        std::fs::write(d.join("sub/deep/other.txt"), b"x").unwrap();
        std::fs::write(d.join("node_modules/pkg/report.js"), b"").unwrap();
        // Windows 的 TEMP 可能包含 8.3 短路径，断言使用磁盘上的长路径。
        canonical_dir(&d)
    }

    fn names(root: &Path, q: &Query) -> (Vec<String>, bool) {
        let mut got = Vec::new();
        let mut done = None;
        run(
            &Scope::dirs(vec![root.to_path_buf()]),
            q,
            Source::Walk,
            &AtomicBool::new(false),
            &mut |ev| match ev {
                Event::Hits(h) => got.extend(
                    h.into_iter()
                        .map(|h| h.path.file_name().unwrap().to_string_lossy().into_owned()),
                ),
                Event::Done { truncated, .. } => done = Some(truncated),
                Event::Progress { .. } => {}
            },
        );
        got.sort();
        (got, done.expect("必须以 Done 收尾"))
    }

    fn q(pattern: &str) -> Query {
        Query {
            pattern: pattern.into(),
            ..Query::default()
        }
    }

    #[test]
    fn 包含_多掩码取或_不区分大小写() {
        let d = tmp("contains");
        assert_eq!(
            names(&d, &q("REPORT")).0,
            vec!["Report-2026.txt", "report-old.md", "report.js"]
        );
        assert_eq!(
            names(&d, &q("2026 other")).0,
            vec!["Report-2026.txt", "other.txt"],
            "空格分隔取「或」"
        );
        assert_eq!(
            names(&d, &q("2026;other")).0,
            vec!["Report-2026.txt", "other.txt"],
            "; 与空格同义"
        );
        let cs = Query {
            case_sensitive: true,
            ..q("Report")
        };
        assert_eq!(names(&d, &cs).0, vec!["Report-2026.txt"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 通配符与正则() {
        let d = tmp("glob");
        assert_eq!(
            names(&d, &q("*.txt")).0,
            vec!["Report-2026.txt", "other.txt"]
        );
        assert_eq!(
            names(&d, &q("*.txt *.md")).0,
            vec!["Report-2026.txt", "other.txt", "report-old.md"]
        );
        assert_eq!(names(&d, &q("rep*.txt")).0, vec!["Report-2026.txt"]);
        let r = Query {
            mode: MatchMode::Regex,
            ..q(r"^report-\w+\.md$")
        };
        assert_eq!(names(&d, &r).0, vec!["report-old.md"]);
        let bad = Query {
            mode: MatchMode::Regex,
            ..q("(")
        };
        assert!(Matcher::new(&bad).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 竖线之后排除() {
        let d = tmp("pipe");
        assert_eq!(
            names(&d, &q("report | *.js")).0,
            vec!["Report-2026.txt", "report-old.md"],
            "排除文件掩码"
        );
        assert_eq!(
            names(&d, &q("report | node_modules\\")).0,
            vec!["Report-2026.txt", "report-old.md"],
            "以反斜杠结尾的排除目录及其下一切"
        );
        assert_eq!(
            names(&d, &q(r"| sub\ node_modules\ *.txt")).0,
            Vec::<String>::new(),
            "只有排除：剩下的全被排掉"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 多个范围_嵌套去重_单个文件() {
        let d = tmp("multi");
        let scope = Scope::Paths {
            dirs: vec![d.join("sub"), d.join("sub/deep"), d.join("node_modules")],
            files: vec![d.join("Report-2026.txt"), d.join("missing.txt")],
        };
        let mut got = Vec::new();
        run(
            &scope,
            &q("report other"),
            Source::Walk,
            &AtomicBool::new(false),
            &mut |ev| {
                if let Event::Hits(h) = ev {
                    got.extend(h.into_iter().map(|h| h.path));
                }
            },
        );
        got.sort();
        let mut want = vec![
            d.join("Report-2026.txt"),
            d.join("node_modules").join("pkg").join("report.js"),
            d.join("sub").join("deep").join("other.txt"),
            d.join("sub").join("report-old.md"),
        ];
        want.sort();
        assert_eq!(
            got, want,
            "sub/deep 落在 sub 下，只搜一遍；不存在的文件跳过"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 位置规范化_大小写与点点() {
        let d = tmp("canon");
        let sub = d.join("sub");
        assert_eq!(canonical_dir(&d.join("sub").join("deep").join("..")), sub);
        #[cfg(windows)]
        assert_eq!(canonical_dir(&d.join("SUB")), sub, "取磁盘上的真实大小写");
        assert_eq!(
            canonical_dir(Path::new(r"\\no-such-host\share\a\..\b")),
            PathBuf::from(r"\\no-such-host\share\b"),
            "取不到时只在字面上消掉 .."
        );
        let scope = Scope::dirs(vec![d.join("SUB"), d.join("sub").join(".")]).normalized();
        assert_eq!(scope, Scope::dirs(vec![sub]), "同一目录只搜一遍");
        let _ = std::fs::remove_dir_all(&d);
    }

    fn text_tree(name: &str) -> PathBuf {
        let d = tmp(name);
        std::fs::write(d.join("a.txt"), "hello\nTODO: fix\n").unwrap();
        std::fs::write(d.join("sub/b.md"), "nothing here").unwrap();
        std::fs::write(d.join("sub/deep/c.log"), "line1\nline2 todo later\n").unwrap();
        d
    }

    fn content(text: &str) -> Query {
        Query {
            content: Some(ContentQuery {
                text: text.into(),
                ..Default::default()
            }),
            ..q("")
        }
    }

    /// 跑一次，收 (文件名, 行号) 与是否到了上限。
    fn found(root: &Path, q: &Query) -> (Vec<(String, u32)>, bool) {
        let mut got = Vec::new();
        let mut done = None;
        run(
            &Scope::dirs(vec![root.to_path_buf()]),
            q,
            Source::Walk,
            &AtomicBool::new(false),
            &mut |ev| match ev {
                Event::Hits(h) => got.extend(h.into_iter().map(|h| {
                    (
                        h.path.file_name().unwrap().to_string_lossy().into_owned(),
                        h.found.map_or(0, |f| f.line),
                    )
                })),
                Event::Done { truncated, .. } => done = Some(truncated),
                Event::Progress { .. } => {}
            },
        );
        got.sort();
        (got, done.expect("必须以 Done 收尾"))
    }

    #[test]
    fn 查找文本_遍历_行号_只列文件() {
        let d = text_tree("grep");
        let (got, truncated) = found(&d, &content("todo"));
        assert_eq!(got, vec![("a.txt".into(), 2), ("c.log".into(), 2)]);
        assert!(!truncated);
        // 名字条件与内容条件同时生效
        assert_eq!(
            found(
                &d,
                &Query {
                    pattern: "*.log".into(),
                    ..content("todo")
                }
            )
            .0,
            vec![("c.log".into(), 2)]
        );
        // 不包含：目录不列，空文件也算"不包含"
        let inv = Query {
            content: Some(ContentQuery {
                text: "todo".into(),
                invert: true,
                ..Default::default()
            }),
            ..q("")
        };
        let names: Vec<String> = found(&d, &inv).0.into_iter().map(|x| x.0).collect();
        assert!(
            names.contains(&"b.md".to_string()) && names.contains(&"Report-2026.txt".to_string())
        );
        assert!(!names.iter().any(|n| n == "sub" || n == "a.txt"));
        // 上限
        let capped = Query {
            max_hits: 1,
            ..content("todo")
        };
        let (got, truncated) = found(&d, &capped);
        assert_eq!(got.len(), 1);
        assert!(truncated);
        // 正则写错在开头就报
        let mut err = None;
        run(
            &Scope::dirs(vec![d.clone()]),
            &Query {
                content: Some(ContentQuery {
                    text: "(".into(),
                    regex: true,
                    ..Default::default()
                }),
                ..q("")
            },
            Source::Walk,
            &AtomicBool::new(false),
            &mut |ev| {
                if let Event::Done { error, .. } = ev {
                    err = error;
                }
            },
        );
        assert!(err.is_some_and(|e| e.contains("正则")));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 查找文本_取消立即收尾() {
        let d = text_tree("grep-cancel");
        let mut cancelled = false;
        run(
            &Scope::dirs(vec![d.clone()]),
            &content("todo"),
            Source::Walk,
            &AtomicBool::new(true),
            &mut |ev| {
                if let Event::Done { cancelled: c, .. } = ev {
                    cancelled = c;
                }
            },
        );
        assert!(cancelled);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 掩码拆分() {
        let m = Masks::parse(r#"*.rs "my file";main | target\ *.bak"#);
        assert_eq!(m.include, vec!["*.rs", "my file", "main"]);
        assert_eq!(m.exclude_dirs, vec!["target"]);
        assert_eq!(m.exclude_files, vec!["*.bak"]);
        assert_eq!(Masks::parse("  ;; "), Masks::default());
    }

    #[test]
    fn 排除_深度_类型_大小() {
        let d = tmp("filters");
        let ex = Query {
            excludes: vec!["node_modules".into()],
            ..q("report")
        };
        assert_eq!(names(&d, &ex).0, vec!["Report-2026.txt", "report-old.md"]);
        let shallow = Query {
            max_depth: Some(1),
            ..q("")
        };
        assert_eq!(
            names(&d, &shallow).0,
            vec!["Report-2026.txt", "node_modules", "sub"]
        );
        let dirs = Query {
            kind: KindFilter::Dirs,
            ..q("")
        };
        assert_eq!(
            names(&d, &dirs).0,
            vec!["deep", "node_modules", "pkg", "sub"]
        );
        let big = Query {
            size_min: Some(1000),
            ..q("")
        };
        assert_eq!(names(&d, &big).0, vec!["report-old.md"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 时间区间与属性() {
        let d = tmp("attrs");
        let now = SystemTime::now();
        let hour = Duration::from_secs(3600);
        let recent = Query {
            modified_after: Some(now - hour),
            modified_before: Some(now + hour),
            kind: KindFilter::Files,
            ..q("")
        };
        assert_eq!(names(&d, &recent).0.len(), 4, "刚建的四个文件都在区间里");
        let past = Query {
            modified_before: Some(now - hour),
            ..q("")
        };
        assert!(names(&d, &past).0.is_empty(), "一小时前之前：没有");

        let f = d.join("sub/report-old.md");
        let mut perm = std::fs::metadata(&f).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&f, perm.clone()).unwrap();
        let ro = Query {
            attrs: AttrFilter {
                readonly: Some(true),
                ..Default::default()
            },
            ..q("")
        };
        assert_eq!(names(&d, &ro).0, vec!["report-old.md"]);
        let not_ro = Query {
            attrs: AttrFilter {
                readonly: Some(false),
                ..Default::default()
            },
            kind: KindFilter::Files,
            ..q("")
        };
        assert_eq!(names(&d, &not_ro).0.len(), 3);
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        std::fs::set_permissions(&f, perm).unwrap();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 到上限即停并报不完整() {
        let d = tmp("cap");
        let capped = Query {
            max_hits: 2,
            ..q("")
        };
        let (got, truncated) = names(&d, &capped);
        assert_eq!(got.len(), 2);
        assert!(truncated);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 取消后立即收尾() {
        let d = tmp("cancel");
        let mut cancelled = false;
        run(
            &Scope::dirs(vec![d.clone()]),
            &q(""),
            Source::Walk,
            &AtomicBool::new(true),
            &mut |ev| {
                if let Event::Done { cancelled: c, .. } = ev {
                    cancelled = c;
                }
            },
        );
        assert!(cancelled);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 通配匹配() {
        let m = |p: &str, s: &str| {
            glob_match(
                &p.chars().collect::<Vec<_>>(),
                &s.chars().collect::<Vec<_>>(),
            )
        };
        assert!(m("*.rs", "main.rs"));
        assert!(!m("*.rs", "main.rsx"));
        assert!(m("a?c", "abc"));
        assert!(m("*", ""));
        assert!(m("a*b*c", "aXXbYYc"));
        assert!(!m("a*b*c", "aXXbYY"));
    }

    /// 需要 Everything 正在运行：正则、类型、深度走 Everything 那条路也要生效。
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn 真机_everything_正则与选项() {
        if !crate::everything::available() {
            return;
        }
        let d = tmp("ev");
        // 等 Everything 把刚建的文件收进索引
        std::thread::sleep(Duration::from_millis(1500));
        let run_ev = |q: &Query| {
            let mut got = Vec::new();
            let mut src = None;
            run(
                &Scope::dirs(vec![d.clone()]),
                q,
                Source::Everything,
                &AtomicBool::new(false),
                &mut |ev| match ev {
                    Event::Hits(h) => got.extend(
                        h.into_iter()
                            .map(|h| h.path.file_name().unwrap().to_string_lossy().into_owned()),
                    ),
                    Event::Done { source, .. } => src = Some(source),
                    _ => {}
                },
            );
            got.sort();
            (got, src)
        };
        let (got, src) = run_ev(&Query {
            mode: MatchMode::Regex,
            ..q(r"^report-\w+\.md$")
        });
        assert_eq!(src, Some(Source::Everything));
        assert_eq!(got, vec!["report-old.md"]);
        let (got, _) = run_ev(&Query {
            kind: KindFilter::Dirs,
            max_depth: Some(1),
            ..q("")
        });
        assert_eq!(got, vec!["node_modules", "sub"]);
        let (got, _) = run_ev(&Query {
            excludes: vec!["node_modules".into()],
            ..q("report")
        });
        assert_eq!(got, vec!["Report-2026.txt", "report-old.md"]);
        let (got, _) = run_ev(&q(r"*.md *.js | node_modules\"));
        assert_eq!(got, vec!["report-old.md"], "取或 + 排除目录");

        // 全盘 + 查找文本：先问 Everything 要候选，再读内容
        let unique = format!("windfm-grep-unique-{}.txt", std::process::id());
        std::fs::write(d.join(&unique), "x\nthe needle is here\n").unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        let mut got = Vec::new();
        let mut src = None;
        run(
            &Scope::All,
            &Query {
                pattern: unique.clone(),
                content: Some(ContentQuery {
                    text: "NEEDLE".into(),
                    ..Default::default()
                }),
                ..q("")
            },
            Source::Everything,
            &AtomicBool::new(false),
            &mut |ev| match ev {
                Event::Hits(h) => got.extend(h.into_iter().map(|h| h.found.map(|f| f.line))),
                Event::Done { source, .. } => src = Some(source),
                _ => {}
            },
        );
        assert_eq!(src, Some(Source::Everything));
        assert_eq!(got, vec![Some(2)]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(windows)]
    #[test]
    fn everything_查询串() {
        let s = everything_query(
            None,
            &Query {
                kind: KindFilter::Files,
                case_sensitive: true,
                ..q("*.rs main | *.bak")
            },
        );
        assert_eq!(
            s, "case: file: <\"*.rs\"|\"main\">",
            "多个掩码取或，排除不送"
        );
        let s = everything_query(None, &q("x*y"));
        assert_eq!(s, "\"x*y\"");
        let s = everything_query(None, &content("todo"));
        assert_eq!(s, "file:", "查找文本只要文件");
    }
}
