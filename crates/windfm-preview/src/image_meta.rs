//! 图片预览：只探测尺寸与格式，真正的解码交给渲染侧。
//!
//! 这里不解码是有意的：解出来的像素要送进 GPU 纹理，而那是 UI 侧的事；这一层把
//! 整张图的字节搬一遍再扔掉，纯属浪费。真实文件只带路径过去（渲染侧按路径缓存，
//! 光标来回移动不会反复解码），只有压缩包内的条目——磁盘上没有对应文件——才带字节。

use crate::{ImageBytes, ImageSource, PreviewData, Provider, Source};

/// 送进解码器的图片字节上限。超过这个尺寸的图解码本身就会卡住光标移动。
const IMAGE_LIMIT: u64 = 32 * 1024 * 1024;
/// 像素数上限。**压缩后的字节数说明不了解码后要占多少内存**：一张 32 MB 的 JPEG
/// 可以是 10000×8000，解成 RGBA 就是 320 MB，光标扫过去那一下整个界面都会顿住。
/// 四千万像素大约是 8000×5000，比任何相机直出都宽裕。
const IMAGE_PIXEL_LIMIT: u64 = 40_000_000;
/// 探测尺寸要读多少头部字节。
const HEAD_FOR_DIMS: usize = 64 * 1024;
/// 头部探不到尺寸时的第二次读取量。
const HEAD_FOR_DIMS_RETRY: usize = 2 * 1024 * 1024;

pub struct ImageProvider;

impl Provider for ImageProvider {
    fn id(&self) -> &'static str {
        "image"
    }

    fn can_handle(&self, src: &Source) -> bool {
        !src.is_dir && is_image_ext(&src.ext())
    }

    fn preview(&self, src: &Source) -> Option<PreviewData> {
        if src.size > IMAGE_LIMIT {
            return None;
        }
        let title = src.name.to_string();
        // 包内条目本来就要整体解压进内存，顺手复用那份字节；真实文件只读头部探尺寸
        let (dims, fmt, source) = if src.in_archive {
            let (data, _) = (src.read_head)(src.size as usize + 1).ok()?;
            let dims = image_dimensions(&data);
            let fmt = format_label(&data, &src.ext());
            (dims, fmt, ImageSource::Bytes(ImageBytes(data)))
        } else {
            let (head, more) = (src.read_head)(HEAD_FOR_DIMS).ok()?;
            let mut dims = image_dimensions(&head);
            // JPEG 的尺寸在 SOF 段里，前面可能压着几百 KB 的 EXIF / XMP / 内嵌缩略图
            // （系统壁纸、相机直出都常见），64 KB 头部探不到。再多读一些重试，
            // 别把一张好好的照片让给十六进制
            if dims.is_none() && more {
                if let Ok((big, _)) = (src.read_head)(HEAD_FOR_DIMS_RETRY) {
                    dims = image_dimensions(&big);
                }
            }
            let fmt = format_label(&head, &src.ext());
            (dims, fmt, ImageSource::File(src.path.to_path_buf()))
        };
        // SVG 是矢量的，没有像素尺寸可报，但确实能预览
        let is_svg = fmt == "SVG";
        if dims.is_none() && !is_svg {
            // 扩展名是 .jpg 的损坏文件：让给后面的 provider，hex dump 比一个空框有用
            return None;
        }
        // 尺寸是从文件头读出来的，解码之前就能拦住——这正是不按字节数设限的意义
        if let Some((w, h)) = dims {
            if u64::from(w) * u64::from(h) > IMAGE_PIXEL_LIMIT {
                return Some(PreviewData::Info {
                    title,
                    lines: vec![
                        format!("{w} × {h} · {fmt} · {}", human(src.size)),
                        format!(
                            "图片过大，不预览——解码后约需 {}",
                            human(u64::from(w) * u64::from(h) * 4)
                        ),
                    ],
                });
            }
        }
        let info = match dims {
            Some((w, h)) => format!("{w} × {h} · {fmt} · {}", human(src.size)),
            None => format!("{fmt} · {}", human(src.size)),
        };
        Some(PreviewData::Image {
            title,
            info,
            source,
            fields: Vec::new(),
        })
    }
}

fn human(n: u64) -> String {
    windfm_core::format::human_size(n)
}

