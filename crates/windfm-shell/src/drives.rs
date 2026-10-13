//! 驱动器 / 卷枚举。

use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveKind {
    Fixed,
    Removable,
    Network,
    Optical,
    RamDisk,
    Unknown,
}

#[derive(Clone, Debug)]
pub struct Drive {
    /// 根路径：Windows `C:\`，macOS `/` 或 `/Volumes/Name`。
    pub path: PathBuf,
    /// 短名：Windows 盘符 `C`，macOS 卷名。
    pub short: String,
    /// 卷标（可能为空）。
    pub label: String,
    pub kind: DriveKind,
    pub total: u64,
    pub free: u64,
}

impl Drive {
    /// 驱动器栏与菜单里的显示名：`C: [系统]`。
    pub fn display(&self) -> String {
        if self.label.is_empty() {
            self.short.clone()
        } else {
            format!("{} [{}]", self.short, self.label)
        }
    }
}

/// 列出可用的驱动器。
///
/// 可移动盘**没插介质**的不列：读卡器每个卡槽都占一个盘符，插卡之前点进去只会报
/// "设备未就绪"。插上卡、插上 U 盘之后由 [`watch_drives`] 发现并补上。
#[cfg(windows)]
pub fn list_drives() -> Vec<Drive> {
    imp::scan(true)
}

/// 起一个后台线程盯着驱动器的增减：插拔 U 盘、读卡器里插卡拔卡、映射 / 断开网络盘。
/// 有变化就把新的列表交给 `on_change`（在该线程上调用），返回 false 表示接收方已消失、
/// 线程退出。
///
/// 主要靠系统通知，即时反应：设备插拔的 `WM_DEVICECHANGE` 广播，加上资源管理器自己用的
/// 外壳通知（`SHCNE_MEDIAINSERTED` 等——读卡器插卡**不改变盘符集合**，设备广播未必报，
/// 这一路能补上）。通知只当"该看一眼了"的信号，真正的列表照样重新枚举，多发、漏发、
/// 乱序都不要紧。另每隔 `fallback` 轮询一次兜底：`net use` 映射网络盘之类不发任何通知。
/// 每次看只查盘符掩码与可移动盘的卷信息，都是本机即时返回的调用；不碰网络盘与光驱。
pub fn watch_drives(
    fallback: std::time::Duration,
    on_change: impl Fn(Vec<Drive>) -> bool + Send + 'static,
) {
    let _ = std::thread::Builder::new()
        .name("windfm-drives".into())
        .spawn(move || {
            let mut last = key_of(&list_drives());
            // 看一眼；变了才查容量并交出去（GetDiskFreeSpaceEx 不必每次都跑）。返回 false 收工
            let mut check = move || {
                #[cfg(windows)]
                let now = key_of(&imp::scan(false));
                #[cfg(not(windows))]
                let now = key_of(&list_drives());
                if now == last {
                    return true;
                }
                last = now;
                on_change(list_drives())
            };
            #[cfg(windows)]
            imp::event_loop(fallback, &mut check);
            #[cfg(not(windows))]
            loop {
                std::thread::sleep(fallback);
                if !check() {
                    break;
                }
            }
        });
}

/// 比较"驱动器列表变没变"用的键：容量随时在变，不算。
fn key_of(drives: &[Drive]) -> Vec<(PathBuf, String, DriveKind)> {
    drives
        .iter()
        .map(|d| (d.path.clone(), d.label.clone(), d.kind))
        .collect()
}

