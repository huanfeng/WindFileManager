//! 快速预览的内容生产：按类型分流到各个 [`Provider`]。
//!
//! # 为什么单独成一个 crate
//!
//! 预览的种类只会越来越多（文本、图片、压缩包、PDF、表格、字体…），而每一种都要
//! 回答同一组问题：这个文件归不归我管、读多少字节够用、拿什么结构描述结果。把它们
//! 塞在界面代码里，结果就是一个越来越长的 `match` 加一堆只被一个分支用到的辅助函数。
//!
//! # 接口为什么长这样
//!
//! 按"**将来能搬到进程外**"的形状设计（wasm 组件、独立进程都可以），即使现在全是
//! 进程内的 trait 对象：
//!
//! - Provider 拿不到 `Vfs`，只拿得到 [`Source`] 上的两个回调（读头部字节、列条目）。
//!   宿主怎么取到这些字节是宿主的事——本地磁盘、压缩包内、将来的网络协议都一样。
//! - 输出是 [`PreviewData`] 这样的**数据**，不是界面元素。渲染成什么样由 UI 侧决定，
//!   provider 不该知道 windui 的存在。
//! - Provider 不做 IO 之外的副作用，也不持有状态：同一个 [`Source`] 进去，同样的
//!   数据出来。
//!
//! 这三条守住了，把某个 provider 挪到沙箱里执行时，要改的只是 [`Registry`] 的派发
//! 方式，provider 本身和它的测试都不用动。

use std::path::{Path, PathBuf};

use windfm_core::Entry;

pub mod audio;
pub mod hex;
pub mod image_meta;
pub mod listing;
pub mod markdown;
pub mod text;

pub use audio::AudioProvider;
pub use hex::HexProvider;
pub use image_meta::ImageProvider;
pub use listing::{ArchiveProvider, DirProvider};
pub use markdown::MarkdownProvider;
pub use text::TextProvider;

/// 预览内容。纯数据——渲染成什么样子是 UI 侧的事。
#[derive(Clone, Debug, PartialEq)]
pub enum PreviewData {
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
        /// 拍摄信息之类的附加属性（相机、光圈、拍摄时间…）。provider 给空表，宿主能从
        /// 系统属性里取到时补上。
        fields: Vec<(String, String)>,
    },
    /// 系统给的缩略图 + 文件属性：视频、Office 文档、PSD、字体、程序……
    /// 内容由宿主侧的 provider 从操作系统取（本 crate 不依赖平台 API）。
    Details {
        title: String,
        info: String,
        /// 编码好的图片（PNG 等），没有缩略图时为 `None`。
        image: Option<ImageBytes>,
        fields: Vec<(String, String)>,
    },
    /// 分页文档（PDF）：前几页的图，加总页数。
    Pages {
        title: String,
        info: String,
        /// 每页一张编码好的图片。
        pages: Vec<ImageBytes>,
        total: u32,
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
    /// Markdown 源码。排版在 UI 侧做（见 `windfm-md`），这里只交文本。
    Markdown {
        title: String,
        info: String,
        source: String,
        truncated: bool,
    },
    /// 音频：信息行 + 标签字段 + 封面。能不能播放由 UI 侧按路径定。
    Audio {
        title: String,
        /// 格式 · 时长 · 码率 · 采样率 · 声道 · 大小
        info: String,
        /// 标签：(名称, 值)，只含有值的。
        fields: Vec<(String, String)>,
        cover: Option<ImageBytes>,
        duration: Option<std::time::Duration>,
    },
    /// 什么都预览不了时的说明（读不出来、太大、格式不认识）。
    Info { title: String, lines: Vec<String> },
}

impl PreviewData {
    pub fn title(&self) -> &str {
        match self {
            PreviewData::Text { title, .. }
            | PreviewData::Image { title, .. }
            | PreviewData::Details { title, .. }
            | PreviewData::Pages { title, .. }
            | PreviewData::Hex { title, .. }
            | PreviewData::Listing { title, .. }
            | PreviewData::Markdown { title, .. }
            | PreviewData::Audio { title, .. }
            | PreviewData::Info { title, .. } => title,
        }
    }
}

/// 目录 / 压缩包列表里的一行。字段都是成品字符串：预览是随光标重建的，
/// 格式化留到渲染阶段等于每次重建都重算一遍。
#[derive(Clone, Debug, PartialEq)]
pub struct ListRow {
    pub name: String,
    /// 目录显示 `<DIR>`，文件显示人类可读大小。
    pub size: String,
    pub time: String,
    pub is_dir: bool,
}

/// 图片字节。自定义 `Debug` 是为了别把几 MB 的像素倒进日志。
#[derive(Clone, PartialEq)]
pub struct ImageBytes(pub Vec<u8>);

impl std::fmt::Debug for ImageBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ImageBytes({} 字节)", self.0.len())
    }
}

