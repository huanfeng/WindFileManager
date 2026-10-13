//! 把剪贴板上的**文本 / 图像**粘贴成文件。
//!
//! Ctrl+V 时剪贴板上没有文件、却有文本或图像，就弹一个小对话框：预览一眼内容，
//! 定文件名与格式（文本的编码与换行、图像的 PNG / JPEG / BMP），保存到当前目录。
//!
//! 剪贴板的内容在**打开对话框那一刻**读出并留存：对话框开着期间别的程序改了剪贴板，
//! 存下来的仍是用户刚看到预览的那一份。

use std::cell::{Cell, RefCell};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use windui::core::EventCtx;
use windui::prelude::*;

use crate::app::{AppCtx, UiMsg};

/// 文本编码的段标签，下标即 [`encode_text`] 的 `encoding`。
const TEXT_ENCODINGS: [&str; 3] = ["UTF-8", "UTF-8 BOM", "UTF-16 LE"];
const TEXT_EOLS: [&str; 2] = ["CRLF（Windows）", "LF（Unix / macOS）"];
/// 图像格式：(段标签, 扩展名)。
const IMAGE_FORMATS: [(&str, &str); 3] = [("PNG", "png"), ("JPEG", "jpg"), ("BMP", "bmp")];
const JPEG_QUALITY: u8 = 90;

/// 预览区里文本最多显示几行、每行几个字符。
const PREVIEW_LINES: usize = 6;
const PREVIEW_COLS: usize = 72;
/// 预览框高度；图像缩略图的最大尺寸（逻辑像素），给预览框的内边距留出余量。
const PREVIEW_H: i32 = 150;
const THUMB_W: u32 = 480;
const THUMB_H: u32 = 134;

/// 对话框绑定的状态，挂在 [`crate::app::Dialogs::paste`]。选过的编码 / 格式留在信号里，
/// 同一次运行里下次打开还是上次的选择。
pub struct PasteState {
    pane: Cell<usize>,
    dir: RefCell<PathBuf>,
    text: RefCell<Option<String>>,
    /// 解码后的图像。保存在后台线程里编码，所以用 `Arc`。
    image: RefCell<Option<Arc<image::DynamicImage>>>,
    /// 缩略图 (宽, 高, RGBA)，打开对话框时算好一次。
    thumb: RefCell<Option<(u32, u32, Vec<u8>)>>,
    /// 0 = 文本，1 = 图像。两样都有时可切换。
    kind: Signal<usize>,
    /// 主名（不含扩展名；用户自己带上对应扩展名也认）。
    name: Signal<String>,
    encoding: Signal<usize>,
    eol: Signal<usize>,
    image_format: Signal<usize>,
}

impl PasteState {
    pub fn new() -> Self {
        Self {
            pane: Cell::new(0),
            dir: RefCell::new(PathBuf::new()),
            text: RefCell::new(None),
            image: RefCell::new(None),
            thumb: RefCell::new(None),
            kind: signal(0),
            name: signal(String::new()),
            encoding: signal(0),
            eol: signal(0),
            image_format: signal(0),
        }
    }

    fn clear(&self) {
        *self.text.borrow_mut() = None;
        *self.image.borrow_mut() = None;
        *self.thumb.borrow_mut() = None;
    }
}

