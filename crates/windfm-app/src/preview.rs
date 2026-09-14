//! 快速预览（Ctrl+Q）：另一栏变成光标文件的预览。第一版支持文本与 PNG/SVG 图片，
//! 其他类型显示基本信息。

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use windui::prelude::*;

use windfm_core::format::{format_time, human_size};

use crate::app::AppCtx;

#[derive(Clone, Debug)]
pub enum Preview {
    Empty,
    Text {
        title: String,
        body: String,
        truncated: bool,
    },
    Image {
        title: String,
        path: PathBuf,
    },
    Info {
        title: String,
        lines: Vec<String>,
    },
}

thread_local! {
    static LAST: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

const TEXT_LIMIT: usize = 24 * 1024;

/// 光标变化后调用；预览关闭或目标未变时什么都不做。
pub fn maybe_refresh(app: &Rc<AppCtx>) {
    if !app.quick_view.get() {
        return;
    }
    let path = app.pane(app.active_pane()).borrow().cursor_path();
    let same = LAST.with(|l| *l.borrow() == path);
    if same {
        return;
    }
    refresh(app);
}

/// 无条件重建预览内容。
pub fn refresh(app: &Rc<AppCtx>) {
    if !app.quick_view.get() {
        LAST.with(|l| *l.borrow_mut() = None);
        app.preview.set(vec![Preview::Empty]);
        return;
    }
    let path = app.pane(app.active_pane()).borrow().cursor_path();
    LAST.with(|l| *l.borrow_mut() = path.clone());
    let p = match path {
        Some(p) => make_preview(app.vfs.as_ref(), &p),
        None => Preview::Empty,
    };
    app.preview.set(vec![p]);
}

fn make_preview(vfs: &dyn windfm_vfs::Vfs, path: &Path) -> Preview {
    let title = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let Ok(md) = vfs.metadata(path) else {
        return Preview::Info {
            title,
            lines: vec!["无法读取".into()],
        };
    };
    if md.is_dir {
        return Preview::Info {
            title,
            lines: vec![
                "目录".into(),
                md.modified
                    .map(|t| format!("修改于 {}", format_time(t, "%Y-%m-%d %H:%M")))
                    .unwrap_or_default(),
            ],
        };
    }
    let ext = windfm_core::entry::split_ext(&title).1.to_ascii_lowercase();
    // 图片控件按路径加载，只认真实文件；包内图片先当二进制处理
    if matches!(ext.as_str(), "png" | "svg") && windfm_vfs::split_archive_path(path).is_none() {
        return Preview::Image {
            title,
            path: path.to_path_buf(),
        };
    }
    let mut lines = vec![
        format!("大小 {}（{} 字节）", human_size(md.size), md.size),
        md.modified
            .map(|t| format!("修改于 {}", format_time(t, "%Y-%m-%d %H:%M:%S")))
            .unwrap_or_default(),
    ];
    match read_text_head(vfs, path) {
        Some((body, truncated)) => Preview::Text {
            title,
            body,
            truncated,
        },
        None => {
            lines.push("（二进制文件，暂无预览）".into());
            Preview::Info { title, lines }
        }
    }
}

/// 读文件头部当文本；含 NUL 字节视为二进制。UTF-8 优先，UTF-16 LE/BE 按 BOM 识别。
fn read_text_head(vfs: &dyn windfm_vfs::Vfs, path: &Path) -> Option<(String, bool)> {
    use std::io::Read;
    let mut f = vfs.open_read(path).ok()?;
    let mut buf = vec![0u8; TEXT_LIMIT + 1];
    let mut n = 0;
    while n < buf.len() {
        let k = f.read(&mut buf[n..]).ok()?;
        if k == 0 {
            break;
        }
        n += k;
    }
    let truncated = n > TEXT_LIMIT;
    let data = &buf[..n.min(TEXT_LIMIT)];
    if data.is_empty() {
        return Some((String::new(), false));
    }
    let text = if data.starts_with(&[0xFF, 0xFE]) {
        let u: Vec<u16> = data[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        String::from_utf16_lossy(&u)
    } else if data.starts_with(&[0xFE, 0xFF]) {
        let u: Vec<u16> = data[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes(*c))
            .collect();
        String::from_utf16_lossy(&u)
    } else {
        if data.contains(&0) {
            return None;
        }
        // 截断处可能切在多字节中间，lossy 会补一个替换符，可接受。
        String::from_utf8_lossy(data).into_owned()
    };
    Some((text, truncated))
}

/// 供 `list_signal` 重建的元素。
pub fn build(p: Preview) -> Element {
    let th = windui::theme::current();
    let mono = "Consolas";
    match p {
        Preview::Empty => Element::col()
            .fill()
            .padding(12)
            .child(Element::label("Ctrl+Q 快速预览：把光标移到文件上").fg_role(Role::TextMuted)),
        Preview::Text {
            title,
            body,
            truncated,
        } => {
            let mut col = Element::col().fill().spacing(6).padding(10);
            col = col.child(
                Element::label(title)
                    .font_size(th.metrics.font_md)
                    .width_match(),
            );
            if truncated {
                col = col.child(
                    Element::label("（只显示前 24 KB）")
                        .fg_role(Role::TextMuted)
                        .font_size(th.metrics.font_sm),
                );
            }
            // 一行一个 label：多行 label 在滚动容器里量出的高度与实际绘制对不上（内容被
            // 推到中间、末尾裁掉），逐行的高度是确定的，滚动条也才准。行数封顶，
            // 24 KB 的文本头最多也就几百行，超出的部分本来就在"只显示前 24 KB"之外。
            const MAX_LINES: usize = 600;
            let mut lines = Element::col().width_match().padding(8).spacing(0);
            for (n, line) in body.lines().enumerate() {
                if n >= MAX_LINES {
                    lines = lines.child(
                        Element::label("…")
                            .fg_role(Role::TextMuted)
                            .font_family(mono)
                            .font_size(12.5),
                    );
                    break;
                }
                // 空行也要占一行高，给个空格撑住
                let text = if line.is_empty() { " " } else { line };
                lines = lines.child(
                    Element::label(text.to_string())
                        .width_match()
                        .max_lines(1)
                        .font_family(mono)
                        .font_size(12.5),
                );
            }
            col.child(
                Element::scroll()
                    .fill()
                    .weight(1.0)
                    .bg_role(Role::Surface)
                    .border_role(Role::Divider, 1)
                    .corner(6.0)
                    .child(lines),
            )
        }
        Preview::Image { title, path } => Element::col()
            .fill()
            .spacing(6)
            .padding(10)
            .child(
                Element::label(title)
                    .font_size(th.metrics.font_md)
                    .width_match(),
            )
            .child(
                Element::image(path)
                    .fill()
                    .weight(1.0)
                    .bg_role(Role::Surface)
                    .border_role(Role::Border, 1),
            ),
        Preview::Info { title, lines } => {
            let mut col = Element::col().fill().spacing(6).padding(10);
            col = col.child(
                Element::label(title)
                    .font_size(th.metrics.font_md)
                    .width_match(),
            );
            for l in lines {
                if !l.is_empty() {
                    col = col.child(Element::label(l).fg_role(Role::TextMuted));
                }
            }
            col
        }
    }
}
