//! 平台集成：驱动器 / 卷、用外部程序打开、文件图标。
//!
//! 每个能力都有全平台可编译的签名；平台缺实现的返回 `None` / 退化行为，上层据此
//! 回退（例如没有系统图标就画通用图标）。

pub mod drives;
pub mod icons;
pub mod open;

pub use drives::{list_drives, Drive, DriveKind};
pub use icons::{file_icon_rgba, IconKey, RgbaIcon};
pub use open::{open_default, open_terminal, run_tool, show_properties};