/// 读剪贴板上的文本 / 图像，有就弹保存对话框。返回 false 表示剪贴板上什么都没有可存的。
pub fn open(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize) -> bool {
    let dir = app.pane(pane).borrow().path.clone();
    let text = windfm_shell::get_clipboard_text();
    let image = windfm_shell::get_clipboard_image().and_then(|b| {
        image::load_from_memory(&b)
            .map_err(|e| log::warn!("剪贴板图像解码失败: {e}"))
            .ok()
    });
    if text.is_none() && image.is_none() {
        return false;
    }
    if windfm_vfs::split_archive_path(&dir).is_some() {
        ctx.toast_err("压缩包里不能直接粘贴文本或图像，请先到普通目录");
        return true;
    }
    let ps = &app.dialogs.paste;
    ps.pane.set(pane);
    *ps.dir.borrow_mut() = dir.clone();
    *ps.thumb.borrow_mut() = image.as_ref().map(|img| {
        let t = img.thumbnail(THUMB_W, THUMB_H).to_rgba8();
        (t.width(), t.height(), t.into_raw())
    });
    // 两样都有时默认文本：Excel、Word 复制一段内容会顺带放一张渲染图，用户要的多半是字
    let has_text = text.is_some();
    let has_image = image.is_some();
    ps.kind.set(if has_text { 0 } else { 1 });
    *ps.text.borrow_mut() = text;
    *ps.image.borrow_mut() = image.map(Arc::new);
    let stem = format!(
        "剪贴板 {}",
        chrono::Local::now().format("%Y-%m-%d %H-%M-%S")
    );
    ps.name.set(unique_stem(&dir, &stem, &current_ext(ps)));

    // 图像那段比文本少一行选项
    let mut h = if has_text { 440 } else { 400 };
    if has_text && has_image {
        h += 44;
    }
    let app2 = app.clone();
    ctx.open_window(
        crate::ui::dialog_window("粘贴为文件", 560, h, "windfm.paste")
            .content(move || content(app2)),
    );
    true
}

fn current_ext(ps: &PasteState) -> String {
    if ps.kind.get() == 1 {
        IMAGE_FORMATS[ps.image_format.get().min(IMAGE_FORMATS.len() - 1)]
            .1
            .into()
    } else {
        "txt".into()
    }
}

fn content(app: Rc<AppCtx>) -> Element {
    let ps = &app.dialogs.paste;
    let is_text = ps.kind.map(|k| *k == 0);
    let is_image = ps.kind.map(|k| *k == 1);
    let text = ps.text.borrow().clone();
    let has_text = text.is_some();
    let has_image = ps.image.borrow().is_some();

    let mut body = Element::col().width_match().spacing(8);
    if has_text && has_image {
        body = body
            .child(
                Element::label("剪贴板里同时有文本和图像，保存哪一个：").fg_role(Role::TextMuted),
            )
            .child(Element::segmented(vec!["文本", "图像"], ps.kind));
    }

    if let Some(t) = &text {
        body = body.child(
            Element::col()
                .width_match()
                .spacing(8)
                .visible_signal(is_text)
                .child(
                    // 套一层 col：标签直接给高度会在框里垂直居中，预览要从顶上读起
                    Element::col()
                        .width_match()
                        .height(PREVIEW_H)
                        .padding(8)
                        .bg_role(Role::Surface)
                        .corner(4.0)
                        .child(Element::label(text_preview(t)).width_match()),
                )
                .child(Element::label(text_stats(t)).fg_role(Role::TextMuted))
                .child(option_row(
                    "编码",
                    Element::segmented(TEXT_ENCODINGS.to_vec(), ps.encoding),
                ))
                .child(option_row(
                    "换行",
                    Element::segmented(TEXT_EOLS.to_vec(), ps.eol),
                )),
        );
    }

    if has_image {
        let (w, h) = ps
            .image
            .borrow()
            .as_ref()
            .map_or((0, 0), |i| (i.width(), i.height()));
        let thumb = match &*ps.thumb.borrow() {
            Some((tw, th, rgba)) => {
                Element::image_rgba(*tw, *th, rgba).size(*tw as i32, *th as i32)
            }
            None => Element::label("（无法预览）"),
        };
        body = body.child(
            Element::col()
                .width_match()
                .spacing(8)
                .visible_signal(is_image)
                .child(
                    Element::row()
                        .width_match()
                        .height(PREVIEW_H)
                        .padding(8)
                        .cross(Align::Center)
                        .bg_role(Role::Surface)
                        .corner(4.0)
                        .child(Element::flex_spacer())
                        .child(thumb)
                        .child(Element::flex_spacer()),
                )
                .child(Element::label(format!("{w} × {h} 像素")).fg_role(Role::TextMuted))
                .child(option_row(
                    "格式",
                    Element::segmented(
                        IMAGE_FORMATS.iter().map(|f| f.0).collect(),
                        ps.image_format,
                    ),
                )),
        );
    }

    let app_ok = app.clone();
    let app_ok2 = app.clone();
    let fmt = ps.image_format;
    body = body
        .child(Element::label("文件名").fg_role(Role::TextMuted))
        .child(
            Element::row()
                .width_match()
                .spacing(6)
                .cross(Align::Center)
                .child(
                    Element::text_input(ps.name, "")
                        .weight(1.0)
                        .autofocus_select_all()
                        .on_submit(move |ctx| save(&app_ok, ctx)),
                )
                .child(Element::label(".txt").visible_signal(is_text))
                .child(
                    Element::label_signal(fmt.map(|i| {
                        format!(".{}", IMAGE_FORMATS[(*i).min(IMAGE_FORMATS.len() - 1)].1)
                    }))
                    .visible_signal(is_image),
                ),
        );
    crate::ui::dialog_body(
        body,
        crate::ui::dialog_footer("保存", move |ctx| save(&app_ok2, ctx)),
    )
}

