//! 轻量 Markdown 渲染：把 Markdown 源码翻成一串 windui 富文本块。
//!
//! # 为什么不是 HTML / WebView
//!
//! 文件管理器里的 Markdown 预览是"扫一眼 README 写了什么"，不是排版工具：要的是快、
//! 能选中复制、跟着主题走。windui 的富文本控件这几样都现成，缺的只是一层翻译——
//! 这个 crate 就是那一层，不依赖 WindFM 的其他部分，别的 windui 程序也能拿去用。
//!
//! # 输出为什么是一串块而不是一篇 RichDoc
//!
//! 富文本里没有表格。拿等宽字体补空格去凑，遇到中文就散：等宽字体多半不带中文字形，
//! 回退字体里一个汉字并不正好两格宽。所以表格单独成块（[`MdBlock::Table`]），每格是
//! 一个 [`Para`]（格内的粗体、代码、链接照样保留），由宿主排成真正的网格；其余内容
//! 照常排进 [`RichDoc`]。宿主把这些块挂进同一个 `SelectionScope`，划选、复制照样
//! 跨块连成一片。
//!
//! # 支持到哪
//!
//! 标题、段落、粗体 / 斜体 / 删除线、行内代码、代码块、有序 / 无序 / 任务列表（可嵌套）、
//! 引用（可嵌套）、分隔线、链接、表格、脚注。**图片**显示成"[图片: 说明]"链接，点了
//! 由宿主决定怎么打开。
//!
//! 链接与图片都是带 id 的可点击片段：id 是 [`LINK_PREFIX`] / [`IMAGE_PREFIX`] 加地址，
//! 宿主在 `on_span_click` 里用 [`parse_link_id`] 拆开。

use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use windui::geometry::Color;
use windui::ui::rich::{Para, RichColor, RichDoc, SpanStyle};

/// 链接片段的 id 前缀。
pub const LINK_PREFIX: &str = "link:";
/// 图片片段的 id 前缀。
pub const IMAGE_PREFIX: &str = "image:";

/// 被点中的片段是什么。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkTarget<'a> {
    Link(&'a str),
    Image(&'a str),
}

/// 把 `on_span_click` 拿到的 id 拆回链接 / 图片地址；不是本 crate 产生的 id 返回 `None`。
pub fn parse_link_id(id: &str) -> Option<LinkTarget<'_>> {
    if let Some(u) = id.strip_prefix(LINK_PREFIX) {
        Some(LinkTarget::Link(u))
    } else {
        id.strip_prefix(IMAGE_PREFIX).map(LinkTarget::Image)
    }
}

/// 排版参数。颜色由宿主按当前主题给：富文本的颜色角色里没有"浅底"这一档，
/// 代码底色只能是定值，换主题时宿主重建一次即可。
#[derive(Clone, Debug)]
pub struct MdStyle {
    /// 正文字号。
    pub size: f32,
    /// 代码用的等宽字体。
    pub mono: String,
    /// 行内代码与代码块的底色。
    pub code_bg: Color,
}

impl Default for MdStyle {
    fn default() -> Self {
        Self {
            size: 13.0,
            mono: "Consolas".into(),
            code_bg: Color::rgb(0xF0, 0xF1, 0xF3),
        }
    }
}

/// 渲染结果的一块。
#[derive(Clone)]
pub enum MdBlock {
    Rich(RichDoc),
    Table(MdTable),
}

/// 一张表。各行格数可能不齐（GFM 允许），宿主按 `aligns.len()` 补齐即可。
#[derive(Clone)]
pub struct MdTable {
    pub aligns: Vec<CellAlign>,
    pub head: Vec<Para>,
    pub rows: Vec<Vec<Para>>,
}

/// 列对齐。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellAlign {
    Left,
    Center,
    Right,
}

