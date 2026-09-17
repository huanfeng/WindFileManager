//! 快速预览（Ctrl+Q）：另一栏变成光标文件的预览。
//!
//! 预览要在光标每次移动时同步重建（见 [`refresh`]），所以这里的每条路径都必须是
//! "读一小段就收手"：目录 / 压缩包只取前 [`LIST_LIMIT`] 项，文本只取前 [`TEXT_LIMIT`]
//! 字节，二进制只 dump 前 [`HEX_LIMIT`] 字节。没有后台线程兜底，超时就是卡界面。

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;

use windui::prelude::*;

use windfm_core::entry::EntryKind;
use windfm_core::format::{format_time, human_size};
use windfm_core::{natural_cmp, Entry};

use windfm_vfs::VfsRef;

use crate::app::AppCtx;

/// 目录 / 压缩包列表里的一行。字段都是成品字符串：预览是同步重建的，
/// 格式化留到 build 阶段等于每次重建都重算一遍。
#[derive(Clone, Debug)]
pub struct ListRow {
    pub name: String,
    /// 目录显示 `<DIR>`，文件显示人类可读大小。
    pub size: String,
    pub time: String,
    pub is_dir: bool,
}

/// 图片字节。自定义 `Debug` 是为了别把几 MB 的像素倒进日志。
#[derive(Clone)]
pub struct ImageBytes(pub Vec<u8>);

impl std::fmt::Debug for ImageBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ImageBytes({} 字节)", self.0.len())
    }
}

/// 图片来源。真实文件交给 windui 按路径加载（它内部按路径缓存，光标来回移动不会反复解码）；
/// 压缩包内的条目磁盘上没有对应文件，只能把解出来的字节直接喂进去。
#[derive(Clone, Debug)]
pub enum ImageSource {
    File(PathBuf),
    Bytes(ImageBytes),
}