#[cfg(windows)]
mod imp {
    use super::{Drive, DriveKind};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};
    use windows::core::w;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
    };
    use windows::Win32::System::Diagnostics::Debug::{
        SetThreadErrorMode, SEM_FAILCRITICALERRORS, THREAD_ERROR_MODE,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Shell::{
        SHCNRF_InterruptLevel, SHCNRF_NewDelivery, SHCNRF_ShellLevel, SHChangeNotification_Lock,
        SHChangeNotification_Unlock, SHChangeNotifyEntry, SHChangeNotifyRegister,
        SHGetSpecialFolderLocation, SHCNE_DRIVEADD, SHCNE_DRIVEREMOVED, SHCNE_MEDIAINSERTED,
        SHCNE_MEDIAREMOVED,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        MsgWaitForMultipleObjects, PeekMessageW, RegisterClassW, TranslateMessage,
        DBT_DEVICEARRIVAL, DBT_DEVICEREMOVECOMPLETE, MSG, PM_REMOVE, QS_ALLINPUT, WINDOW_EX_STYLE,
        WM_APP, WM_DEVICECHANGE, WNDCLASSW, WS_OVERLAPPED,
    };

    /// 窗口过程置位、事件循环取走：有通知来过。只有一个监视线程，用静态量即可。
    static PENDING: AtomicBool = AtomicBool::new(false);
    /// 外壳通知投递到窗口的消息号。
    const WM_SHELL_NOTIFY: u32 = WM_APP + 1;

    unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_DEVICECHANGE => {
                let ev = wp.0 as u32;
                if ev == DBT_DEVICEARRIVAL || ev == DBT_DEVICEREMOVECOMPLETE {
                    PENDING.store(true, Ordering::Relaxed);
                }
                LRESULT(1)
            }
            WM_SHELL_NOTIFY => {
                // NewDelivery 方式：数据在共享内存里，内容用不着，但要锁一下再解锁才会释放
                // SAFETY: wp / lp 是外壳按约定传来的句柄与进程号。
                unsafe {
                    let lock =
                        SHChangeNotification_Lock(HANDLE(wp.0 as _), lp.0 as u32, None, None);
                    if !lock.is_invalid() {
                        let _ = SHChangeNotification_Unlock(lock);
                    }
                }
                PENDING.store(true, Ordering::Relaxed);
                LRESULT(0)
            }
            // SAFETY: 其余消息交默认处理。
            _ => unsafe { DefWindowProcW(h, msg, wp, lp) },
        }
    }

    /// 建一个收通知用的隐藏顶层窗口。纯消息窗口（HWND_MESSAGE）收不到广播，所以得是顶层的。
    fn make_window() -> Option<HWND> {
        // SAFETY: 标准的注册窗口类 + 建窗口；类名是常量串。
        unsafe {
            let inst = HINSTANCE(GetModuleHandleW(None).ok()?.0);
            let class = w!("WindFMDriveWatch");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: inst,
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassW(&wc);
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!(""),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(inst),
                None,
            )
            .ok()
        }
    }

    /// 订阅外壳的驱动器 / 介质通知，投递到 `hwnd`。失败只是少一路通知。
    fn shell_notify(hwnd: HWND) {
        // SAFETY: 桌面 pidl 由系统分配；注册期间要一直有效，线程常驻，故不释放。
        unsafe {
            let Ok(desktop) = SHGetSpecialFolderLocation(None, 0 /* CSIDL_DESKTOP */) else {
                return;
            };
            let entry = SHChangeNotifyEntry {
                pidl: desktop,
                fRecursive: true.into(),
            };
            let events =
                SHCNE_DRIVEADD | SHCNE_DRIVEREMOVED | SHCNE_MEDIAINSERTED | SHCNE_MEDIAREMOVED;
            SHChangeNotifyRegister(
                hwnd,
                SHCNRF_ShellLevel | SHCNRF_InterruptLevel | SHCNRF_NewDelivery,
                events.0 as i32,
                WM_SHELL_NOTIFY,
                1,
                &entry,
            );
        }
    }

    /// 收到通知后过这几个时间点各看一眼：卷"到达"时往往还没挂载好，立刻看可能扑空。
    const RECHECK: [Duration; 3] = [
        Duration::from_millis(300),
        Duration::from_millis(1500),
        Duration::from_millis(4000),
    ];

    /// 监视线程的主循环：等通知或到点，到了就 `check`；`check` 返回 false 收工。
    pub(super) fn event_loop(fallback: Duration, check: &mut dyn FnMut() -> bool) {
        let Some(hwnd) = make_window() else {
            // 建不了窗口就退回纯轮询，间隔放短些
            loop {
                std::thread::sleep(Duration::from_secs(2));
                if !check() {
                    return;
                }
            }
        };
        shell_notify(hwnd);
        let mut due: Vec<Instant> = Vec::new();
        let mut next_poll = Instant::now() + fallback;
        loop {
            let wake = due.iter().copied().fold(next_poll, Instant::min);
            let ms = wake
                .saturating_duration_since(Instant::now())
                .as_millis()
                .min(u32::MAX as u128) as u32;
            // SAFETY: 标准的等待 + 分发消息，msg 是本地变量。
            unsafe {
                MsgWaitForMultipleObjects(None, false, ms, QS_ALLINPUT);
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            let now = Instant::now();
            if PENDING.swap(false, Ordering::Relaxed) {
                due = RECHECK.iter().map(|d| now + *d).collect();
            }
            let before = due.len();
            due.retain(|t| *t > now);
            if due.len() != before || now >= next_poll {
                next_poll = now + fallback;
                if !check() {
                    // SAFETY: 本线程建的窗口。
                    let _ = unsafe { DestroyWindow(hwnd) };
                    return;
                }
            }
        }
    }

    /// 本线程临时关掉"请将磁盘插入驱动器"之类的系统错误框，析构时恢复。
    struct NoErrorBox(THREAD_ERROR_MODE);

    impl NoErrorBox {
        fn new() -> NoErrorBox {
            let mut old = THREAD_ERROR_MODE(0);
            // SAFETY: 只改本线程的错误模式，old 是本地变量。
            let _ = unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, Some(&mut old)) };
            NoErrorBox(old)
        }
    }

    impl Drop for NoErrorBox {
        fn drop(&mut self) {
            // SAFETY: 同上。
            let _ = unsafe { SetThreadErrorMode(self.0, None) };
        }
    }

    /// 卷标；读不到卷信息（没插介质、设备正在重新枚举等）为 None。
    fn volume_label(wide: &[u16]) -> Option<String> {
        let mut name = [0u16; 64];
        // SAFETY: wide 以 NUL 结尾，name 是本地缓冲。
        let r = unsafe {
            GetVolumeInformationW(
                PCWSTR(wide.as_ptr()),
                Some(&mut name),
                None,
                None,
                None,
                None,
            )
        };
        r.ok()?;
        let n = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        Some(String::from_utf16_lossy(&name[..n]))
    }

    /// 枚举。`with_space` 为 false 时不查容量（轮询比较用）。
    pub(super) fn scan(with_space: bool) -> Vec<Drive> {
        let _quiet = NoErrorBox::new();
        // SAFETY: 无参查询。
        let mask = unsafe { GetLogicalDrives() };
        let mut out = Vec::new();
        for i in 0..26u32 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let letter = (b'A' + i as u8) as char;
            let root = format!("{letter}:\\");
            let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
            // SAFETY: wide 以 NUL 结尾。
            let kind = match unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) } {
                2 => DriveKind::Removable,
                3 => DriveKind::Fixed,
                4 => DriveKind::Network,
                5 => DriveKind::Optical,
                6 => DriveKind::RamDisk,
                _ => DriveKind::Unknown,
            };
            // 光驱无盘、断开的网络盘：卷信息查询会阻塞几秒甚至弹"插入磁盘"框，
            // 只对固定盘与可移动盘即时查询，其他显示占位。
            let (label, total, free) = if matches!(kind, DriveKind::Fixed | DriveKind::Removable) {
                let label = match volume_label(&wide) {
                    Some(l) => l,
                    // 可移动盘读不到卷就不列：读卡器空卡槽平时报"设备未就绪"，
                    // 但别的 U 盘拔出、设备重新枚举的那一瞬会报别的错，只认
                    // 那两个错误码会让空卡槽短暂冒出来再消失。
                    None if kind == DriveKind::Removable => continue,
                    None => String::new(),
                };
                let (mut total, mut free) = (0u64, 0u64);
                if with_space {
                    // SAFETY: 同上，两个出参是本地变量。
                    let _ = unsafe {
                        GetDiskFreeSpaceExW(
                            PCWSTR(wide.as_ptr()),
                            Some(&mut free),
                            Some(&mut total),
                            None,
                        )
                    };
                }
                (label, total, free)
            } else {
                (String::new(), 0, 0)
            };
            out.push(Drive {
                path: PathBuf::from(&root),
                short: format!("{letter}:"),
                label,
                kind,
                total,
                free,
            });
        }
        out
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::Win32::UI::Shell::{SHChangeNotify, SHCNF_PATHW};

        /// 自己发一条"插入介质"的外壳通知，看隐藏窗口收不收得到。走的是真实的系统通知，
        /// 会广播给本机所有订阅者（资源管理器会刷新一下"此电脑"），默认不跑。
        #[test]
        #[ignore]
        fn 外壳的插入介质通知能送到隐藏窗口() {
            let hwnd = make_window().expect("建窗口");
            shell_notify(hwnd);
            PENDING.store(false, Ordering::Relaxed);
            let path: Vec<u16> = "C:\\".encode_utf16().chain(Some(0)).collect();
            // SAFETY: path 以 NUL 结尾，调用期间有效。
            unsafe {
                SHChangeNotify(
                    SHCNE_MEDIAINSERTED,
                    SHCNF_PATHW,
                    Some(path.as_ptr().cast()),
                    None,
                )
            };
            let end = Instant::now() + Duration::from_secs(3);
            while !PENDING.load(Ordering::Relaxed) && Instant::now() < end {
                // SAFETY: 同 event_loop。
                unsafe {
                    MsgWaitForMultipleObjects(None, false, 100, QS_ALLINPUT);
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
            // SAFETY: 本线程建的窗口。
            let _ = unsafe { DestroyWindow(hwnd) };
            assert!(PENDING.load(Ordering::Relaxed), "3 秒内没收到外壳通知");
        }
    }
}