impl MdBlock {
    /// 纯文本（复制、测试用）：表格一行一行、格间用制表符。
    pub fn plain_text(&self) -> String {
        match self {
            MdBlock::Rich(d) => d.plain_text(),
            MdBlock::Table(t) => {
                let cell = |p: &Para| RichDoc::new().para(p.clone()).plain_text();
                let line = |r: &Vec<Para>| r.iter().map(cell).collect::<Vec<_>>().join("\t");
                std::iter::once(&t.head)
                    .chain(t.rows.iter())
                    .map(line)
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
    }
}

/// 富文本类型没有 `Debug`，按纯文本打印：日志与测试失败时看的就是内容。
impl std::fmt::Debug for MdBlock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MdBlock::Rich(_) => write!(f, "Rich({:?})", self.plain_text()),
            MdBlock::Table(_) => write!(f, "Table({:?})", self.plain_text()),
        }
    }
}

/// 列表每深一层、引用每深一层的缩进（逻辑 px）。
const LIST_INDENT: i32 = 20;
const QUOTE_INDENT: i32 = 14;

/// 渲染。
pub fn render(src: &str, style: &MdStyle) -> Vec<MdBlock> {
    let opts = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES;
    let mut r = Renderer::new(style);
    for ev in Parser::new_ext(src, opts) {
        r.event(ev);
    }
    r.finish()
}

/// 一层列表：有序列表记着下一个编号。
struct ListLevel {
    next: Option<u64>,
}

/// 正在收集的表格。
struct Table {
    aligns: Vec<CellAlign>,
    head: Vec<Para>,
    rows: Vec<Vec<Para>>,
    in_head: bool,
}

struct Renderer<'s> {
    style: &'s MdStyle,
    blocks: Vec<MdBlock>,
    doc: RichDoc,
    /// `doc` 里已有几块：表格前要把它收进 `blocks`，空的就不收。
    doc_blocks: usize,
    /// 正在拼的段落。块级事件结束时落进 `doc`（在表格格子里时落进格子）。
    para: Option<Para>,
    /// 当前段的段首缩进与悬挂缩进（列表项的编号悬在外面）。
    para_indent: (i32, Option<i32>),
    para_spacing: Option<i32>,
    // 行内样式状态
    strong: u32,
    emphasis: u32,
    strike: u32,
    heading: Option<HeadingLevel>,
    link: Option<String>,
    /// 图片的说明文字在 Start/End 之间以 Text 事件到来，攒齐再出一个片段。
    image: Option<(String, String)>,
    // 块级状态
    quote: i32,
    lists: Vec<ListLevel>,
    /// 列表项刚开始、编号还没贴到段首。
    pending_marker: Option<String>,
    code: Option<String>,
    table: Option<Table>,
    in_cell: bool,
}

impl<'s> Renderer<'s> {
    fn new(style: &'s MdStyle) -> Self {
        Self {
            style,
            blocks: Vec::new(),
            doc: RichDoc::new(),
            doc_blocks: 0,
            para: None,
            para_indent: (0, None),
            para_spacing: None,
            strong: 0,
            emphasis: 0,
            strike: 0,
            heading: None,
            link: None,
            image: None,
            quote: 0,
            lists: Vec::new(),
            pending_marker: None,
            code: None,
            table: None,
            in_cell: false,
        }
    }

    /// 当前块的缩进基线：引用与列表各自累加。表格格子自成一格，不缩进。
    fn base_indent(&self) -> i32 {
        if self.in_cell {
            return 0;
        }
        self.quote * QUOTE_INDENT + self.lists.len() as i32 * LIST_INDENT
    }

    fn text_style(&self) -> SpanStyle {
        let mut s = SpanStyle::new().size(self.style.size);
        if let Some(h) = self.heading {
            let (scale, weight) = match h {
                HeadingLevel::H1 => (1.6, 700),
                HeadingLevel::H2 => (1.35, 700),
                HeadingLevel::H3 => (1.18, 700),
                HeadingLevel::H4 => (1.06, 700),
                _ => (1.0, 600),
            };
            s = s.size(self.style.size * scale).weight(weight);
        }
        if self.strong > 0 || (self.in_cell && self.table.as_ref().is_some_and(|t| t.in_head)) {
            s = s.bold();
        }
        if self.emphasis > 0 {
            s = s.italic();
        }
        if self.strike > 0 {
            s = s.strike();
        }
        if self.quote > 0 {
            s = s.fg(RichColor::Muted);
        }
        s
    }

