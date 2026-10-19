//! 平台集成：驱动器 / 卷、用外部程序打开、文件图标。
//!
//! 每个能力都有全平台可编译的签名；平台缺实现的返回 `None` / 退化行为，上层据此
//! 回退（例如没有系统图标就画通用图标）。

pub mod clipboard;
pub mod ctxmenu;
pub mod drives;
pub mod icons;
pub mod open;
pub mod pdf;
pub mod progress;
pub mod props;
pub mod recycle;
pub mod thumb;

pub use clipboard::{
    clear_clipboard, clipboard_has_files, clipboard_has_pasteable, clipboard_sequence,
    get_clipboard_files, get_clipboard_image, get_clipboard_text, set_clipboard_files,
    ClipboardFiles,
};
pub use ctxmenu::{show_shell_menu, MenuChoice};
pub use drives::{list_drives, watch_drives, Drive, DriveKind};
pub use icons::{file_icon_rgba, IconKey, RgbaIcon};
pub use open::{open_default, open_terminal, run_tool, show_properties};
pub use pdf::{render_pdf, PdfPages};
pub use progress::{confirm_box, cursor_over_own_window, run_with_progress};
pub use props::shell_properties;
pub use recycle::recycle_available;
pub use thumb::{big_icon_rgba, has_thumbnail, thumbnail_rgba};

/// 在**当前线程**初始化 COM（单线程套间）。给要调 Shell API 的工作线程用：
/// `SHGetFileInfo` 解析 lnk 走 `IShellLink`，没初始化 COM 会失败或直接崩。
/// 重复调用无害（返回 S_FALSE）；线程退出不反初始化，进程结束一并回收。
/// 把"向 shell 要图"的测试串起来。
///
/// `SHGetImageList`（取 48/256 档图标）与 `SHGetFileInfo`（取 16/32 档）并发调用时，
/// 后者会直接返回 0——shell32 在初始化系统图像列表期间不接别的取图请求。产品里
/// 不会撞上：所有取图都排在同一条图标工作线程上顺序执行。但 Rust 的测试各跑一个
/// 线程，不锁就会偶发失败，而且失败的是**另一个**测试，查起来毫无头绪。
#[cfg(test)]
pub(crate) fn shell_test_guard() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    init_thread_com();
    // 前一个测试 panic 会让锁中毒，但这里锁的只是"别同时调 shell"，没有被破坏的状态
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// 向 shell 要图标（`SHGetFileInfo` / `SHGetImageList`）的进程级互斥。
///
/// 这两个并发时后者会直接失败（见 `shell_test_guard`）。原先所有取图都排在图标工作
/// 线程上，自然串行；快速预览也要取大图标之后，就有两条线程了，不锁的话列表里会
/// 偶发丢图标。取图标只占几毫秒，串起来无感。内容缩略图不走图像列表，不在此列。
pub(crate) fn image_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// OneDrive 一类"按需下载"的占位文件：内容还在云端，读它（包括取属性、缩略图、
/// 整份读 PDF）会触发下载。预览据此跳过，免得光标扫过就开始拉几个 GB。
pub fn is_cloud_placeholder(path: &std::path::Path) -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::Storage::FileSystem::{
            GetFileAttributesW, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
            FILE_ATTRIBUTE_RECALL_ON_OPEN, INVALID_FILE_ATTRIBUTES,
        };
        let wide = thumb::wide_path(path);
        // SAFETY: wide 以 NUL 结尾，活到调用结束。
        let a = unsafe { GetFileAttributesW(windows::core::PCWSTR(wide.as_ptr())) };
        if a == INVALID_FILE_ATTRIBUTES {
            return false;
        }
        let cloud = FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0
            | FILE_ATTRIBUTE_RECALL_ON_OPEN.0
            | FILE_ATTRIBUTE_OFFLINE.0;
        a & cloud != 0
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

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
        use windows::Win32::UI::Input::KeyboardAndMouse::VK_SHIFT;
        key_held(VK_SHIFT.0)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 此刻 Ctrl 是否按着。右键菜单据此在系统菜单与 WindFM 菜单之间换一种：
/// 菜单可能在按下时、松开时或长按到点时弹出，不是每条路都带着那次指针事件的修饰键，
/// 统一在弹的那一刻问。
pub fn ctrl_held() -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Input::KeyboardAndMouse::VK_CONTROL;
        key_held(VK_CONTROL.0)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
fn key_held(vk: u16) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    // 最高位 = 当前按下
    (unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000) != 0
}
