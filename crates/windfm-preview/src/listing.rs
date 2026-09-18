//! 目录与压缩包的条目列表。

use windfm_core::entry::EntryKind;
use windfm_core::format::{format_time, human_size};
use windfm_core::{natural_cmp, Entry};

use crate::{ListRow, PreviewData, Provider, Source};

/// 列出来的条目上限。列目录是同步的，上万项格式化一遍就够卡一下；预览要的是
/// "这里面大概是什么"，不是完整清单。
pub const LIST_LIMIT: usize = 500;

pub struct DirProvider;

impl Provider for DirProvider {
    fn id(&self) -> &'static str {
        "dir"
    }

    fn can_handle(&self, src: &Source) -> bool {
        src.is_dir
    }

    fn preview(&self, src: &Source) -> Option<PreviewData> {
        Some(make_listing(src, "目录"))
    }
}

pub struct ArchiveProvider;

impl Provider for ArchiveProvider {
    fn id(&self) -> &'static str {
        "archive"
    }

    /// 只认**压缩包本身**，不认包内的条目。
    ///
    /// 包内嵌套包进不去，要挡在外面，否则列出来的会是外层包按错误路径解释的一堆
    /// 无关条目。这个判断由宿主做好了放进 `archive_format`——它知道 vfs 的规则。
    fn can_handle(&self, src: &Source) -> bool {
        src.archive_format.is_some()
    }

    fn preview(&self, src: &Source) -> Option<PreviewData> {
        let fmt = src.archive_format?;
        let kind = format!("{fmt} 压缩包 · {}", human_size(src.size));
        Some(make_listing(src, &kind))
    }
}

/// `kind` 是顶部信息行的前缀。
fn make_listing(src: &Source, kind: &str) -> PreviewData {
    let title = src.name.to_string();
    let entries = match (src.list)() {
        Ok(v) => v,
        Err(e) => {
            return PreviewData::Info {
                title,
                lines: vec![kind.to_string(), format!("无法读取：{e}")],
            }
        }
    };
    let (dirs, files) = count_kinds(&entries);
    let (rows, more) = build_rows(entries, LIST_LIMIT);
    PreviewData::Listing {
        title,
        info: format!("{kind} · {dirs} 个目录，{files} 个文件"),
        rows,
        more,
    }
}

/// 符号链接指向目录时也按目录排在前面——面板里就是这么排的，预览别自成一套。
fn is_dir_like(e: &Entry) -> bool {
    matches!(
        e.kind,
        EntryKind::Dir | EntryKind::Parent | EntryKind::Symlink { to_dir: true }
    )
}

fn count_kinds(entries: &[Entry]) -> (usize, usize) {
    let dirs = entries.iter().filter(|e| is_dir_like(e)).count();
    (dirs, entries.len() - dirs)
}

/// 排序（目录在前 + 自然序）并截断到 `limit`，返回行与被省略的条目数。
pub fn build_rows(mut entries: Vec<Entry>, limit: usize) -> (Vec<ListRow>, usize) {
    entries.sort_by(|a, b| {
        is_dir_like(b)
            .cmp(&is_dir_like(a))
            .then_with(|| natural_cmp(&a.name, &b.name))
    });
    let more = entries.len().saturating_sub(limit);
    let rows = entries
        .into_iter()
        .take(limit)
        .map(|e| {
            let is_dir = is_dir_like(&e);
            ListRow {
                name: e.name,
                size: if is_dir {
                    "<DIR>".into()
                } else {
                    human_size(e.size.unwrap_or(0))
                },
                time: e
                    .modified
                    .map(|t| format_time(t, "%Y-%m-%d %H:%M"))
                    .unwrap_or_default(),
                is_dir,
            }
        })
        .collect();
    (rows, more)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Fake;
    use std::time::{Duration, UNIX_EPOCH};
    use windfm_core::Attrs;

    fn entry(name: &str, dir: bool, size: u64) -> Entry {
        Entry {
            name: name.into(),
            kind: if dir { EntryKind::Dir } else { EntryKind::File },
            size: (!dir).then_some(size),
            modified: Some(UNIX_EPOCH + Duration::from_secs(1_700_000_000)),
            created: None,
            attrs: Attrs::default(),
        }
    }

    #[test]
    fn 条目列表目录在前且自然序() {
        let entries = vec![
            entry("file10.txt", false, 2048),
            entry("file2.txt", false, 100),
            entry("zdir", true, 0),
            entry("adir", true, 0),
        ];
        let (rows, more) = build_rows(entries, 10);
        assert_eq!(more, 0);
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["adir", "zdir", "file2.txt", "file10.txt"]);
        assert_eq!(rows[0].size, "<DIR>");
        assert_eq!(rows[3].size, "2.0 KB");
        assert!(rows[0].is_dir && !rows[3].is_dir);
    }

    #[test]
    fn 条目列表按上限截断并报剩余数() {
        let entries: Vec<Entry> = (0..12).map(|i| entry(&format!("f{i}"), false, 1)).collect();
        let (rows, more) = build_rows(entries, 5);
        assert_eq!(rows.len(), 5);
        assert_eq!(more, 7);
        // 截断发生在排序**之后**，留下的必须是自然序的前 5 个
        assert_eq!(rows[4].name, "f4");
    }

    #[test]
    fn 统计只数目录与文件两类() {
        let entries = vec![
            entry("a", true, 0),
            entry("b", false, 1),
            entry("c", false, 1),
            Entry {
                kind: EntryKind::Symlink { to_dir: true },
                ..entry("d", false, 0)
            },
        ];
        assert_eq!(count_kinds(&entries), (2, 2));
    }

    #[test]
    fn 目录预览列出条目并统计() {
        let f = Fake::dir("sub", vec![entry("a", true, 0), entry("b.txt", false, 9)]);
        let data = f.with(|s| DirProvider.preview(s)).unwrap();
        let PreviewData::Listing { info, rows, .. } = data else {
            panic!("应当是列表");
        };
        assert!(
            info.starts_with("目录 ·") && info.contains("1 个目录，1 个文件"),
            "{info}"
        );
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn 压缩包只认包本身_不认包内条目() {
        let mut f = Fake::file("pkg.zip", b"");
        f.archive_format = Some("ZIP".into());
        assert!(f.with(|s| ArchiveProvider.can_handle(s)), "包本身该认");

        // 包**内**的条目：宿主不会给 archive_format，否则会按外层包列出一堆无关条目
        let mut inner = Fake::file("inner.zip", b"");
        inner.in_archive = true;
        assert!(
            !inner.with(|s| ArchiveProvider.can_handle(s)),
            "包内的不该认"
        );
    }
}
