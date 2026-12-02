//! 系统缩略图与大尺寸图标。
//!
//! 与 [`crate::icons`] 的分工：那边走 `SHGetFileInfo`，按扩展名查、不碰文件内容，
//! 便宜，适合详细模式那种一行 16 像素的图标；这边按**文件内容**取图（照片的画面、
//! 视频的首帧、文档的封面），要真去读文件，只在大图标模式下才值得。
//!
//! 走系统而不是自己解码，是因为系统认得的格式远不止图片：视频、PSD、Office、RAW、
//! 乃至装了扩展的任何格式，都由对应的缩略图提供程序给图，和资源管理器里看到的完全
//! 一致；而且系统自己带缩略图缓存，第二次打开同一个目录几乎不花时间。

use std::path::Path;

use crate::icons::{IconKey, RgbaIcon};

/// 系统能给出的**内容**缩略图。给不出就返回 `None`——调用方再决定是自己解码还是退回图标。
///
/// 明确只要缩略图（`SIIGBF_THUMBNAILONLY`）而不接受图标兜底：这一层的返回值要能
/// 区分"系统给了真图"和"系统只有个类型图标"，混在一起的话上层就没法在中间插自己的
/// 解码器了。
#[cfg(windows)]
pub fn thumbnail_rgba(path: &Path, size: u32) -> Option<RgbaIcon> {
    // 不进 `image_lock`：只要内容缩略图（THUMBNAILONLY）时不碰系统图像列表，与
    // SHGetFileInfo 不冲突；而它可能很慢（网络盘上的大视频头一回生成要几秒），
    // 锁住的话整个列表的图标都得陪着等
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::UI::Shell::{
        IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_RESIZETOFIT,
        SIIGBF_THUMBNAILONLY,
    };

    let wide = wide_path(path);
    // SAFETY: wide 是以 NUL 结尾的宽字符串，活到调用结束。
    let factory: IShellItemImageFactory =
        unsafe { SHCreateItemFromParsingName(windows::core::PCWSTR(wide.as_ptr()), None) }.ok()?;
    let sz = SIZE {
        cx: size as i32,
        cy: size as i32,
    };
    // SAFETY: factory 由上面的调用产出，sz 是纯值。
    let hbm = unsafe { factory.GetImage(sz, SIIGBF_RESIZETOFIT | SIIGBF_THUMBNAILONLY) }.ok()?;
    let out = unsafe { hbitmap_to_rgba(hbm) };
    // SAFETY: GetImage 产出的位图归调用方释放。
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::DeleteObject(hbm.into());
    }
    out
}

#[cfg(not(windows))]
pub fn thumbnail_rgba(_path: &Path, _size: u32) -> Option<RgbaIcon> {
    None
}

/// 大尺寸（48 / 256）的系统图标。
///
/// `SHGetFileInfo` 的"大图标"只有 32×32，放进 48 的格子里要么留白要么糊。48 与 256
/// 这两档存在系统图像列表里，得按图标索引去那儿取。
#[cfg(windows)]
pub fn big_icon_rgba(key: &IconKey, size: u32) -> Option<RgbaIcon> {
    // 与图标线程互斥：见 `crate::image_lock`
    let _g = crate::image_lock();
    use windows::Win32::UI::Controls::IImageList;
    use windows::Win32::UI::Shell::{
        SHGetFileInfoW, SHGetImageList, SHFILEINFOW, SHGFI_SYSICONINDEX, SHGFI_USEFILEATTRIBUTES,
        SHIL_EXTRALARGE, SHIL_JUMBO,
    };
    use windows::Win32::UI::WindowsAndMessaging::DestroyIcon;

    let (wide, attrs, use_attrs) = key_to_query(key);
    let mut flags = SHGFI_SYSICONINDEX;
    if use_attrs {
        flags |= SHGFI_USEFILEATTRIBUTES;
    }
    let mut info = SHFILEINFOW::default();
    // SAFETY: wide 以 NUL 结尾，info 按文档给足大小。
    let r = unsafe {
        SHGetFileInfoW(
            windows::core::PCWSTR(wide.as_ptr()),
            attrs,
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            flags,
        )
    };
    if r == 0 {
        return None;
    }
    // 48 以上用 JUMBO（256）再缩，比把 48 放大清楚
    let shil = if size > 64 {
        SHIL_JUMBO
    } else {
        SHIL_EXTRALARGE
    };
    // SAFETY: 出参按 IImageList 的 IID 取。
    let list: IImageList = unsafe { SHGetImageList(shil as i32) }.ok()?;
    // SAFETY: iIcon 来自上面的查询，属于同一套系统图像列表。
    let hicon = unsafe {
        list.GetIcon(info.iIcon, 1 /* ILD_TRANSPARENT */)
    }
    .ok()?;
    let out = unsafe { crate::icons::hicon_to_rgba(hicon) };
    // SAFETY: GetIcon 产出的图标归调用方释放。
    unsafe {
        let _ = DestroyIcon(hicon);
    }
    out
}

