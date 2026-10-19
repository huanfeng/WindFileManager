//! 文件图标：取系统为该文件类型登记的小图标，输出 RGBA 像素供 GUI 层封装。
//!
//! Windows 走 `SHGetFileInfoW`。按扩展名查（`SHGFI_USEFILEATTRIBUTES`，不碰磁盘）足够
//! 覆盖绝大多数文件；exe / lnk / ico 这类"每个文件图标都不同"的按完整路径查。
//! macOS 尚未实现（返回 `None`，上层画通用图标）。

use std::path::Path;

/// 图标缓存键：绝大多数文件按扩展名共享一张，少数按路径。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum IconKey {
    Dir,
    Ext(String),
    Path(std::path::PathBuf),
    /// 按**文件内容**取图（照片的画面、视频首帧、文档封面），见 [`crate::thumb`]。
    /// 只在大图标模式下用得上——它要真去读文件。
    Thumb(std::path::PathBuf),
}

impl IconKey {
    /// 由文件名与类型决定查询方式。
    ///
    /// `want_thumb` 为真（大图标模式）时，对可能有内容缩略图的类型改走
    /// [`IconKey::Thumb`]。小图标模式下一律不走——16 像素的缩略图既看不清，
    /// 又要为一屏几十个文件各读一次盘。
    pub fn for_entry(dir: &Path, name: &str, is_dir: bool, want_thumb: bool) -> IconKey {
        if is_dir {
            return IconKey::Dir;
        }
        let ext = windfm_core::entry::split_ext(name).1.to_ascii_lowercase();
        if want_thumb && crate::thumb::has_thumbnail(&ext) {
            return IconKey::Thumb(dir.join(name));
        }
        match ext.as_str() {
            "exe" | "lnk" | "ico" | "url" | "cur" => IconKey::Path(dir.join(name)),
            _ => IconKey::Ext(ext),
        }
    }
}

#[derive(Clone, Debug)]
pub struct RgbaIcon {
    pub width: u32,
    pub height: u32,
    /// 非预乘 RGBA，行优先。
    pub rgba: Vec<u8>,
}

/// 取图标。`size_hint` 是期望边长（16 或 32），平台按最接近的档位给。
#[cfg(windows)]
pub fn file_icon_rgba(key: &IconKey, size_hint: u32) -> Option<RgbaIcon> {
    // 与图标线程互斥：见 `crate::image_lock`
    let _g = crate::image_lock();
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES,
    };
    use windows::Win32::UI::Shell::{
        SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_SMALLICON,
        SHGFI_USEFILEATTRIBUTES,
    };
    use windows::Win32::UI::WindowsAndMessaging::DestroyIcon;

    let (path, attrs, use_attrs): (Vec<u16>, FILE_FLAGS_AND_ATTRIBUTES, bool) = match key {
        IconKey::Dir => (wide_str("folder"), FILE_ATTRIBUTE_DIRECTORY, true),
        IconKey::Ext(ext) => {
            let name = if ext.is_empty() {
                "file".to_string()
            } else {
                format!("file.{ext}")
            };
            (wide_str(&name), FILE_ATTRIBUTE_NORMAL, true)
        }
        IconKey::Path(p) | IconKey::Thumb(p) => {
            use std::os::windows::ffi::OsStrExt;
            let w: Vec<u16> = p
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            (w, FILE_ATTRIBUTE_NORMAL, false)
        }
    };
    let mut flags = SHGFI_ICON;
    flags |= if size_hint > 20 {
        SHGFI_LARGEICON
    } else {
        SHGFI_SMALLICON
    };
    if use_attrs {
        flags |= SHGFI_USEFILEATTRIBUTES;
    }
    let mut info = SHFILEINFOW::default();
    let r = unsafe {
        SHGetFileInfoW(
            PCWSTR(path.as_ptr()),
            attrs,
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            flags,
        )
    };
    if r == 0 || info.hIcon.is_invalid() {
        return None;
    }
    let out = unsafe { hicon_to_rgba(info.hIcon) };
    unsafe {
        let _ = DestroyIcon(info.hIcon);
    }
    out
}

#[cfg(not(windows))]
pub fn file_icon_rgba(_key: &IconKey, _size_hint: u32) -> Option<RgbaIcon> {
    None
}

