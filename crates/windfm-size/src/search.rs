//! 文件名搜索：Everything 索引（整卷、毫秒级、可搜全盘）或自己遍历（局域网共享、
//! Everything 没索引的位置）。两条路吃同一份 [`Query`]、产出同一种 [`Event`] 流。
//!
//! 结果是**流式**交出的：遍历每攒一批命中、或每隔一小段时间，就经回调交出一批，
//! 外加进度（看过几个目录、正在看哪个）。调用方把它转回 UI 线程追加显示，于是
//! 慢速位置（网络盘上一层层列目录）也能边搜边出，而且随时可停（`cancel`）。
//!
//! Everything 那条路一次问完：它本来就快，没必要流式；但名字以外的条件（大小、
//! 时间、隐藏、排除、深度）由这里统一再筛一遍，两条路的口径因此一致。

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

/// 名字怎么匹配。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MatchMode {
    /// 空格分词，每个词都要出现在名字里（Everything 的默认口径）。
    #[default]
    Contains,
    /// 空格分词；带 `*` / `?` 的词要匹配**整个**名字，不带的照旧按包含。
    /// 于是 `*.rs main` = 扩展名是 rs、名字里有 main。
    Wildcard,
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
    /// 修改时间不早于此刻。
    pub modified_after: Option<SystemTime>,
    /// 名字等于其中之一（不分大小写，可带通配符）的项不列、也不往下走。
    pub excludes: Vec<String>,
    /// 最多往下几层：1 = 只看范围目录本身的直接子项。`None` = 不限。
    pub max_depth: Option<u32>,
    /// 命中到此为止，报"结果不完整"。
    pub max_hits: usize,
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
            excludes: Vec::new(),
            max_depth: None,
            max_hits: 2000,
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
}

