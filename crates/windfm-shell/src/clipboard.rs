//! 系统剪贴板上的**文件**：与资源管理器及其他文件管理器互通的那一套格式。
//!
//! 资源管理器复制文件时放进剪贴板的不是文本，而是：
//! - `CF_HDROP`：一个 `DROPFILES` 头 + 双 NUL 结尾的宽字符路径表；
//! - `Preferred DropEffect`：一个 DWORD，`DROPEFFECT_COPY`（1，资源管理器实际写 5 =
//!   复制|链接）或 `DROPEFFECT_MOVE`（2），粘贴方据此决定是复制还是移动（剪切）。
//!
//! 只写文本的话，别的程序粘贴出来就是一串路径——这正是早先的样子。

use std::path::PathBuf;

/// 剪贴板上的文件，以及放进去的一方希望粘贴时移动（剪切）还是复制。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardFiles {
    pub paths: Vec<PathBuf>,
    pub cut: bool,
}

/// 把 `paths` 作为文件放上系统剪贴板（替换原有内容）。成功返回 true。
pub fn set_clipboard_files(paths: &[PathBuf], cut: bool) -> bool {
    #[cfg(windows)]
    {
        // SAFETY: 见 imp::set_files，开关剪贴板成对、全局内存按文档交接所有权。
        unsafe { imp::set_files(paths, cut) }
    }
    #[cfg(not(windows))]
    {
        let _ = (paths, cut);
        false
    }
}