/// 图片来源。真实文件交给渲染侧按路径加载（那边按路径缓存，光标来回移动不会反复
/// 解码）；压缩包内的条目磁盘上没有对应文件，只能把解出来的字节直接带上。
#[derive(Clone, Debug, PartialEq)]
pub enum ImageSource {
    File(PathBuf),
    Bytes(ImageBytes),
}

/// 一次预览请求。
///
/// 两个回调是 provider 与外界的**全部**接触面——见模块说明里"为什么长这样"。
pub struct Source<'a> {
    pub path: &'a Path,
    /// 文件名（压缩包内条目就是包内的那一段）。
    pub name: &'a str,
    pub size: u64,
    pub is_dir: bool,
    /// 这个路径指向压缩包**内部**的条目。
    pub in_archive: bool,
    /// 这个路径本身就是一个能进去的压缩包（不是包内条目）；`Some` 时带上格式名。
    pub archive_format: Option<&'a str>,
    /// 读头部：最多 `limit` 字节，返回 (数据, 后面是否还有)。
    pub read_head: &'a dyn Fn(usize) -> std::io::Result<(Vec<u8>, bool)>,
    /// 列出条目。只有目录与压缩包根用得上。
    pub list: &'a dyn Fn() -> std::io::Result<Vec<Entry>>,
}

impl Source<'_> {
    /// 小写扩展名（不含点）。
    pub fn ext(&self) -> String {
        windfm_core::entry::split_ext(self.name)
            .1
            .to_ascii_lowercase()
    }
}

/// 一类内容的预览器。
///
/// 实现者必须是 `Send + Sync`：注册表是全局共享的，而取内容跑在预览工作线程上。
pub trait Provider: Send + Sync {
    /// 稳定 id，出现在日志与将来的插件清单里。
    fn id(&self) -> &'static str;

    /// 这个源归不归我管。
    ///
    /// 只看名字、扩展名、大小这类现成信息，**不要**在这里读文件——注册表会对每个
    /// provider 依次问过来，在这儿读一遍等于把所有 provider 的 IO 都做一遍。
    fn can_handle(&self, src: &Source) -> bool;

    /// 生产预览内容。返回 `None` 表示"我本以为能处理，实际不行"（比如扩展名是 .jpg
    /// 的损坏文件），注册表会继续往后找——这正是 .jpg 坏了会退到十六进制的原因。
    fn preview(&self, src: &Source) -> Option<PreviewData>;
}

/// 按注册顺序派发。顺序即优先级。
pub struct Registry {
    providers: Vec<Box<dyn Provider>>,
}

impl Registry {
    /// 空注册表。测试与将来的"只加载某些插件"用得上。
    pub fn empty() -> Self {
        Self {
            providers: Vec::new(),
        }
    }

    /// 内置的一套，顺序就是优先级。
    ///
    /// 目录与压缩包排在最前：它们按"能不能进去"判定，与内容无关。图片在文本之前，
    /// 否则 SVG（本身就是文本）会被当成源码显示；Markdown 同理要抢在文本前面。
    /// 十六进制垫底，它什么都接得住。
    pub fn builtin() -> Self {
        Self::empty()
            .with(Box::new(DirProvider))
            .with(Box::new(ArchiveProvider))
            .with(Box::new(ImageProvider))
            .with(Box::new(AudioProvider))
            .with(Box::new(MarkdownProvider))
            .with(Box::new(TextProvider))
            .with(Box::new(HexProvider))
    }

    pub fn with(mut self, p: Box<dyn Provider>) -> Self {
        self.providers.push(p);
        self
    }

    /// 插到 id 为 `before` 的那个前面。宿主往内置序列里塞平台相关的 provider
    /// （系统缩略图、PDF）要用：它们得排在文本 / 十六进制之前，否则二进制文件早被
    /// 十六进制接走了。
    ///
    /// 没有这个 id 是写错了（或内置 provider 改了名）：debug 下直接报错——静默放到
    /// 最后的话它会排在十六进制之后，永远轮不到，又没有任何迹象。release 下退回追加。
    pub fn insert_before(mut self, before: &str, p: Box<dyn Provider>) -> Self {
        let at = self.providers.iter().position(|x| x.id() == before);
        debug_assert!(
            at.is_some(),
            "insert_before：没有 id 为 {before:?} 的 provider"
        );
        let at = at.unwrap_or(self.providers.len());
        self.providers.insert(at, p);
        self
    }

    /// 已注册的 provider id，按优先级。
    pub fn ids(&self) -> Vec<&'static str> {
        self.providers.iter().map(|p| p.id()).collect()
    }

    /// 找第一个认领且真做得出来的。全都做不出来时给一句说明，而不是空白。
    pub fn preview(&self, src: &Source) -> PreviewData {
        for p in &self.providers {
            if !p.can_handle(src) {
                continue;
            }
            if let Some(data) = p.preview(src) {
                return data;
            }
        }
        PreviewData::Info {
            title: src.name.to_string(),
            lines: vec!["没有能预览这个文件的方式".into()],
        }
    }
}

impl Default for Registry {
    fn default() -> Self {
        Self::builtin()
    }
}

