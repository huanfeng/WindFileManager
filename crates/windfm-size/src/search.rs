//! 文件名搜索：Everything 在跑就问它（整卷索引，毫秒级、可搜全盘），否则自己遍历
//! 当前目录子树（有预算：看过的条目数到上限就停，报"结果不完整"，不让界面挂死）。

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Everything,
    Walk,
}

#[derive(Clone, Debug)]
pub struct SearchResult {
    pub hits: Vec<Hit>,
    pub source: Source,
    /// 命中数到了上限、或遍历预算用完：还有没列出来的。
    pub truncated: bool,
}

/// 遍历回退最多看多少个条目。SSD 上几十万条一两秒，再多界面就明显卡了。
const WALK_BUDGET: usize = 200_000;

/// 在 `scope`（`None` = 全盘，只有 Everything 能做）里找名字含 `needle` 的项，最多 `max` 条。
/// `use_everything` 为假时直接遍历（用户在设置里关掉了借力）。
pub fn search(
    scope: Option<&Path>,
    needle: &str,
    max: usize,
    use_everything: bool,
) -> SearchResult {
    let needle = needle.trim();
    #[cfg(windows)]
    if use_everything && everything::available() {
        if let Some(hits) = everything::search(scope, needle, max as u32, Duration::from_secs(5)) {
            let truncated = hits.len() >= max;
            // 作用域再兜一道底：查询语言那边已经把词加了引号，这里保证无论如何不把范围外的
            // 路径交给界面去导航
            let hits = hits
                .into_iter()
                .filter(|h| scope.is_none_or(|s| h.path.starts_with(s)))
                .map(|h| Hit {
                    path: h.path,
                    is_dir: h.is_dir,
                    size: h.size,
                })
                .collect();
            return SearchResult {
                hits,
                source: Source::Everything,
                truncated,
            };
        }
    }
    #[cfg(not(windows))]
    let _ = (use_everything, Duration::ZERO);
    let Some(root) = scope else {
        return SearchResult {
            hits: Vec::new(),
            source: Source::Walk,
            truncated: false,
        };
    };
    walk(root, needle, max)
}

#[cfg(windows)]
use crate::everything;

/// 空格分词，每个词都要在名字里出现（不区分大小写）——与 Everything 的默认口径一致。
fn matches(name: &str, words: &[String]) -> bool {
    let lower = name.to_lowercase();
    words.iter().all(|w| lower.contains(w.as_str()))
}

fn walk(root: &Path, needle: &str, max: usize) -> SearchResult {
    let words: Vec<String> = needle
        .split_whitespace()
        .map(|w| w.to_lowercase())
        .collect();
    let mut hits = Vec::new();
    let mut seen = 0usize;
    let mut truncated = false;
    let mut queue: VecDeque<PathBuf> = VecDeque::from([root.to_path_buf()]);
    'outer: while let Some(dir) = queue.pop_front() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            seen += 1;
            if seen > WALK_BUDGET {
                truncated = true;
                break 'outer;
            }
            let Ok(ft) = e.file_type() else { continue };
            let is_dir = ft.is_dir();
            if is_dir && !ft.is_symlink() {
                queue.push_back(e.path());
            }
            let name = e.file_name();
            if !words.is_empty() && !matches(&name.to_string_lossy(), &words) {
                continue;
            }
            let size = if is_dir {
                0
            } else {
                e.metadata().map(|m| m.len()).unwrap_or(0)
            };
            hits.push(Hit {
                path: e.path(),
                is_dir,
                size,
            });
            if hits.len() >= max {
                truncated = true;
                break 'outer;
            }
        }
    }
    SearchResult {
        hits,
        source: Source::Walk,
        truncated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 遍历_多词_不区分大小写_到上限即停() {
        let d = std::env::temp_dir().join(format!("windfm-search-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("sub/deep")).unwrap();
        std::fs::write(d.join("Report-2026.txt"), b"").unwrap();
        std::fs::write(d.join("sub/report-old.md"), b"").unwrap();
        std::fs::write(d.join("sub/deep/other.txt"), b"x").unwrap();
        let r = walk(&d, "REPORT", 10);
        let mut names: Vec<String> = r
            .hits
            .iter()
            .map(|h| h.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec!["Report-2026.txt", "report-old.md"]);
        assert!(!r.truncated);
        let r = walk(&d, "report 2026", 10);
        assert_eq!(r.hits.len(), 1);
        let r = walk(&d, "", 2);
        assert_eq!(r.hits.len(), 2);
        assert!(r.truncated);
        let _ = std::fs::remove_dir_all(&d);
    }
}
