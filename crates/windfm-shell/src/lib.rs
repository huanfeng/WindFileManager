//! 平台集成：驱动器 / 卷、用外部程序打开、文件图标。
//!
//! 每个能力都有全平台可编译的签名；平台缺实现的返回 `None` / 退化行为，上层据此
//! 回退（例如没有系统图标就画通用图标）。

pub mod ctxmenu;
pub mod drives;
pub mod icons;
pub mod open;

pub use ctxmenu::{show_shell_menu, MenuChoice};
pub use drives::{list_drives, Drive, DriveKind};
pub use icons::{file_icon_rgba, IconKey, RgbaIcon};
pub use open::{open_default, open_terminal, run_tool, show_properties};

/// 此刻 Shift 是否按着。外部拖放（WM_DROPFILES）不带修饰键，落下时问一次：按着 = 移动。
pub fn shift_held() -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_SHIFT};
        // 最高位 = 当前按下
        (unsafe { GetAsyncKeyState(VK_SHIFT.0 as i32) } as u16 & 0x8000) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}