    fn code_style(&self) -> SpanStyle {
        SpanStyle::new()
            .family(self.style.mono.clone())
            .size(self.style.size * 0.92)
            .bg(self.style.code_bg)
    }

    /// 拿出当前段落（没有就按当前块状态开一个），调用方加完片段再放回去。
    /// 拿出来而不是借用：`Para` 的 builder 按值消费，借用的话每加一段都得整段克隆一次。
    fn take_para(&mut self) -> Para {
        if let Some(p) = self.para.take() {
            return p;
        }
        let base = self.base_indent();
        let mut p = Para::new();
        let mut indent = (base, None);
        if let Some(m) = self.pending_marker.take() {
            // 编号悬在缩进基线左边一格：续行与正文首字对齐，而不是与编号对齐
            indent = (base - LIST_INDENT + 4, Some(base));
            p = p.span(
                m,
                SpanStyle::new().size(self.style.size).fg(RichColor::Muted),
            );
        }
        if self.quote > 0 && !self.in_cell {
            // 引用段首一道竖条：只靠缩进和淡色，和普通段落分不太开
            p = p.span(
                "▎",
                SpanStyle::new().size(self.style.size).fg(RichColor::Accent),
            );
        }
        self.para_indent = indent;
        p
    }

    fn push_text(&mut self, text: &str) {
        if let Some(code) = self.code.as_mut() {
            code.push_str(text);
            return;
        }
        if let Some((alt, _)) = self.image.as_mut() {
            alt.push_str(text);
            return;
        }
        let style = self.text_style();
        let p = self.take_para();
        self.para = Some(match &self.link {
            Some(url) => p.span_id(
                format!("{LINK_PREFIX}{url}"),
                text,
                style.fg(RichColor::Accent).underline(),
            ),
            None => p.span(text, style),
        });
    }

    fn push_span(&mut self, text: &str, style: SpanStyle) {
        let p = self.take_para();
        self.para = Some(p.span(text, style));
    }

    /// 把正在拼的段落落进文档。表格格子里不落：格子的段落要等格子结束时整个取走。
    fn flush(&mut self) {
        if self.in_cell {
            return;
        }
        if let Some(mut p) = self.para.take() {
            let (indent, hanging) = self.para_indent;
            p = p.indent(indent.max(0));
            if let Some(h) = hanging {
                p = p.hanging(h.max(0));
            }
            if let Some(sp) = self.para_spacing.take() {
                p = p.spacing_before(sp);
            }
            self.doc = std::mem::take(&mut self.doc).para(p);
            self.doc_blocks += 1;
        }
    }

    fn divider(&mut self) {
        self.doc = std::mem::take(&mut self.doc).divider();
        self.doc_blocks += 1;
    }

    /// 已排好的富文本收成一块（表格之前、全文结束时）。
    fn close_doc(&mut self) {
        self.flush();
        if self.doc_blocks > 0 {
            self.blocks
                .push(MdBlock::Rich(std::mem::take(&mut self.doc)));
            self.doc_blocks = 0;
        }
    }

