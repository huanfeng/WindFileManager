//! WindFM 领域模型。本 crate **不依赖任何 GUI**，所有逻辑可在无窗口环境下单测。
//!
//! 分层见 `docs/DESIGN.md` §3：`app → viewer/shell/size/ops/vfs → core`。

pub mod colors;
pub mod command;
pub mod config;
pub mod entry;
pub mod format;
pub mod history;
pub mod keymap;
pub mod selection;
pub mod session;
pub mod sort;

pub use command::Command;
pub use config::{Config, HotDir, SelectionMode, Tool};
pub use entry::{Attrs, Entry, EntryKind};
pub use history::History;
pub use keymap::{Keymap, Profile};
pub use selection::Selection;
pub use session::Session;
pub use sort::{natural_cmp, sort_entries, SortKey, SortOrder, SortSpec};
