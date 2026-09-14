//! 借力 Everything：它已经把整卷 NTFS 索引在内存里，问它一句比自己遍历快两个数量级。
//!
//! 协议是 Everything 的 `WM_COPYDATA` IPC（SDK 里的 `EVERYTHING_IPC_COPYDATA_QUERY2W`）：
//! 找到它的 IPC 窗口，发一条 QUERY2（搜索串 + 要哪些字段 + 回信窗口），它把结果
//! `LIST2` 以 `WM_COPYDATA` 发回我们的窗口。回信窗口是本线程建的消息窗口（`HWND_MESSAGE`），
//! 收到结果前在这里泵消息、超时放弃。
//!
//! 搜索串是 `"<目录>\"`：带路径分隔符的词匹配完整路径，尾部反斜杠保证只命中子树；
//! 只请求 SIZE 字段，每项 16 字节，百万条也就十几 MB。文件夹项靠 item flags 区分。
//!
//! 1.4 与 1.5（alpha 实例名 `1.5a`）的窗口类名不同，两个都试。

use std::cell::RefCell;
use std::path::Path;
use std::time::{Duration, Instant};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW,
    MsgWaitForMultipleObjects, PeekMessageW, RegisterClassW, SendMessageTimeoutW, TranslateMessage,
    HWND_MESSAGE, MSG, PM_REMOVE, QS_ALLINPUT, SMTO_ABORTIFHUNG, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_COPYDATA, WNDCLASSW,
};

use windfm_vfs::walk::DirStats;

const IPC_COPYDATA_QUERY2W: usize = 18;
const REQUEST_SIZE: u32 = 0x10;
const SEARCH_MATCHPATH: u32 = 0x4;
const SORT_NAME_ASCENDING: u32 = 1;
const ITEM_FOLDER: u32 = 0x1;
/// 回信的 dwData：随便一个我们认得的数。
const REPLY_ID: usize = 0x57_46_4d_53;

thread_local! {
    static REPLY: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
}

unsafe extern "system" fn reply_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_COPYDATA {
        let cds = &*(lp.0 as *const COPYDATASTRUCT);
        if cds.dwData == REPLY_ID && !cds.lpData.is_null() {
            let bytes = std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
            REPLY.with(|r| *r.borrow_mut() = Some(bytes.to_vec()));
            return LRESULT(1);
        }
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

/// Everything 的 IPC 窗口（正在运行才有）。
fn ipc_window() -> Option<HWND> {
    unsafe {
        for class in [
            w!("EVERYTHING_TASKBAR_NOTIFICATION"),
            w!("EVERYTHING_TASKBAR_NOTIFICATION_(1.5a)"),
        ] {
            if let Ok(h) = FindWindowW(class, PCWSTR::null()) {
                if !h.is_invalid() {
                    return Some(h);
                }
            }
        }
    }
    None
}

/// Everything 是否在运行。
pub fn available() -> bool {
    ipc_window().is_some()
}

fn reply_window() -> Option<HWND> {
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        let class = w!("WindFM.EverythingReply");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(reply_proc),
            hInstance: hinst.into(),
            lpszClassName: class,
            ..Default::default()
        };
        // 重复注册会失败（类已存在），无妨
        let _ = RegisterClassW(&wc);
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            PCWSTR::null(),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(hinst.into()),
            None,
        )
        .ok()?;
        Some(h)
    }
}

/// 解析 LIST2：`(totitems, numitems, 各项 (flags, size))`。
fn parse_list2(b: &[u8]) -> Option<(u32, Vec<(u32, u64)>)> {
    let u32_at = |o: usize| -> Option<u32> {
        b.get(o..o + 4)
            .map(|s| u32::from_le_bytes(s.try_into().unwrap()))
    };
    let u64_at = |o: usize| -> Option<u64> {
        b.get(o..o + 8)
            .map(|s| u64::from_le_bytes(s.try_into().unwrap()))
    };
    let totitems = u32_at(0)?;
    let numitems = u32_at(4)?;
    let request_flags = u32_at(12)?;
    if request_flags & REQUEST_SIZE == 0 {
        return None;
    }
    let mut items = Vec::with_capacity(numitems as usize);
    for i in 0..numitems as usize {
        let base = 20 + i * 8;
        let flags = u32_at(base)?;
        let off = u32_at(base + 4)? as usize;
        // 只请求了 SIZE：数据区里每项就是一个 LARGE_INTEGER
        let size = if flags & ITEM_FOLDER != 0 {
            0
        } else {
            u64_at(off)?
        };
        items.push((flags, size));
    }
    Some((totitems, items))
}