#[cfg(windows)]
fn wide_str(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// HICON → RGBA。彩色位图按 32 位取；没有 alpha 通道的旧式图标（alpha 全 0）用掩码位图
/// 补出透明度。
#[cfg(windows)]
pub(crate) unsafe fn hicon_to_rgba(
    hicon: windows::Win32::UI::WindowsAndMessaging::HICON,
) -> Option<RgbaIcon> {
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetIconInfo, ICONINFO};

    let mut ii = ICONINFO::default();
    GetIconInfo(hicon, &mut ii).ok()?;
    // 两张位图归我们释放。
    struct Guard(HGDIOBJ, HGDIOBJ);
    impl Drop for Guard {
        fn drop(&mut self) {
            unsafe {
                if !self.0.is_invalid() {
                    let _ = DeleteObject(self.0);
                }
                if !self.1.is_invalid() {
                    let _ = DeleteObject(self.1);
                }
            }
        }
    }
    let _guard = Guard(ii.hbmColor.into(), ii.hbmMask.into());

    let mut bm = BITMAP::default();
    let has_color = !ii.hbmColor.is_invalid();
    let src = if has_color { ii.hbmColor } else { ii.hbmMask };
    if GetObjectW(
        src.into(),
        std::mem::size_of::<BITMAP>() as i32,
        Some(&mut bm as *mut _ as *mut _),
    ) == 0
    {
        return None;
    }
    let w = bm.bmWidth.max(1) as u32;
    // 无彩色位图时掩码位图上下两半分别是 AND / XOR 掩码。
    let h = if has_color {
        bm.bmHeight.max(1) as u32
    } else {
        (bm.bmHeight / 2).max(1) as u32
    };

    let hdc = CreateCompatibleDC(None);
    if hdc.is_invalid() {
        return None;
    }
    let read = |hbm: windows::Win32::Graphics::Gdi::HBITMAP, height: u32| -> Option<Vec<u8>> {
        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                // 负高 = 自顶向下，省一次翻转。
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf = vec![0u8; (w * height * 4) as usize];
        let n = GetDIBits(
            hdc,
            hbm,
            0,
            height,
            Some(buf.as_mut_ptr() as *mut _),
            &mut bi,
            DIB_RGB_COLORS,
        );
        (n != 0).then_some(buf)
    };
    let result = (|| {
        let mut rgba = if has_color {
            read(ii.hbmColor, h)?
        } else {
            // 只有掩码：XOR 半段是颜色
            let full = read(ii.hbmMask, h * 2)?;
            full[(w * h * 4) as usize..].to_vec()
        };
        // BGRA → RGBA
        for px in rgba.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        let any_alpha = rgba.as_chunks::<4>().0.iter().any(|p| p[3] != 0);
        if !any_alpha {
            // 旧式图标：alpha 全 0，用 AND 掩码决定透明（掩码位为 1 = 透明）。
            if let Some(mask) = read(ii.hbmMask, if has_color { h } else { h * 2 }) {
                for (i, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let m = mask[i * 4];
                    px[3] = if m != 0 { 0 } else { 255 };
                }
            } else {
                for px in rgba.as_chunks_mut::<4>().0 {
                    px[3] = 255;
                }
            }
        }
        Some(RgbaIcon {
            width: w,
            height: h,
            rgba,
        })
    })();
    let _ = DeleteDC(hdc);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 缓存键按类型分流() {
        let d = Path::new("C:\\x");
        assert_eq!(
            IconKey::for_entry(d, "a.TXT", false, false),
            IconKey::Ext("txt".into())
        );
        assert_eq!(IconKey::for_entry(d, "sub", true, false), IconKey::Dir);
        assert!(matches!(
            IconKey::for_entry(d, "app.exe", false, false),
            IconKey::Path(_)
        ));
        assert_eq!(
            IconKey::for_entry(d, "README", false, false),
            IconKey::Ext(String::new())
        );
    }

    #[test]
    fn 大图标模式下有内容缩略图的类型走thumb键() {
        let d = Path::new("C:/x");
        assert!(matches!(
            IconKey::for_entry(d, "photo.jpg", false, true),
            IconKey::Thumb(_)
        ));
        // 小图标模式下一律不走：16 像素的缩略图看不清，还要为一屏文件各读一次盘
        assert_eq!(
            IconKey::for_entry(d, "photo.jpg", false, false),
            IconKey::Ext("jpg".into())
        );
        // 没有内容可言的类型即使在大图标模式下也按扩展名查
        assert_eq!(
            IconKey::for_entry(d, "notes.txt", false, true),
            IconKey::Ext("txt".into())
        );
        // 目录永远是目录
        assert_eq!(IconKey::for_entry(d, "sub", true, true), IconKey::Dir);
    }

    #[cfg(windows)]
    #[test]
    fn 系统图标可取到并带透明() {
        let _guard = crate::shell_test_guard();
        let icon = file_icon_rgba(&IconKey::Dir, 16).expect("目录图标");
        assert!(icon.width >= 16 && icon.height >= 16);
        assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
        assert!(
            icon.rgba.as_chunks::<4>().0.iter().any(|p| p[3] == 0),
            "四角应有透明像素"
        );
        assert!(
            icon.rgba.as_chunks::<4>().0.iter().any(|p| p[3] == 255),
            "中间应有不透明像素"
        );
        let txt = file_icon_rgba(&IconKey::Ext("txt".into()), 16).expect("txt 图标");
        assert!(txt.width >= 16);
    }
}