/// 认识的图片扩展名。svg 走矢量解码器，其余靠位图解码器。
pub fn is_image_ext(ext: &str) -> bool {
    matches!(
        ext,
        "png" | "svg" | "jpg" | "jpeg" | "jfif" | "gif" | "bmp" | "webp" | "ico" | "tif" | "tiff"
    )
}

/// 按字节嗅探格式名；嗅不出来就退回扩展名（SVG 是文本，`image` crate 不认）。
pub fn format_label(data: &[u8], ext: &str) -> String {
    if let Ok(f) = image::guess_format(data) {
        return match f {
            image::ImageFormat::Png => "PNG".into(),
            image::ImageFormat::Jpeg => "JPEG".into(),
            image::ImageFormat::Gif => "GIF".into(),
            image::ImageFormat::Bmp => "BMP".into(),
            image::ImageFormat::WebP => "WebP".into(),
            image::ImageFormat::Ico => "ICO".into(),
            image::ImageFormat::Tiff => "TIFF".into(),
            other => format!("{other:?}").to_uppercase(),
        };
    }
    ext.to_uppercase()
}

fn image_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Fake;

    #[test]
    fn jpeg前面压着大段exif时多读一些也要探出尺寸() {
        // 2×2 的 JPEG，在 SOI 之后插一个约 100 KB 的 APP1 段：SOF 落在 64 KB 之外
        let mut small = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(2, 2)
            .write_to(&mut small, image::ImageFormat::Jpeg)
            .unwrap();
        let small = small.into_inner();
        let mut big = small[..2].to_vec();
        for _ in 0..2 {
            let payload = vec![0u8; 50_000];
            big.extend_from_slice(&[0xFF, 0xE1]);
            big.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
            big.extend_from_slice(&payload);
        }
        big.extend_from_slice(&small[2..]);
        assert!(
            image_dimensions(&big[..HEAD_FOR_DIMS]).is_none(),
            "前提：64 KB 头部探不到"
        );
        let data = Fake::file("photo.jpg", &big).with(|s| ImageProvider.preview(s));
        assert!(
            matches!(&data, Some(PreviewData::Image { info, .. }) if info.contains("2 × 2")),
            "{data:?}"
        );
    }

    /// 最小的合法 PNG：1×1 透明像素。
    const TINY_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    #[test]
    fn 图片扩展名覆盖常见位图格式() {
        for e in [
            "png", "svg", "jpg", "jpeg", "gif", "bmp", "webp", "ico", "tiff",
        ] {
            assert!(is_image_ext(e), "{e}");
        }
        assert!(!is_image_ext("txt"));
        assert!(!is_image_ext(""));
    }

    #[test]
    fn 格式标签优先按字节嗅探() {
        let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0];
        assert_eq!(format_label(&png, "bin"), "PNG");
        // 嗅不出来时退回扩展名，SVG 就靠这条
        assert_eq!(format_label(b"<svg xmlns=", "svg"), "SVG");
    }

    #[test]
    fn 真实图片报出尺寸与格式_且只带路径不带字节() {
        let f = Fake::file("a.png", TINY_PNG);
        let data = f.with(|s| ImageProvider.preview(s)).unwrap();
        let PreviewData::Image { info, source, .. } = data else {
            panic!("应当是图片");
        };
        assert!(info.contains("1 × 1") && info.contains("PNG"), "{info}");
        // 磁盘上的文件只带路径过去，渲染侧按路径缓存
        assert!(matches!(source, ImageSource::File(_)), "{source:?}");
    }

    #[test]
    fn 包内条目带上字节_因为磁盘上没有这个文件() {
        let mut f = Fake::file("a.png", TINY_PNG);
        f.in_archive = true;
        let data = f.with(|s| ImageProvider.preview(s)).unwrap();
        let PreviewData::Image { source, .. } = data else {
            panic!("应当是图片");
        };
        assert!(matches!(source, ImageSource::Bytes(_)), "{source:?}");
    }

    #[test]
    fn 扩展名对但内容坏掉时不认领() {
        // 让给后面的 provider：hex dump 比一个空图框有用
        let f = Fake::file("broken.jpg", b"definitely not a jpeg");
        assert!(f.with(|s| ImageProvider.preview(s)).is_none());
    }

    #[test]
    fn svg没有像素尺寸也能预览() {
        let f = Fake::file(
            "logo.svg",
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>",
        );
        let data = f.with(|s| ImageProvider.preview(s)).unwrap();
        assert!(matches!(data, PreviewData::Image { .. }), "{data:?}");
    }
}