/// 读头部的常用实现：把 `Read` 读满 `limit` 字节，多读一个字节用来判断"后面还有"。
pub fn read_head(mut r: impl std::io::Read, limit: usize) -> std::io::Result<(Vec<u8>, bool)> {
    let mut buf = vec![0u8; limit.saturating_add(1)];
    let mut n = 0;
    while n < buf.len() {
        let k = r.read(&mut buf[n..])?;
        if k == 0 {
            break;
        }
        n += k;
    }
    let truncated = n > limit;
    buf.truncate(n.min(limit));
    Ok((buf, truncated))
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// 造一个只有字节、没有文件系统的源，供各 provider 的单测使用。
    pub struct Fake {
        pub name: String,
        pub bytes: Vec<u8>,
        pub is_dir: bool,
        pub entries: Vec<Entry>,
        pub in_archive: bool,
        pub archive_format: Option<String>,
    }

    impl Fake {
        pub fn file(name: &str, bytes: &[u8]) -> Self {
            Self {
                name: name.into(),
                bytes: bytes.to_vec(),
                is_dir: false,
                entries: Vec::new(),
                in_archive: false,
                archive_format: None,
            }
        }

        pub fn dir(name: &str, entries: Vec<Entry>) -> Self {
            Self {
                name: name.into(),
                bytes: Vec::new(),
                is_dir: true,
                entries,
                in_archive: false,
                archive_format: None,
            }
        }

        /// 用这个源跑一次注册表 / provider。
        pub fn with<R>(&self, f: impl FnOnce(&Source) -> R) -> R {
            let read = |limit: usize| read_head(&self.bytes[..], limit);
            let list = || Ok(self.entries.clone());
            let src = Source {
                path: Path::new(&self.name),
                name: &self.name,
                size: self.bytes.len() as u64,
                is_dir: self.is_dir,
                in_archive: self.in_archive,
                archive_format: self.archive_format.as_deref(),
                read_head: &read,
                list: &list,
            };
            f(&src)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::Fake;
    use super::*;

    #[test]
    fn 内置注册表的优先级() {
        // 顺序即优先级，改动它会改变"同一个文件被谁接走"，所以钉死在测试里
        assert_eq!(
            Registry::builtin().ids(),
            ["dir", "archive", "image", "audio", "markdown", "text", "hex"]
        );
    }

    #[test]
    fn 宿主的provider能插到指定位置前() {
        struct P(&'static str);
        impl Provider for P {
            fn id(&self) -> &'static str {
                self.0
            }
            fn can_handle(&self, _: &Source) -> bool {
                false
            }
            fn preview(&self, _: &Source) -> Option<PreviewData> {
                None
            }
        }
        let r = Registry::builtin().insert_before("text", Box::new(P("pdf")));
        assert_eq!(
            r.ids(),
            ["dir", "archive", "image", "audio", "markdown", "pdf", "text", "hex"]
        );
    }

    #[test]
    #[should_panic(expected = "insert_before")]
    #[cfg(debug_assertions)]
    fn 插到不存在的id前在debug下报错() {
        let _ = Registry::builtin().insert_before("no-such", Box::new(TextProvider));
    }

    #[test]
    fn 文本走文本预览() {
        let f = Fake::file("a.txt", b"hello\nworld\n");
        let data = f.with(|s| Registry::builtin().preview(s));
        assert!(
            matches!(&data, PreviewData::Text { body, .. } if body.contains("hello")),
            "{data:?}"
        );
    }

    #[test]
    fn 二进制退到十六进制() {
        let f = Fake::file("a.bin", &[0x00, 0x01, 0x02, 0xff]);
        let data = f.with(|s| Registry::builtin().preview(s));
        assert!(matches!(data, PreviewData::Hex { .. }), "{data:?}");
    }

    #[test]
    fn 扩展名是图片但内容不是_退到别的预览而不是空白() {
        // 认领了却做不出来时要继续往后找，这是 can_handle 与 preview 分成两步的意义
        let f = Fake::file("broken.jpg", b"this is not a jpeg at all");
        let data = f.with(|s| Registry::builtin().preview(s));
        assert!(
            matches!(data, PreviewData::Text { .. } | PreviewData::Hex { .. }),
            "坏图应当退到文本 / 十六进制：{data:?}"
        );
    }

    #[test]
    fn 空注册表也给得出说明而不是空白() {
        let f = Fake::file("a.txt", b"x");
        let data = f.with(|s| Registry::empty().preview(s));
        assert!(matches!(data, PreviewData::Info { .. }), "{data:?}");
    }

    #[test]
    fn 读头部会报告后面还有内容() {
        let data = b"0123456789";
        let (buf, more) = read_head(&data[..], 4).unwrap();
        assert_eq!(buf, b"0123");
        assert!(more);
        let (buf, more) = read_head(&data[..], 10).unwrap();
        assert_eq!(buf.len(), 10);
        assert!(!more, "正好读完不算还有");
        let (buf, more) = read_head(&data[..], 99).unwrap();
        assert_eq!(buf.len(), 10);
        assert!(!more);
    }
}