/// 搜索过程中交给调用方的消息。
#[derive(Clone, Debug)]
pub enum Event {
    /// 新的一批命中（按发现顺序）。
    Hits(Vec<Hit>),
    /// 进度：看过的目录数、条目数，以及正在看的目录。
    Progress {
        dirs: u64,
        entries: u64,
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

/// 名字匹配器：由 [`Query`] 编出来，正则写错在这一步报。
pub struct Matcher {
    kind: MatcherKind,
}

enum MatcherKind {
    /// 每个词（已按大小写要求预处理）。
    Words {
        words: Vec<Word>,
        case_sensitive: bool,
    },
    Regex(regex::Regex),
}

enum Word {
    Contains(String),
    Glob(Vec<char>),
}

impl Matcher {
    pub fn new(q: &Query) -> Result<Self, String> {
        let kind = match q.mode {
            MatchMode::Regex => {
                let re = regex::RegexBuilder::new(q.pattern.trim())
                    .case_insensitive(!q.case_sensitive)
                    .build()
                    .map_err(|e| format!("正则写得不对：{e}"))?;
                MatcherKind::Regex(re)
            }
            mode => {
                let fold = |s: &str| {
                    if q.case_sensitive {
                        s.to_string()
                    } else {
                        s.to_lowercase()
                    }
                };
                let words = q
                    .pattern
                    .split_whitespace()
                    .map(|w| {
                        let w = fold(w);
                        if mode == MatchMode::Wildcard && w.contains(['*', '?']) {
                            Word::Glob(w.chars().collect())
                        } else {
                            Word::Contains(w)
                        }
                    })
                    .collect();
                MatcherKind::Words {
                    words,
                    case_sensitive: q.case_sensitive,
                }
            }
        };
        Ok(Self { kind })
    }

    /// 名字是否满足。空的搜索词匹配一切（只按其他条件筛）。
    pub fn name_matches(&self, name: &str) -> bool {
        match &self.kind {
            MatcherKind::Regex(re) => re.is_match(name),
            MatcherKind::Words {
                words,
                case_sensitive,
            } => {
                let folded;
                let name = if *case_sensitive {
                    name
                } else {
                    folded = name.to_lowercase();
                    &folded
                };
                words.iter().all(|w| match w {
                    Word::Contains(s) => name.contains(s.as_str()),
                    Word::Glob(p) => glob_match(p, &name.chars().collect::<Vec<_>>()),
                })
            }
        }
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

/// 除名字之外的条件（类型、大小、时间）。
fn attrs_match(q: &Query, is_dir: bool, size: u64, modified: Option<SystemTime>) -> bool {
    match q.kind {
        KindFilter::Files if is_dir => return false,
        KindFilter::Dirs if !is_dir => return false,
        _ => {}
    }
    if q.size_min.is_some() || q.size_max.is_some() {
        if is_dir {
            return false;
        }
        if q.size_min.is_some_and(|m| size < m) || q.size_max.is_some_and(|m| size > m) {
            return false;
        }
    }
    if let Some(after) = q.modified_after {
        if modified.is_none_or(|m| m < after) {
            return false;
        }
    }
    true
}

/// 隐藏 / 系统项。
fn is_hidden(name: &str, meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        let _ = name;
        use std::os::windows::fs::MetadataExt;
        const HIDDEN: u32 = 0x2;
        const SYSTEM: u32 = 0x4;
        meta.file_attributes() & (HIDDEN | SYSTEM) != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        name.starts_with('.')
    }
}

/// 名字条件之外，是否还要逐项读元数据（大小 / 时间 / 隐藏）。
fn needs_meta(q: &Query) -> bool {
    q.size_min.is_some() || q.size_max.is_some() || q.modified_after.is_some() || !q.include_hidden
}

/// 搜。`scope` 为 `None` 表示全盘（只有 Everything 能做）。`source` 由调用方定（它知道
/// 范围是不是网络位置、设置里是否允许借力 Everything）；选了 Everything 但它没在跑 /
/// 没回应，在有范围时退回遍历。
///
/// 回调在**本线程**上被调用；最后一定以一条 [`Event::Done`] 收尾。
pub fn run(
    scope: Option<&Path>,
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
    if source == Source::Everything {
        match everything_search(scope, q, &matcher) {
            Some(hits) => {
                let truncated = hits.len() >= q.max_hits;
                let hits: Vec<Hit> = hits.into_iter().take(q.max_hits).collect();
                for chunk in hits.chunks(BATCH_MAX * 8) {
                    sink(Event::Hits(chunk.to_vec()));
                }
                sink(Event::Done {
                    source: Source::Everything,
                    truncated,
                    cancelled: false,
                    error: None,
                });
                return;
            }
            None if scope.is_none() => {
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
    let Some(root) = scope else {
        sink(Event::Done {
            source: Source::Walk,
            truncated: false,
            cancelled: false,
            error: Some("全盘搜索需要 Everything；请选定一个目录作为范围".into()),
        });
        return;
    };
    walk(root, q, &matcher, cancel, sink);
}

fn walk(root: &Path, q: &Query, m: &Matcher, cancel: &AtomicBool, sink: &mut dyn FnMut(Event)) {
    let excludes = compile_excludes(q);
    let meta_needed = needs_meta(q);
    let mut batch: Vec<Hit> = Vec::new();
    let mut last_flush = Instant::now();
    let (mut dirs, mut entries, mut hits) = (0u64, 0u64, 0usize);
    let mut truncated = false;
    let mut cancelled = false;
    // 广度优先：浅层的结果先出来，用户多半要找的就在附近
    let mut queue: VecDeque<(PathBuf, u32)> = VecDeque::from([(root.to_path_buf(), 0)]);
    'outer: while let Some((dir, depth)) = queue.pop_front() {
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        dirs += 1;
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            entries += 1;
            if entries % 256 == 0 && cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break 'outer;
            }
            let Ok(ft) = e.file_type() else { continue };
            let name_os = e.file_name();
            let name = name_os.to_string_lossy();
            if excluded(&name, &excludes) {
                continue;
            }
            let is_dir = ft.is_dir();
            let meta = if meta_needed || m.name_matches(&name) {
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
            if !m.name_matches(&name) {
                continue;
            }
            let size = if is_dir {
                0
            } else {
                meta.as_ref().map_or(0, |md| md.len())
            };
            let modified = meta.as_ref().and_then(|md| md.modified().ok());
            if !attrs_match(q, is_dir, size, modified) {
                continue;
            }
            batch.push(Hit {
                path: e.path(),
                is_dir,
                size,
                modified,
            });
            hits += 1;
            if hits >= q.max_hits {
                truncated = true;
                break 'outer;
            }
            if batch.len() >= BATCH_MAX {
                sink(Event::Hits(std::mem::take(&mut batch)));
                last_flush = Instant::now();
            }
        }
        if last_flush.elapsed() >= BATCH_EVERY {
            if !batch.is_empty() {
                sink(Event::Hits(std::mem::take(&mut batch)));
            }
            sink(Event::Progress {
                dirs,
                entries,
                current: dir.clone(),
            });
            last_flush = Instant::now();
        }
    }
    if !batch.is_empty() {
        sink(Event::Hits(batch));
    }
    sink(Event::Progress {
        dirs,
        entries,
        current: root.to_path_buf(),
    });
    sink(Event::Done {
        source: Source::Walk,
        truncated,
        cancelled,
        error: None,
    });
}

/// 问 Everything，再按这里的口径补筛。`None` = 没在跑 / 没回应 / 非 Windows。
#[cfg(windows)]
fn everything_search(scope: Option<&Path>, q: &Query, m: &Matcher) -> Option<Vec<Hit>> {
    if !crate::everything::available() {
        return None;
    }
    let search = everything_query(scope, q);
    // 名字以外的条件在这边筛，会筛掉一部分：多要一些，免得筛完不够数却报"完整"
    let want = if needs_meta(q) || !q.excludes.is_empty() || q.max_depth.is_some() {
        (q.max_hits.saturating_mul(4)).min(50_000)
    } else {
        q.max_hits
    } as u32;
    let raw = crate::everything::search_raw(&search, want, EVERYTHING_TIMEOUT)?;
    let excludes = compile_excludes(q);
    let base_depth = scope.map_or(0, |s| s.components().count());
    let mut out = Vec::new();
    for h in raw {
        if scope.is_some_and(|s| !h.path.starts_with(s)) {
            continue;
        }
        let name = h
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        // 名字再核一遍：Everything 的通配 / 正则方言与这里不尽相同，以这里为准
        if !m.name_matches(&name) {
            continue;
        }
        if let Some(d) = q.max_depth {
            if h.path.components().count().saturating_sub(base_depth) > d as usize {
                continue;
            }
        }
        if !excludes.is_empty() {
            let rel = scope
                .and_then(|s| h.path.strip_prefix(s).ok())
                .unwrap_or(&h.path);
            if rel
                .components()
                .any(|c| excluded(&c.as_os_str().to_string_lossy(), &excludes))
            {
                continue;
            }
        }
        let meta = std::fs::metadata(&h.path).ok();
        if !q.include_hidden && meta.as_ref().is_some_and(|md| is_hidden(&name, md)) {
            continue;
        }
        let modified = meta.as_ref().and_then(|md| md.modified().ok());
        if !attrs_match(q, h.is_dir, h.size, modified) {
            continue;
        }
        out.push(Hit {
            path: h.path,
            is_dir: h.is_dir,
            size: h.size,
            modified,
        });
    }
    Some(out)
}

#[cfg(not(windows))]
fn everything_search(_: Option<&Path>, _: &Query, _: &Matcher) -> Option<Vec<Hit>> {
    None
}

/// 拼 Everything 查询串。用户输入每个词整体加引号：不让 `|`、`!`、`<>` 这些查询语言
/// 符号把范围之外的结果带出来（Windows 文件名不含 `"`）。引号里通配符照样生效。
#[cfg(windows)]
fn everything_query(scope: Option<&Path>, q: &Query) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(d) = scope {
        parts.push(crate::everything::dir_term(d));
    }
    if q.case_sensitive {
        parts.push("case:".into());
    }
    match q.kind {
        KindFilter::Files => parts.push("file:".into()),
        KindFilter::Dirs => parts.push("folder:".into()),
        KindFilter::Any => {}
    }
    match q.mode {
        MatchMode::Regex => {
            let p = q.pattern.trim().replace('"', "");
            if !p.is_empty() {
                parts.push(format!("regex:\"{p}\""));
            }
        }
        MatchMode::Contains | MatchMode::Wildcard => {
            for w in q.pattern.split_whitespace() {
                let w = w.replace('"', "");
                // 包含模式下用户打的 `*` / `?` 只当普通字符：Everything 不认转义，干脆去掉
                let w = if q.mode == MatchMode::Contains {
                    w.replace(['*', '?'], "")
                } else {
                    w
                };
                if !w.is_empty() {
                    parts.push(format!("\"{w}\""));
                }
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
        d
    }

    fn names(root: &Path, q: &Query) -> (Vec<String>, bool) {
        let mut got = Vec::new();
        let mut done = None;
        run(
            Some(root),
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
    fn 包含_多词_不区分大小写() {
        let d = tmp("contains");
        assert_eq!(
            names(&d, &q("REPORT")).0,
            vec!["Report-2026.txt", "report-old.md", "report.js"]
        );
        assert_eq!(names(&d, &q("report 2026")).0, vec!["Report-2026.txt"]);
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
        let w = Query {
            mode: MatchMode::Wildcard,
            ..q("*.txt")
        };
        assert_eq!(names(&d, &w).0, vec!["Report-2026.txt", "other.txt"]);
        let w2 = Query {
            mode: MatchMode::Wildcard,
            ..q("*.txt rep")
        };
        assert_eq!(names(&d, &w2).0, vec!["Report-2026.txt"]);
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
            Some(&d),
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
                Some(&d),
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
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(windows)]
    #[test]
    fn everything_查询串() {
        let s = everything_query(
            None,
            &Query {
                mode: MatchMode::Wildcard,
                kind: KindFilter::Files,
                case_sensitive: true,
                ..q("*.rs a|b")
            },
        );
        assert_eq!(s, "case: file: \"*.rs\" \"a|b\"");
        let s = everything_query(None, &q("x*y"));
        assert_eq!(s, "\"xy\"", "包含模式下 * 不当通配");
    }
}