    fn event(&mut self, ev: Event) {
        match ev {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(t) => self.push_text(&t),
            Event::Code(t) | Event::InlineMath(t) | Event::DisplayMath(t) => {
                let s = self.code_style();
                self.push_span(&t, s);
            }
            Event::Html(t) | Event::InlineHtml(t) => {
                // 不解释 HTML，原样淡色给出：README 里常见的 <img>、<br> 起码看得出是什么
                let s = SpanStyle::new()
                    .size(self.style.size * 0.92)
                    .fg(RichColor::Muted);
                let t = t.trim_end_matches('\n');
                if !t.is_empty() {
                    self.push_span(t, s);
                }
            }
            Event::SoftBreak => self.push_text(" "),
            Event::HardBreak => {
                if self.in_cell {
                    self.push_text(" ");
                } else {
                    self.flush();
                }
            }
            Event::Rule => {
                self.flush();
                self.divider();
            }
            Event::TaskListMarker(done) => {
                // 勾选框顶替列表圆点（GitHub 也是这样），不然一行前面挂着两个记号
                let mark = if done { "☑ " } else { "☐ " };
                if self.para.is_none() && self.pending_marker.is_some() {
                    self.pending_marker = Some(mark.into());
                    let p = self.take_para();
                    self.para = Some(p);
                } else {
                    let s = SpanStyle::new().size(self.style.size).fg(RichColor::Muted);
                    self.push_span(mark, s);
                }
            }
            Event::FootnoteReference(name) => {
                let s = SpanStyle::new()
                    .size(self.style.size * 0.8)
                    .fg(RichColor::Accent);
                self.push_span(&format!("[{name}]"), s);
            }
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph => {}
            Tag::Heading { level, .. } => {
                self.flush();
                self.heading = Some(level);
                self.para_spacing = Some(match level {
                    HeadingLevel::H1 | HeadingLevel::H2 => 16,
                    _ => 12,
                });
            }
            Tag::BlockQuote(_) => {
                self.flush();
                self.quote += 1;
            }
            Tag::CodeBlock(kind) => {
                self.flush();
                self.code = Some(String::new());
                if let CodeBlockKind::Fenced(lang) = kind {
                    let lang = lang.split_whitespace().next().unwrap_or("");
                    if !lang.is_empty() {
                        // 语言名放在代码块上方一行小字，相当于代码块的标题
                        let s = SpanStyle::new()
                            .size(self.style.size * 0.8)
                            .fg(RichColor::Muted);
                        self.push_span(lang, s);
                        self.flush();
                    }
                }
            }
            Tag::HtmlBlock => self.flush(),
            Tag::List(start) => {
                self.flush();
                self.lists.push(ListLevel { next: start });
            }
            Tag::Item => {
                self.flush();
                let depth = self.lists.len();
                let marker = match self.lists.last_mut() {
                    Some(ListLevel { next: Some(n) }) => {
                        let m = format!("{n}. ");
                        *n += 1;
                        m
                    }
                    // 层级越深换个符号，像大多数渲染器那样
                    _ => match depth {
                        0 | 1 => "• ".into(),
                        2 => "◦ ".into(),
                        _ => "▪ ".into(),
                    },
                };
                self.pending_marker = Some(marker);
            }
            Tag::FootnoteDefinition(name) => {
                self.flush();
                let s = SpanStyle::new()
                    .size(self.style.size * 0.85)
                    .fg(RichColor::Muted);
                self.push_span(&format!("[{name}] "), s);
            }
            Tag::Table(aligns) => {
                self.close_doc();
                // 列表项里一上来就是表格：编号不该跑进第一个表头格里
                self.pending_marker = None;
                self.table = Some(Table {
                    aligns: aligns
                        .iter()
                        .map(|a| match a {
                            Alignment::Center => CellAlign::Center,
                            Alignment::Right => CellAlign::Right,
                            _ => CellAlign::Left,
                        })
                        .collect(),
                    head: Vec::new(),
                    rows: Vec::new(),
                    in_head: false,
                });
            }
            Tag::TableHead => {
                if let Some(t) = self.table.as_mut() {
                    t.in_head = true;
                }
            }
            Tag::TableRow => {
                if let Some(t) = self.table.as_mut() {
                    t.rows.push(Vec::new());
                }
            }
            Tag::TableCell => {
                self.in_cell = true;
                self.para = None;
            }
            Tag::Emphasis => self.emphasis += 1,
            Tag::Strong => self.strong += 1,
            Tag::Strikethrough => self.strike += 1,
            Tag::Link { dest_url, .. } => self.link = Some(dest_url.to_string()),
            Tag::Image { dest_url, .. } => self.image = Some((String::new(), dest_url.to_string())),
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => self.flush(),
            TagEnd::Heading(level) => {
                self.flush();
                self.heading = None;
                // 空标题（单独一个 `#`）没出段落，间距要在这里作废，不然落到下一段头上
                self.para_spacing = None;
                // 一、二级标题下面画一道线，和 GitHub 的观感一致，长文档里好找段落
                if matches!(level, HeadingLevel::H1 | HeadingLevel::H2) {
                    self.divider();
                }
            }
            TagEnd::BlockQuote(_) => {
                self.flush();
                self.quote = (self.quote - 1).max(0);
            }
            TagEnd::CodeBlock => {
                let code = self.code.take().unwrap_or_default();
                let s = self.code_style();
                let code = code.strip_suffix('\n').unwrap_or(&code);
                // 等宽字体一格多宽：Consolas 一类的字宽约 0.55em
                let cell = self.style.size * 0.92 * 0.55;
                for line in code.split('\n') {
                    let (cols, body) = split_indent(line);
                    // 空行给一个空格撑住行高
                    self.push_span(if body.is_empty() { " " } else { body }, s.clone());
                    self.para_indent.0 += 8 + (cols as f32 * cell).round() as i32;
                    self.flush();
                    self.para_spacing = Some(0);
                }
                self.para_spacing = None;
            }
            TagEnd::HtmlBlock => self.flush(),
            TagEnd::List(_) => {
                self.flush();
                self.lists.pop();
            }
            TagEnd::Item => {
                self.flush();
                self.pending_marker = None;
            }
            TagEnd::FootnoteDefinition => self.flush(),
            TagEnd::Table => {
                if let Some(t) = self.table.take() {
                    self.blocks.push(MdBlock::Table(MdTable {
                        aligns: t.aligns,
                        head: t.head,
                        rows: t.rows,
                    }));
                }
            }
            TagEnd::TableHead => {
                if let Some(t) = self.table.as_mut() {
                    t.in_head = false;
                }
            }
            TagEnd::TableRow => {}
            TagEnd::TableCell => {
                self.in_cell = false;
                let cell = self.para.take().unwrap_or_default();
                if let Some(t) = self.table.as_mut() {
                    if t.in_head {
                        t.head.push(cell);
                    } else if let Some(row) = t.rows.last_mut() {
                        row.push(cell);
                    }
                }
            }
            TagEnd::Emphasis => self.emphasis = self.emphasis.saturating_sub(1),
            TagEnd::Strong => self.strong = self.strong.saturating_sub(1),
            TagEnd::Strikethrough => self.strike = self.strike.saturating_sub(1),
            TagEnd::Link => self.link = None,
            TagEnd::Image => {
                if let Some((alt, url)) = self.image.take() {
                    let label = if alt.trim().is_empty() {
                        "[图片]".to_string()
                    } else {
                        format!("[图片: {}]", alt.trim())
                    };
                    let style = self.text_style().fg(RichColor::Accent);
                    // 链接里的图片（README 顶上那排徽章 `[![ci](badge.svg)](actions)`）：
                    // 点了要去的是链接，不是那张徽章图
                    let id = image_span_id(self.link.as_deref(), &url);
                    let p = self.take_para();
                    self.para = Some(p.span_id(id, label, style));
                }
            }
            _ => {}
        }
    }