#[derive(Clone, Debug)]
pub enum Preview {
    Empty,
    /// 后台正在读。标题先摆出来，免得看着像还停在上一个文件上。
    Loading {
        title: String,
    },
    Text {
        title: String,
        /// 编码 · 行数 · 大小
        info: String,
        body: String,
        truncated: bool,
    },
    Image {
        title: String,
        /// 宽 × 高 · 格式 · 大小
        info: String,
        source: ImageSource,
    },
    /// 二进制文件的十六进制转储。
    Hex {
        title: String,
        info: String,
        rows: Vec<String>,
    },
    /// 目录或压缩包的条目列表。
    Listing {
        title: String,
        info: String,
        rows: Vec<ListRow>,
        /// 超出上限、没有列出来的条目数。
        more: usize,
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
/// 十六进制转储的字节上限：4 KB = 256 行，足够看清文件头与魔数。
const HEX_LIMIT: usize = 4 * 1024;
/// 目录 / 包内条目上限。`vfs.list` 是同步的，上万项的目录格式化一遍就够卡一下。
const LIST_LIMIT: usize = 500;
/// 送进解码器的图片字节上限。超过这个尺寸的图解码本身就会卡住光标移动。
const IMAGE_LIMIT: u64 = 32 * 1024 * 1024;
/// 像素数上限。**压缩后的字节数说明不了解码后要占多少内存**：一张 32 MB 的 JPEG
/// 可以是 10000×8000，解成 RGBA 就是 320 MB，光标扫过去那一下整个界面都会顿住。
/// 四千万像素大约是 8000×5000，比任何相机直出都宽裕。
const IMAGE_PIXEL_LIMIT: u64 = 40_000_000;

/// 预览的后台工：一条线程，**只做最新**的那个请求。
///
/// 搬到后台是因为 `make_preview` 会真去开文件：一个大压缩包要把整张中央目录读进来
/// 解析，在 UI 线程上就是光标一停、界面卡住一截。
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

/// 认识的图片扩展名。svg 走 windui 内置解码器，其余靠 [`BitmapDecoder`]。
fn is_image_ext(ext: &str) -> bool {
    matches!(
        ext,
        "png" | "svg" | "jpg" | "jpeg" | "jfif" | "gif" | "bmp" | "webp" | "ico" | "tif" | "tiff"
    )
}

/// 这个路径本身就是一个能进去的压缩包（而不是某个包**内部**的条目）。
/// 包内嵌套包 vfs 进不去，要挡在外面，否则 `list` 会按外层包解释、列出一堆无关条目。
fn is_archive_root(path: &Path) -> bool {
    windfm_vfs::split_archive_path(path).is_some_and(|(a, rel)| rel.is_empty() && a == path)
}

fn make_preview(vfs: &dyn windfm_vfs::Vfs, show_hidden: bool, path: &Path) -> Preview {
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
        return make_listing(vfs, show_hidden, path, title, "目录");
    }
    // 压缩包在 vfs 眼里是文件（metadata 报 is_dir=false），只有 list 会进到包里去
    if let Some(fmt) = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(windfm_vfs::archive_format)
        .filter(|_| is_archive_root(path))
    {
        let kind = format!("{} 压缩包 · {}", fmt.label(), human_size(md.size));
        return make_listing(vfs, show_hidden, path, title, &kind);
    }

    let ext = windfm_core::entry::split_ext(&title).1.to_ascii_lowercase();
    if is_image_ext(&ext) {
        if let Some(p) = make_image(vfs, path, &title, md.size) {
            return p;
        }
    }

    let size_text = format!("{}（{} 字节）", human_size(md.size), md.size);
    let (data, truncated) = match read_head(vfs, path, TEXT_LIMIT) {
        Ok(v) => v,
        Err(e) => {
            return Preview::Info {
                title,
                lines: vec![size_text, format!("无法读取：{e}")],
            }
        }
    };
    match decode_text(&data) {
        Some((body, enc)) => {
            let lines = body.lines().count();
            let count = if truncated {
                format!("≥{lines} 行")
            } else {
                format!("{lines} 行")
            };
            Preview::Text {
                title,
                info: format!("{enc} · {count} · {size_text}"),
                body,
                truncated,
            }
        }
        None => {
            let shown = data.len().min(HEX_LIMIT);
            let info = if md.size > shown as u64 {
                format!(
                    "二进制 · {size_text} · 只显示前 {}",
                    human_size(shown as u64)
                )
            } else {
                format!("二进制 · {size_text}")
            };
            Preview::Hex {
                title,
                info,
                rows: hex_dump(&data[..shown]),
            }
        }
    }
}

/// 构造图片预览。解不出尺寸就返回 `None`，让调用方退回文本 / 十六进制——
/// 扩展名是 `.jpg` 的损坏文件走 hex dump 比显示一个空框有用。
fn make_image(vfs: &dyn windfm_vfs::Vfs, path: &Path, title: &str, size: u64) -> Option<Preview> {
    if size > IMAGE_LIMIT {
        return None;
    }
    let in_archive = windfm_vfs::split_archive_path(path).is_some();
    // 尺寸探测只读文件头；包内条目本来就整体解压进了内存，顺手复用那份字节
    let (dims, fmt, source) = if in_archive {
        let (data, _) = read_head(vfs, path, size as usize + 1).ok()?;
        let dims = image_dimensions(&data);
        let fmt = format_label(&data, &guess_ext(title));
        (dims, fmt, ImageSource::Bytes(ImageBytes(data)))
    } else {
        let head = read_head(vfs, path, 64 * 1024).map(|(d, _)| d).ok()?;
        let dims = image_dimensions(&head);
        let fmt = format_label(&head, &guess_ext(title));
        (dims, fmt, ImageSource::File(path.to_path_buf()))
    };
    // SVG 是矢量的，没有像素尺寸可报，但确实能预览
    let is_svg = fmt == "SVG";
    if dims.is_none() && !is_svg {
        return None;
    }
    // 尺寸是从文件头读出来的，解码之前就能拦住——这正是不按字节数设限的意义
    if let Some((w, h)) = dims {
        if u64::from(w) * u64::from(h) > IMAGE_PIXEL_LIMIT {
            return Some(Preview::Info {
                title: title.to_string(),
                lines: vec![
                    format!("{w} × {h} · {fmt} · {}", human_size(size)),
                    format!(
                        "图片过大，不预览——解码后约需 {}",
                        human_size(u64::from(w) * u64::from(h) * 4)
                    ),
                ],
            });
        }
    }
    let info = match dims {
        Some((w, h)) => format!("{w} × {h} · {fmt} · {}", human_size(size)),
        None => format!("{fmt} · {}", human_size(size)),
    };
    Some(Preview::Image {
        title: title.to_string(),
        info,
        source,
    })
}

fn guess_ext(name: &str) -> String {
    windfm_core::entry::split_ext(name).1.to_ascii_lowercase()
}

/// 按字节嗅探格式名；嗅不出来就退回扩展名（SVG 是文本，`image` crate 不认）。
fn format_label(data: &[u8], ext: &str) -> String {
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

/// 列目录 / 列包内根层。`kind` 是顶部信息行的前缀。
fn make_listing(
    vfs: &dyn windfm_vfs::Vfs,
    show_hidden: bool,
    path: &Path,
    title: String,
    kind: &str,
) -> Preview {
    let entries = match vfs.list(path, show_hidden) {
        Ok(v) => v,
        Err(e) => {
            return Preview::Info {
                title,
                lines: vec![kind.to_string(), format!("无法读取：{e}")],
            }
        }
    };
    let (dirs, files) = count_kinds(&entries);
    let (rows, more) = build_rows(entries, LIST_LIMIT);
    Preview::Listing {
        title,
        info: format!("{kind} · {dirs} 个目录，{files} 个文件"),
        rows,
        more,
    }
}

/// 符号链接指向目录时也按目录排在前面——面板里就是这么排的，预览别自成一套。
fn is_dir_like(e: &Entry) -> bool {
    matches!(
        e.kind,
        EntryKind::Dir | EntryKind::Parent | EntryKind::Symlink { to_dir: true }
    )
}

fn count_kinds(entries: &[Entry]) -> (usize, usize) {
    let dirs = entries.iter().filter(|e| is_dir_like(e)).count();
    (dirs, entries.len() - dirs)
}

/// 排序（目录在前 + 自然序）并截断到 `limit`，返回行与被省略的条目数。
fn build_rows(mut entries: Vec<Entry>, limit: usize) -> (Vec<ListRow>, usize) {
    entries.sort_by(|a, b| {
        is_dir_like(b)
            .cmp(&is_dir_like(a))
            .then_with(|| natural_cmp(&a.name, &b.name))
    });
    let more = entries.len().saturating_sub(limit);
    let rows = entries
        .into_iter()
        .take(limit)
        .map(|e| {
            let is_dir = is_dir_like(&e);
            ListRow {
                name: e.name,
                size: if is_dir {
                    "<DIR>".into()
                } else {
                    human_size(e.size.unwrap_or(0))
                },
                time: e
                    .modified
                    .map(|t| format_time(t, "%Y-%m-%d %H:%M"))
                    .unwrap_or_default(),
                is_dir,
            }
        })
        .collect();
    (rows, more)
}

/// 读文件头部，最多 `limit` 字节。返回的 bool 表示后面还有内容。
fn read_head(
    vfs: &dyn windfm_vfs::Vfs,
    path: &Path,
    limit: usize,
) -> std::io::Result<(Vec<u8>, bool)> {
    use std::io::Read;
    let mut f = vfs.open_read(path)?;
    let mut buf = vec![0u8; limit.saturating_add(1)];
    let mut n = 0;
    while n < buf.len() {
        let k = f.read(&mut buf[n..])?;
        if k == 0 {
            break;
        }
        n += k;
    }
    let truncated = n > limit;
    buf.truncate(n.min(limit));
    Ok((buf, truncated))
}

/// 把字节当文本解；含 NUL 字节视为二进制。UTF-8 优先，UTF-16 LE/BE 按 BOM 识别。
/// 返回 (文本, 编码名)。
fn decode_text(data: &[u8]) -> Option<(String, &'static str)> {
    if data.is_empty() {
        return Some((String::new(), "UTF-8"));
    }
    if let Some(rest) = data.strip_prefix(&[0xFF, 0xFE]) {
        let u: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        return Some((String::from_utf16_lossy(&u), "UTF-16LE"));
    }
    if let Some(rest) = data.strip_prefix(&[0xFE, 0xFF]) {
        let u: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes(*c))
            .collect();
        return Some((String::from_utf16_lossy(&u), "UTF-16BE"));
    }
    if data.contains(&0) {
        return None;
    }
    // 截断处可能切在多字节中间，lossy 会补一个替换符，可接受。
    let text = String::from_utf8_lossy(data).into_owned();
    let enc = if data.starts_with(&[0xEF, 0xBB, 0xBF]) {
        "UTF-8 BOM"
    } else {
        "UTF-8"
    };
    Some((text, enc))
}

/// 一行十六进制转储：`偏移  16 字节 hex  |ASCII|`。第 8 字节后多一个空格，
/// 这是 `hexdump -C` 的排布，肉眼数位置时不会数错。
fn hex_line(offset: usize, chunk: &[u8]) -> String {
    let mut s = format!("{offset:08x}  ");
    for i in 0..16 {
        match chunk.get(i) {
            Some(b) => s.push_str(&format!("{b:02x} ")),
            None => s.push_str("   "),
        }
        if i == 7 {
            s.push(' ');
        }
    }
    s.push('|');
    for b in chunk {
        // 非可打印字节统一用 `.`，否则控制字符会把整行的对齐搅乱
        s.push(if (0x20..0x7f).contains(b) {
            *b as char
        } else {
            '.'
        });
    }
    s.push('|');
    s
}

fn hex_dump(data: &[u8]) -> Vec<String> {
    data.chunks(16)
        .enumerate()
        .map(|(i, c)| hex_line(i * 16, c))
        .collect()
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
    let th = windui::theme::current();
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
        // 一行一个 label：多行 label 在滚动容器里量出的高度与实际绘制对不上（内容被
        // 推到中间、末尾裁掉），逐行的高度是确定的，滚动条也才准。行数封顶，
        // 24 KB 的文本头最多也就几百行，超出的部分本来就在"只显示前 24 KB"之外。
        Preview::Text {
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
        Preview::Hex { title, info, rows } => shell(title, info, mono_scroll(rows.into_iter())),
        Preview::Listing {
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
        Preview::Image {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};
    use windfm_core::Attrs;

    fn entry(name: &str, dir: bool, size: u64) -> Entry {
        Entry {
            name: name.into(),
            kind: if dir { EntryKind::Dir } else { EntryKind::File },
            size: (!dir).then_some(size),
            modified: Some(UNIX_EPOCH + Duration::from_secs(1_700_000_000)),
            created: None,
            attrs: Attrs::default(),
        }
    }

    #[test]
    fn 十六进制行按hexdump排布() {
        let line = hex_line(0, b"Hello, world!");
        assert_eq!(
            line,
            "00000000  48 65 6c 6c 6f 2c 20 77  6f 72 6c 64 21          |Hello, world!|"
        );
        // 补空位后 hex 区宽度恒定，满行与残行的 `|` 必须对齐
        let full = hex_line(16, &[0u8; 16]);
        assert_eq!(full.find('|'), line.find('|'));
        assert!(full.starts_with("00000010  00 00"));
    }

    #[test]
    fn 十六进制把不可打印字节写成点() {
        let line = hex_line(0, &[0x00, 0x1f, 0x41, 0x7f, 0xff]);
        assert!(line.ends_with("|..A..|"), "{line}");
    }

    #[test]
    fn 十六进制转储按十六字节分行() {
        let rows = hex_dump(&[0u8; 33]);
        assert_eq!(rows.len(), 3);
        assert!(rows[2].starts_with("00000020  00 "));
        assert!(hex_dump(&[]).is_empty());
    }

    #[test]
    fn 编码识别区分utf8与utf16() {
        assert_eq!(decode_text(b"abc"), Some(("abc".into(), "UTF-8")));
        assert_eq!(
            decode_text("\u{feff}abc".as_bytes()),
            Some(("\u{feff}abc".into(), "UTF-8 BOM"))
        );
        assert_eq!(
            decode_text(&[0xFF, 0xFE, b'a', 0, b'b', 0]),
            Some(("ab".into(), "UTF-16LE"))
        );
        assert_eq!(
            decode_text(&[0xFE, 0xFF, 0, b'a', 0, b'b']),
            Some(("ab".into(), "UTF-16BE"))
        );
        // 裸 NUL 字节只在没有 BOM 时才判二进制
        assert_eq!(decode_text(&[b'a', 0, b'b']), None);
        assert_eq!(decode_text(b""), Some((String::new(), "UTF-8")));
    }

    #[test]
    fn 条目列表目录在前且自然序() {
        let entries = vec![
            entry("file10.txt", false, 2048),
            entry("file2.txt", false, 100),
            entry("zdir", true, 0),
            entry("adir", true, 0),
        ];
        let (rows, more) = build_rows(entries, 10);
        assert_eq!(more, 0);
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["adir", "zdir", "file2.txt", "file10.txt"]);
        assert_eq!(rows[0].size, "<DIR>");
        assert_eq!(rows[3].size, "2.0 KB");
        assert!(rows[0].is_dir && !rows[3].is_dir);
    }

    #[test]
    fn 条目列表按上限截断并报剩余数() {
        let entries: Vec<Entry> = (0..12).map(|i| entry(&format!("f{i}"), false, 1)).collect();
        let (rows, more) = build_rows(entries, 5);
        assert_eq!(rows.len(), 5);
        assert_eq!(more, 7);
        // 截断发生在排序**之后**，留下的必须是自然序的前 5 个
        assert_eq!(rows[4].name, "f4");
    }

    #[test]
    fn 统计只数目录与文件两类() {
        let entries = vec![
            entry("a", true, 0),
            entry("b", false, 1),
            entry("c", false, 1),
            Entry {
                kind: EntryKind::Symlink { to_dir: true },
                ..entry("d", false, 0)
            },
        ];
        assert_eq!(count_kinds(&entries), (2, 2));
    }

    #[test]
    fn 图片扩展名覆盖注册的位图格式() {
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
}