/// 「标签 + 控件」一行，标签定宽，几行的控件左缘对齐。
fn option_row(label: &str, control: Element) -> Element {
    Element::row()
        .spacing(8)
        .cross(Align::Center)
        .child(Element::label(label).width(36).fg_role(Role::TextMuted))
        .child(control)
}

/// 预览：前几行，每行截断。
fn text_preview(t: &str) -> String {
    let mut lines: Vec<String> = t
        .lines()
        .take(PREVIEW_LINES)
        .map(|l| {
            let l = l.replace('\t', "    ");
            if l.chars().count() > PREVIEW_COLS {
                l.chars().take(PREVIEW_COLS).chain(['…']).collect()
            } else {
                l
            }
        })
        .collect();
    if t.lines().nth(PREVIEW_LINES).is_some() {
        lines.push("…".into());
    }
    lines.join("\n")
}

fn text_stats(t: &str) -> String {
    format!(
        "共 {} 行，{} 个字符",
        t.lines().count().max(1),
        t.chars().count()
    )
}

/// 统一换行后按选定的编码出字节。剪贴板文本按惯例是 CRLF，但从网页、终端复制来的
/// 常混着单个 LF，先归一再展开，免得出现 `\r\r\n`。
fn encode_text(t: &str, encoding: usize, crlf: bool) -> Vec<u8> {
    let norm = t.replace("\r\n", "\n").replace('\r', "\n");
    let s = if crlf {
        norm.replace('\n', "\r\n")
    } else {
        norm
    };
    match encoding {
        1 => [&[0xEF, 0xBB, 0xBF][..], s.as_bytes()].concat(),
        2 => {
            let mut out = vec![0xFF, 0xFE];
            for u in s.encode_utf16() {
                out.extend_from_slice(&u.to_le_bytes());
            }
            out
        }
        _ => s.into_bytes(),
    }
}

fn encode_image(img: &image::DynamicImage, format: usize) -> Result<Vec<u8>, String> {
    let mut out = std::io::Cursor::new(Vec::new());
    let r = match format {
        // JPEG 没有透明通道，先拍平成 RGB
        1 => image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY)
            .encode_image(&img.to_rgb8()),
        2 => img.write_to(&mut out, image::ImageFormat::Bmp),
        _ => img.write_to(&mut out, image::ImageFormat::Png),
    };
    r.map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

/// 用户输入的名字加上扩展名；已经自己带了同样的扩展名就不再加。
fn with_ext(stem: &str, ext: &str) -> String {
    let suffix = format!(".{ext}");
    let lower = stem.to_lowercase();
    if lower.ends_with(&suffix) || (ext == "jpg" && lower.ends_with(".jpeg")) {
        stem.to_string()
    } else {
        format!("{stem}{suffix}")
    }
}

/// 默认名撞上已有文件就加 (2)、(3)……
fn unique_stem(dir: &Path, stem: &str, ext: &str) -> String {
    if !dir.join(with_ext(stem, ext)).exists() {
        return stem.to_string();
    }
    (2..)
        .map(|i| format!("{stem} ({i})"))
        .find(|s| !dir.join(with_ext(s, ext)).exists())
        .expect("总能找到一个没用过的名字")
}