    fn finish(mut self) -> Vec<MdBlock> {
        self.close_doc();
        self.blocks
    }
}

/// 图片片段的 id：在链接里就走链接，否则是图片本身。
fn image_span_id(link: Option<&str>, img: &str) -> String {
    match link {
        Some(href) => format!("{LINK_PREFIX}{href}"),
        None => format!("{IMAGE_PREFIX}{img}"),
    }
}

/// 代码行拆成 (行首空白占几列, 其余部分)，制表符按四列。
///
/// 缩进改用段落缩进来表达，而不是留在文字里：富文本排版把行首空白当作可丢弃的
/// （自动折行后的续行不该顶着一串空格开头），连不折行空格也算空白一并丢掉。
fn split_indent(line: &str) -> (usize, &str) {
    let body = line.trim_start_matches([' ', '\t']);
    let lead = &line[..line.len() - body.len()];
    let cols = lead.chars().map(|c| if c == '\t' { 4 } else { 1 }).sum();
    (cols, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(src: &str) -> String {
        render(src, &MdStyle::default())
            .iter()
            .map(MdBlock::plain_text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn 标题段落与强调都成了文字() {
        let t = plain("# 标题\n\n一段 **粗** 和 *斜* 文字。\n");
        assert!(t.contains("标题"), "{t}");
        assert!(t.contains("一段 粗 和 斜 文字。"), "{t}");
    }

    #[test]
    fn 列表带编号与圆点且可嵌套() {
        let t = plain("1. 一\n2. 二\n   - 子项\n");
        assert!(t.contains("1. 一"), "{t}");
        assert!(t.contains("2. 二"), "{t}");
        assert!(t.contains("◦ 子项"), "嵌套的圆点换符号：{t}");
    }

    #[test]
    fn 任务列表显示勾选框() {
        let t = plain("- [x] 完成\n- [ ] 未完成\n");
        assert!(t.contains("☑ 完成") && t.contains("☐ 未完成"), "{t}");
        assert!(!t.contains('•'), "勾选框顶替圆点，不该两个都在：{t}");
    }

    #[test]
    fn 代码块逐行成段_缩进按列数拆出() {
        let t = plain("```rust\nfn main() {\n    run();\n}\n```\n");
        assert!(t.contains("rust"), "语言名作标题：{t}");
        assert!(t.contains("fn main() {\nrun();\n}"), "{t:?}");
        assert_eq!(split_indent("    run();"), (4, "run();"));
        assert_eq!(split_indent("\t go();"), (5, "go();"), "制表符按四列");
        assert_eq!(split_indent(""), (0, ""));
        assert_eq!(split_indent("x"), (0, "x"));
    }

    #[test]
    fn 表格单独成块_格子保留_前后文字各成一块() {
        let blocks = render(
            "前文\n\n| 名 | 大小 |\n|---|--:|\n| **中文** | 1 |\n| x | 22 |\n\n后文\n",
            &MdStyle::default(),
        );
        assert_eq!(blocks.len(), 3, "{blocks:?}");
        assert!(matches!(&blocks[0], MdBlock::Rich(d) if d.plain_text().contains("前文")));
        assert!(matches!(&blocks[2], MdBlock::Rich(d) if d.plain_text().contains("后文")));
        let MdBlock::Table(t) = &blocks[1] else {
            panic!("中间应当是表格");
        };
        assert_eq!(t.aligns, [CellAlign::Left, CellAlign::Right]);
        assert_eq!(t.head.len(), 2);
        assert_eq!(t.rows.len(), 2);
        assert_eq!(blocks[1].plain_text(), "名\t大小\n中文\t1\nx\t22");
    }

    #[test]
    fn 链接与图片的id能拆回地址() {
        assert_eq!(
            parse_link_id("link:https://a.b/c"),
            Some(LinkTarget::Link("https://a.b/c"))
        );
        assert_eq!(
            parse_link_id("image:img/x.png"),
            Some(LinkTarget::Image("img/x.png"))
        );
        assert_eq!(parse_link_id("别的"), None);
        let t = plain("看 [这里](https://x.y) 和 ![logo](a.png)\n");
        assert!(t.contains("这里") && t.contains("[图片: logo]"), "{t}");
    }

    #[test]
    fn 链接里的图片点了走链接() {
        let blocks = render(
            "[![ci](badge.svg)](https://ci.example)
",
            &MdStyle::default(),
        );
        let MdBlock::Rich(doc) = &blocks[0] else {
            panic!("应当是富文本");
        };
        assert!(doc.plain_text().contains("[图片: ci]"));
        // 片段 id 不对外公开，选 id 的规则单独钉住
        assert_eq!(
            parse_link_id(&image_span_id(Some("https://ci.example"), "badge.svg")),
            Some(LinkTarget::Link("https://ci.example"))
        );
        assert_eq!(
            parse_link_id(&image_span_id(None, "a.png")),
            Some(LinkTarget::Image("a.png"))
        );
    }

    #[test]
    fn 列表项以表格开头_编号不进表格() {
        let blocks = render(
            "- | a | b |
  |---|---|
  | 1 | 2 |
",
            &MdStyle::default(),
        );
        let MdBlock::Table(t) = blocks
            .iter()
            .find(|b| matches!(b, MdBlock::Table(_)))
            .expect("应当解析出表格")
        else {
            unreachable!()
        };
        let head = MdBlock::Table(t.clone()).plain_text();
        assert!(head.starts_with("a	b"), "编号不该跑进表头：{head:?}");
    }

    #[test]
    fn 引用与分隔线不丢内容() {
        let t = plain("> 引用的话\n\n---\n\n后文\n");
        assert!(t.contains("引用的话") && t.contains("后文"), "{t}");
    }
}
