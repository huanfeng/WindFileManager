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

use windui::core::{EventCtx, Widget};
use windui::event::{Event, Key, MouseButton, PointerKind};
use windui::geometry::{Point, Rect, Size};
use windui::prelude::*;
use windui::render::{Canvas, Paint};
use windui::style::Style;
use windui::text::{TextEngine, TextStyle};

use windfm_preview::{ImageSource, PreviewData, Registry, Source};
use windfm_vfs::VfsRef;

use crate::app::AppCtx;

/// 预览面板的完整状态：内容之外还有"正在读"这种只有界面才关心的态。
#[derive(Clone, Debug)]
pub enum Preview {
    Empty,
    /// 后台正在读。标题先摆出来，免得看着像还停在上一个文件上。
    Loading {
        title: String,
    },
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
    // 面板光标动了就退出"在预览里往下翻"——那时注意力已经回到面板上，
    // 预览还停在三层深的某个子目录里只会让人摸不着头脑。
    *app.preview_browse.borrow_mut() = None;
    refresh(app);
}

/// 在预览里换一层（进子目录、回上级、看某个文件）。
///
/// 走的还是同一条预览通道：换个路径重新请求，目录出列表、文件出正文。不必为
/// "预览里的目录"单开一套读取逻辑，压缩包内的条目也就自然跟着能翻。
pub fn browse_to(app: &Rc<AppCtx>, path: PathBuf) {
    *app.preview_browse.borrow_mut() = Some(path);
    app.preview_cursor.set(0);
    refresh(app);
}

/// 退出浏览，回到跟着面板光标走。
pub fn browse_reset(app: &Rc<AppCtx>) {
    if app.preview_browse.borrow().is_none() {
        return;
    }
    *app.preview_browse.borrow_mut() = None;
    app.preview_cursor.set(0);
    refresh(app);
}

