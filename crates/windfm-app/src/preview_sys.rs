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
/// PDF 要整个读进来才能解析（交叉引用表在文件尾），渲染器内部还要再各拷一份，
/// 峰值约三倍。超过这个大小的不预览——在**读之前**按文件大小拦住。
const PDF_LIMIT: u64 = 64 * 1024 * 1024;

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
        let skip = if src.size > PDF_LIMIT {
            Some("文件太大，不预览")
        } else if !src.in_archive && windfm_shell::is_cloud_placeholder(src.path) {
            Some("云端文件尚未下载到本机，不预览（预览会触发下载）")
        } else {
            None
        };
        if let Some(why) = skip {
            return Some(PreviewData::Info {
                title: src.name.to_string(),
                lines: vec![format!("PDF · {size}"), why.into()],
            });
        }
        let (bytes, _) = (src.read_head)(src.size as usize).ok()?;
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
///
/// 本质是文本的格式不接（`url` 是 INI、`rtf` / `eml` 是标记文本）：看正文比看一张
/// 类型图标有用得多，交给后面的文本预览。
fn wants_details(ext: &str) -> bool {
    if matches!(ext, "url" | "rtf" | "eml") {
        return false;
    }
    windfm_shell::has_thumbnail(ext)
        || matches!(
            ext,
            // 字体：系统缩略图是字样，属性里有字体名与版本
            "ttf" | "otf" | "ttc" | "fon" | "woff" | "woff2"
            // 程序与库：属性里有描述、公司、版本
            | "dll" | "sys" | "ocx" | "cpl" | "scr" | "msix" | "appx"
            // 其它常见的、系统认得属性的格式
            | "heic" | "heif" | "avif" | "3gp" | "msg" | "xps"
        )
}

/// `.ts` 既是 MPEG-TS 视频也是 TypeScript 源码（还有 Qt 的翻译文件）。按内容分：
/// TS 流每 188 字节一个包，包头同步字节是 0x47。
fn is_mpeg_ts(src: &Source) -> bool {
    match (src.read_head)(189) {
        Ok((b, _)) => b.len() >= 189 && b[0] == 0x47 && b[188] == 0x47,
        Err(_) => false,
    }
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
        if src.ext() == "ts" && !is_mpeg_ts(src) {
            return None;
        }
        // OneDrive 之类的占位文件：取属性 / 缩略图会把整个文件拉下来，光标扫过一个
        // 云端的大视频就开始下载。交给后面的（十六进制只读头部）
        if windfm_shell::is_cloud_placeholder(src.path) {
            return None;
        }
        let fields = windfm_shell::shell_properties(src.path);
        let thumb = windfm_shell::thumbnail_rgba(src.path, 512);
        // 只有一个类型图标、又没有属性，说明系统对它一无所知：让给后面的（文本、
        // 十六进制至少看得到内容）。图标几乎总能取到，不能拿它当"接得住"的凭据
        if thumb.is_none() && fields.is_empty() {
            return None;
        }
        // 没有内容缩略图就用 256 的大图标——程序、字体这类的"脸"就是图标
        let rgba = thumb.or_else(|| {
            let key = windfm_shell::IconKey::for_entry(src.path.parent()?, src.name, false, false);
            windfm_shell::big_icon_rgba(&key, 256)
        });
        let image = rgba.and_then(|i| encode_png(i.width, i.height, i.rgba));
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
///
/// 只对带 EXIF 的格式读：读属性库要打开并解析文件，网络盘上翻图时每张都要多等
/// 一下；PNG 截图之类读出来也只有位深、分辨率这些没用的。压缩包里的拿不到
/// （要真实路径），云端占位文件不碰（会触发下载），都给空表。
pub fn photo_fields(src_path: &std::path::Path, in_archive: bool) -> Vec<(String, String)> {
    let ext = src_path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let has_exif = matches!(
        ext.as_str(),
        "jpg"
            | "jpeg"
            | "jfif"
            | "tif"
            | "tiff"
            | "heic"
            | "heif"
            | "webp"
            | "dng"
            | "cr2"
            | "cr3"
            | "nef"
            | "arw"
            | "orf"
            | "rw2"
            | "raw"
    );
    if in_archive || !has_exif || windfm_shell::is_cloud_placeholder(src_path) {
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
        assert!(
            encode_png(3, 2, vec![0; 5]).is_none(),
            "像素数对不上不 panic"
        );
    }

    /// 只给字节的源：`.ts` 嗅探用。
    fn with_bytes<R>(name: &str, bytes: &[u8], f: impl FnOnce(&Source) -> R) -> R {
        let path = std::path::PathBuf::from(name);
        let read = |limit: usize| windfm_preview::read_head(bytes, limit);
        let list = || Ok(Vec::new());
        let src = Source {
            path: &path,
            name,
            size: bytes.len() as u64,
            is_dir: false,
            in_archive: false,
            archive_format: None,
            read_head: &read,
            list: &list,
        };
        f(&src)
    }

    #[test]
    fn ts按内容分_typescript不当视频() {
        let code = b"export const x: number = 1;\n".repeat(20);
        assert!(!with_bytes("a.ts", &code, is_mpeg_ts));
        // 源码交还给后面的文本预览，而不是给一张类型图标
        assert!(with_bytes("a.ts", &code, |s| DetailsProvider.preview(s)).is_none());
        let mut stream = vec![0u8; 188 * 2];
        stream[0] = 0x47;
        stream[188] = 0x47;
        assert!(with_bytes("v.ts", &stream, is_mpeg_ts));
    }

    #[test]
    fn 照片属性只读带exif的格式() {
        let p = std::path::Path::new(r"Z:\no\such\shot.png");
        assert!(photo_fields(p, false).is_empty(), "PNG 不读属性库");
        assert!(
            photo_fields(std::path::Path::new("x.jpg"), true).is_empty(),
            "包内拿不到"
        );
    }

    #[test]
    fn 系统信息只接磁盘上的常见格式() {
        assert!(wants_details("mp4") && wants_details("docx") && wants_details("ttf"));
        assert!(wants_details("dll"));
        assert!(!wants_details("txt") && !wants_details("rs"));
        assert!(!wants_details("url") && !wants_details("rtf") && !wants_details("eml"));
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
        assert!(
            image.is_some_and(|i| png_size(&i.0).is_some()),
            "应当有图标"
        );
        assert!(!fields.is_empty());
    }
}
