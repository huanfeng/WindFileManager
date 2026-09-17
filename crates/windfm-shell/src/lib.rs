//! 平台集成：驱动器 / 卷、用外部程序打开、文件图标。
//!
//! 每个能力都有全平台可编译的签名；平台缺实现的返回 `None` / 退化行为，上层据此
//! 回退（例如没有系统图标就画通用图标）。

pub mod ctxmenu;
pub mod drives;
pub mod icons;
pub mod open;
pub mod recycle;

pub use ctxmenu::{show_shell_menu, MenuChoice};
pub use drives::{list_drives, Drive, DriveKind};
pub use icons::{file_icon_rgba, IconKey, RgbaIcon};
pub use open::{open_default, open_terminal, run_tool, show_properties};
pub use recycle::recycle_available;

/// 在**当前线程**初始化 COM（单线程套间）。给要调 Shell API 的工作线程用：
/// `SHGetFileInfo` 解析 lnk 走 `IShellLink`，没初始化 COM 会失败或直接崩。
/// 重复调用无害（返回 S_FALSE）；线程退出不反初始化，进程结束一并回收。
pub fn init_thread_com() {
    #[cfg(windows)]
    {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        // SAFETY: 只在本线程生效的初始化调用，无内存安全前提。
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    }
}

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