fn save(app: &Rc<AppCtx>, ctx: &mut EventCtx) {
    let ps = &app.dialogs.paste;
    let stem = ps.name.get().trim().to_string();
    if stem.is_empty() {
        ctx.toast_err("请输入文件名");
        return;
    }
    let name = with_ext(&stem, &current_ext(ps));
    let dir = ps.dir.borrow().clone();
    let path = dir.join(&name);
    // create_new：既查重名又占住名字，不会覆盖用户已有的文件
    let mut file = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            ctx.toast_err(format!("{name} 已存在，请换个名字"));
            return;
        }
        Err(e) => {
            ctx.toast_err(format!("无法创建 {name}：{e}"));
            return;
        }
    };
    let pane = ps.pane.get();
    if ps.kind.get() == 1 {
        let Some(img) = ps.image.borrow().clone() else {
            return;
        };
        let format = ps.image_format.get();
        let tx = app.tx.clone();
        // 大图编码（尤其 PNG）要几百毫秒，放后台，存好了再把光标挪过去
        std::thread::spawn(move || {
            let r = encode_image(&img, format)
                .and_then(|bytes| file.write_all(&bytes).map_err(|e| e.to_string()));
            drop(file);
            let (text, kind) = match r {
                Ok(()) => {
                    let _ = tx.send(UiMsg::Reveal {
                        pane,
                        dir,
                        name: name.clone(),
                    });
                    (format!("已保存 {name}"), windui::event::ToastKind::Success)
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&path);
                    (
                        format!("保存 {name} 失败：{e}"),
                        windui::event::ToastKind::Error,
                    )
                }
            };
            let _ = tx.send(UiMsg::Toast { text, kind });
        });
    } else {
        let Some(t) = ps.text.borrow().clone() else {
            return;
        };
        let bytes = encode_text(&t, ps.encoding.get(), ps.eol.get() == 0);
        if let Err(e) = file.write_all(&bytes) {
            drop(file);
            let _ = std::fs::remove_file(&path);
            ctx.toast_err(format!("写入 {name} 失败：{e}"));
            return;
        }
        app.reveal(pane, &dir, name.clone());
        app.toast_ok(format!("已保存 {name}"));
    }
    ps.clear();
    ctx.request_close();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 换行先归一再展开() {
        assert_eq!(encode_text("a\r\nb\nc\rd", 0, true), b"a\r\nb\r\nc\r\nd");
        assert_eq!(encode_text("a\r\nb", 0, false), b"a\nb");
    }

    #[test]
    fn 编码带_bom() {
        assert_eq!(
            encode_text("中", 1, false),
            [0xEF, 0xBB, 0xBF, 0xE4, 0xB8, 0xAD]
        );
        assert_eq!(encode_text("a", 2, false), [0xFF, 0xFE, b'a', 0]);
    }

    #[test]
    fn 扩展名不重复加() {
        assert_eq!(with_ext("笔记", "txt"), "笔记.txt");
        assert_eq!(with_ext("笔记.TXT", "txt"), "笔记.TXT");
        assert_eq!(with_ext("图.jpeg", "jpg"), "图.jpeg");
        assert_eq!(with_ext("图.png", "jpg"), "图.png.jpg");
    }

    #[test]
    fn 预览截断行与列() {
        let long = "x".repeat(PREVIEW_COLS + 5);
        let t = format!("{long}\n2\n3\n4\n5\n6\n7\n8\n9");
        let p = text_preview(&t);
        assert!(p.lines().next().unwrap().ends_with('…'));
        assert_eq!(p.lines().last(), Some("…"));
        assert_eq!(p.lines().count(), PREVIEW_LINES + 1);
    }

    #[test]
    fn 三种图像格式都能编码() {
        let img = image::DynamicImage::new_rgba8(3, 2);
        for f in 0..IMAGE_FORMATS.len() {
            let bytes = encode_image(&img, f).unwrap();
            let back = image::load_from_memory(&bytes).unwrap();
            assert_eq!((back.width(), back.height()), (3, 2));
        }
    }
}
