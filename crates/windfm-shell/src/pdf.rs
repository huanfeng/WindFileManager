//! PDF 页面渲染：用系统自带的 `Windows.Data.Pdf`（Edge 与"照片"应用用的同一个渲染器）。
//!
//! 从字节流加载而不是从文件：压缩包里的 PDF 也能看，调用方读出字节交过来即可。
//! 输出每页一张 PNG，交给界面当普通图片显示。

/// 一页渲染出来最高多少像素。
#[cfg(windows)]
const MAX_PAGE_HEIGHT: u32 = 4000;

/// 渲染结果。
#[derive(Clone, Debug)]
pub struct PdfPages {
    /// 文档总页数。
    pub total: u32,
    /// 渲染出的前几页，PNG 编码。
    pub pages: Vec<Vec<u8>>,
}

/// 渲染前 `max_pages` 页，每页宽 `width` 像素（高按比例）。
///
/// 在调用线程上同步等待系统的异步操作——放在预览工作线程上用，别在 UI 线程上调。
/// 调用线程要先初始化过 COM（[`crate::init_thread_com`]）。
#[cfg(windows)]
pub fn render_pdf(bytes: &[u8], max_pages: u32, width: u32) -> Result<PdfPages, String> {
    render(bytes, max_pages, width).map_err(|e| e.message().to_string())
}

#[cfg(not(windows))]
pub fn render_pdf(_bytes: &[u8], _max_pages: u32, _width: u32) -> Result<PdfPages, String> {
    Err("这个平台还不支持 PDF 预览".into())
}

#[cfg(windows)]
fn render(bytes: &[u8], max_pages: u32, width: u32) -> windows::core::Result<PdfPages> {
    use windows::Data::Pdf::PdfDocument;
    use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};

    // 字节 → 内存流
    let input = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&input)?;
    writer.WriteBytes(bytes)?;
    writer.StoreAsync()?.join()?;
    writer.FlushAsync()?.join()?;
    // 不分离的话 writer 析构时会把流一起关掉
    writer.DetachStream()?;
    input.Seek(0)?;

    let doc = PdfDocument::LoadFromStreamAsync(&input)?.join()?;
    let total = doc.PageCount()?;
    let mut pages = Vec::new();
    for i in 0..total.min(max_pages) {
        let page = doc.GetPage(i)?;
        // 又长又窄的页（收据、长图转的 PDF）按宽度渲染会出一张几万像素高的图，
        // 解码后上百 MB；按高度封顶，宽度随比例缩
        let sz = page.Size()?;
        let tall = sz.Width > 0.0 && sz.Height / sz.Width * width as f32 > MAX_PAGE_HEIGHT as f32;
        let mut buf = if tall {
            render_page(&page, None, Some(MAX_PAGE_HEIGHT))?
        } else {
            render_page(&page, Some(width), None)?
        };
        // 目标尺寸按 DIP 算，渲染器还会乘上系统缩放（150% 下 4000 出来是 6000）：
        // 按实际出来的像素再缩一次
        if tall {
            let h = png_height(&buf);
            if h > MAX_PAGE_HEIGHT {
                let fit = (MAX_PAGE_HEIGHT as u64 * MAX_PAGE_HEIGHT as u64 / h as u64) as u32;
                buf = render_page(&page, None, Some(fit.max(1)))?;
            }
        }
        pages.push(buf);
    }
    Ok(PdfPages { total, pages })
}

/// 渲染一页成 PNG。宽、高给一个，另一个按比例。默认就是白底：透明底的 PDF 放在深色
/// 主题里会看不清字。
#[cfg(windows)]
fn render_page(
    page: &windows::Data::Pdf::PdfPage,
    width: Option<u32>,
    height: Option<u32>,
) -> windows::core::Result<Vec<u8>> {
    use windows::Data::Pdf::PdfPageRenderOptions;
    use windows::Storage::Streams::{DataReader, InMemoryRandomAccessStream};

    let out = InMemoryRandomAccessStream::new()?;
    let opts = PdfPageRenderOptions::new()?;
    if let Some(w) = width {
        opts.SetDestinationWidth(w)?;
    }
    if let Some(h) = height {
        opts.SetDestinationHeight(h)?;
    }
    page.RenderWithOptionsToStreamAsync(&out, &opts)?.join()?;
    let size = out.Size()? as u32;
    let reader = DataReader::CreateDataReader(&out.GetInputStreamAt(0)?)?;
    reader.LoadAsync(size)?.join()?;
    let mut buf = vec![0u8; size as usize];
    reader.ReadBytes(&mut buf)?;
    Ok(buf)
}

/// PNG 头（IHDR）里的高度。读不出来当 0。
#[cfg(windows)]
fn png_height(png: &[u8]) -> u32 {
    png.get(20..24)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
        .unwrap_or(0)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// 手写的最小 PDF：一页 200×100 pt，一行字。
    fn tiny_pdf(pages: usize) -> Vec<u8> {
        let mut objs: Vec<String> = Vec::new();
        let kids: Vec<String> = (0..pages).map(|i| format!("{} 0 R", 3 + i * 2)).collect();
        objs.push("<< /Type /Catalog /Pages 2 0 R >>".into());
        objs.push(format!(
            "<< /Type /Pages /Kids [{}] /Count {pages} >>",
            kids.join(" ")
        ));
        let font_id = 3 + pages * 2;
        for i in 0..pages {
            let content_id = 4 + i * 2;
            objs.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents {content_id} 0 R \
                 /Resources << /Font << /F1 {font_id} 0 R >> >> >>"
            ));
            let s = format!("BT /F1 18 Tf 20 40 Td (Page {}) Tj ET", i + 1);
            objs.push(format!("<< /Length {} >>\nstream\n{s}\nendstream", s.len()));
        }
        objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into());

        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes(),
        );
        for off in offsets {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objs.len() + 1
            )
            .as_bytes(),
        );
        out
    }

    #[test]
    fn 渲染前几页并报总页数() {
        crate::init_thread_com();
        let r = render_pdf(&tiny_pdf(3), 2, 400).expect("渲染");
        assert_eq!(r.total, 3);
        assert_eq!(r.pages.len(), 2, "只渲染前 max_pages 页");
        for p in &r.pages {
            assert!(p.starts_with(b"\x89PNG"), "输出应当是 PNG");
        }
    }

    #[test]
    fn 又长又窄的页按高度封顶() {
        crate::init_thread_com();
        // 换成等长的页面尺寸，字节偏移不变：10 × 9000 pt，按宽 400 渲染会高到 36 万像素
        let pdf = String::from_utf8(tiny_pdf(1))
            .unwrap()
            .replace("0 0 200 100", "0 0 10 9000");
        let r = render_pdf(pdf.as_bytes(), 1, 400).expect("渲染");
        let png = &r.pages[0];
        let w = u32::from_be_bytes(png[16..20].try_into().unwrap());
        let h = u32::from_be_bytes(png[20..24].try_into().unwrap());
        assert!(h <= MAX_PAGE_HEIGHT, "宽 {w} 高 {h} 应当封顶");
    }

    #[test]
    fn 不是pdf报错而不是panic() {
        crate::init_thread_com();
        assert!(render_pdf(b"not a pdf", 1, 100).is_err());
    }
}
