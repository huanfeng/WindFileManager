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

use windui::core::EventCtx;
use windui::prelude::*;

use windfm_core::{sort_entries, Entry};
use windfm_preview::{ImageSource, PreviewData, Registry, Source};
use windfm_vfs::VfsRef;

use crate::app::{AppCtx, PREVIEW_PANE};

/// 预览面板的完整状态：内容之外还有"正在读"这种只有界面才关心的态。
#[derive(Clone, Debug)]
pub enum Preview {
    Empty,
    /// 后台正在读。标题先摆出来，免得看着像还停在上一个文件上。
    Loading {
        title: String,
    },
    Data(PreviewData),
    /// 目录或压缩包：后台读好的条目，UI 线程收到后灌进 [`PREVIEW_PANE`] 那一槽，
    /// 随即换成 [`Preview::Dir`]（见 [`deliver`]）。
    Entries {
        path: PathBuf,
        entries: Vec<Entry>,
    },
    /// 目录列表已在预览槽里，界面用面板的表头与正文画它。
    Dir {
        title: String,
    },
}

thread_local! {
    static LAST: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// provider 注册表。构造一次就够——它没有状态，且 `Provider` 要求 `Send + Sync`。
fn registry() -> &'static Registry {
    static R: OnceLock<Registry> = OnceLock::new();
    // 靠系统做的两种（PDF、缩略图 + 属性）插在文本之前：它们接的都是二进制文件，
    // 排在后面就被十六进制先接走了
    R.get_or_init(|| {
        Registry::builtin()
            .insert_before("text", Box::new(crate::preview_sys::PdfProvider))
            .insert_before("text", Box::new(crate::preview_sys::DetailsProvider))
    })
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
                // 系统缩略图、文件属性、PDF 渲染都是 COM / WinRT
                windfm_shell::init_thread_com();
                while let Ok(first) = rx.recv() {
                    // 积压的一律丢掉，只留最后一个——见类型上的说明。
                    let mut r = first;
                    while let Ok(newer) = rx.try_recv() {
                        r = newer;
                    }
                    let p = match &r.path {
                        Some(p) => make_preview(vfs.as_ref(), r.show_hidden, p),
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
    refresh(app);
}

/// 退出浏览，回到跟着面板光标走。
pub fn browse_reset(app: &Rc<AppCtx>) {
    if app.preview_browse.borrow().is_none() {
        return;
    }
    *app.preview_browse.borrow_mut() = None;
    refresh(app);
}

/// 无条件重建预览内容。
pub fn refresh(app: &Rc<AppCtx>) {
    if !app.quick_view.get() {
        LAST.with(|l| *l.borrow_mut() = None);
        crate::audio_view::stop(app);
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
    // 列表还在屏幕上时不换"正在读取"：那会把列表控件拆掉重建，焦点跟着没了，下一个键
    // 就无处可去。两种情况：在预览列表里一层层翻；同一个目录重读（Ctrl+R、显示隐藏
    // 文件、操作完成后）。读一层目录很快，留着旧列表等新的到来看着也更稳。
    let showing_list = app
        .preview
        .with(|v| matches!(v.first(), Some(Preview::Dir { .. })));
    let same_dir = path
        .as_deref()
        .is_some_and(|p| app.pane(PREVIEW_PANE).borrow().path == p);
    let in_list = showing_list && (app.preview_browse.borrow().is_some() || same_dir);
    if in_list {
        app.preview_worker.request(gen, path, app.show_hidden.get());
        return;
    }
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

/// 目录与压缩包出条目（交给面板控件画），其余文件把 vfs 包装成 provider 认得的
/// [`Source`]、跑一遍注册表。
fn make_preview(vfs: &dyn windfm_vfs::Vfs, show_hidden: bool, path: &Path) -> Preview {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let Ok(md) = vfs.metadata(path) else {
        return Preview::Data(PreviewData::Info {
            title: name,
            lines: vec!["无法读取".into()],
        });
    };
    // 压缩包在 vfs 眼里是文件（metadata 报 is_dir=false），只有 list 会进到包里去。
    // 认不认得这是个包由这一层判断——provider 不该知道 vfs 的路径规则。
    let fmt = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(windfm_vfs::archive_format)
        .filter(|_| is_archive_root(path))
        .map(|f| f.label());
    if md.is_dir || fmt.is_some() {
        return match vfs.list(path, show_hidden) {
            Ok(mut entries) => {
                // 带上 `..`：预览里也能一路退回上一层，与面板手感一致
                if path.parent().is_some() {
                    entries.push(Entry::parent());
                }
                Preview::Entries {
                    path: path.to_path_buf(),
                    entries,
                }
            }
            Err(e) => Preview::Data(PreviewData::Info {
                title: name,
                lines: vec![format!("无法读取: {e}")],
            }),
        };
    }

    let read_head = |limit: usize| -> std::io::Result<(Vec<u8>, bool)> {
        windfm_preview::read_head(vfs.open_read(path)?, limit)
    };
    let list = || vfs.list(path, show_hidden).map_err(std::io::Error::other);
    let src = Source {
        path,
        name: &name,
        size: md.size,
        is_dir: md.is_dir,
        in_archive: windfm_vfs::inside_archive(path),
        archive_format: fmt,
        read_head: &read_head,
        list: &list,
    };
    let mut data = registry().preview(&src);
    // 照片补上拍摄信息（相机、光圈、拍摄时间…）：系统属性里现成就有
    if let PreviewData::Image { fields, .. } = &mut data {
        *fields = crate::preview_sys::photo_fields(path, src.in_archive);
    }
    Preview::Data(data)
}

/// UI 线程收到后台的结果。目录条目在这里灌进预览槽、排好序，界面只拿到一个标题。
pub fn deliver(app: &Rc<AppCtx>, p: Preview) {
    let p = match p {
        Preview::Entries { path, entries } => {
            let title = path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned());
            load_entries(app, path, entries);
            Preview::Dir { title }
        }
        other => other,
    };
    // 预览列表手里的焦点随控件重建而失效：新的仍是列表就由它认领（`focus_pane`），
    // 换成了文件预览就交还活动栏，免得按键无处可去
    if app.focus_pane.get() == Some(PREVIEW_PANE) && !matches!(p, Preview::Dir { .. }) {
        app.focus_pane.set(Some(app.active.get()));
    }
    // 换成了别的东西就停掉正在放的音频：声音不该比它的预览活得更久
    let at = app.preview_at.borrow().clone();
    let keep = matches!(p, Preview::Data(PreviewData::Audio { .. }))
        && crate::audio_view::playing_path(app).as_deref() == at.as_deref();
    if !keep {
        crate::audio_view::stop(app);
    }
    app.preview.set(vec![p]);
}

/// 换上新列表。光标的去处：退回上一层时落在刚出来的那个子目录上（面板也是这样，
/// 否则一层层往回退每次都得重新找）；同一个目录重读时留在原名字上；否则从头开始。
fn load_entries(app: &Rc<AppCtx>, path: PathBuf, mut entries: Vec<Entry>) {
    let opts = app.config.borrow().match_opts();
    {
        let mut p = app.pane(PREVIEW_PANE).borrow_mut();
        sort_entries(&mut entries, &p.sort);
        let keep = if p.path == path {
            p.cursor_entry().map(|e| e.name.clone())
        } else {
            p.path
                .strip_prefix(&path)
                .ok()
                .and_then(|rest| rest.components().next())
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
        };
        if p.path != path {
            p.sel.clear();
            p.clear_quick_search();
        }
        p.path = path;
        p.set_listing(entries, &opts);
        p.sel.cursor = 0;
        if let Some(n) = keep {
            p.cursor_to_name(&n);
        }
        p.ensure_visible = true;
    }
    app.update_status(PREVIEW_PANE);
}

/// 复制 / 移动 / 删除完成：预览列表看的目录在动过的之列，就清掉标记重读一遍。
/// 不跟上的话，移走的文件还列着、标记也还在，再按一次 F5 操作的就是不存在的路径。
pub fn reload_if_showing(app: &Rc<AppCtx>, dirs: &[PathBuf], kind: windfm_ops::JobKind) {
    if !app
        .preview
        .with(|v| matches!(v.first(), Some(Preview::Dir { .. })))
    {
        return;
    }
    let path = app.pane(PREVIEW_PANE).borrow().path.clone();
    if !dirs.iter().any(|d| crate::app::same_dir(d, &path)) {
        return;
    }
    if matches!(kind, windfm_ops::JobKind::Copy | windfm_ops::JobKind::Move) {
        app.pane(PREVIEW_PANE).borrow_mut().sel.clear();
    }
    refresh(app);
}

/// 在预览列表里打开光标那一项：`..` 回上一层，目录 / 压缩包进去，文件换成它的预览。
pub fn open_cursor(app: &Rc<AppCtx>) {
    let target = {
        let p = app.pane(PREVIEW_PANE).borrow();
        let Some(e) = p.cursor_entry() else { return };
        if e.is_parent() {
            p.path.parent().map(Path::to_path_buf)
        } else {
            Some(p.path.join(&e.name))
        }
    };
    if let Some(t) = target {
        browse_to(app, t);
    }
}

/// 回上一层：列表里是父目录；文件预览里就是它所在的那张列表。
pub fn open_parent(app: &Rc<AppCtx>) {
    let parent = parent_of(app.preview_at.borrow().as_deref());
    if let Some(p) = parent {
        browse_to(app, p);
    }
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

/// 上一层是哪儿。没有上一层（已在盘符根、或压根没有当前路径）就返回 `None`。
///
/// 压缩包内的路径在这里不必特殊对待：vfs 把 `C:\\a.zip\\sub\\x` 当普通路径看，
/// 取父目录得到 `C:\\a.zip\\sub`，再往上是 `C:\\a.zip`（包本身）——一路退到包外，
/// 正是用户期望的。
fn parent_of(base: Option<&Path>) -> Option<PathBuf> {
    base?.parent().map(|p| p.to_path_buf())
}

const MONO: &str = "Consolas";

/// 预览面板通用外壳：标题行 + 信息行 + 正文。
///
/// 在预览里点进过别处（[`browse_to`]）时，标题前多一个"上一层"钮：目录列表里有 `..`
/// 可点，点进去的文件预览可没有，不给个出口就只能 Esc 整个退回去。
fn shell(app: &Rc<AppCtx>, title: String, info: Element, body: Element) -> Element {
    shell_with(app, title, None, info, body)
}

/// 同 [`shell`]，标题行右侧多放一个控件（Markdown 的源码 / 预览切换）。
fn shell_with(
    app: &Rc<AppCtx>,
    title: String,
    tail: Option<Element>,
    info: Element,
    body: Element,
) -> Element {
    let th = windui::theme::current();
    let mut head = Element::row().width_match().spacing(4).cross(Align::Center);
    if app.preview_browse.borrow().is_some() {
        if let Some(icon) = crate::svg_icons::content("arrow-up", th.palette.text_muted) {
            let app_up = app.clone();
            head = head.child(
                Element::icon_button_content(icon)
                    .size(24, 22)
                    .corner(5.0)
                    .focusable(false)
                    .tooltip("上一层（Backspace）")
                    .on_click(move |ctx| {
                        open_parent(&app_up);
                        ctx.mark_layout_dirty();
                        ctx.mark_dirty_all();
                    }),
            );
        }
    }
    head = head.child(
        Element::label(title)
            .font_size(th.metrics.font_md)
            .weight(1.0)
            .max_lines(1)
            .truncate(Truncate::Middle),
    );
    if let Some(t) = tail {
        head = head.child(t);
    }
    Element::col()
        .fill()
        .spacing(6)
        .padding(10)
        .child(head)
        .child(info)
        .child(body)
}

/// 信息行：淡色小字一行。
fn info_line(info: String) -> Element {
    let th = windui::theme::current();
    if info.is_empty() {
        return Element::leaf().width(0).height(0);
    }
    Element::label(info)
        .fg_role(Role::TextMuted)
        .font_size(th.metrics.font_sm)
        .width_match()
        .max_lines(1)
        .truncate(Truncate::End)
}

/// 等宽正文：文本与十六进制转储共用。
///
/// 用只读多行输入框，是为了能**选中复制**——预览里看到一段路径、一个错误码、一串
/// 哈希，最想做的事就是把它取走。比起富文本，它多了一个看得见的光标：方向键走、
/// Shift+方向键扩选、Home/End、PageUp/PageDown 都照编辑器的习惯来，不只是鼠标划选。
/// 不折行：代码与日志按原样的列对齐才看得懂，长行横向滚动。
fn mono_view(text: String) -> Element {
    Element::text_input(signal(text), "")
        .multiline()
        .wrap(false)
        .read_only()
        // 输入框默认把光标放在文末并滚过去跟着——预览要从头看
        .select_range(0, 0)
        .font_family(MONO)
        .font_size(12.5)
        .fill()
        .weight(1.0)
        .corner(6.0)
}

/// 目录 / 压缩包：直接用面板的表头与正文控件，数据在 [`PREVIEW_PANE`] 那一槽。
///
/// 于是图标、列、点表头排序、拖列宽、快速搜索、标记、框选、拖到另一栏或资源管理器，
/// 全都和主列表一个手感——自己再写一张"差不多"的列表，只会在每个细节上都差一点。
/// 信息行绑的是这一槽的状态信号，标记几项、过滤词都实时反映在上面。
fn dir_view(app: &Rc<AppCtx>, title: String) -> Element {
    let header = Element::leaf()
        .widget(crate::panel::Header::new(app.clone(), PREVIEW_PANE))
        .width_match();
    let body = Element::scroll().fill().weight(1.0).child(
        Element::leaf()
            .widget(crate::panel::Body::new(app.clone(), PREVIEW_PANE))
            .width_match()
            .reactive(),
    );
    let th = windui::theme::current();
    let info = Element::label_signal(app.status[PREVIEW_PANE])
        .fg_role(Role::TextMuted)
        .font_size(th.metrics.font_sm)
        .width_match()
        .max_lines(1)
        .truncate(Truncate::End);
    shell(
        app,
        title,
        info,
        Element::col()
            .fill()
            .weight(1.0)
            .bg_role(Role::Surface)
            .border_role(Role::Divider, 1)
            .corner(6.0)
            .child(header)
            .child(body),
    )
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

/// Markdown 排版视图：`windfm-md` 把源码翻成富文本，可选中复制，链接可点。
fn markdown_view(app: &Rc<AppCtx>, source: &str) -> Element {
    let code_bg = windui::theme::current().palette.surface_alt;
    let style = windfm_md::MdStyle {
        size: 13.5,
        mono: MONO.into(),
        code_bg,
    };
    // 文字与表格是好几个富文本控件，挂进同一个选择域：划选能从段落一路拖进表格，
    // Ctrl+A / Ctrl+C 取的是整篇
    let scope = SelectionScope::new();
    let mut col = Element::col().width_match().padding_xy(14, 10).spacing(8);
    for block in windfm_md::render(source, &style) {
        col = col.child(match block {
            windfm_md::MdBlock::Rich(doc) => md_rich(app, doc, &scope).width_match(),
            windfm_md::MdBlock::Table(t) => md_table(app, t, &scope),
        });
    }
    scroll_box(col)
}

/// 一块 Markdown 富文本：挂进整篇的选择域，链接可点。宽度由调用处定。
fn md_rich(app: &Rc<AppCtx>, doc: RichDoc, scope: &SelectionScope) -> Element {
    let app_link = app.clone();
    Element::rich(doc)
        .selection_scope(scope.clone())
        .on_span_click(move |ctx, id| open_md_link(&app_link, ctx, id))
}

/// Markdown 表格：各列等分宽度，长内容在格内折行。
///
/// 等分而不是按内容定宽：windui 的行容器各行各量，按内容定宽的话上下两行的列对不齐；
/// 预览栏又窄，等分反倒最不容易把某一列挤没。
fn md_table(app: &Rc<AppCtx>, t: windfm_md::MdTable, scope: &SelectionScope) -> Element {
    let cols = t
        .aligns
        .len()
        .max(t.head.len())
        .max(t.rows.iter().map(Vec::len).max().unwrap_or(0));
    let row = |cells: Vec<Para>, head: bool| {
        let mut r = Element::row().width_match();
        let mut cells = cells.into_iter();
        for _ in 0..cols {
            let p = cells.next().unwrap_or_default();
            r = r.child(
                md_rich(app, RichDoc::new().para(p), scope)
                    .weight(1.0)
                    .padding_xy(8, 5),
            );
        }
        if head {
            r.bg_role(Role::SurfaceAlt)
        } else {
            r.border_role(Role::Divider, 1).border_edges(Edges::TOP)
        }
    };
    let mut table = Element::col()
        .width_match()
        .border_role(Role::Divider, 1)
        .corner(4.0)
        .child(row(t.head, true));
    for r in t.rows {
        table = table.child(row(r, false));
    }
    table
}

/// 点了 Markdown 里的链接或图片。
///
/// 网址交给系统浏览器；页内锚点（`#xx`）不处理——渲染结果里没有锚点可跳；
/// 其余当作相对这篇文档的路径，在预览里打开：文档互相链接、README 里的截图，
/// 点过去就看得到，Backspace / "上一层"再回来。
fn open_md_link(app: &Rc<AppCtx>, ctx: &mut EventCtx, id: &str) {
    let Some(target) = windfm_md::parse_link_id(id) else {
        return;
    };
    let url = match target {
        windfm_md::LinkTarget::Link(u) | windfm_md::LinkTarget::Image(u) => u,
    };
    if url.is_empty() || url.starts_with('#') {
        return;
    }
    if is_external_url(url) {
        // 只放行网页与邮件。文档可能来路不明（下载的压缩包里的 README），而系统的协议
        // 处理器什么都接：`file:` 能指向可执行文件，`ms-*:` / `search-ms:` 之类会拉起
        // 各种程序——点一下链接不该等于运行一个文档作者指定的东西。
        if !is_web_url(url) {
            ctx.toast_err(format!("不打开这种链接：{url}"));
            return;
        }
        if let Err(e) = windfm_shell::open_default(Path::new(url)) {
            ctx.toast_err(e);
        }
        return;
    }
    let Some(doc) = app.preview_at.borrow().clone() else {
        return;
    };
    match resolve_relative(&doc, url) {
        Some(p) => {
            browse_to(app, p);
            ctx.mark_layout_dirty();
            ctx.mark_dirty_all();
        }
        None => ctx.toast_err(format!("打不开链接：{url}")),
    }
}

/// 带协议头的地址（`https:`、`mailto:` 之类）交给系统。单个字母加冒号是盘符，不算。
fn is_external_url(url: &str) -> bool {
    match url.split_once(':') {
        Some((scheme, _)) => {
            scheme.len() > 1
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        }
        None => false,
    }
}

/// 可以交给系统浏览器 / 邮件程序的地址：只认 http、https、mailto。
fn is_web_url(url: &str) -> bool {
    let lower = url.trim_start().to_ascii_lowercase();
    ["http://", "https://", "mailto:"]
        .iter()
        .any(|p| lower.starts_with(p))
}

/// 文档里的相对链接 → 预览要打开的路径。去掉 `#锚点` 与 `?参数`，`%20` 这类转义还原。
fn resolve_relative(doc: &Path, url: &str) -> Option<PathBuf> {
    let url = url.split(['#', '?']).next()?;
    if url.is_empty() {
        return None;
    }
    let decoded = percent_decode(url);
    let rel = Path::new(&decoded);
    let base = doc.parent()?;
    // 逐段拼，`..` 当场退一层：压缩包里的路径不能交给 canonicalize（磁盘上没有它）
    let mut out = base.to_path_buf();
    for c in rel.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            std::path::Component::Normal(s) => out.push(s),
            // 绝对路径、盘符、UNC（`//主机/共享`）一律不认：来路不明的文档里写个
            // `\\某台机器\共享`，光是预览去读它的属性，系统就会向那台机器发起 SMB 认证
            std::path::Component::RootDir | std::path::Component::Prefix(_) => return None,
        }
    }
    Some(out)
}

/// 最小的百分号解码：只认 `%XX`，解出来不是合法 UTF-8 就原样返回。
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        // 按字节取两位十六进制：`%` 后面若紧跟多字节字符，按 &str 切片会切在字符中间
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

/// 标题行右侧的"源码 / 预览"切换。
fn md_toggle(app: &Rc<AppCtx>) -> Element {
    let src = app.preview_md_source.get();
    let app_t = app.clone();
    Element::button(if src { "预览" } else { "源码" })
        .small()
        .outline_soft()
        .neutral()
        .focusable(false)
        .tooltip(if src {
            "显示排版后的效果"
        } else {
            "显示 Markdown 源码"
        })
        .on_click(move |ctx| {
            app_t.preview_md_source.set(!app_t.preview_md_source.get());
            // 原样再设一次，host_signal 按新开关重建
            let cur = app_t.preview.with(|v| v.clone());
            app_t.preview.set(cur);
            ctx.mark_layout_dirty();
            ctx.mark_dirty_all();
        })
}

/// 属性表：名称淡色、值正文色，可选中复制（视频编码、作者名、版本号常要拿走）。
fn fields_view(fields: &[(String, String)]) -> Element {
    let key = SpanStyle::new().fg(RichColor::Muted);
    let mut doc = RichDoc::new();
    for (k, v) in fields {
        doc = doc.para(
            Para::new()
                .span(format!("{k}　"), key.clone())
                .span(v.clone(), SpanStyle::new())
                .hanging(24),
        );
    }
    Element::rich(doc)
}

/// 一页 PDF：宽度撑满，高度按页面比例算。
///
/// 图片控件按原始像素尺寸测量，不会随宽度等比缩放；所以用一个只管"按宽给高"的
/// 占位控件撑出格子，图片 `fill` 进去、按比例完整显示。
fn page_view(png: &[u8]) -> Element {
    let ratio = crate::preview_sys::png_size(png)
        .map(|(w, h)| h as f32 / w as f32)
        .unwrap_or(1.414);
    let img = windui::render::image::Image::from_bytes(png).ok();
    Element::leaf()
        .widget(PageImage { img, ratio })
        .width_match()
        .border_role(Role::Divider, 1)
}

/// 一页：按可用宽度、页面比例定高，图片自己画。
///
/// 不用图片控件：它按原始像素尺寸测量（900×1273），塞进窄栏时要么撑出横向滚动，
/// 要么在 stack 里把格子撑高、图片缩小后悬在中间。
struct PageImage {
    img: Option<windui::render::image::Image>,
    ratio: f32,
}

impl windui::core::Widget for PageImage {
    fn measure(
        &self,
        avail: windui::geometry::Size,
        _style: &windui::style::Style,
        _text: &mut dyn windui::text::TextEngine,
    ) -> windui::geometry::Size {
        windui::geometry::Size::new(avail.w, (avail.w as f32 * self.ratio).round() as i32)
    }

    fn paint(
        &self,
        bounds: windui::geometry::Rect,
        _content: windui::geometry::Rect,
        _focused: bool,
        _enabled: bool,
        canvas: &mut dyn windui::render::Canvas,
        _style: &windui::style::Style,
    ) {
        if let Some(img) = &self.img {
            canvas.draw_image(img, bounds, Fit::Contain, 0.0, 1.0);
        }
    }

    fn on_event(&mut self, _ctx: &mut EventCtx, _ev: &windui::event::Event) -> bool {
        false
    }
}

/// 供 `host_signal` 重建的元素。
pub fn build(app: &Rc<AppCtx>, p: Preview) -> Element {
    match p {
        Preview::Empty => Element::col()
            .fill()
            .padding(12)
            .child(Element::label("Ctrl+Q 快速预览：把光标移到文件上").fg_role(Role::TextMuted)),
        Preview::Loading { title } => shell(
            app,
            title,
            info_line("正在读取…".into()),
            Element::col().fill(),
        ),
        Preview::Data(d) => build_data(app, d),
        Preview::Dir { title } => dir_view(app, title),
        // 后台的原始结果，`deliver` 已经换成了 `Dir`，到不了这里
        Preview::Entries { .. } => Element::col().fill(),
    }
}

fn build_data(app: &Rc<AppCtx>, d: PreviewData) -> Element {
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
            shell(app, title, info_line(info), mono_view(body))
        }
        PreviewData::Hex { title, info, rows } => {
            shell(app, title, info_line(info), mono_view(rows.join("\n")))
        }
        // 目录与压缩包在 `make_preview` 里就分走了；provider 万一还给出清单，按文字列出
        PreviewData::Listing {
            title, info, rows, ..
        } => {
            let text = rows
                .iter()
                .map(|r| format!("{}\t{}\t{}", r.name, r.size, r.time))
                .collect::<Vec<_>>()
                .join("\n");
            shell(app, title, info_line(info), mono_view(text))
        }
        PreviewData::Markdown {
            title,
            info,
            source,
            truncated,
        } => {
            let info = if truncated {
                format!("{info} · 只显示前 256 KB")
            } else {
                info
            };
            let body = if app.preview_md_source.get() {
                mono_view(source)
            } else {
                markdown_view(app, &source)
            };
            shell_with(app, title, Some(md_toggle(app)), info_line(info), body)
        }
        PreviewData::Audio {
            title,
            info,
            fields,
            cover,
            duration,
        } => {
            let path = app.preview_at.borrow().clone().unwrap_or_default();
            shell(
                app,
                title,
                info_line(info),
                crate::audio_view::build(app, path, fields, cover, duration),
            )
        }
        PreviewData::Image {
            title,
            info,
            source,
            fields,
        } => {
            let img = match source {
                ImageSource::File(p) => Element::image(p),
                ImageSource::Bytes(b) => Element::image_bytes(&b.0),
            };
            let mut body = Element::col().fill().weight(1.0).spacing(10).child(
                img.fill()
                    .weight(1.0)
                    .bg_role(Role::Surface)
                    .border_role(Role::Border, 1),
            );
            if !fields.is_empty() {
                // 拍摄信息压在图下面，限高可滚：图才是主角
                // 按条数估高（一行约 22），封顶 150：只有一两条时别空出一大块挤小图片
                let h = (fields.len() as i32 * 22 + 6).min(150);
                body = body.child(
                    Element::scroll()
                        .width_match()
                        .height(h)
                        .child(fields_view(&fields).width_match()),
                );
            }
            shell(app, title, info_line(info), body)
        }
        PreviewData::Details {
            title,
            info,
            image,
            fields,
        } => {
            let mut col = Element::col().width_match().spacing(12);
            if let Some(img) = image {
                col = col.child(
                    Element::image_bytes(&img.0)
                        .width_match()
                        .height(220)
                        .fit(Fit::Contain),
                );
            }
            if fields.is_empty() {
                col = col
                    .child(Element::label("系统没有这个文件的详细信息").fg_role(Role::TextMuted));
            } else {
                col = col.child(fields_view(&fields).width_match());
            }
            shell(app, title, info_line(info), scroll_box(col.padding(10)))
        }
        PreviewData::Pages {
            title, info, pages, ..
        } => {
            let mut col = Element::col().width_match().spacing(10).padding(10);
            for p in pages {
                col = col.child(page_view(&p.0));
            }
            shell(app, title, info_line(info), scroll_box(col))
        }
        PreviewData::Info { title, lines } => {
            let mut col = Element::col().width_match().spacing(6);
            for l in lines {
                if !l.is_empty() {
                    col = col.child(Element::label(l).fg_role(Role::TextMuted));
                }
            }
            shell(app, title, info_line(String::new()), col)
        }
    }
}

#[cfg(test)]
mod browse_tests {
    use super::*;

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

    /// 后台工的那一趟在测试里同步做：按预览此刻的目标读一遍，交给 `deliver`。
    fn pump(app: &Rc<AppCtx>) {
        let at = app.preview_at.borrow().clone().expect("预览有目标");
        deliver(app, make_preview(app.vfs.as_ref(), false, &at));
    }

    #[test]
    fn 预览目录进二级再退回落在原子目录上() {
        let (root, dir, app) = crate::app::test_fixture::app_in_temp("pv-dir");
        std::fs::write(dir.join("sub").join("inner.txt"), b"x").unwrap();
        app.quick_view.set(true);
        browse_to(&app, dir.clone());
        pump(&app);
        assert!(app.preview.with(|v| matches!(v[0], Preview::Dir { .. })));
        {
            let p = app.pane(PREVIEW_PANE).borrow();
            assert_eq!(p.path, dir);
            let names: Vec<_> = p.entries.iter().map(|e| e.name.as_str()).collect();
            assert!(
                names.contains(&"sub") && names.contains(&"a.txt"),
                "{names:?}"
            );
        }

        // Enter 进子目录
        app.pane(PREVIEW_PANE).borrow_mut().cursor_to_name("sub");
        open_cursor(&app);
        // 在列表里翻时不换"正在读取"——那会拆掉列表控件、丢焦点
        assert!(app.preview.with(|v| matches!(v[0], Preview::Dir { .. })));
        pump(&app);
        assert_eq!(app.pane(PREVIEW_PANE).borrow().path, dir.join("sub"));
        assert!(app
            .pane(PREVIEW_PANE)
            .borrow()
            .entries
            .iter()
            .any(|e| e.name == "inner.txt"));

        // 回上一层：光标落在刚出来的 sub 上，而不是回到第一行
        open_parent(&app);
        pump(&app);
        let p = app.pane(PREVIEW_PANE).borrow();
        assert_eq!(p.path, dir);
        assert_eq!(p.cursor_entry().map(|e| e.name.as_str()), Some("sub"));
        drop(p);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn 操作完成后预览列表清标记重读_且不拆列表() {
        let (root, dir, app) = crate::app::test_fixture::app_in_temp("pv-reload");
        app.quick_view.set(true);
        browse_to(&app, dir.clone());
        pump(&app);
        {
            let mut p = app.pane(PREVIEW_PANE).borrow_mut();
            let e = p
                .entries
                .iter()
                .find(|e| e.name == "a.txt")
                .cloned()
                .unwrap();
            p.sel.set(&e, true);
        }
        // 在别处把 a.txt 移走了
        std::fs::remove_file(dir.join("a.txt")).unwrap();
        reload_if_showing(&app, std::slice::from_ref(&dir), windfm_ops::JobKind::Move);
        assert!(
            !app.pane(PREVIEW_PANE).borrow().sel.is_marked("a.txt"),
            "移动完成后标记要清掉"
        );
        // 同一目录重读：列表留在屏幕上，不换"正在读取"（那会拆控件、丢焦点）
        assert!(app.preview.with(|v| matches!(v[0], Preview::Dir { .. })));
        pump(&app);
        assert!(!app
            .pane(PREVIEW_PANE)
            .borrow()
            .entries
            .iter()
            .any(|e| e.name == "a.txt"));
        // 别的目录动了不关它的事
        reload_if_showing(&app, &[root.join("elsewhere")], windfm_ops::JobKind::Copy);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn 从预览列表打开文件后焦点交还活动栏() {
        let (root, dir, app) = crate::app::test_fixture::app_in_temp("pv-file");
        app.quick_view.set(true);
        browse_to(&app, dir.clone());
        pump(&app);
        app.pane(PREVIEW_PANE).borrow_mut().cursor_to_name("a.txt");
        // 列表控件在 Enter 时会这样认领焦点
        app.focus_pane.set(Some(PREVIEW_PANE));
        open_cursor(&app);
        pump(&app);
        assert!(app
            .preview
            .with(|v| matches!(v[0], Preview::Data(PreviewData::Text { .. }))));
        // 文件预览里没有列表认领焦点，留着 Some(PREVIEW_PANE) 按键就无处可去
        assert_eq!(app.focus_pane.get(), Some(app.active.get()));
        // 文件预览的"上一层"回到它所在的列表
        open_parent(&app);
        assert_eq!(app.preview_browse.borrow().as_deref(), Some(dir.as_path()));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn markdown链接_网址交系统_相对路径按文档所在目录解() {
        assert!(is_external_url("https://example.com/x"));
        assert!(is_external_url("mailto:a@b.c"));
        assert!(!is_external_url(r"C:\x\y.md"), "盘符不是协议");
        assert!(!is_external_url("docs/a.md"));
        // 带协议头的只放行网页与邮件，其余（可能拉起任意程序）一律不交给系统
        assert!(is_web_url("https://example.com") && is_web_url("HTTP://x.y"));
        assert!(is_web_url("mailto:a@b.c"));
        for bad in [
            "file:///C:/Windows/System32/calc.exe",
            "search-ms:query=x",
            "ms-settings:privacy",
            "javascript:alert(1)",
        ] {
            assert!(is_external_url(bad) && !is_web_url(bad), "{bad}");
        }
        let doc = Path::new(r"C:\proj\README.md");
        assert_eq!(
            resolve_relative(doc, "docs/DESIGN.md#roadmap"),
            Some(PathBuf::from(r"C:\proj\docs\DESIGN.md"))
        );
        assert_eq!(
            resolve_relative(doc, "../other/a%20b.png"),
            Some(PathBuf::from(r"C:\other\a b.png"))
        );
        // 压缩包内的文档：不经磁盘，纯按路径段算
        let inzip = Path::new(r"C:\a\pkg.zip\doc\x.md");
        assert_eq!(
            resolve_relative(inzip, "./img/y.png"),
            Some(PathBuf::from(r"C:\a\pkg.zip\doc\img\y.png"))
        );
        assert_eq!(resolve_relative(doc, "#only-anchor"), None);
        // 只认相对文档的路径：绝对路径、根路径、UNC 都不碰
        for bad in [
            "//attacker/share/x.md",
            r"\\attacker\share\x.md",
            r"C:\Windows\win.ini",
            "/etc/passwd",
        ] {
            assert_eq!(resolve_relative(doc, bad), None, "{bad}");
        }
    }

    #[test]
    fn 盘符根没有上一层() {
        // 到顶了就停住，而不是拿一个空路径去读
        assert!(parent_of(Some(Path::new(r"C:\"))).is_none());
        assert!(parent_of(None).is_none());
    }
}
