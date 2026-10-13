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

/// 剪贴板上有没有能"粘贴成文件"的东西：文件、文本或图像。同样只问格式。
pub fn clipboard_has_pasteable() -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::System::DataExchange::IsClipboardFormatAvailable;
        // SAFETY: 只查询格式，无前提。
        unsafe {
            [
                imp::CF_HDROP,
                imp::CF_UNICODETEXT,
                imp::CF_DIB,
                imp::png_format(),
            ]
            .iter()
            .any(|&f| IsClipboardFormatAvailable(f).is_ok())
        }
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 剪贴板上的文本（`CF_UNICODETEXT`）。没有或为空返回 `None`。
pub fn get_clipboard_text() -> Option<String> {
    #[cfg(windows)]
    {
        // SAFETY: 见 imp::get_text。
        unsafe { imp::get_text() }
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// 剪贴板上的图像，整理成一份**内存里的图像文件**（PNG 或 BMP），交给解码器即可。
///
/// 优先取浏览器、Office 放的 `PNG` 格式——它带透明通道；没有再取 `CF_DIB`（截图工具、
/// 画图等只放位图；系统会从 `CF_BITMAP` / `CF_DIBV5` 自动合成它），补上文件头成 BMP。
pub fn get_clipboard_image() -> Option<Vec<u8>> {
    #[cfg(windows)]
    {
        // SAFETY: 见 imp::get_image。
        unsafe { imp::get_image() }
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// 给 `CF_DIB` 的数据（`BITMAPINFOHEADER` + 可选的颜色掩码 / 调色板 + 像素）补一个
/// 14 字节的 `BITMAPFILEHEADER`，成为一个完整的 .bmp 文件。
///
/// 文件头里最要紧的是像素偏移 `bfOffBits`：它得跳过信息头、掩码与调色板，各自的
/// 长度都要从信息头里推。数据来自别的进程，长度不对就放弃而不是越界。
fn dib_to_bmp(dib: &[u8]) -> Option<Vec<u8>> {
    let u16_at = |o: usize| dib.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |o: usize| {
        dib.get(o..o + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let header = u32_at(0)? as usize;
    let (bit_count, compression, clr_used, entry) = if header == 12 {
        // BITMAPCOREHEADER：早年 OS/2 的格式，调色板每项 3 字节
        (u16_at(10)?, 0, 0, 3)
    } else if header >= 40 {
        (u16_at(14)?, u32_at(16)?, u32_at(32)?, 4)
    } else {
        return None;
    };
    const BI_BITFIELDS: u32 = 3;
    const BI_ALPHABITFIELDS: u32 = 6;
    // 只有 40 字节的老信息头把颜色掩码放在头**后面**；V4 / V5 头里本身就有
    let masks = match (header, compression) {
        (40, BI_BITFIELDS) => 12,
        (40, BI_ALPHABITFIELDS) => 16,
        _ => 0,
    };
    let colors = if clr_used != 0 {
        clr_used as usize
    } else if bit_count <= 8 {
        1usize << bit_count
    } else {
        0
    };
    let off = 14 + header + masks + colors * entry;
    if off - 14 > dib.len() {
        return None;
    }
    let total = 14 + dib.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&(off as u32).to_le_bytes());
    out.extend_from_slice(dib);
    Some(out)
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
    pub(super) const CF_UNICODETEXT: u32 = 13;
    pub(super) const CF_DIB: u32 = 8;

    /// 浏览器、Office 等放的 PNG 图像格式（注册格式，名字就叫 "PNG"）。
    pub(super) fn png_format() -> u32 {
        // SAFETY: 同 drop_effect_format。
        unsafe { RegisterClipboardFormatW(w!("PNG")) }
    }

    /// 把剪贴板上某格式的全局内存块整块拷出来（须在剪贴板已打开时调用）。
    unsafe fn read_block(format: u32) -> Option<Vec<u8>> {
        let h = GetClipboardData(format).ok()?;
        if h.0.is_null() {
            return None;
        }
        let hg = HGLOBAL(h.0);
        let size = GlobalSize(hg);
        let ptr = GlobalLock(hg) as *const u8;
        if ptr.is_null() {
            return None;
        }
        let v = std::slice::from_raw_parts(ptr, size).to_vec();
        let _ = GlobalUnlock(hg);
        Some(v)
    }

    /// 打开剪贴板做 `f`，无论结果都关上。
    unsafe fn with_open<T>(f: impl FnOnce() -> Option<T>) -> Option<T> {
        OpenClipboard(None).ok()?;
        let r = f();
        let _ = CloseClipboard();
        r
    }

    pub(super) unsafe fn get_text() -> Option<String> {
        let bytes = with_open(|| read_block(CF_UNICODETEXT))?;
        // 块大小常按分配粒度向上取整，以第一个 NUL 为准
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .take_while(|&u| u != 0)
            .collect();
        let s = String::from_utf16_lossy(&units);
        (!s.is_empty()).then_some(s)
    }

    pub(super) unsafe fn get_image() -> Option<Vec<u8>> {
        with_open(|| {
            const PNG_SIG: &[u8] = b"\x89PNG\r\n\x1a\n";
            if let Some(png) = read_block(png_format()).filter(|b| b.starts_with(PNG_SIG)) {
                return Some(png);
            }
            super::dib_to_bmp(&read_block(CF_DIB)?)
        })
    }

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

    /// 32 位 BI_BITFIELDS 的 40 字节信息头：掩码 12 字节紧跟其后，像素偏移要算进去。
    #[test]
    fn dib_补文件头且像素偏移跳过掩码() {
        let mut dib = vec![0u8; 40 + 12 + 4];
        dib[0] = 40;
        dib[4] = 1; // 宽 1
        dib[8] = 1; // 高 1
        dib[12] = 1; // planes
        dib[14] = 32; // bitcount
        dib[16] = 3; // BI_BITFIELDS
        let bmp = dib_to_bmp(&dib).unwrap();
        assert_eq!(&bmp[..2], b"BM");
        assert_eq!(u32::from_le_bytes(bmp[2..6].try_into().unwrap()), 14 + 56);
        assert_eq!(
            u32::from_le_bytes(bmp[10..14].try_into().unwrap()),
            14 + 40 + 12
        );
    }

    #[test]
    fn dib_八位带调色板与坏数据() {
        let mut dib = vec![0u8; 40 + 256 * 4 + 4];
        dib[0] = 40;
        dib[14] = 8;
        let bmp = dib_to_bmp(&dib).unwrap();
        assert_eq!(
            u32::from_le_bytes(bmp[10..14].try_into().unwrap()),
            14 + 40 + 1024
        );
        // 调色板说有 256 项，数据却不够：放弃
        assert!(dib_to_bmp(&dib[..100]).is_none());
        assert!(dib_to_bmp(&[1, 2]).is_none());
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
