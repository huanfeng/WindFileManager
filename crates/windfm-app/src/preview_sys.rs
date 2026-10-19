//! 靠操作系统做的预览：系统缩略图 + 文件属性、PDF 页面。
//!
//! `windfm-preview` 不依赖平台 API（它的 provider 要能搬到进程外），所以这两个放在
//! 宿主这一侧，经 [`Registry::insert_before`](windfm_preview::Registry::insert_before)
//! 插进内置序列。它们跑在预览工作线程上，那条线程启动时初始化过 COM。

use windfm_preview::{ImageBytes, PreviewData, Provider, Source};

/// PDF 渲染几页、多宽。预览栏通常六七百像素宽，按 900 渲染缩小显示还清楚，
/// 页数多了每次停在一个 PDF 上都要等。
const PDF_PAGES: u32 = 3;
const PDF_WIDTH: u32 = 900;
/// PDF 要整个读进来才能解析（交叉引用表在文件尾）。
const PDF_LIMIT: usize = 128 * 1024 * 1024;

pub struct PdfProvider;

impl Provider for PdfProvider {
    fn id(&self) -> &'static str {
        "pdf"
    }

    fn can_handle(&self, src: &Source) -> bool {
        !src.is_dir && src.ext() == "pdf"
    }

    fn preview(&self, src: &Source) -> Option<PreviewData> {
        let size = windfm_core::format::human_size(src.size);
        let (bytes, truncated) = (src.read_head)(PDF_LIMIT).ok()?;
        if truncated {
            return Some(PreviewData::Info {
                title: src.name.to_string(),
                lines: vec![format!("PDF · {size}"), "文件太大，不预览".into()],
            });
        }
        // 渲染不了（加密、损坏）就让给后面的预览，至少还有十六进制
        let r = windfm_shell::render_pdf(&bytes, PDF_PAGES, PDF_WIDTH).ok()?;
        let shown = r.pages.len() as u32;
        let mut info = format!("PDF · {} 页 · {size}", r.total);
        if shown < r.total {
            info.push_str(&format!(" · 显示前 {shown} 页"));
        }
        Some(PreviewData::Pages {
            title: src.name.to_string(),
            info,
            pages: r.pages.into_iter().map(ImageBytes).collect(),
            total: r.total,
        })
    }
}

/// 交给系统取缩略图与属性的扩展名：系统能给出内容图、或属性里有干货的那些。
/// 图片、音频、PDF 前面已有专门的预览接走，这里不必再列。
fn wants_details(ext: &str) -> bool {
    windfm_shell::has_thumbnail(ext)
        || matches!(
            ext,
            // 字体：系统缩略图是字样，属性里有字体名与版本
            "ttf" | "otf" | "ttc" | "fon" | "woff" | "woff2"
            // 程序与库：属性里有描述、公司、版本
            | "dll" | "sys" | "ocx" | "cpl" | "scr" | "msix" | "appx"
            // 其它常见的、系统认得属性的格式
            | "heic" | "heif" | "avif" | "3gp" | "rtf" | "eml" | "msg" | "xps"
        )
}

pub struct DetailsProvider;

impl Provider for DetailsProvider {
    fn id(&self) -> &'static str {
        "details"
    }

    /// 只管磁盘上的文件：系统的缩略图与属性都要一个真实路径。
    fn can_handle(&self, src: &Source) -> bool {
        !src.is_dir && !src.in_archive && wants_details(&src.ext())
    }

    fn preview(&self, src: &Source) -> Option<PreviewData> {
        let fields = windfm_shell::shell_properties(src.path);
        // 内容缩略图优先（视频首帧、文档封面），没有就用 256 的大图标——程序、字体
        // 这类的"脸"就是图标
        let rgba = windfm_shell::thumbnail_rgba(src.path, 512).or_else(|| {
            let key = windfm_shell::IconKey::for_entry(
                src.path.parent()?,
                src.name,
                false,
                false,
            );
            windfm_shell::big_icon_rgba(&key, 256)
        });
        let image = rgba.and_then(|i| encode_png(i.width, i.height, i.rgba));
        // 图也没有、属性也没有：让给后面的（十六进制至少有点东西看）
        if image.is_none() && fields.is_empty() {
            return None;
        }
        Some(PreviewData::Details {
            title: src.name.to_string(),
            info: format!(
                "{} · {}",
                type_name(&src.ext()),
                windfm_core::format::human_size(src.size)
            ),
            image,
            fields,
        })
    }
}

/// 信息行开头的类型名。
fn type_name(ext: &str) -> String {
    if ext.is_empty() {
        "文件".into()
    } else {
        format!("{} 文件", ext.to_ascii_uppercase())
    }
}

/// RGBA → PNG：界面那边的图片控件吃编码好的字节。
fn encode_png(w: u32, h: u32, rgba: Vec<u8>) -> Option<ImageBytes> {
    let img = image::RgbaImage::from_raw(w, h, rgba)?;
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(ImageBytes(out.into_inner()))
}

/// 图片的拍摄信息：系统属性里相机、光圈、快门、拍摄时间那些。
/// 压缩包里的拿不到（要真实路径），给空表。
pub fn photo_fields(src_path: &std::path::Path, in_archive: bool) -> Vec<(String, String)> {
    if in_archive {
        return Vec::new();
    }
    windfm_shell::shell_properties(src_path)
}

/// PNG 头里的宽高（IHDR 紧跟在 8 字节签名之后）。不是 PNG 返回 `None`。
pub fn png_size(b: &[u8]) -> Option<(u32, u32)> {
    if b.len() < 24 || !b.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    let w = u32::from_be_bytes(b[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(b[20..24].try_into().ok()?);
    (w > 0 && h > 0).then_some((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png编码后读得回尺寸() {
        let png = encode_png(3, 2, vec![255; 3 * 2 * 4]).unwrap();
        assert_eq!(png_size(&png.0), Some((3, 2)));
        assert_eq!(png_size(b"not png at all, definitely"), None);
        assert!(encode_png(3, 2, vec![0; 5]).is_none(), "像素数对不上不 panic");
    }

    #[test]
    fn 系统信息只接磁盘上的常见格式() {
        assert!(wants_details("mp4") && wants_details("docx") && wants_details("ttf"));
        assert!(wants_details("dll"));
        assert!(!wants_details("txt") && !wants_details("rs"));
        assert_eq!(type_name("mp4"), "MP4 文件");
        assert_eq!(type_name(""), "文件");
    }

    #[cfg(windows)]
    #[test]
    fn 程序文件给出图标与版本属性() {
        windfm_shell::init_thread_com();
        let exe = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap())
            .join("System32")
            .join("notepad.exe");
        let read = |_: usize| Ok((Vec::new(), false));
        let list = || Ok(Vec::new());
        let src = Source {
            path: &exe,
            name: "notepad.exe",
            size: 1,
            is_dir: false,
            in_archive: false,
            archive_format: None,
            read_head: &read,
            list: &list,
        };
        assert!(DetailsProvider.can_handle(&src));
        let Some(PreviewData::Details { image, fields, .. }) = DetailsProvider.preview(&src) else {
            panic!("应当给出系统信息");
        };
        assert!(image.is_some_and(|i| png_size(&i.0).is_some()), "应当有图标");
        assert!(!fields.is_empty());
    }
}
