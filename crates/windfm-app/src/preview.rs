//! 快速预览（Ctrl+Q）：另一栏变成光标文件的预览。
//!
//! 这一层只管三件事：把 vfs 包装成 [`windfm_preview::Source`]、在后台线程上跑
//! 注册表、把拿回来的数据画成界面。**内容怎么生产**在 `windfm-preview` crate 里，
//! 按类型分流成一个个 provider——加一种预览不必动这个文件。

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;
use std::sync::OnceLock;

use windui::prelude::*;

use windfm_preview::{ImageSource, PreviewData, Registry, Source};
use windfm_vfs::VfsRef;

use crate::app::AppCtx;

/// 预览面板的完整状态：内容之外还有"正在读"这种只有界面才关心的态。
#[derive(Clone, Debug)]
pub enum Preview {
    Empty,
    /// 后台正在读。标题先摆出来，免得看着像还停在上一个文件上。
    Loading { title: String },
    Data(PreviewData),
}

thread_local! {
    static LAST: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// provider 注册表。构造一次就够——它没有状态，且 `Provider` 要求 `Send + Sync`。
fn registry() -> &'static Registry {
    static R: OnceLock<Registry> = OnceLock::new();
    R.get_or_init(Registry::builtin)
}

/// 预览的后台工：一条线程，**只做最新**的那个请求。
///
/// 搬到后台是因为取内容会真去开文件：一个大压缩包要把整张中央目录读进来解析，
/// 在 UI 线程上就是光标一停、界面卡住一截。
///
/// 只做最新的那个同样要紧。按住方向键滚动时光标每帧都在变，若逐个都做，工人会排着队
/// 把沿途每一个大包都完整打开一遍，等你停下时它还在补做几秒钟前的那些。取到一个请求
/// 后先把通道里积压的抽干、只留末一个，才是"你停在哪就看哪"。
pub struct PreviewWorker {
    req: mpsc::Sender<Req>,
}

struct Req {
    gen: u64,
    path: Option<PathBuf>,
    show_hidden: bool,
}

impl PreviewWorker {
    /// `deliver` 在工作线程上被调用，把结果送回 UI 线程；返回 false 表示接收方已消失。
    pub fn new(vfs: VfsRef, deliver: impl Fn(u64, Preview) -> bool + Send + 'static) -> Self {
        let (req, rx) = mpsc::channel::<Req>();
        std::thread::Builder::new()
            .name("windfm-preview".into())
            .spawn(move || {
                while let Ok(first) = rx.recv() {
                    // 积压的一律丢掉，只留最后一个——见类型上的说明。
                    let mut r = first;
                    while let Ok(newer) = rx.try_recv() {
                        r = newer;
                    }
                    let p = match &r.path {
                        Some(p) => Preview::Data(make_preview(vfs.as_ref(), r.show_hidden, p)),
                        None => Preview::Empty,
                    };
                    if !deliver(r.gen, p) {
                        break;
                    }
                }
            })
            .expect("spawn preview thread");
        Self { req }
    }

    pub fn request(&self, gen: u64, path: Option<PathBuf>, show_hidden: bool) {
        let _ = self.req.send(Req {
            gen,
            path,
            show_hidden,
        });
    }
}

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
    // 递增代号：滚动很快时会有多个请求在路上，回来的结果对不上号就丢掉。
    let gen = app.preview_gen.get().wrapping_add(1);
    app.preview_gen.set(gen);
    // 先把标题换成新目标、正文写"正在读取…"。不换的话，慢的那一下看着像光标没动；
    // 换成空白又会在每次按方向键时闪一下。
    app.preview.set(vec![match &path {
        Some(p) => Preview::Loading {
            title: p
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.to_string_lossy().into_owned()),
        },
        None => Preview::Empty,
    }]);
    app.preview_worker.request(gen, path, app.show_hidden.get());
}

/// 这个路径本身就是一个能进去的压缩包（而不是某个包**内部**的条目）。
/// 包内嵌套包 vfs 进不去，要挡在外面，否则 `list` 会按外层包解释、列出一堆无关条目。
fn is_archive_root(path: &Path) -> bool {
    windfm_vfs::split_archive_path(path).is_some_and(|(a, rel)| rel.is_empty() && a == path)
}

