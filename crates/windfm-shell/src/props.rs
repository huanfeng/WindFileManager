//! 文件的系统属性：资源管理器"详细信息"窗格里那些——视频的时长与分辨率、照片的相机
//! 与光圈、文档的作者与页数、程序的版本与公司。
//!
//! 走系统属性库（`IPropertyStore`）而不是各格式自己解析：读得懂的格式与资源管理器
//! 完全一致（装了扩展的也算），显示名与值的格式化也由系统按当前语言给，不用自己
//! 翻译"Frame rate"、拼"30.00 帧/秒"。

use std::path::Path;

/// 预览里值得列出的属性：按 canonical 名的前缀挑。
///
/// 不全列：一个 mp4 的属性库里有六七十项，大半是"文件名、大小、修改日期"这些面板
/// 上已经有的，或者"共享状态、脱机可用性"这类与内容无关的。白名单只收描述**内容本身**
/// 的那几类。
const WANTED: &[&str] = &[
    "System.Title",
    "System.Subject",
    "System.Author",
    "System.Comment",
    "System.Keywords",
    "System.Company",
    "System.Copyright",
    "System.Rating",
    "System.FileDescription",
    "System.FileVersion",
    "System.Software.ProductName",
    "System.Software.ProductVersion",
    "System.Media.",
    "System.Video.",
    "System.Audio.",
    "System.Music.",
    "System.Image.",
    "System.Photo.",
    "System.GPS.",
    "System.Document.",
    "System.Message.",
];

/// 白名单前缀下仍不列的：
/// - 文档的"创建 / 保存时间"多半就是文件的时间戳（复制一份就变），面板上已有；
/// - 图片的宽高信息行里已经写了。
const UNWANTED: &[&str] = &[
    "System.Document.DateCreated",
    "System.Document.DateSaved",
    "System.Image.HorizontalSize",
    "System.Image.VerticalSize",
    "System.Image.Dimensions",
    // 照片里这几项是编码细节，不是"这张照片是什么"
    "System.Image.BitDepth",
    "System.Image.Compression",
    "System.Image.ResolutionUnit",
    "System.Image.HorizontalResolution",
    "System.Image.VerticalResolution",
    "System.Image.ColorSpace",
];

/// 这一项要不要列出来。
fn wanted(canonical: &str) -> bool {
    if UNWANTED.contains(&canonical) {
        return false;
    }
    WANTED.iter().any(|w| {
        if w.ends_with('.') {
            canonical.starts_with(w)
        } else {
            canonical == *w
        }
    })
}

/// (显示名, 显示值) 列表，按属性库给的顺序；值为空的、同名重复的不列。
/// 取不到（非 Windows、文件不存在、压缩包内的虚拟路径）就是空表。
#[cfg(windows)]
pub fn shell_properties(path: &Path) -> Vec<(String, String)> {
    unsafe { read(path) }.unwrap_or_default()
}

#[cfg(not(windows))]
pub fn shell_properties(_path: &Path) -> Vec<(String, String)> {
    Vec::new()
}

#[cfg(windows)]
unsafe fn read(path: &Path) -> windows::core::Result<Vec<(String, String)>> {
    use windows::core::{Interface, PCWSTR, PWSTR};
    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::PropertiesSystem::{
        IPropertyDescription, IPropertyStore, PSFormatForDisplayAlloc, PSGetPropertyDescription,
        SHGetPropertyStoreFromParsingName, GPS_DEFAULT, PDFF_DEFAULT,
    };

    /// 系统分配的宽字符串 → String，并释放。
    unsafe fn take(p: PWSTR) -> String {
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as _));
        s
    }

    let wide = crate::thumb::wide_path(path);
    let store: IPropertyStore =
        SHGetPropertyStoreFromParsingName(PCWSTR(wide.as_ptr()), None, GPS_DEFAULT)?;
    let mut out: Vec<(String, String)> = Vec::new();
    for i in 0..store.GetCount()? {
        let mut key = PROPERTYKEY::default();
        if store.GetAt(i, &mut key).is_err() {
            continue;
        }
        let mut raw = std::ptr::null_mut();
        if PSGetPropertyDescription(&key, &IPropertyDescription::IID, &mut raw).is_err() {
            continue;
        }
        let desc = IPropertyDescription::from_raw(raw);
        let Ok(canonical) = desc.GetCanonicalName().map(|p| take(p)) else {
            continue;
        };
        if !wanted(&canonical) {
            continue;
        }
        let Ok(value) = store.GetValue(&key) else {
            continue;
        };
        let Ok(text) = PSFormatForDisplayAlloc(&key, &value, PDFF_DEFAULT).map(|p| take(p)) else {
            continue;
        };
        // 编码格式这类属性系统只给一个 GUID：能认出来的换成名字，认不出的不列
        let Some(text) = readable(text.trim()) else {
            continue;
        };
        // 没有显示名的（内部用的属性）不给人看
        let name = desc
            .GetDisplayName()
            .map(|p| take(p))
            .unwrap_or_default()
            .trim()
            .to_string();
        if name.is_empty() || out.iter().any(|(n, _)| *n == name) {
            continue;
        }
        out.push((name, text));
    }
    Ok(out)
}

