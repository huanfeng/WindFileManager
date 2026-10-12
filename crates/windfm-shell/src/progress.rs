//! 系统原生的确认框与进度框。
//!
//! 给"不能回到事件循环"的场合用：典型是拖放的 `DoDragDrop` 里，松手那一刻要先问一句、
//! 再把文件生成出来，这期间本窗口不处理消息，自绘的对话框画不出来。系统的
//! `MessageBox` 自带模态循环；`IProgressDialog` 在它自己的线程上绘制，调用方只管
//! 推进度、查取消。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

/// 模态确认框（确定 / 取消）。`owner` 是父窗口句柄。非 Windows 恒为 true。
pub fn confirm_box(owner: Option<isize>, title: &str, text: &str) -> bool {
    #[cfg(windows)]
    {
        use windows::core::HSTRING;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            MessageBoxW, IDOK, MB_ICONQUESTION, MB_OKCANCEL,
        };
        let hwnd = owner.map(|h| HWND(h as *mut _));
        // SAFETY: 两个字符串在调用期间有效；owner 为空或是本进程的窗口。
        let r = unsafe {
            MessageBoxW(
                hwnd,
                &HSTRING::from(text),
                &HSTRING::from(title),
                MB_OKCANCEL | MB_ICONQUESTION,
            )
        };
        r == IDOK
    }
    #[cfg(not(windows))]
    {
        let _ = (owner, title, text);
        true
    }
}

/// 鼠标此刻是否停在本进程的某个窗口上。拖出途中判断"其实落回了自己"用。
pub fn cursor_over_own_window() -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::UI::WindowsAndMessaging::{
            GetCursorPos, GetWindowThreadProcessId, WindowFromPoint,
        };
        let mut pt = POINT::default();
        // SAFETY: 只读查询，pt / pid 是本地变量。
        unsafe {
            if GetCursorPos(&mut pt).is_err() {
                return false;
            }
            let h = WindowFromPoint(pt);
            if h.0.is_null() {
                return false;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            pid == std::process::id()
        }
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 在工作线程上跑 `work`，当前线程守着一个系统进度框：按 `done`（已完成字节）推进度，
/// 用户点取消就置 `cancel`，`work` 自己查它尽快收手。返回 `work` 的结果。
///
/// 进度框是系统的，**有内建延迟**：很快就做完的活儿根本不会弹出来，不必调用方自己判断。
/// 弹不出来（COM 失败等）就不带进度框照样做完。
///
/// 等待期间当前线程**照常分发消息**：只 sleep 的话，超过约 5 秒系统就把 `owner` 标成
/// "未响应"、整窗变灰。同时禁用 `owner`，期间的点击、按键到不了界面（进度框弹出之前
/// 那段尤其要挡）。调用方得处在可以重入消息循环的地方——`DoDragDrop`、模态框内部本来
/// 就在分发消息，那里就是。
pub fn run_with_progress<T: Send>(
    owner: Option<isize>,
    title: &str,
    total: u64,
    work: impl FnOnce(&AtomicBool, &AtomicU64) -> T + Send,
) -> T {
    let cancel = AtomicBool::new(false);
    let done = AtomicU64::new(0);
    std::thread::scope(|s| {
        let h = s.spawn(|| work(&cancel, &done));
        #[cfg(windows)]
        let dlg = imp::Dialog::start(owner, title);
        #[cfg(windows)]
        let _guard = imp::Disabled::new(owner);
        #[cfg(not(windows))]
        let _ = (owner, title);
        while !h.is_finished() {
            #[cfg(windows)]
            if let Some(d) = &dlg {
                d.set(done.load(Ordering::Relaxed), total);
                if d.cancelled() {
                    cancel.store(true, Ordering::Relaxed);
                }
            }
            #[cfg(windows)]
            imp::pump_for(Duration::from_millis(50));
            #[cfg(not(windows))]
            {
                let _ = (&done, total, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        #[cfg(windows)]
        drop(dlg);
        h.join().unwrap_or_else(|e| std::panic::resume_unwind(e))
    })
}

#[cfg(windows)]
mod imp {
    use std::time::Duration;
    use windows::core::HSTRING;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{
        CLSID_ProgressDialog, IProgressDialog, PROGDLG_AUTOTIME, PROGDLG_MODAL, PROGDLG_NOMINIMIZE,
    };

    pub(super) struct Dialog(IProgressDialog);

    impl Dialog {
        pub(super) fn start(owner: Option<isize>, title: &str) -> Option<Dialog> {
            crate::init_thread_com();
            // SAFETY: 标准 COM 创建与调用；owner 为空或是本进程窗口。
            unsafe {
                let d: IProgressDialog =
                    CoCreateInstance(&CLSID_ProgressDialog, None, CLSCTX_INPROC_SERVER).ok()?;
                d.SetTitle(&HSTRING::from(title)).ok()?;
                d.StartProgressDialog(
                    owner.map(|h| HWND(h as *mut _)),
                    None,
                    PROGDLG_MODAL | PROGDLG_AUTOTIME | PROGDLG_NOMINIMIZE,
                    None,
                )
                .ok()?;
                Some(Dialog(d))
            }
        }

        pub(super) fn set(&self, done: u64, total: u64) {
            // SAFETY: 对象有效期内的普通调用。
            let _ = unsafe { self.0.SetProgress64(done, total.max(1)) };
        }

        pub(super) fn cancelled(&self) -> bool {
            // SAFETY: 同上。
            unsafe { self.0.HasUserCancelled().as_bool() }
        }
    }

    /// 等最多 `d`，期间来的消息都分发掉。
    pub(super) fn pump_for(d: Duration) {
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, MsgWaitForMultipleObjects, PeekMessageW, TranslateMessage, MSG,
            PM_REMOVE, QS_ALLINPUT,
        };
        // SAFETY: 标准消息循环调用，msg 是本地变量。
        unsafe {
            MsgWaitForMultipleObjects(None, false, d.as_millis() as u32, QS_ALLINPUT);
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    /// 期间禁用父窗口，析构时恢复（原本就是禁用的不去动它）。
    pub(super) struct Disabled(Option<HWND>);

    impl Disabled {
        pub(super) fn new(owner: Option<isize>) -> Disabled {
            use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
            let Some(h) = owner.map(|h| HWND(h as *mut _)) else {
                return Disabled(None);
            };
            // SAFETY: owner 是本进程的窗口。EnableWindow 返回"之前是否已禁用"。
            let was_disabled = unsafe { EnableWindow(h, false) }.as_bool();
            Disabled((!was_disabled).then_some(h))
        }
    }

    impl Drop for Disabled {
        fn drop(&mut self) {
            use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
            if let Some(h) = self.0 {
                // SAFETY: 同上。
                let _ = unsafe { EnableWindow(h, true) };
            }
        }
    }

    impl Drop for Dialog {
        fn drop(&mut self) {
            // SAFETY: 同上。
            let _ = unsafe { self.0.StopProgressDialog() };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 工作结果原样返回_进度与取消标志可用() {
        // 不给父窗口：进度框有内建延迟，这么快的活儿不会真的弹出来
        let r = run_with_progress(None, "测试", 10, |cancel, done| {
            done.store(10, Ordering::Relaxed);
            !cancel.load(Ordering::Relaxed)
        });
        assert!(r);
    }
}