#[cfg(not(windows))]
pub fn list_drives() -> Vec<Drive> {
    let mut out = vec![Drive {
        path: PathBuf::from("/"),
        short: "/".into(),
        label: String::new(),
        kind: DriveKind::Fixed,
        total: 0,
        free: 0,
    }];
    if let Ok(rd) = std::fs::read_dir("/Volumes") {
        for de in rd.flatten() {
            let p = de.path();
            let name = de.file_name().to_string_lossy().into_owned();
            out.push(Drive {
                path: p,
                short: name.clone(),
                label: String::new(),
                kind: DriveKind::Unknown,
                total: 0,
                free: 0,
            });
        }
    }
    out
}

/// 某路径所在卷的 (总容量, 可用)。查不到返回 None。
#[cfg(windows)]
pub fn volume_space(path: &std::path::Path) -> Option<(u64, u64)> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide_lossy()
        .chain(std::iter::once(0))
        .collect();
    let (mut total, mut free) = (0u64, 0u64);
    unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR(wide.as_ptr()),
            Some(&mut free),
            Some(&mut total),
            None,
        )
    }
    .ok()?;
    Some((total, free))
}

#[cfg(not(windows))]
pub fn volume_space(_path: &std::path::Path) -> Option<(u64, u64)> {
    None
}