/// 属性值整理成给人看的样子；空的、只是一串认不出的 GUID 的返回 `None`。
fn readable(v: &str) -> Option<String> {
    if v.is_empty() {
        return None;
    }
    if !is_guid(v) {
        return Some(v.to_string());
    }
    media_subtype(v)
}

fn is_guid(v: &str) -> bool {
    let b = v.as_bytes();
    b.len() == 38 && b[0] == b'{' && b[37] == b'}' && b[9] == b'-' && b[14] == b'-'
}

/// 媒体子类型 GUID → 编码名。这类 GUID 形如 `{XXXXXXXX-0000-0010-8000-00AA00389B71}`，
/// 第一段要么是 FourCC（`34363248` 按小端读出来是 `H264`），要么是 WAVE 格式码。
fn media_subtype(v: &str) -> Option<String> {
    if !v[9..].eq_ignore_ascii_case("-0000-0010-8000-00AA00389B71}") {
        return None;
    }
    let code = u32::from_str_radix(&v[1..9], 16).ok()?;
    let fourcc = code.to_le_bytes();
    if fourcc
        .iter()
        .all(|c| c.is_ascii_alphanumeric() || *c == b' ')
    {
        return Some(String::from_utf8_lossy(&fourcc).trim().to_string());
    }
    let name = match code {
        0x0001 => "PCM",
        0x0003 => "PCM（浮点）",
        0x0050 => "MPEG 音频",
        0x0055 => "MP3",
        0x00FF | 0x1610 => "AAC",
        0x0160..=0x0163 => "WMA",
        0x0092 | 0x2000 => "AC-3",
        0x2001 => "DTS",
        0x704F => "Opus",
        0xF1AC => "FLAC",
        0x6C61 => "ALAC",
        _ => return None,
    };
    Some(name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 编码guid换成名字_认不出的不列() {
        assert_eq!(
            readable("{34363248-0000-0010-8000-00AA00389B71}").as_deref(),
            Some("H264")
        );
        assert_eq!(
            readable("{00001610-0000-0010-8000-00AA00389B71}").as_deref(),
            Some("AAC")
        );
        assert_eq!(readable("{12345678-1111-2222-3333-444455556666}"), None);
        assert_eq!(readable("30.00 帧/秒").as_deref(), Some("30.00 帧/秒"));
        assert_eq!(readable(""), None);
    }

    #[test]
    fn 白名单按前缀与全名挑() {
        assert!(wanted("System.Video.FrameWidth"));
        assert!(wanted("System.Media.Duration"));
        assert!(wanted("System.Author"));
        assert!(!wanted("System.AuthorX"), "不带点的按全名比");
        assert!(!wanted("System.Size"));
        assert!(!wanted("System.DateModified"));
        assert!(!wanted("System.Document.DateSaved"), "前缀命中但在排除表里");
        assert!(wanted("System.Document.PageCount"));
    }

    #[cfg(windows)]
    #[test]
    fn 系统程序有版本与描述() {
        let _g = crate::shell_test_guard();
        let exe = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap())
            .join("System32")
            .join("notepad.exe");
        let props = shell_properties(&exe);
        assert!(!props.is_empty(), "notepad.exe 应当读得出属性");
        // 值是系统格式化好的文本，版本号里一定有点
        assert!(props.iter().any(|(_, v)| v.contains('.')), "{props:?}");
    }

    #[cfg(windows)]
    #[test]
    fn 正斜杠路径也读得出() {
        let _g = crate::shell_test_guard();
        let exe = format!(
            "{}/System32/notepad.exe",
            std::env::var("SystemRoot").unwrap().replace('\\', "/")
        );
        assert!(!shell_properties(Path::new(&exe)).is_empty(), "{exe}");
    }

    #[test]
    fn 不存在的文件给空表() {
        let _g = crate::shell_test_guard();
        assert!(shell_properties(Path::new(r"Z:\no\such\file.mp4")).is_empty());
    }
}