/// 把 vfs 包装成 provider 认得的 [`Source`]，跑一遍注册表。
fn make_preview(vfs: &dyn windfm_vfs::Vfs, show_hidden: bool, path: &Path) -> PreviewData {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let Ok(md) = vfs.metadata(path) else {
        return PreviewData::Info {
            title: name,
            lines: vec!["无法读取".into()],
        };
    };
    // 压缩包在 vfs 眼里是文件（metadata 报 is_dir=false），只有 list 会进到包里去。
    // 认不认得这是个包由这一层判断——provider 不该知道 vfs 的路径规则。
    let fmt = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(windfm_vfs::archive_format)
        .filter(|_| is_archive_root(path))
        .map(|f| f.label());

    let read_head = |limit: usize| -> std::io::Result<(Vec<u8>, bool)> {
        windfm_preview::read_head(vfs.open_read(path)?, limit)
    };
    let list = || vfs.list(path, show_hidden).map_err(std::io::Error::other);
    let src = Source {
        path,
        name: &name,
        size: md.size,
        is_dir: md.is_dir,
        in_archive: windfm_vfs::split_archive_path(path).is_some(),
        archive_format: fmt,
        read_head: &read_head,
        list: &list,
    };
    registry().preview(&src)
}

/// 注册 `image` crate 的位图解码器。windui 内置只有 PNG 与 SVG，JPEG/GIF/BMP/WebP/ICO/TIFF
/// 要由使用方注入。注册表是 thread-local 的，必须在 UI 线程（`main`）调用一次。
pub fn register_image_decoders() {
    windui::render::image::register_decoder(Box::new(BitmapDecoder));
}

/// 交给 `image` crate 的格式。只列 Cargo.toml 里开了 feature 的那些——多列一个会让
/// `probe` 命中却解不出来，而注册表是后注册者优先，等于把内置解码器挡掉。
/// PNG 故意不在其中：内置解码器走 tiny-skia 原生路径，没有反预乘往返。
const BITMAP_FORMATS: &[image::ImageFormat] = &[
    image::ImageFormat::Jpeg,
    image::ImageFormat::Gif,
    image::ImageFormat::Bmp,
    image::ImageFormat::WebP,
    image::ImageFormat::Ico,
    image::ImageFormat::Tiff,
];

struct BitmapDecoder;

impl windui::render::ImageDecoder for BitmapDecoder {
    fn probe(&self, bytes: &[u8]) -> bool {
        image::guess_format(bytes).is_ok_and(|f| BITMAP_FORMATS.contains(&f))
    }

    fn decode(
        &self,
        bytes: &[u8],
    ) -> Result<windui::render::DecodedImage, windui::render::ImageError> {
        let img = image::load_from_memory(bytes)
            .map_err(|e| windui::render::ImageError::Decode(e.to_string()))?;
        let rgba = img.to_rgba8();
        Ok(windui::render::DecodedImage {
            width: rgba.width(),
            height: rgba.height(),
            rgba: rgba.into_raw(),
        })
    }

    fn name(&self) -> &'static str {
        "image-crate-bitmap"
    }
}

const MONO: &str = "Consolas";
/// 逐行 label 的行数上限，见 [`build`] 里关于多行 label 的说明。
const MAX_LINES: usize = 600;

/// 预览面板通用外壳：标题 + 信息行 + 一个带边框的滚动区。
fn shell(title: String, info: String, body: Element) -> Element {
    let th = windui::theme::current();
    let mut col = Element::col().fill().spacing(6).padding(10);
    col = col.child(
        Element::label(title)
            .font_size(th.metrics.font_md)
            .width_match()
            .max_lines(1)
            .truncate(Truncate::Middle),
    );
    if !info.is_empty() {
        col = col.child(
            Element::label(info)
                .fg_role(Role::TextMuted)
                .font_size(th.metrics.font_sm)
                .width_match()
                .max_lines(1)
                .truncate(Truncate::End),
        );
    }
    col.child(body)
}