#[cfg(windows)]
trait EncodeWideLossy {
    fn encode_wide_lossy(&self) -> std::vec::IntoIter<u16>;
}
#[cfg(windows)]
impl EncodeWideLossy for std::ffi::OsStr {
    fn encode_wide_lossy(&self) -> std::vec::IntoIter<u16> {
        use std::os::windows::ffi::OsStrExt;
        self.encode_wide().collect::<Vec<u16>>().into_iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(path: &str, label: &str, free: u64) -> Drive {
        Drive {
            path: PathBuf::from(path),
            short: path.trim_end_matches('\\').into(),
            label: label.into(),
            kind: DriveKind::Removable,
            total: 100,
            free,
        }
    }

    #[test]
    fn 可用空间变化不算驱动器变化() {
        assert_eq!(key_of(&[d("E:\\", "U", 10)]), key_of(&[d("E:\\", "U", 90)]));
        assert_ne!(key_of(&[d("E:\\", "U", 10)]), key_of(&[d("E:\\", "V", 10)]));
        assert_ne!(key_of(&[]), key_of(&[d("E:\\", "", 0)]));
    }

    /// 看本机实际列出了什么（读卡器空卡槽应当不在其中）。
    #[test]
    #[ignore]
    fn 打印本机驱动器() {
        for d in list_drives() {
            println!("{} {:?} {} / {}", d.display(), d.kind, d.free, d.total);
        }
    }
}