/// 32bpp 位图 → 非预乘 RGBA。
///
/// 缩略图接口给的是**预乘** alpha 的自顶向下位图，而 windui 要非预乘——不反乘的话
/// 半透明边缘（圆角的文档封面、带阴影的图标）会发黑。
///
/// # Safety
/// `hbm` 必须是有效的位图句柄，且在调用期间不被释放。
#[cfg(windows)]
unsafe fn hbitmap_to_rgba(hbm: windows::Win32::Graphics::Gdi::HBITMAP) -> Option<RgbaIcon> {
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, GetDIBits, GetObjectW, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
        BI_RGB, DIB_RGB_COLORS,
    };

    let mut bm = BITMAP::default();
    if unsafe {
        GetObjectW(
            hbm.into(),
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bm as *mut _ as *mut _),
        )
    } == 0
    {
        return None;
    }
    let (w, h) = (bm.bmWidth.max(1) as u32, bm.bmHeight.abs().max(1) as u32);
    let hdc = unsafe { CreateCompatibleDC(None) };
    if hdc.is_invalid() {
        return None;
    }
    let mut bi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            // 负高 = 自顶向下，省一次翻转
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let n = unsafe {
        GetDIBits(
            hdc,
            hbm,
            0,
            h,
            Some(buf.as_mut_ptr() as *mut _),
            &mut bi,
            DIB_RGB_COLORS,
        )
    };
    unsafe {
        let _ = DeleteDC(hdc);
    }
    if n == 0 {
        return None;
    }
    let opaque = !buf.as_chunks::<4>().0.iter().any(|p| p[3] != 0);
    for px in buf.as_chunks_mut::<4>().0 {
        px.swap(0, 2); // BGRA -> RGBA
        if opaque {
            // 提供程序没填 alpha（照片缩略图常见）：整张当不透明，否则全透明看不见
            px[3] = 255;
        } else if px[3] != 0 && px[3] != 255 {
            // 反预乘
            let a = px[3] as u32;
            for c in &mut px[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    Some(RgbaIcon {
        width: w,
        height: h,
        rgba: buf,
    })
}

#[cfg(not(windows))]
pub fn big_icon_rgba(_key: &IconKey, _size: u32) -> Option<RgbaIcon> {
    None
}

/// 这个扩展名值不值得去问系统要内容缩略图。
///
/// 不是"所有文件都问一遍"：问一次要开 shell item、可能真去读文件，而 .txt / .rs 这类
/// 永远只会回一个类型图标，白花开销。列进来的是系统装机就能出图、或常见解码器会
/// 接管的那些。
pub fn has_thumbnail(ext: &str) -> bool {
    matches!(
        ext,
        // 图片
        "png" | "jpg" | "jpeg" | "jfif" | "gif" | "bmp" | "webp" | "tif" | "tiff" | "ico"
        | "heic" | "heif" | "avif" | "svg" | "psd" | "ai" | "raw" | "cr2" | "cr3" | "nef"
        | "arw" | "dng" | "orf" | "rw2"
        // 视频
        | "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v" | "mpg" | "mpeg"
        | "ts" | "m2ts"
        // 音频（封面）
        | "mp3" | "flac" | "m4a" | "wma" | "ogg" | "opus" | "wav"
        // 文档
        | "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "ods" | "odp"
        // 其它
        | "exe" | "lnk" | "msi" | "url"
    )
}

#[cfg(windows)]
pub(crate) fn wide_path(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    // 正斜杠换成反斜杠：Win32 的文件 API 两种都认，shell 的解析名
    // （SHCreateItemFromParsingName、属性库）只认反斜杠，`C:/x/y.mp4` 直接失败。
    // 路径从会话文件、地址栏里来时常是正斜杠。
    path.as_os_str()
        .encode_wide()
        .map(|c| {
            if c == u16::from(b'/') {
                u16::from(b'\\')
            } else {
                c
            }
        })
        .chain(std::iter::once(0))
        .collect()
}

/// 把图标键翻成 `SHGetFileInfo` 的查询参数，与 [`crate::icons`] 里那份保持一致。
#[cfg(windows)]
fn key_to_query(
    key: &IconKey,
) -> (
    Vec<u16>,
    windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES,
    bool,
) {
    use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
    match key {
        IconKey::Dir => (wide_str("folder"), FILE_ATTRIBUTE_DIRECTORY, true),
        IconKey::Ext(ext) => {
            let name = if ext.is_empty() {
                "file".to_string()
            } else {
                format!("file.{ext}")
            };
            (wide_str(&name), FILE_ATTRIBUTE_NORMAL, true)
        }
        IconKey::Path(p) | IconKey::Thumb(p) => (wide_path(p), FILE_ATTRIBUTE_NORMAL, false),
    }
}

#[cfg(windows)]
fn wide_str(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 常见图片与视频值得要缩略图() {
        for e in ["jpg", "png", "mp4", "pdf", "psd", "mkv", "docx"] {
            assert!(has_thumbnail(e), "{e}");
        }
    }

    #[test]
    fn 纯文本类不去问系统要缩略图() {
        // 问一次要开 shell item、可能真去读文件，而这些永远只会回一个类型图标
        for e in ["txt", "rs", "toml", "log", "md", ""] {
            assert!(!has_thumbnail(e), "{e}");
        }
    }

    #[test]
    #[cfg(windows)]
    fn 取不到缩略图时返回none而不是恐慌() {
        let _guard = crate::shell_test_guard();
        // 不存在的路径、以及没有缩略图的纯文本，都该安静地返回 None
        assert!(thumbnail_rgba(Path::new(r"C:\windfm-no-such-file.xyz"), 48).is_none());
    }

    #[test]
    #[cfg(windows)]
    fn 目录能取到大图标() {
        let _guard = crate::shell_test_guard();
        let got = big_icon_rgba(&IconKey::Dir, 48);
        let icon = got.expect("系统总该给得出文件夹图标");
        assert!(
            icon.width >= 32 && icon.height >= 32,
            "48 档取回来的图不该比 32 还小：{}×{}",
            icon.width,
            icon.height
        );
        assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
    }
}