/// 等宽逐行内容的滚动区：文本与十六进制转储共用。
fn mono_scroll(lines: impl Iterator<Item = String>) -> Element {
    let mut col = Element::col().width_match().padding(8).spacing(0);
    for (n, line) in lines.enumerate() {
        if n >= MAX_LINES {
            col = col.child(
                Element::label("…")
                    .fg_role(Role::TextMuted)
                    .font_family(MONO)
                    .font_size(12.5),
            );
            break;
        }
        // 空行也要占一行高，给个空格撑住
        let text = if line.is_empty() {
            " ".to_string()
        } else {
            line
        };
        col = col.child(
            Element::label(text)
                .width_match()
                .max_lines(1)
                .font_family(MONO)
                .font_size(12.5),
        );
    }
    scroll_box(col)
}

fn scroll_box(inner: Element) -> Element {
    Element::scroll()
        .fill()
        .weight(1.0)
        .bg_role(Role::Surface)
        .border_role(Role::Divider, 1)
        .corner(6.0)
        .child(inner)
}

/// 供 `list_signal` 重建的元素。
pub fn build(p: Preview) -> Element {
    match p {
        Preview::Empty => Element::col()
            .fill()
            .padding(12)
            .child(Element::label("Ctrl+Q 快速预览：把光标移到文件上").fg_role(Role::TextMuted)),
        Preview::Loading { title } => shell(
            title,
            "正在读取…".into(),
            Element::col().fill().padding(12).child(
                Element::label("正在读取…")
                    .fg_role(Role::TextMuted)
                    .font_size(12.0),
            ),
        ),
        Preview::Data(d) => build_data(d),
    }
}

fn build_data(d: PreviewData) -> Element {
    let th = windui::theme::current();
    match d {
        // 一行一个 label：多行 label 在滚动容器里量出的高度与实际绘制对不上（内容被
        // 推到中间、末尾裁掉），逐行的高度是确定的，滚动条也才准。行数封顶，
        // 24 KB 的文本头最多也就几百行，超出的部分本来就在"只显示前 24 KB"之外。
        PreviewData::Text {
            title,
            info,
            body,
            truncated,
        } => {
            let info = if truncated {
                format!("{info} · 只显示前 24 KB")
            } else {
                info
            };
            shell(
                title,
                info,
                mono_scroll(body.lines().map(|l| l.to_string())),
            )
        }
        PreviewData::Hex { title, info, rows } => shell(title, info, mono_scroll(rows.into_iter())),
        PreviewData::Listing {
            title,
            info,
            rows,
            more,
        } => {
            let mut col = Element::col().width_match().padding(8).spacing(0);
            for r in rows {
                col = col.child(
                    Element::row()
                        .width_match()
                        .spacing(8)
                        .child(
                            Element::label(r.name)
                                .weight(1.0)
                                .width_match()
                                .max_lines(1)
                                .truncate(Truncate::Middle)
                                .font_size(12.5),
                        )
                        .child(
                            Element::label(r.size)
                                .width(78)
                                .max_lines(1)
                                .text_align(Align::End)
                                .fg_role(if r.is_dir {
                                    Role::Text
                                } else {
                                    Role::TextMuted
                                })
                                .font_family(MONO)
                                .font_size(12.5),
                        )
                        .child(
                            Element::label(r.time)
                                .width(116)
                                .max_lines(1)
                                .text_align(Align::End)
                                .fg_role(Role::TextMuted)
                                .font_family(MONO)
                                .font_size(12.5),
                        ),
                );
            }
            if more > 0 {
                col = col.child(
                    Element::label(format!("…还有 {more} 项"))
                        .fg_role(Role::TextMuted)
                        .font_size(12.5),
                );
            }
            shell(title, info, scroll_box(col))
        }
        PreviewData::Image {
            title,
            info,
            source,
        } => {
            let img = match source {
                ImageSource::File(p) => Element::image(p),
                ImageSource::Bytes(b) => Element::image_bytes(&b.0),
            };
            shell(
                title,
                info,
                img.fill()
                    .weight(1.0)
                    .bg_role(Role::Surface)
                    .border_role(Role::Border, 1),
            )
        }
        PreviewData::Info { title, lines } => {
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