/// 无条件重建预览内容。
pub fn refresh(app: &Rc<AppCtx>) {
    if !app.quick_view.get() {
        LAST.with(|l| *l.borrow_mut() = None);
        app.preview.set(vec![Preview::Empty]);
        return;
    }
    // 用户点进去的那层优先；没点过就跟着面板光标
    let browse = app.preview_browse.borrow().clone();
    let path = match browse {
        Some(p) => Some(p),
        None => app.pane(app.active_pane()).borrow().cursor_path(),
    };
    LAST.with(|l| *l.borrow_mut() = path.clone());
    *app.preview_at.borrow_mut() = path.clone();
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

/// 预览列表的一行高。比面板的行矮一点：预览栏本来就窄，行距紧凑些一屏能多看几行。
const LIST_ROW_H: i32 = 20;

/// 预览里的条目列表：能用方向键走、Enter 进下一层、Backspace 回上一层。
///
/// 为什么值得做成一个控件而不是一列静态文字：压缩包的用处就在于"里面有什么"，
/// 而只列根层的预览，对任何一个按目录组织的包（源码包、插件包、备份）都等于没说。
/// 进层复用同一条预览通道（[`browse_to`]），所以包内嵌套的目录、包内的文本文件，
/// 都自然跟着能看。
struct ListBody {
    app: Rc<AppCtx>,
    rows: Vec<windfm_preview::ListRow>,
    /// 这些行所属的目录；拼完整路径要用。
    base: Option<PathBuf>,
    hover: Option<usize>,
}

impl ListBody {
    fn new(app: Rc<AppCtx>, rows: Vec<windfm_preview::ListRow>) -> Self {
        let base = app.preview_at.borrow().clone();
        Self {
            app,
            rows,
            base,
            hover: None,
        }
    }

    fn row_at(&self, bounds: Rect, pos: Point) -> Option<usize> {
        row_index_at(bounds, pos, self.rows.len())
    }

    fn path_of(&self, i: usize) -> Option<PathBuf> {
        let base = self.base.as_ref()?;
        let row = self.rows.get(i)?;
        Some(base.join(&row.name))
    }

    /// 光标落在第 i 行并请求重绘。
    fn set_cursor(&self, ctx: &mut EventCtx, i: usize) {
        if self.rows.is_empty() {
            return;
        }
        self.app.preview_cursor.set(i.min(self.rows.len() - 1));
        ctx.mark_dirty();
    }

    /// 进到第 i 行指向的东西里去。
    fn enter(&self, ctx: &mut EventCtx, i: usize) {
        let Some(p) = self.path_of(i) else { return };
        browse_to(&self.app, p);
        ctx.mark_layout_dirty();
        ctx.mark_dirty_all();
    }

    /// 回上一层。已经在最外层时什么都不做——再往上就走出预览的范围了。
    fn up(&self, ctx: &mut EventCtx) {
        let Some(parent) = parent_of(self.base.as_deref()) else {
            return;
        };
        browse_to(&self.app, parent);
        ctx.mark_layout_dirty();
        ctx.mark_dirty_all();
    }
}

impl Widget for ListBody {
    fn measure(&self, avail: Size, _style: &Style, _text: &mut dyn TextEngine) -> Size {
        Size::new(
            avail.w,
            (self.rows.len() as i32 * LIST_ROW_H).max(LIST_ROW_H),
        )
    }

    fn paint(
        &self,
        bounds: Rect,
        _content: Rect,
        focused: bool,
        _enabled: bool,
        canvas: &mut dyn Canvas,
        _style: &Style,
    ) {
        let th = windui::theme::current();
        let pal = &th.palette;
        let cursor = self.app.preview_cursor.get();
        let cull = canvas.cull_rect().unwrap_or(bounds);
        let first = ((cull.y - bounds.y).max(0) / LIST_ROW_H) as usize;
        let last = (((cull.bottom() - bounds.y) / LIST_ROW_H) as usize + 1).min(self.rows.len());
        for i in first..last {
            let r = &self.rows[i];
            let y = bounds.y + i as i32 * LIST_ROW_H;
            let row = Rect::new(bounds.x, y, bounds.w, LIST_ROW_H);
            let bg = if i == cursor {
                // 没有焦点时用中性淡底：预览栏常常不是焦点所在，一直亮着强调色
                // 会让人以为按键会打到这儿
                Some(if focused {
                    pal.accent.scale_alpha(0.22)
                } else {
                    pal.text.scale_alpha(0.07)
                })
            } else if self.hover == Some(i) {
                Some(pal.text.scale_alpha(0.05))
            } else {
                None
            };
            if let Some(c) = bg {
                canvas.fill_round_rect(
                    row.x as f32 + 2.0,
                    row.y as f32,
                    row.w as f32 - 4.0,
                    row.h as f32,
                    4.0,
                    &Paint::fill(c),
                );
            }
            let fg = if r.is_dir { pal.text } else { pal.text_muted };
            let name_w = (row.w - 78 - 116 - 16).max(40);
            draw_preview_text(
                canvas,
                Rect::new(row.x + 4, y, name_w, LIST_ROW_H),
                &r.name,
                pal.text,
                Align::Start,
            );
            draw_preview_text(
                canvas,
                Rect::new(row.x + 4 + name_w, y, 78, LIST_ROW_H),
                &r.size,
                fg,
                Align::End,
            );
            draw_preview_text(
                canvas,
                Rect::new(row.x + 4 + name_w + 78, y, 116, LIST_ROW_H),
                &r.time,
                pal.text_muted,
                Align::End,
            );
        }
    }

    fn on_event(&mut self, ctx: &mut EventCtx, ev: &Event) -> bool {
        match ev {
            Event::Pointer(p) => {
                let bounds = ctx.bounds();
                match p.kind {
                    PointerKind::Move => {
                        let h = self.row_at(bounds, p.pos);
                        if h != self.hover {
                            self.hover = h;
                            ctx.mark_dirty();
                        }
                        false
                    }
                    PointerKind::Leave => {
                        if self.hover.take().is_some() {
                            ctx.mark_dirty();
                        }
                        false
                    }
                    PointerKind::Down if p.button == MouseButton::Left => {
                        let Some(i) = self.row_at(bounds, p.pos) else {
                            return false;
                        };
                        // 先拿焦点：不拿的话方向键与 Enter 会继续打到面板上
                        ctx.request_focus();
                        self.set_cursor(ctx, i);
                        if p.click_count >= 2 {
                            self.enter(ctx, i);
                        }
                        true
                    }
                    _ => false,
                }
            }
            Event::Key(k) if k.pressed => {
                let cursor = self.app.preview_cursor.get();
                match k.key {
                    Key::Up => {
                        self.set_cursor(ctx, cursor.saturating_sub(1));
                        true
                    }
                    Key::Down => {
                        self.set_cursor(ctx, cursor + 1);
                        true
                    }
                    Key::Home => {
                        self.set_cursor(ctx, 0);
                        true
                    }
                    Key::End => {
                        self.set_cursor(ctx, self.rows.len().saturating_sub(1));
                        true
                    }
                    Key::Enter => {
                        self.enter(ctx, cursor);
                        true
                    }
                    Key::Backspace => {
                        self.up(ctx);
                        true
                    }
                    // Esc 回到"跟着面板光标"，而不是留在翻进去的那一层
                    Key::Escape => {
                        browse_reset(&self.app);
                        ctx.mark_layout_dirty();
                        ctx.mark_dirty_all();
                        true
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    fn focusable(&self) -> bool {
        true
    }
}

/// 点在列表的第几行上。落在列表之外（含最后一行下方的空白）返回 `None`。
fn row_index_at(bounds: Rect, pos: Point, n: usize) -> Option<usize> {
    if pos.x < bounds.x || pos.x >= bounds.right() || pos.y < bounds.y {
        return None;
    }
    let i = ((pos.y - bounds.y) / LIST_ROW_H) as usize;
    (i < n).then_some(i)
}

/// 上一层是哪儿。没有上一层（已在盘符根、或压根没有当前路径）就返回 `None`。
///
/// 压缩包内的路径在这里不必特殊对待：vfs 把 `C:\\a.zip\\sub\\x` 当普通路径看，
/// 取父目录得到 `C:\\a.zip\\sub`，再往上是 `C:\\a.zip`（包本身）——一路退到包外，
/// 正是用户期望的。
fn parent_of(base: Option<&Path>) -> Option<PathBuf> {
    base?.parent().map(|p| p.to_path_buf())
}

/// 预览列表里的一格文字：等宽小字，放不下就截断。
fn draw_preview_text(
    canvas: &mut dyn Canvas,
    cell: Rect,
    text: &str,
    color: windui::geometry::Color,
    align: Align,
) {
    if text.is_empty() || cell.w <= 0 {
        return;
    }
    let ts = TextStyle::new(12.0);
    // 排版矩形远宽于单元格，逼文字排成一行；右对齐时把矩形的**右**沿贴上去，
    // 并让引擎也按右对齐画——两头都对上，文字才落在该在的地方。详见 panel 里
    // 的 `line_rect`，那儿有一次把它们"统一"成左对齐而画丢整列的教训。
    const WIDE: i32 = 1 << 16;
    let line = match align {
        Align::End => Rect::new(cell.x + cell.w - WIDE, cell.y, WIDE, cell.h),
        _ => Rect::new(cell.x, cell.y, WIDE, cell.h),
    };
    canvas.save();
    canvas.clip_rect(cell);
    canvas.draw_text(text, line, color, align, &ts);
    canvas.restore();
}

const MONO: &str = "Consolas";
/// 排进富文本的行数上限。
///
/// 24 KB 的文本头最多也就几百行，超出的部分本来就在"只显示前 24 KB"之外。封顶是
/// 因为富文本要给每一行排版并留下可选区的碎片，行数无上限时一个超长单行文件（压
/// 成一行的 minified js、日志）会把这一帧拖住。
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
///
/// 用富文本而不是一行一个 label，是为了能**划选复制**——预览里看到一段路径、一个
/// 错误码、一串哈希，最想做的事就是把它取走。label 拼出来的一列文字看着一样，却
/// 一个字也选不中。富文本控件自带跨行选区、双击选词、三击选段、Ctrl+A / Ctrl+C，
/// 右键菜单里也有复制。
fn mono_scroll(lines: impl Iterator<Item = String>) -> Element {
    let style = SpanStyle::new().family(MONO).size(12.5);
    let mut doc = RichDoc::new();
    for (n, line) in lines.enumerate() {
        if n >= MAX_LINES {
            doc = doc.para(Para::new().span("…", style.clone()));
            break;
        }
        // 空行也要占一行高，给个空格撑住
        let text = if line.is_empty() { " ".into() } else { line };
        doc = doc.para(Para::new().span(text, style.clone()));
    }
    scroll_box(Element::rich(doc).width_match().padding(8))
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

/// 供 `host_signal` 重建的元素。
pub fn build(app: &Rc<AppCtx>, p: Preview) -> Element {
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
        Preview::Data(d) => build_data(app, d),
    }
}

fn build_data(app: &Rc<AppCtx>, d: PreviewData) -> Element {
    let th = windui::theme::current();
    match d {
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
            let info = if more > 0 {
                format!("{info} · 只列前 {} 项", rows.len())
            } else {
                info
            };
            let body = Element::col().width_match().child(
                Element::leaf()
                    .widget(ListBody::new(app.clone(), rows))
                    .width_match(),
            );
            shell(title, info, scroll_box(body))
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

#[cfg(test)]
mod browse_tests {
    use super::*;

    #[test]
    fn 命中落在正确的行上() {
        let b = Rect::new(100, 50, 400, 200);
        assert_eq!(row_index_at(b, Point::new(110, 50), 5), Some(0));
        assert_eq!(
            row_index_at(b, Point::new(110, 50 + LIST_ROW_H), 5),
            Some(1)
        );
        // 最后一行的下方是空白，不是最后一行
        assert_eq!(
            row_index_at(b, Point::new(110, 50 + LIST_ROW_H * 5), 5),
            None
        );
        // 列表之外
        assert_eq!(row_index_at(b, Point::new(99, 60), 5), None);
        assert_eq!(row_index_at(b, Point::new(110, 49), 5), None);
        assert_eq!(row_index_at(b, Point::new(501, 60), 5), None);
        // 空列表点哪儿都不命中
        assert_eq!(row_index_at(b, Point::new(110, 60), 0), None);
    }

    #[test]
    fn 上一层一路退到压缩包外() {
        // 包内路径在这儿不必特殊对待：vfs 把它当普通路径看，逐级取父目录，
        // 最后退到包本身、再退到包所在的目录
        let inner = PathBuf::from(r"C:\a\pkg.zip\sub\deep");
        let p1 = parent_of(Some(&inner)).unwrap();
        assert!(p1.ends_with("sub"), "{p1:?}");
        let p2 = parent_of(Some(&p1)).unwrap();
        assert!(p2.ends_with("pkg.zip"), "退到包本身：{p2:?}");
        let p3 = parent_of(Some(&p2)).unwrap();
        assert!(p3.ends_with("a"), "再退就出了包：{p3:?}");
    }

    #[test]
    fn 盘符根没有上一层() {
        // 到顶了就停住，而不是拿一个空路径去读
        assert!(parent_of(Some(Path::new(r"C:\"))).is_none());
        assert!(parent_of(None).is_none());
    }
}