/// 问 Everything 要 `dir` 子树的统计。它没在运行、没索引这个卷、或超时都返回 `None`。
pub fn dir_stats(dir: &Path, timeout: Duration) -> Option<DirStats> {
    let target = ipc_window()?;
    let mut prefix = dir.to_string_lossy().replace('/', "\\");
    if !prefix.ends_with('\\') {
        prefix.push('\\');
    }
    let search = format!("\"{prefix}\"");
    unsafe {
        let reply = reply_window()?;
        let result = (|| {
            // QUERY2 头 7 个 DWORD + 搜索串（UTF-16，带 NUL）
            let mut buf: Vec<u8> = Vec::new();
            let push = |buf: &mut Vec<u8>, v: u32| buf.extend_from_slice(&v.to_le_bytes());
            push(&mut buf, reply.0 as usize as u32);
            push(&mut buf, REPLY_ID as u32);
            push(&mut buf, SEARCH_MATCHPATH);
            push(&mut buf, 0); // offset
            push(&mut buf, u32::MAX); // max_results
            push(&mut buf, REQUEST_SIZE);
            push(&mut buf, SORT_NAME_ASCENDING);
            for u in search.encode_utf16().chain(std::iter::once(0)) {
                buf.extend_from_slice(&u.to_le_bytes());
            }
            let cds = COPYDATASTRUCT {
                dwData: IPC_COPYDATA_QUERY2W,
                cbData: buf.len() as u32,
                lpData: buf.as_ptr() as *mut _,
            };
            REPLY.with(|r| *r.borrow_mut() = None);
            let mut res = 0usize;
            let ok = SendMessageTimeoutW(
                target,
                WM_COPYDATA,
                WPARAM(reply.0 as usize),
                LPARAM(&cds as *const COPYDATASTRUCT as isize),
                SMTO_ABORTIFHUNG,
                timeout.as_millis() as u32,
                Some(&mut res),
            );
            if ok.0 == 0 || res == 0 {
                return None;
            }
            // 等回信：泵本线程的消息直到收到或超时
            let deadline = Instant::now() + timeout;
            loop {
                if let Some(bytes) = REPLY.with(|r| r.borrow_mut().take()) {
                    let (_, items) = parse_list2(&bytes)?;
                    let mut st = DirStats::default();
                    for (flags, size) in items {
                        if flags & ITEM_FOLDER != 0 {
                            st.dirs += 1;
                        } else {
                            st.files += 1;
                            st.bytes += size;
                        }
                    }
                    return Some(st);
                }
                let left = deadline.checked_duration_since(Instant::now())?;
                MsgWaitForMultipleObjects(None, false, left.as_millis() as u32, QS_ALLINPUT);
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        })();
        let _ = DestroyWindow(reply);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 解析_list2() {
        // 2 项：一个文件夹、一个 300 字节的文件
        let mut b = Vec::new();
        for v in [2u32, 2, 0, REQUEST_SIZE, 1] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        let data_start = 20 + 2 * 8;
        for (flags, off) in [(ITEM_FOLDER, data_start), (0, data_start + 8)] {
            b.extend_from_slice(&flags.to_le_bytes());
            b.extend_from_slice(&(off as u32).to_le_bytes());
        }
        b.extend_from_slice(&0u64.to_le_bytes());
        b.extend_from_slice(&300u64.to_le_bytes());
        let (tot, items) = parse_list2(&b).unwrap();
        assert_eq!(tot, 2);
        assert_eq!(items, vec![(ITEM_FOLDER, 0), (0, 300)]);
    }

    /// 需要 Everything 正在运行：`cargo test -p windfm-size -- --ignored --nocapture`。
    #[test]
    #[ignore]
    fn 真机_问_everything() {
        if !available() {
            eprintln!("Everything 没在运行，跳过");
            return;
        }
        let dir = dirs_home().join(".cargo").join("registry");
        let t = Instant::now();
        let ev = dir_stats(&dir, Duration::from_secs(10));
        let t_ev = t.elapsed();
        let t = Instant::now();
        let walk = crate::fast_walk::dir_stats(&dir, 0, &std::sync::atomic::AtomicBool::new(false))
            .unwrap();
        let t_walk = t.elapsed();
        eprintln!("everything: {ev:?} 用时 {t_ev:?}");
        eprintln!("fast_walk : {walk:?} 用时 {t_walk:?}");
        let ev = ev.expect("Everything 应有回应");
        // 索引可能略滞后，允许 5% 出入
        let diff = ev.bytes.abs_diff(walk.bytes) as f64 / walk.bytes.max(1) as f64;
        assert!(diff < 0.05, "字节数偏差 {diff:.3}");
    }

    #[cfg(test)]
    fn dirs_home() -> std::path::PathBuf {
        std::env::var_os("USERPROFILE")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("C:\\"))
    }
}
