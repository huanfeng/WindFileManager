//! WindFM 领域模型。本 crate **不依赖任何 GUI**，所有逻辑可在无窗口环境下单测。
//!
//! 分层见 `docs/DESIGN.md` §3：`app → viewer/shell/size/ops/vfs → core`。

pub mod collate;
pub mod colors;
pub mod command;
pub mod config;
pub mod entry;
pub mod format;
pub mod history;
pub mod hotdirs;
pub mod keymap;
pub mod selection;
pub mod session;
pub mod sort;
pub mod text_enc;

/// 重命名框的默认选区：`name` 主名部分的字符范围 `[0, 点之前)`。
/// 没有扩展名、或点在开头（`.gitignore`）时返回 `None`（调用方按全选处理）。
pub fn stem_range(name: &str) -> Option<(usize, usize)> {
    let dot = name.rfind('.')?;
    if dot == 0 {
        return None;
    }
    Some((0, name[..dot].chars().count()))
}

pub use collate::{name_matches, Collation, Collator, MatchOpts};
pub use command::Command;
pub use config::{Config, SelectionMode, Tool, UnpackMode};
pub use entry::{last_segment, Attrs, Entry, EntryKind};
pub use history::History;
pub use hotdirs::{HotDir, HotNode};
pub use keymap::{Keymap, Profile};
pub use selection::Selection;
pub use session::{ResolvedTabs, Session};
pub use sort::{natural_cmp, sort_entries, SortKey, SortOrder, SortSpec};

#[cfg(test)]
mod stem_tests {
    use super::stem_range;

    #[test]
    fn 主名范围() {
        assert_eq!(stem_range("report.txt"), Some((0, 6)));
        assert_eq!(stem_range("a.tar.gz"), Some((0, 5)));
        assert_eq!(stem_range("报告.docx"), Some((0, 2)));
        assert_eq!(stem_range(".gitignore"), None);
        assert_eq!(stem_range("Makefile"), None);
    }
}