/// 读系统剪贴板上的文件；没有文件格式（或读失败）返回 `None`。
pub fn get_clipboard_files() -> Option<ClipboardFiles> {
    #[cfg(windows)]
    {
        // SAFETY: 见 imp::get_files。
        unsafe { imp::get_files() }
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// 剪贴板上有没有文件。只问格式、不取数据，给菜单 / 工具栏的可用状态用，足够便宜。
pub fn clipboard_has_files() -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::System::DataExchange::IsClipboardFormatAvailable;
        // SAFETY: 只查询格式，无前提。
        unsafe { IsClipboardFormatAvailable(imp::CF_HDROP).is_ok() }
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 剪贴板内容的版本号：任何程序每改一次剪贴板它就变。用来判断"我们上次放进去的
/// 东西"是否已被别人覆盖。没有该概念的平台恒为 0。
pub fn clipboard_sequence() -> u32 {
    #[cfg(windows)]
    {
        use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;
        // SAFETY: 无参查询。
        unsafe { GetClipboardSequenceNumber() }
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// 清空系统剪贴板。剪切后粘贴完成时用：与资源管理器一致，被移走的文件不该还能再粘一次。
pub fn clear_clipboard() {
    #[cfg(windows)]
    {
        use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard};
        // SAFETY: 打开成功才清空并关闭。
        unsafe {
            if OpenClipboard(None).is_ok() {
                let _ = EmptyClipboard();
                let _ = CloseClipboard();
            }
        }
    }
}

/// `CF_HDROP` 的数据体：`DROPFILES` 之后紧跟的宽字符路径表，每个路径 NUL 结尾，
/// 整表再多一个 NUL。平台无关，单独拿出来好测。
fn encode_path_list(paths: &[PathBuf]) -> Vec<u16> {
    let mut out = Vec::new();
    for p in paths {
        out.extend(p.as_os_str().to_string_lossy().encode_utf16());
        out.push(0);
    }
    out.push(0);
    out
}

/// 由 `Preferred DropEffect` 判断是不是剪切：只含"移动"位才算。资源管理器复制写的是
/// 5（复制|链接），剪切写 2；有的程序写 3（复制|移动，让粘贴方挑），按复制处理更稳妥。
fn effect_is_cut(effect: u32) -> bool {
    const COPY: u32 = 1;
    const MOVE: u32 = 2;
    effect & MOVE != 0 && effect & COPY == 0
}

#[cfg(windows)]
mod imp {
    use super::{effect_is_cut, encode_path_list, ClipboardFiles};
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;
    use windows::core::w;
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, RegisterClipboardFormatW,
        SetClipboardData,
    };
    use windows::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
    };
    use windows::Win32::UI::Shell::{DragQueryFileW, DROPFILES, HDROP};

    /// 标准格式号（winuser.h），免得为一个常量去开 Ole feature。
    pub(super) const CF_HDROP: u32 = 15;

    fn drop_effect_format() -> u32 {
        // SAFETY: 常量宽字符串；同名格式全系统共用一个编号，重复注册返回同一个。
        unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) }
    }

    /// 分配一块可移动全局内存并把 `bytes` 拷进去。失败返回 None 且不泄漏。
    unsafe fn global_from(bytes: &[u8]) -> Option<HGLOBAL> {
        let h = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len()).ok()?;
        let ptr = GlobalLock(h) as *mut u8;
        if ptr.is_null() {
            let _ = GlobalFree(Some(h));
            return None;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        let _ = GlobalUnlock(h);
        Some(h)
    }

    /// 交给剪贴板；失败时所有权没交出去，自己释放。
    unsafe fn put(format: u32, h: HGLOBAL) -> bool {
        if SetClipboardData(format, Some(HANDLE(h.0))).is_ok() {
            true
        } else {
            let _ = GlobalFree(Some(h));
            false
        }
    }

    pub(super) unsafe fn set_files(paths: &[PathBuf], cut: bool) -> bool {
        if paths.is_empty() {
            return false;
        }
        // 先把两块数据都备好，再动剪贴板：分配失败时用户原有的剪贴板内容不受影响。
        let header = DROPFILES {
            pFiles: std::mem::size_of::<DROPFILES>() as u32,
            fWide: true.into(),
            ..Default::default()
        };
        let mut hdrop = std::slice::from_raw_parts(
            (&header as *const DROPFILES).cast::<u8>(),
            std::mem::size_of::<DROPFILES>(),
        )
        .to_vec();
        for u in encode_path_list(paths) {
            hdrop.extend_from_slice(&u.to_le_bytes());
        }
        let effect: u32 = if cut { 2 } else { 5 };
        let Some(h_drop) = global_from(&hdrop) else {
            return false;
        };
        let Some(h_effect) = global_from(&effect.to_le_bytes()) else {
            let _ = GlobalFree(Some(h_drop));
            return false;
        };
        if OpenClipboard(None).is_err() {
            let _ = GlobalFree(Some(h_drop));
            let _ = GlobalFree(Some(h_effect));
            return false;
        }
        let _ = EmptyClipboard();
        let ok = put(CF_HDROP, h_drop);
        // 缺了它粘贴方一律按复制处理，剪切就成了复制；但文件本身已经放上去了，不算失败
        put(drop_effect_format(), h_effect);
        let _ = CloseClipboard();
        ok
    }

    pub(super) unsafe fn get_files() -> Option<ClipboardFiles> {
        OpenClipboard(None).ok()?;
        let result = (|| {
            let h = GetClipboardData(CF_HDROP).ok()?;
            if h.0.is_null() {
                return None;
            }
            let hdrop = HDROP(h.0);
            let n = DragQueryFileW(hdrop, u32::MAX, None);
            let mut paths = Vec::with_capacity(n as usize);
            for i in 0..n {
                let len = DragQueryFileW(hdrop, i, None) as usize;
                let mut buf = vec![0u16; len + 1];
                let got = DragQueryFileW(hdrop, i, Some(&mut buf)) as usize;
                if got > 0 {
                    paths.push(PathBuf::from(std::ffi::OsString::from_wide(&buf[..got])));
                }
            }
            if paths.is_empty() {
                return None;
            }
            let cut = read_effect().is_some_and(effect_is_cut);
            Some(ClipboardFiles { paths, cut })
        })();
        let _ = CloseClipboard();
        result
    }

    /// 读 `Preferred DropEffect`（须在剪贴板已打开时调用）。
    unsafe fn read_effect() -> Option<u32> {
        let h = GetClipboardData(drop_effect_format()).ok()?;
        let hg = HGLOBAL(h.0);
        // 跨进程数据不可信：块不够 4 字节就不读
        if h.0.is_null() || GlobalSize(hg) < 4 {
            return None;
        }
        let ptr = GlobalLock(hg) as *const u8;
        if ptr.is_null() {
            return None;
        }
        let mut b = [0u8; 4];
        std::ptr::copy_nonoverlapping(ptr, b.as_mut_ptr(), 4);
        let _ = GlobalUnlock(hg);
        Some(u32::from_le_bytes(b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 路径表每项_nul_结尾且整表再多一个_nul() {
        let v = encode_path_list(&[PathBuf::from(r"C:\a"), PathBuf::from(r"D:\中")]);
        let expect: Vec<u16> = "C:\\a\0D:\\中\0\0".encode_utf16().collect();
        assert_eq!(v, expect);
    }

    #[test]
    fn 只有纯移动才算剪切() {
        assert!(effect_is_cut(2));
        assert!(!effect_is_cut(5)); // 资源管理器的复制
        assert!(!effect_is_cut(1));
        assert!(!effect_is_cut(3)); // 让粘贴方挑：按复制
    }

    /// 真去动系统剪贴板：会覆盖开发机上的剪贴板内容，默认不跑。
    #[test]
    #[ignore]
    fn 写入后能原样读回() {
        let dir = std::env::temp_dir();
        let paths = vec![dir.join("windfm-cb-a.txt"), dir.join("windfm cb 中文.txt")];
        assert!(set_clipboard_files(&paths, true));
        assert!(clipboard_has_files());
        assert_eq!(
            get_clipboard_files(),
            Some(ClipboardFiles { paths, cut: true })
        );
        clear_clipboard();
        assert!(!clipboard_has_files());
    }
}
