//! 文件面板：自绘表头（`Header`）与正文（`Body`）。
//!
//! 为什么自绘而不用 windui 的 `table_virtual`：TC 的面板语义——光标与标记独立、右键
//! 标记、像素级列宽拖拽、按名字保持标记——与表格控件"每行一棵节点树 + 首列复选框"
//! 的模型不兼容。正文放在 windui `scroll` 容器里，`measure` 报出总高，`paint` 只画
//! `cull_rect` 内的行；滚动条、滚轮、惯性、拖拽捕获全部复用框架。

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use windui::core::{EventCtx, Layout, Widget};
use windui::event::{CursorShape, Event, Key, MouseButton, PointerKind};
use windui::geometry::{Color, Point, Rect, Size};
use windui::render::image::Fit;
use windui::render::{Canvas, Paint};
use windui::spec::Align;
use windui::style::Style;
use windui::text::{TextEngine, TextStyle};

use windfm_core::format::{format_size, format_time};
use windfm_core::{name_matches, Command, Entry, SelectionMode, SortKey, SortOrder};
use windfm_shell::IconKey;

use crate::app::{AppCtx, PREVIEW_PANE};
use crate::commands;

// 行高与视图几何都归 `view` 模块管；这里 re-export 是为了不动 tree.rs 等处的引用。
pub use crate::view::ROW_H;
use crate::view::{Grid, ViewMode};
pub const HEADER_H: i32 = 26;
const ICON: i32 = 16;
const PAD: i32 = 6;
/// 单元格文字的左右缩进（给借用 [`draw_cell_text_styled`] 的地方对齐用）。
pub(crate) const CELL_PAD: i32 = PAD;
const FONT: f32 = 13.0;
/// 表头列边界的可抓取半宽。
const BORDER_GRAB: i32 = 4;
const MIN_COL_W: i32 = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnId {
    Name,
    Ext,
    Size,
    Modified,
}

impl ColumnId {
    pub const ALL: &'static [ColumnId] = &[
        ColumnId::Name,
        ColumnId::Ext,
        ColumnId::Size,
        ColumnId::Modified,
    ];

    pub fn id(self) -> &'static str {
        match self {
            ColumnId::Name => "name",
            ColumnId::Ext => "ext",
            ColumnId::Size => "size",
            ColumnId::Modified => "modified",
        }
    }

    pub fn from_id(s: &str) -> Option<ColumnId> {
        ColumnId::ALL.iter().copied().find(|c| c.id() == s)
    }

    pub fn title(self) -> &'static str {
        match self {
            ColumnId::Name => "名称",
            ColumnId::Ext => "扩展名",
            ColumnId::Size => "大小",
            ColumnId::Modified => "修改时间",
        }
    }

    pub fn default_width(self) -> i32 {
        match self {
            ColumnId::Name => 0, // 填满剩余
            ColumnId::Ext => 56,
            ColumnId::Size => 96,
            ColumnId::Modified => 128,
        }
    }

    pub fn sort_key(self) -> SortKey {
        match self {
            ColumnId::Name => SortKey::Name,
            ColumnId::Ext => SortKey::Ext,
            ColumnId::Size => SortKey::Size,
            ColumnId::Modified => SortKey::Modified,
        }
    }

    pub fn right_aligned(self) -> bool {
        matches!(self, ColumnId::Size)
    }
}

#[derive(Clone, Debug)]
pub struct Column {
    pub id: ColumnId,
    /// 逻辑 px；名称列为 0 表示填满剩余宽度。
    pub width: i32,
}

impl Column {
    pub fn defaults() -> Vec<Column> {
        ColumnId::ALL
            .iter()
            .map(|&id| Column {
                id,
                width: id.default_width(),
            })
            .collect()
    }

    pub fn from_session(widths: &[(String, i32)], visible: &[String]) -> Vec<Column> {
        let mut cols = Column::defaults();
        for (id, w) in widths {
            if let Some(c) = ColumnId::from_id(id) {
                if c != ColumnId::Name {
                    if let Some(col) = cols.iter_mut().find(|x| x.id == c) {
                        col.width = (*w).max(MIN_COL_W);
                    }
                }
            }
        }
        if !visible.is_empty() {
            let keep: Vec<ColumnId> = visible
                .iter()
                .filter_map(|s| ColumnId::from_id(s))
                .collect();
            cols.retain(|c| c.id == ColumnId::Name || keep.contains(&c.id));
        }
        cols
    }
}

/// 各列的 (id, x, w)。名称列吃掉剩余宽度，最少 80。
pub fn column_rects(columns: &[Column], x0: i32, total_w: i32) -> Vec<(ColumnId, i32, i32)> {
    let fixed: i32 = columns
        .iter()
        .filter(|c| c.id != ColumnId::Name)
        .map(|c| c.width)
        .sum();
    let name_w = (total_w - fixed).max(80);
    let mut x = x0;
    let mut out = Vec::with_capacity(columns.len());
    for c in columns {
        let w = if c.id == ColumnId::Name {
            name_w
        } else {
            c.width
        };
        out.push((c.id, x, w));
        x += w;
    }
    out
}

fn text_style() -> TextStyle<'static> {
    TextStyle::new(FONT)
}

/// 在 `cell` 内画**一行**文字，放不下的截断加省略号。
///
/// 文字引擎按矩形宽度自动折行，直接把单元格矩形交给它，长文件名就会折成两行、
/// 挤出行高。这里给它一个远宽于单元格的排版矩形（对齐端贴着单元格边）让它永远排成
/// 一行，再用裁剪矩形挡住溢出；超宽的先按字符二分找能放下的前缀。
fn draw_cell_text(canvas: &mut dyn Canvas, cell: Rect, text: &str, color: Color, align: Align) {
    draw_cell_text_styled(canvas, cell, text, color, align, &text_style());
}

/// 同 [`draw_cell_text`]，字体样式由调用方给（表头用小半号字）。
///
/// 文字在 `cell` 里左右各缩进 [`CELL_PAD`]。目录树也借它画单行截断的名字。
pub(crate) fn draw_cell_text_styled(
    canvas: &mut dyn Canvas,
    cell: Rect,
    text: &str,
    color: Color,
    align: Align,
    ts: &TextStyle<'_>,
) {
    if text.is_empty() || cell.w <= 0 {
        return;
    }
    let inner = Rect::new(cell.x + PAD, cell.y, (cell.w - PAD * 2).max(0), cell.h);
    let shown;
    let text = if canvas.measure_text(text, ts).w <= inner.w {
        text
    } else {
        shown = ellipsize(text, inner.w, |s| canvas.measure_text(s, ts).w);
        shown.as_str()
    };
    // 居中要先知道文字多宽；另外两种对齐不必测量，省一次引擎调用
    let tw = if align == Align::Center {
        canvas.measure_text(text, ts).w
    } else {
        0
    };
    let (line, engine_align) = line_rect(inner, tw, align);
    canvas.save();
    canvas.clip_rect(inner);
    canvas.draw_text(text, line, color, engine_align, ts);
    canvas.restore();
}

/// 排版矩形，以及**交给引擎的**对齐方式。
///
/// 引擎是在排版矩形内部按 align 摆文字的，而这个矩形宽 [`WIDE`]（故意给的，见
/// [`draw_cell_text`]：为了让它永不折行）。三种对齐因此各走各的路：
///
/// - `Start`：矩形左沿贴单元格左沿，引擎左对齐。
/// - `End`：矩形**右**沿贴单元格右沿，引擎右对齐——两头都对上，文字正好落在右边。
/// - `Center`：引擎会把文字居中到这个三万像素宽的矩形中间去，也就是屏幕之外。
///   只有它要自己算起点，再按 `Start` 交出去。
///
/// 把三种都"统一"成平移矩形 + Start 是错的：`End` 的矩形左沿在负三万像素处，
/// 左对齐就是画到那儿去。症状是右对齐的列（大小）整列空白——而左对齐的列一切正常，
/// 很容易看不出来。
///
/// `text_w` 只有 `Center` 用得上，另外两种传 0 即可。
fn line_rect(inner: Rect, text_w: i32, align: Align) -> (Rect, Align) {
    match align {
        Align::End => (
            Rect::new(inner.x + inner.w - WIDE, inner.y, WIDE, inner.h),
            Align::End,
        ),
        Align::Center => (
            Rect::new(
                inner.x + ((inner.w - text_w) / 2).max(0),
                inner.y,
                WIDE,
                inner.h,
            ),
            Align::Start,
        ),
        _ => (Rect::new(inner.x, inner.y, WIDE, inner.h), Align::Start),
    }
}

/// 排版矩形的宽度：远宽于单元格，逼着文字引擎排成一行。
const WIDE: i32 = 1 << 16;

/// 把 `text` 截到 `max_w` 内并补省略号：按字符边界二分找最长能放下的前缀。
/// `measure` 返回一段文字的宽度；每次候选串都进引擎的测量缓存，同一行下一帧只剩查表。
/// 能放进 `max_w` 的最长前缀（按字符数）。二分，与 [`ellipsize`] 同一套路但不加省略号。
fn fit_prefix(text: &str, max_w: i32, mut measure: impl FnMut(&str) -> i32) -> usize {
    let ends: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    let (mut lo, mut hi) = (0usize, ends.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let end = ends.get(mid).copied().unwrap_or(text.len());
        if measure(&text[..end]) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

/// 图标模式的名字：最多两行，居中，放不下的第二行加省略号。
///
/// 两行而不是一行：图标格子只有百来像素宽，一行放得下的文件名少之又少，全都截成
/// "abc…" 的话这个模式就只能靠图认文件了。也不做三行——再多就会顶到下一行图标。
fn draw_name_lines(canvas: &mut dyn Canvas, rect: Rect, text: &str, color: Color) {
    let ts = text_style();
    let line_h = rect.h / 2;
    let avail = (rect.w - PAD * 2).max(1);
    if canvas.measure_text(text, &ts).w <= avail {
        // 一行放得下：竖直居中，不要吊在格子顶上
        let one = Rect::new(rect.x, rect.y + line_h / 2, rect.w, line_h);
        draw_cell_text(canvas, one, text, color, Align::Center);
        return;
    }
    let cut = fit_prefix(text, avail, |s| canvas.measure_text(s, &ts).w).max(1);
    let byte = text
        .char_indices()
        .nth(cut)
        .map(|(i, _)| i)
        .unwrap_or(text.len());
    let (head, tail) = text.split_at(byte);
    draw_cell_text(
        canvas,
        Rect::new(rect.x, rect.y, rect.w, line_h),
        head,
        color,
        Align::Center,
    );
    draw_cell_text(
        canvas,
        Rect::new(rect.x, rect.y + line_h, rect.w, line_h),
        tail,
        color,
        Align::Center,
    );
}

fn ellipsize(text: &str, max_w: i32, mut measure: impl FnMut(&str) -> i32) -> String {
    const ELLIPSIS: char = '…';
    let ends: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    let cand = |n: usize| -> String {
        let end = ends.get(n).copied().unwrap_or(text.len());
        format!("{}{ELLIPSIS}", &text[..end])
    };
    // lo 恒可放下（0 个字符 + 省略号总能画出点什么），hi 恒放不下
    let (mut lo, mut hi) = (0usize, ends.len());
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if measure(&cand(mid)) <= max_w {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    cand(lo)
}

/// 画一个文件名，**主名与后缀分别上色**（为什么要分，见 `windfm_core::colors` 模块文档）。
///
/// 两段同色时直接走 [`draw_cell_text`]。这不只是省一次绘制：分两段画时第二段的 x
/// 由第一段的实测宽度决定，而"逐段测量再拼接"与"整串一次排版"在带字距调整的字体
/// 下会差出一两像素。同色时那点偏差白白引进来，不划算。
/// 搜索结果栏的名称格：名字是完整路径，原样画只看得到一串相同的前缀。改为先画文件名
/// （照常分段着色；有扩展名列时只画主名），紧跟着用淡色画所在目录。
fn draw_result_name(
    canvas: &mut dyn Canvas,
    cell: Rect,
    full: &str,
    stem_only: bool,
    ext: &str,
    (fg, ext_fg, dir_fg): (Color, Color, Color),
) {
    let base = windfm_core::last_segment(full);
    let dir = full[..full.len() - base.len()].trim_end_matches(['\\', '/']);
    let text = if stem_only {
        windfm_core::entry::split_ext(base).0
    } else {
        base
    };
    let w = (canvas.measure_text(text, &text_style()).w + PAD * 2).min(cell.w);
    draw_split_name(
        canvas,
        Rect::new(cell.x, cell.y, w, cell.h),
        text,
        ext,
        fg,
        ext_fg,
    );
    let rest = cell.w - w;
    if rest > PAD * 4 {
        draw_cell_text(
            canvas,
            Rect::new(cell.x + w, cell.y, rest, cell.h),
            dir,
            dir_fg,
            Align::Start,
        );
    }
}

fn draw_split_name(
    canvas: &mut dyn Canvas,
    cell: Rect,
    name: &str,
    ext: &str,
    stem_c: Color,
    ext_c: Color,
) {
    // 没有后缀（目录、无扩展名、`.gitignore` 这类）或两段同色 → 没有可分的
    if ext.is_empty() || stem_c == ext_c || cell.w <= 0 || name.len() <= ext.len() {
        draw_cell_text(canvas, cell, name, stem_c, Align::Start);
        return;
    }
    let ts = text_style();
    let inner = Rect::new(cell.x + PAD, cell.y, (cell.w - PAD * 2).max(0), cell.h);
    // `name == stem + "." + ext`。点归后缀那一段——".exe" 读起来本来就是一个整体。
    let (head, tail) = name.split_at(name.len() - ext.len() - 1);
    let tail_w = canvas.measure_text(tail, &ts).w;
    let head_shown;
    let head = if canvas.measure_text(head, &ts).w + tail_w <= inner.w {
        head
    } else if tail_w + canvas.measure_text("…", &ts).w <= inner.w {
        // 放不下就省略**主名**、保住后缀：后缀正是这里要传达的那半份信息，
        // 截掉它等于这一整套分段着色白做
        head_shown = ellipsize(head, inner.w - tail_w, |s| canvas.measure_text(s, &ts).w);
        head_shown.as_str()
    } else {
        // 窄到连后缀都放不下 → 退回整串省略，分段就此作罢
        draw_cell_text(canvas, cell, name, stem_c, Align::Start);
        return;
    };
    let head_w = canvas.measure_text(head, &ts).w;
    canvas.save();
    canvas.clip_rect(inner);
    canvas.draw_text(
        head,
        Rect::new(inner.x, inner.y, WIDE, inner.h),
        stem_c,
        Align::Start,
        &ts,
    );
    canvas.draw_text(
        tail,
        Rect::new(inner.x + head_w, inner.y, WIDE, inner.h),
        ext_c,
        Align::Start,
        &ts,
    );
    canvas.restore();
}

// ---------------------------------------------------------------------------
// 表头
// ---------------------------------------------------------------------------

pub struct Header {
    app: Rc<AppCtx>,
    pane: usize,
    /// 正在拖动的列边界：(列下标, 按下时的 x, 按下时的宽)。
    drag: Option<(usize, i32, i32)>,
    on_border: Cell<bool>,
    /// 按下时落在哪一列（松开时若没拖动就切排序）。
    pressed_col: Option<usize>,
    /// 指针悬停的列（淡底提示"可点击排序"）。
    hover_col: Cell<Option<usize>>,
}

impl Header {
    pub fn new(app: Rc<AppCtx>, pane: usize) -> Self {
        Self {
            app,
            pane,
            drag: None,
            on_border: Cell::new(false),
            pressed_col: None,
            hover_col: Cell::new(None),
        }
    }

    /// 指针是否落在某列右边界附近（名称列除外——它的宽度由剩余空间决定）。
    fn border_at(&self, bounds: Rect, x: i32) -> Option<usize> {
        let p = self.app.pane(self.pane).borrow();
        let rects = column_rects(&p.columns, bounds.x, bounds.w);
        for (i, (id, cx, cw)) in rects.iter().enumerate() {
            if *id == ColumnId::Name {
                continue;
            }
            // 边界在列的**左**侧还是右侧：固定列都在名称列之后，拖左边界改本列宽更直觉。
            let left = *cx;
            if (x - left).abs() <= BORDER_GRAB {
                return Some(i);
            }
            let _ = cw;
        }
        None
    }

    fn col_at(&self, bounds: Rect, x: i32) -> Option<usize> {
        let p = self.app.pane(self.pane).borrow();
        let rects = column_rects(&p.columns, bounds.x, bounds.w);
        rects
            .iter()
            .position(|(_, cx, cw)| x >= *cx && x < *cx + *cw)
    }
}

impl Widget for Header {
    fn measure(&self, avail: Size, _style: &Style, _text: &mut dyn TextEngine) -> Size {
        // 列表 / 图标模式没有列，表头自然也不该占位。高度归零比在 ui.rs 那边按模式
        // 换元素省事得多——那边是静态搭的树，要换就得整棵重建。
        if !self.app.pane(self.pane).borrow().view.has_header() {
            return Size::new(avail.w, 0);
        }
        Size::new(avail.w, HEADER_H)
    }

    fn paint(
        &self,
        bounds: Rect,
        _content: Rect,
        _focused: bool,
        _enabled: bool,
        canvas: &mut dyn Canvas,
        _style: &Style,
    ) {
        let th = windui::theme::current();
        let pal = &th.palette;
        // 表头不铺底色：与正文同一块表面，只靠底边分隔线和淡字区分。
        let p = self.app.pane(self.pane).borrow();
        let rects = column_rects(&p.columns, bounds.x, bounds.w);
        let hover_col = self.hover_col.get();
        let mut ts = text_style();
        ts.size = FONT - 0.5;
        for (i, (id, x, w)) in rects.iter().enumerate() {
            let (id, x, w) = (*id, *x, *w);
            let cell = Rect::new(x, bounds.y, w, bounds.h);
            let sorted = p.sort.key == id.sort_key();
            if hover_col == Some(i) && self.drag.is_none() {
                canvas.fill_round_rect(
                    (cell.x + 2) as f32,
                    (cell.y + 3) as f32,
                    (cell.w - 4) as f32,
                    (cell.h - 6) as f32,
                    4.0,
                    &Paint::fill(pal.text.scale_alpha(0.06)),
                );
            }
            let align = if id.right_aligned() {
                Align::End
            } else {
                Align::Start
            };
            // 排序列：文字用正文色、右侧留出箭头位；其余列淡字。
            let color = if sorted { pal.text } else { pal.text_muted };
            let arrow_w = if sorted { 14 } else { 0 };
            let text_cell = Rect::new(cell.x, cell.y, cell.w - arrow_w, cell.h);
            draw_cell_text_styled(canvas, text_cell, id.title(), color, align, &ts);
            // 箭头贴着文字末尾（左对齐列）或贴右边（右对齐列）；列窄到箭头会压到标题或
            // 邻列时不画（表头文字本身已用正文色标出排序列）
            let tw = canvas.measure_text(id.title(), &ts).w;
            let ax = if align == Align::End {
                cell.right() - PAD - 10
            } else {
                cell.x + PAD + tw + 4
            };
            let arrow_fits = ax + 8 <= cell.right() - PAD && ax >= cell.x + PAD;
            if sorted && arrow_fits {
                let cy = cell.y + cell.h / 2;
                let up = p.sort.order == SortOrder::Asc;
                let (y0, y1) = if up {
                    (cy + 2, cy - 2)
                } else {
                    (cy - 2, cy + 2)
                };
                let pts = [
                    (ax as f32, y0 as f32),
                    ((ax + 4) as f32, y1 as f32),
                    ((ax + 8) as f32, y0 as f32),
                ];
                canvas.draw_polyline(&pts, 1.5, &Paint::fill(pal.accent));
            }
            if id != ColumnId::Name {
                canvas.fill_rect(
                    x as f32,
                    (bounds.y + 7) as f32,
                    1.0,
                    (bounds.h - 14) as f32,
                    &Paint::fill(pal.divider),
                );
            }
        }
        canvas.fill_rect(
            bounds.x as f32,
            (bounds.bottom() - 1) as f32,
            bounds.w as f32,
            1.0,
            &Paint::fill(pal.divider),
        );
    }

    fn on_event(&mut self, ctx: &mut EventCtx, ev: &Event) -> bool {
        let Event::Pointer(p) = ev else {
            return false;
        };
        let bounds = ctx.bounds();
        match p.kind {
            PointerKind::Move => {
                if let Some((i, x0, w0)) = self.drag {
                    let nw = (w0 - (p.pos.x - x0)).max(MIN_COL_W);
                    let mut ps = self.app.pane(self.pane).borrow_mut();
                    if let Some(c) = ps.columns.get_mut(i) {
                        if c.width != nw {
                            c.width = nw;
                            drop(ps);
                            ctx.mark_dirty_all();
                        }
                    }
                    return true;
                }
                let on = self.border_at(bounds, p.pos.x).is_some();
                if on != self.on_border.get() {
                    self.on_border.set(on);
                }
                let col = if on {
                    None
                } else {
                    self.col_at(bounds, p.pos.x)
                };
                if col != self.hover_col.get() {
                    self.hover_col.set(col);
                    ctx.mark_dirty();
                }
                true
            }
            PointerKind::Down if p.button == MouseButton::Left => {
                if let Some(i) = self.border_at(bounds, p.pos.x) {
                    let w0 = self.app.pane(self.pane).borrow().columns[i].width;
                    self.drag = Some((i, p.pos.x, w0));
                    ctx.capture();
                } else {
                    self.pressed_col = self.col_at(bounds, p.pos.x);
                }
                true
            }
            PointerKind::Up if p.button == MouseButton::Left => {
                if self.drag.take().is_some() {
                    ctx.release_capture();
                    return true;
                }
                if let Some(i) = self.pressed_col.take() {
                    if self.col_at(bounds, p.pos.x) == Some(i) {
                        let key = self.app.pane(self.pane).borrow().columns[i].id.sort_key();
                        self.app.pane(self.pane).borrow_mut().sort.toggle(key);
                        self.app.resort(self.pane);
                        ctx.mark_dirty_all();
                    }
                }
                true
            }
            // 列菜单改的是"这一栏"的列设置并写回会话，预览列表没有这回事
            PointerKind::Down if p.button == MouseButton::Right && self.pane == PREVIEW_PANE => {
                true
            }
            PointerKind::Down if p.button == MouseButton::Right => {
                let items = commands::columns_menu_items(&self.app, self.pane);
                ctx.show_context_menu(p.pos, items);
                true
            }
            PointerKind::Leave => {
                self.on_border.set(false);
                if self.hover_col.get().is_some() {
                    self.hover_col.set(None);
                    ctx.mark_dirty();
                }
                true
            }
            _ => false,
        }
    }

    fn wants_right_click(&self) -> bool {
        true
    }

    fn cursor(&self) -> CursorShape {
        if self.on_border.get() || self.drag.is_some() {
            CursorShape::SizeWE
        } else {
            CursorShape::Arrow
        }
    }
}

// ---------------------------------------------------------------------------
// 正文
// ---------------------------------------------------------------------------

/// 左键按下后移动超过这么多逻辑像素才算拖放（与系统 SM_CXDRAG 同量级）。
const DRAG_THRESHOLD: i32 = 6;

/// TC 模式下右键按住 / 拖动的状态。
struct RightDrag {
    mark_on: bool,
    moved: bool,
    down_ms: u64,
    last_row: usize,
    /// 指针最近的位置：进度环画在它旁边，菜单也从这里弹。
    pos: Point,
    /// 已按住的比例 0..1。由 on_update 算好放这儿——paint 拿不到 EventCtx，
    /// 也就读不到时钟。
    frac: f32,
    /// 过了静默期没有：没过就不画进度环。同样由 on_update 置位。
    hint: bool,
}

/// 到第几毫秒才给长按提示。
///
/// 单拎成函数是为了能测：截断这一步藏在 on_update 里的话，唯一的观察点是"环画没画"，
/// 而那一帧同时也在弹菜单，两件事混在一个断言里量不清楚。
fn hold_hint_ms(delay_ms: u64, hint_ms: u64) -> u64 {
    // 静默期比总时长还长时环永远出不来——配歪了的后果不该是"长按看着像坏了"。
    hint_ms.min(delay_ms)
}

/// 右键长按进度环的半径与线宽（逻辑像素）。
const HOLD_RING_R: f32 = 9.0;
const HOLD_RING_W: f32 = 2.5;

/// 画一段从正上方顺时针扫过 `frac` 圈的弧。
///
/// Canvas 没有弧原语，用折线逼近；32 段在这个半径下已经看不出棱角。
fn arc(canvas: &mut dyn Canvas, cx: f32, cy: f32, frac: f32, color: windui::geometry::Color) {
    const SEGS: usize = 32;
    let start = -std::f32::consts::FRAC_PI_2;
    let sweep = std::f32::consts::TAU * frac.clamp(0.0, 1.0);
    let n = ((SEGS as f32 * frac).ceil() as usize).max(1);
    let pts: Vec<(f32, f32)> = (0..=n)
        .map(|i| {
            let t = start + sweep * (i as f32 / n as f32);
            (cx + HOLD_RING_R * t.cos(), cy + HOLD_RING_R * t.sin())
        })
        .collect();
    canvas.draw_polyline(&pts, HOLD_RING_W, &Paint::fill(color));
}

pub struct Body {
    app: Rc<AppCtx>,
    pane: usize,
    /// 左键在某行按下的位置与行号：移动超过阈值就变成拖放。
    press: Option<(Point, usize)>,
    /// 资源管理器模式：按在已选中的行上先不改选区（可能是要拖整组），松开时没拖出去
    /// 才收成只选这一行。资源管理器本身就是这么做的，否则多选后一按就散了。
    pending_select: Option<usize>,
    /// 上一帧滚动容器的视口高：正文至少撑到这么高，行下方的空白才归正文（点空白聚焦、
    /// 右键背景菜单）。`measure` 拿到的可用高是无限的，只能从上一帧取。
    view_h: Cell<i32>,
    hover: Option<usize>,
    right: Option<RightDrag>,
    /// 资源管理器模式：右键按下后等松开再弹菜单。
    explorer_menu_pending: bool,
    /// 刚被键位表消费掉的那个键随后会补来的字符（见 [`trailing_char`]），来了就吞掉。
    swallow_char: Option<char>,
    /// 橡皮筋框选：空白处左键按下的起点（窗口坐标）与当前点。
    rubber: Option<RubberBand>,
}

/// 空白处按下左键拖出的框：框到的行都标记（TC / 资源管理器都是这个手感）。
struct RubberBand {
    /// 起点与当前点都是**内容坐标**（相对正文左上角）：拖动中滚了轮子，框仍跟着它
    /// 框住的那些行走。
    origin: Point,
    current: Point,
    /// 起框前的标记集，拖动中每次按"原集 + 框内"重算，框缩小时能正确退回。
    base: std::collections::HashSet<String>,
}

impl Body {
    pub fn new(app: Rc<AppCtx>, pane: usize) -> Self {
        Self {
            app,
            pane,
            press: None,
            pending_select: None,
            view_h: Cell::new(0),
            hover: None,
            right: None,
            explorer_menu_pending: false,
            swallow_char: None,
            rubber: None,
        }
    }

    /// 画的是快速预览里的目录列表（[`PREVIEW_PANE`]），不是两栏之一。
    ///
    /// 列表本身的手感（光标、标记、框选、快速搜索、拖出）照旧；"这一栏"语义的事另走：
    /// 不抢活动栏、Enter 在预览里往下翻、键位命令只放行一张白名单（见 [`Self::preview_key`]）。
    fn is_preview(&self) -> bool {
        self.pane == PREVIEW_PANE
    }

    /// 预览列表上按下了一个键位命令。
    ///
    /// 只放行两类：作用在预览列表**自身**的（标记、过滤、复制路径 / 剪贴板、F5/F6 到
    /// 活动栏），与本就不看"哪一栏"的全局命令（开关预览、命令面板…）。其余一律不接：
    /// 删除、改名这类若照常分发，下标会落到活动栏上，误伤的是用户此刻没在看的东西。
    fn preview_key(&mut self, ctx: &mut EventCtx, cmd: Command) -> bool {
        let app = self.app.clone();
        match cmd {
            Command::Enter => {
                app.focus_pane.set(Some(PREVIEW_PANE));
                crate::preview::open_cursor(&app);
            }
            Command::Up => {
                app.focus_pane.set(Some(PREVIEW_PANE));
                crate::preview::open_parent(&app);
            }
            Command::Refresh => {
                // 同一目录重读不拆列表；万一换成了别的内容，`deliver` 会把焦点交还活动栏
                app.focus_pane.set(Some(PREVIEW_PANE));
                crate::preview::refresh(&app);
            }
            // 空格在面板上是"标记并算容量"；预览列表不算容量，只标记。不接的话空格
            // 会落进快速搜索，光标跳去第一个带空格的名字
            Command::MarkAndCalcSize => {
                return commands::dispatch(&app, ctx, Command::Mark, PREVIEW_PANE)
            }
            Command::QuickView => {
                // 关掉预览就拆掉了这个列表：焦点得先指好去处，不然按键无处可去
                app.focus_pane.set(Some(app.active.get()));
                return commands::dispatch(&app, ctx, cmd, app.active.get());
            }
            Command::Mark
            | Command::MarkNext
            | Command::MarkAll
            | Command::UnmarkAll
            | Command::InvertMark
            | Command::MarkSameExt
            | Command::QuickFilter
            | Command::CopyNames
            | Command::CopyFullPaths
            | Command::CopyDirPath
            | Command::ClipboardCopy
            | Command::Copy
            | Command::Move
            | Command::SortByName
            | Command::SortByExt
            | Command::SortBySize
            | Command::SortByDate => return commands::dispatch(&app, ctx, cmd, PREVIEW_PANE),
            Command::SwitchPane
            | Command::CommandPalette
            | Command::SearchFiles
            | Command::Settings
            | Command::QueueWindow
            | Command::Help
            | Command::About
            | Command::Quit => return commands::dispatch(&app, ctx, cmd, app.active.get()),
            _ => return false,
        }
        ctx.mark_layout_dirty();
        ctx.mark_dirty_all();
        true
    }

    /// 预览列表的右键菜单：不给系统菜单那一大套——那些动作都默认"这一栏"，
    /// 放在预览里语义不清。只给预览里说得通的几项。
    fn preview_menu(&self, ctx: &mut EventCtx, pos: Point) {
        use windui::event::MenuItem;
        let app = &self.app;
        let has_target = !app.pane(PREVIEW_PANE).borrow().target_paths().is_empty();
        let item = |label: &str, cmd: Command, enabled: bool| {
            let a = app.clone();
            MenuItem::run(
                label,
                move |ctx| {
                    commands::dispatch(&a, ctx, cmd, PREVIEW_PANE);
                },
                !enabled,
            )
        };
        let a_open = app.clone();
        let a_here = app.clone();
        let items = vec![
            MenuItem::run(
                "打开\tEnter",
                move |ctx| {
                    a_open.focus_pane.set(Some(PREVIEW_PANE));
                    crate::preview::open_cursor(&a_open);
                    ctx.mark_layout_dirty();
                    ctx.mark_dirty_all();
                },
                false,
            ),
            MenuItem::run(
                "在活动栏打开此处",
                move |ctx| {
                    let (dir, name) = {
                        let p = a_here.pane(PREVIEW_PANE).borrow();
                        let name = p
                            .cursor_entry()
                            .filter(|e| !e.is_parent())
                            .map(|e| e.name.clone());
                        (p.path.clone(), name)
                    };
                    let act = a_here.active.get();
                    a_here.navigate(act, dir, name, true);
                    ctx.mark_layout_dirty();
                    ctx.mark_dirty_all();
                },
                false,
            ),
            MenuItem::separator(),
            item("复制到活动栏\tF5", Command::Copy, has_target),
            item("复制到剪贴板\tCtrl+C", Command::ClipboardCopy, has_target),
            item("复制完整路径", Command::CopyFullPaths, has_target),
            item("复制名称", Command::CopyNames, has_target),
        ];
        ctx.show_context_menu(pos, items);
    }

    /// 这一栏当前的网格几何。宽度得由调用方给——paint 有 bounds，事件里得问 ctx。
    fn grid(&self, width: i32) -> Grid {
        let p = self.app.pane(self.pane).borrow();
        Grid::new(p.view, p.entries.len(), width)
    }

    fn row_at(&self, bounds: Rect, pos: Point) -> Option<usize> {
        self.grid(bounds.w)
            .index_at(pos.x - bounds.x, pos.y - bounds.y)
    }

    /// 找到上层滚动容器：(节点 id, 视口高)。
    fn scroll_parent(&self, ctx: &mut EventCtx) -> Option<(windui::core::NodeId, i32)> {
        let me = ctx.id();
        let tree = ctx.tree_mut();
        let mut cur = tree.get(me)?.parent;
        while let Some(id) = cur {
            let n = tree.get(id)?;
            if matches!(n.layout, Layout::Scroll) {
                return Some((id, (n.bounds.h - n.padding.vertical()).max(0)));
            }
            cur = n.parent;
        }
        None
    }

    /// 一次 PageUp/PageDown 跨过多少**项**（网格模式下一屏是好几行乘列数）。
    fn page_rows(&self, ctx: &mut EventCtx) -> usize {
        let g = self.grid(ctx.bounds().w);
        self.scroll_parent(ctx)
            .map(|(_, h)| g.page(h))
            .unwrap_or(20 * g.cols)
    }

    /// 把光标所在的格子滚进视口。
    fn scroll_to_cursor(&self, ctx: &mut EventCtx) {
        let g = self.grid(ctx.bounds().w);
        let cursor = self.app.pane(self.pane).borrow().sel.cursor;
        let Some((sid, view_h)) = self.scroll_parent(ctx) else {
            return;
        };
        // 越界（列表刚变短）时按最后一格算，不要把滚动位置甩到负数去
        let cell = g
            .cell(cursor)
            .or_else(|| g.cell(g.n.saturating_sub(1)))
            .unwrap_or(Rect::new(0, 0, 0, g.cell_h));
        let top = cell.y;
        let bottom = cell.bottom();
        let tree = ctx.tree_mut();
        let Some(n) = tree.get_mut(sid) else { return };
        let mut sy = n.scroll_y;
        if top < sy {
            sy = top;
        } else if bottom > sy + view_h {
            sy = bottom - view_h;
        }
        if sy != n.scroll_y {
            n.scroll_y = sy.max(0);
            ctx.mark_layout_dirty();
        }
    }

    /// 键盘移动光标；`extend` 为 Shift 扩展：把经过的行标记为光标行的标记状态。
    fn move_cursor(&mut self, ctx: &mut EventCtx, to: usize, extend: bool) {
        {
            let mut p = self.app.pane(self.pane).borrow_mut();
            let n = p.entries.len();
            if n == 0 {
                return;
            }
            let to = to.min(n - 1);
            let from = p.sel.cursor;
            if extend {
                // TC：Shift+方向把当前行标记状态翻转后移动。这里简化为标记从 from 到 to 的行。
                let on = !p.sel.is_marked(&p.entries[from].name);
                let entries = std::mem::take(&mut p.entries);
                let (lo, hi) = if from <= to { (from, to) } else { (to, from) };
                // 目标行本身不动（TC 行为：移动到的那一行留给下一次操作）
                let hi_excl = if to > from { hi.saturating_sub(1) } else { hi };
                let lo_excl = if to < from { lo + 1 } else { lo };
                if lo_excl <= hi_excl {
                    p.sel.set_range(&entries, lo_excl, hi_excl, on);
                }
                p.entries = entries;
            }
            p.sel.cursor = to;
            p.ensure_visible = true;
        }
        self.app.update_status(self.pane);
        self.scroll_to_cursor(ctx);
        ctx.mark_dirty();
    }

    /// 快速搜索：过滤态下按词重筛列表；否则从光标之后找第一个以前缀开头的条目
    /// （不区分大小写），找不到再从头找。
    fn quick_jump(&mut self, ctx: &mut EventCtx) {
        if self.app.pane(self.pane).borrow().filtering {
            let opts = self.app.config.borrow().match_opts();
            self.app.pane(self.pane).borrow_mut().rebuild_visible(&opts);
            self.app.update_status(self.pane);
            self.scroll_to_cursor(ctx);
            // 行数变了，正文高度要重算
            ctx.mark_layout_dirty();
            ctx.mark_dirty();
            return;
        }
        let opts = self.app.config.borrow().match_opts();
        let hit = {
            let p = self.app.pane(self.pane).borrow();
            let q = &p.quick_search;
            if q.is_empty() {
                None
            } else {
                // 从光标处往下绕一圈找下一个匹配。匹配规则见 `name_matches`：
                // 任意位置、不分大小写，中文名字还认全拼和首字母
                let n = p.entries.len();
                let start = p.sel.cursor;
                (0..n)
                    .map(|k| (start + k) % n)
                    .find(|&i| name_matches(p.entries[i].display_name(), q, &opts))
            }
        };
        if let Some(i) = hit {
            self.move_cursor(ctx, i, false);
        } else {
            self.app.update_status(self.pane);
            ctx.mark_dirty();
        }
    }

    /// 拖动悬停切标签（见 [`DRAG_TAB_SWITCH_MS`](crate::app::DRAG_TAB_SWITCH_MS)）。
    ///
    /// 来源那一栏的标签不切：一切过去源列表就换了，用户正拖着的东西在屏幕上没了着落；
    /// 落在来源栏的别的标签上照样能放进去（见 `drop_internal`）。
    fn drag_tab_tick(&mut self, ctx: &mut EventCtx) {
        let pending = {
            let d = self.app.drag.borrow();
            match d.as_ref() {
                Some(d) if d.from_pane == self.pane => d
                    .tab
                    .filter(|&(p, k)| p != d.from_pane && k != self.app.cur_tab[p].get())
                    .map(|t| (t, d.tab_since_ms)),
                _ => None,
            }
        };
        let Some(((p, k), since)) = pending else {
            return;
        };
        if ctx.now_ms().saturating_sub(since) >= crate::app::DRAG_TAB_SWITCH_MS {
            self.app.switch_tab(p, k);
            ctx.mark_layout_dirty();
            ctx.mark_dirty_all();
        } else {
            // 指针不动就没有下一帧，续上；标签上那条进度也靠它走
            windui::anim::request_repaint();
            ctx.mark_dirty_all();
        }
    }

    /// 左键拖过阈值：按下的那行若已标记则拖整个标记集，否则只拖它自己。
    fn begin_drag(&mut self, ctx: &mut EventCtx, row: usize, pos: Point) {
        let sources = {
            let ps = self.app.pane(self.pane).borrow();
            let Some(e) = ps.entries.get(row) else { return };
            if ps.sel.is_marked(&e.name) {
                ps.target_paths()
            } else {
                vec![ps.path.join(&e.name)]
            }
        };
        if sources.is_empty() {
            return;
        }
        let viewports = self.app.drag_viewports(ctx);
        let hit = self.app.drag_target_at(viewports, pos);
        *self.app.drag.borrow_mut() = Some(crate::app::DragState {
            #[cfg(windows)]
            native_pos: Some(pos),
            #[cfg(windows)]
            native_viewports: viewports,
            from_pane: self.pane,
            sources,
            pos,
            target: hit.map(|(p, r, _)| (p, r)),
            viewport: hit.map(|(_, _, v)| v).unwrap_or_default(),
            tab: None,
            tab_since_ms: 0,
        });
        self.pending_select = None;
        #[cfg(windows)]
        {
            ctx.release_capture();
            let owner = windui::platform::native_window_handle();
            let app = self.app.clone();
            ctx.defer_blocking(move || Self::run_native_drag(&app, owner));
        }
        #[cfg(not(windows))]
        ctx.capture();
        ctx.mark_dirty_all();
    }

    #[cfg(windows)]
    fn run_native_drag(app: &Rc<AppCtx>, owner: Option<isize>) {
        use crate::native_drag::{with_drop_target, DragEvent};

        let Some(sources) = app.drag.borrow().as_ref().map(|d| d.sources.clone()) else {
            return;
        };
        let drop_at = Rc::new(Cell::new(None));
        let result = owner.map(|hwnd| {
            let drop_at = drop_at.clone();
            let event_app = app.clone();
            with_drop_target(
                hwnd,
                move |event| {
                    let mut drag = event_app.drag.borrow_mut();
                    let Some(d) = drag.as_mut() else { return false };
                    match event {
                        DragEvent::Over(pos) => {
                            d.native_pos = Some(pos);
                            event_app.drag_tab_at(pos).is_some()
                                || event_app.drag_target_at(d.native_viewports, pos).is_some()
                        }
                        DragEvent::Leave => {
                            d.native_pos = None;
                            d.tab = None;
                            false
                        }
                        DragEvent::Drop { pos, shift } => {
                            let dest = commands::internal_drop_destination(
                                &event_app,
                                d.native_viewports,
                                pos,
                            );
                            let accepted = dest.is_some();
                            drop_at.set(dest.map(|dest| (dest, shift)));
                            accepted
                        }
                    }
                },
                || Self::run_system_drag(app, &sources, owner),
            )
        });
        if app.drag.borrow_mut().take().is_none() {
            return;
        }

        match result {
            Some(Ok(effect)) => {
                if let Some((dest, shift)) = drop_at.take() {
                    let _ = app.tx.send(crate::app::UiMsg::NativeDrop {
                        sources,
                        dest,
                        shift,
                    });
                } else if effect == windui::platform::DragEffect::Move {
                    Self::refresh_drag_sources(app, &sources);
                }
            }
            Some(Err(err)) => app.toast_err(format!("无法启动系统拖放：{err}")),
            None => app.toast_err("无法启动系统拖放：找不到当前窗口"),
        }
    }

    /// 拖放中：本栏是落点就高亮目标行（目录）或整个视口边框，并在指针旁画角标。
    fn paint_drag_overlay(
        &self,
        bounds: Rect,
        canvas: &mut dyn Canvas,
        pal: &windui::theme::Palette,
    ) {
        let drag = self.app.drag.borrow();
        let Some(d) = drag.as_ref() else { return };
        let Some((pane, row)) = d.target else { return };
        if pane != self.pane {
            return;
        }
        let ps = self.app.pane(self.pane).borrow();
        let onto_dir = row.is_some_and(|r| ps.entries.get(r).is_some_and(|e| e.is_dir_like()));
        let accent = Paint::fill(pal.accent);
        if let (true, Some(r)) = (onto_dir, row) {
            let g = Grid::new(ps.view, ps.entries.len(), bounds.w);
            let cell = g.cell(r).unwrap_or(Rect::new(0, 0, 0, 0));
            canvas.stroke_round_rect(
                (bounds.x + cell.x) as f32 + 1.0,
                (bounds.y + cell.y) as f32,
                cell.w as f32 - 2.0,
                cell.h as f32,
                3.0,
                2.0,
                &accent,
            );
        } else {
            let vp = d.viewport;
            canvas.stroke_round_rect(
                vp.x as f32 + 1.5,
                vp.y as f32 + 1.5,
                vp.w as f32 - 3.0,
                vp.h as f32 - 3.0,
                3.0,
                2.0,
                &accent,
            );
        }
        // 角标：动作 + 数量 + 目标目录名
        let dest_name = match (onto_dir, row) {
            (true, Some(r)) => {
                let e = &ps.entries[r];
                if e.is_parent() {
                    "上级目录".to_string()
                } else {
                    e.display_name().to_string()
                }
            }
            _ => ps
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| ps.path.to_string_lossy().into_owned()),
        };
        let text = format!(
            "复制 {} 项 → {dest_name}（按住 Shift 移动）",
            d.sources.len()
        );
        let ts = text_style();
        let sz = canvas.measure_text(&text, &ts);
        let (bw, bh) = (sz.w + 16, sz.h + 8);
        let mut bx = d.pos.x + 14;
        let mut by = d.pos.y + 18;
        if bx + bw > bounds.right() {
            bx = (bounds.right() - bw).max(bounds.x);
        }
        if by + bh > bounds.bottom() {
            by = d.pos.y - bh - 6;
        }
        canvas.fill_round_rect(bx as f32, by as f32, bw as f32, bh as f32, 4.0, &accent);
        canvas.draw_text(
            &text,
            Rect::new(bx + 8, by + 4, sz.w, sz.h),
            pal.on_accent,
            Align::Start,
            &ts,
        );
    }

    /// 右键按住期间，指针旁的一圈进度环：转满即弹菜单。
    ///
    /// TC 在这里也画一个小进度，作用是把"还要按多久"说清楚——没有它的话，长按
    /// 与"右键点一下标记"在手感上完全分不开，只能靠试。
    fn paint_right_hold(&self, canvas: &mut dyn Canvas, pal: &windui::theme::Palette) {
        // 弹出后 `self.right` 已被清空，环自然就没了，不需要再判"弹过没有"。
        let Some(rd) = self.right.as_ref() else {
            return;
        };
        if rd.moved || !rd.hint {
            // 静默期内什么都不画。注意**不能**顺手在这儿 return 掉重绘请求——
            // 保活已经移到 on_update 里了（见那边的说明），否则静默期内一帧不出，
            // 长按永远等不到时间到。
            return;
        }
        let frac = rd.frac;
        let (cx, cy) = (rd.pos.x as f32 + 16.0, rd.pos.y as f32 + 16.0);
        // 底盘：环压在文件名上也要看得清
        canvas.fill_circle(cx, cy, HOLD_RING_R + HOLD_RING_W, &Paint::fill(pal.surface));
        arc(canvas, cx, cy, 1.0, pal.divider);
        if frac > 0.0 {
            arc(canvas, cx, cy, frac, pal.accent);
        }
    }

    #[cfg(not(windows))]
    fn update_drag(&mut self, ctx: &mut EventCtx, pos: Point) {
        // 拖出窗口：交给系统拖放（可落到资源管理器、桌面、别的程序）。内部拖放到此结束；
        // DoDragDrop 自带消息泵，必须在回调栈之外跑，所以 defer_blocking。
        let root_rect = {
            let tree = ctx.tree_mut();
            tree.root.map(|r| tree.abs_bounds(r))
        };
        if root_rect.is_some_and(|r| !r.contains(pos)) {
            let drag = self.app.drag.borrow_mut().take();
            if let Some(d) = drag {
                ctx.release_capture();
                ctx.mark_dirty_all();
                let sources = d.sources;
                let app = self.app.clone();
                ctx.defer_blocking(move || {
                    let effect = Self::run_system_drag(&app, &sources, None);
                    if effect == windui::platform::DragEffect::Move {
                        Self::refresh_drag_sources(&app, &sources);
                    }
                });
            }
            return;
        }
        self.update_target(ctx, pos);
    }

    fn refresh_drag_sources(app: &AppCtx, sources: &[PathBuf]) {
        let mut dirs: Vec<PathBuf> = sources
            .iter()
            .filter_map(|s| s.parent().map(Path::to_path_buf))
            .collect();
        dirs.dedup();
        app.pending_ui
            .borrow_mut()
            .push(crate::app::PendingUi::Refresh(dirs));
    }

    fn run_system_drag(
        app: &Rc<AppCtx>,
        sources: &[PathBuf],
        owner: Option<isize>,
    ) -> windui::platform::DragEffect {
        if sources.iter().any(|p| windfm_vfs::inside_archive(p)) {
            Self::drag_out_of_archive(app, sources, owner)
        } else {
            windui::platform::drag_files(sources, true)
        }
    }

    /// 从压缩包里拖出窗口：包内路径别的程序不认，得解到临时目录再交出去。
    ///
    /// 拖动**照常开始**，交出去的是临时目录里预定的路径（先占位）；真正解压推迟到松手
    /// 落在肯接收的目标上那一刻（`drag_files_with` 的 `before_drop`）：量大先弹系统确认框，
    /// 再在系统进度框下解压，解完目标才拿到文件。取消 = 这次没放下。落空、按 Esc
    /// 什么都不解；落回 WindFM 自己也不解（见 `AppCtx::archive_drag`）。
    /// 只许复制：对方"移动"走的只会是临时副本。
    fn drag_out_of_archive(
        app: &Rc<AppCtx>,
        sources: &[PathBuf],
        owner: Option<isize>,
    ) -> windui::platform::DragEffect {
        let dir = match crate::temp_extract::fresh_dir() {
            Ok(dir) => dir,
            Err(e) => {
                app.toast_err(format!("准备从压缩包拖出失败: {e}"));
                return windui::platform::DragEffect::None;
            }
        };
        let out = match crate::temp_extract::placeholders(&*app.vfs, sources, &dir) {
            Ok(out) => out,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                app.toast_err(format!("准备从压缩包拖出失败: {e}"));
                return windui::platform::DragEffect::None;
            }
        };
        let limit = app.config.borrow().extract_confirm_mb;
        *app.archive_drag.borrow_mut() = Some((out.clone(), sources.to_vec()));
        let transfer_ready = Rc::new(Cell::new(false));
        let extracted = transfer_ready.clone();
        let extraction_dir = dir.clone();
        let app = app.clone();
        let sources = sources.to_vec();
        let before_drop = move || -> bool {
            // 落回 WindFM 时直接使用包内路径。只有外部目标才需要估算与解压。
            if windfm_shell::cursor_over_own_window() {
                return true;
            }
            let est = match crate::temp_extract::estimate(&*app.vfs, &sources) {
                Ok(est) => est,
                Err(e) => {
                    app.toast_err(format!("准备从压缩包拖出失败: {e}"));
                    return false;
                }
            };
            if est.needs_confirm(limit)
                && !windfm_shell::confirm_box(
                    owner,
                    "从压缩包拖出",
                    &format!(
                        "要先把拖出的内容解压到临时目录：共 {}。\n继续吗？",
                        est.describe()
                    ),
                )
            {
                return false;
            }
            let vfs = app.vfs.clone();
            let result = windfm_shell::run_with_progress(
                owner,
                "正在从压缩包解压",
                est.bytes,
                |cancel, done| {
                    crate::temp_extract::extract_sync(
                        &*vfs,
                        &sources,
                        &extraction_dir,
                        cancel,
                        done,
                    )
                },
            );
            match result {
                Ok(_) => {
                    extracted.set(true);
                    true
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {
                    app.toast("已取消拖出");
                    false
                }
                Err(e) => {
                    app.toast_err(format!("从压缩包解压失败: {e}"));
                    false
                }
            }
        };
        let effect = windui::platform::drag_files_with(&out, false, Some(Box::new(before_drop)));
        // 外部接收方可能异步读取真实文件，保留成功交给它的解压结果。
        if !transfer_ready.get() || effect == windui::platform::DragEffect::None {
            let _ = std::fs::remove_dir_all(dir);
        }
        effect
    }

    /// 拖放中：按指针位置更新落点（哪一栏、哪一行）与视口，落点变了才两栏都重绘。
    fn update_target(&mut self, ctx: &mut EventCtx, pos: Point) {
        let viewports = self.app.drag_viewports(ctx);
        let hit = self.app.drag_target_at(viewports, pos);
        let target = hit.map(|(p, r, _)| (p, r));
        let tab = self.app.drag_tab_at(pos);
        let now = ctx.now_ms();
        let (changed, moved) = {
            let mut d = self.app.drag.borrow_mut();
            let Some(d) = d.as_mut() else { return };
            #[cfg(windows)]
            {
                d.native_viewports = viewports;
            }
            let mut changed = d.target != target;
            let moved = d.pos != pos;
            if d.tab != tab {
                // 换了标签就从头计时：路过的标签不该攒着上一个标签的停留时间
                d.tab = tab;
                d.tab_since_ms = now;
                changed = true;
            }
            d.pos = pos;
            d.target = target;
            if let Some((_, _, v)) = hit {
                d.viewport = v;
            }
            (changed, moved)
        };
        // 角标跟着指针走，落点变了才两栏都重绘
        if changed {
            ctx.mark_dirty_all();
        } else if moved {
            ctx.mark_dirty();
        }
    }

    #[cfg(windows)]
    fn update_native_drag_target(&mut self, ctx: &mut EventCtx) {
        let pos = {
            let mut drag = self.app.drag.borrow_mut();
            let Some(d) = drag.as_mut().filter(|d| d.from_pane == self.pane) else {
                return;
            };
            if d.native_pos.is_none() {
                d.target = None;
                d.tab = None;
                ctx.mark_dirty_all();
            }
            d.native_pos
        };
        if let Some(pos) = pos {
            self.update_target(ctx, pos);
        }
    }

    fn context_menu(&self, ctx: &mut EventCtx, pos: Point) {
        if self.is_preview() {
            self.preview_menu(ctx, pos);
            return;
        }
        commands::open_context_menu(&self.app, ctx, self.pane, pos, false);
    }

    /// 橡皮筋拖动中：框覆盖到的行 = 起框前的标记集 + 框内的行。
    fn update_rubber(&mut self, ctx: &mut EventCtx, bounds: Rect, pos: Point) {
        let Some(rb) = self.rubber.as_mut() else {
            return;
        };
        let local = Point::new(pos.x - bounds.x, pos.y - bounds.y);
        rb.current = local;
        // 网格模式下框住的不是一段连续下标——第二行中间两个格子的下标并不相邻，
        // 所以按"与框相交的每个格子"算，详细模式下这与行区间等价。
        let r = crate::view::normalized(rb.origin.x, rb.origin.y, local.x, local.y);
        let base = std::mem::take(&mut rb.base);
        // rb 的可变借用到此为止，下面要按 &self 问几何
        let hits = self.grid(bounds.w).hits_in_rect(r);
        {
            let mut ps = self.app.pane(self.pane).borrow_mut();
            let entries = std::mem::take(&mut ps.entries);
            ps.sel.clear();
            // 遍历一次目录按集合判定，不是对每个名字扫全表
            for e in entries.iter().filter(|e| base.contains(&e.name)) {
                ps.sel.set(e, true);
            }
            for &i in &hits {
                if let Some(e) = entries.get(i) {
                    ps.sel.set(e, true);
                }
            }
            if let Some(&last) = hits.last() {
                ps.sel.cursor = last;
            }
            ps.entries = entries;
        }
        if let Some(rb) = self.rubber.as_mut() {
            rb.base = base;
        }
        self.app.update_status(self.pane);
        ctx.mark_dirty();
    }

    fn paint_rubber_band(
        &self,
        bounds: Rect,
        canvas: &mut dyn Canvas,
        pal: &windui::theme::Palette,
    ) {
        let Some(rb) = self.rubber.as_ref() else {
            return;
        };
        let x = bounds.x + rb.origin.x.min(rb.current.x);
        let y = bounds.y + rb.origin.y.min(rb.current.y);
        let w = (rb.origin.x - rb.current.x).abs();
        let h = (rb.origin.y - rb.current.y).abs();
        if w < 2 && h < 2 {
            return;
        }
        canvas.fill_round_rect(
            x as f32,
            y as f32,
            w as f32,
            h as f32,
            2.0,
            &Paint::fill(pal.accent.scale_alpha(0.12)),
        );
        canvas.stroke_round_rect(
            x as f32,
            y as f32,
            w as f32,
            h as f32,
            2.0,
            1.0,
            &Paint::fill(pal.accent.scale_alpha(0.8)),
        );
    }

    fn on_pointer(&mut self, ctx: &mut EventCtx, p: &windui::event::PointerEvent) -> bool {
        // Windows 的拖动点和松手由 OLE 提供，不能再从控件的普通指针事件投放一次。
        #[cfg(windows)]
        if self.app.drag.borrow().is_some() {
            return true;
        }
        let bounds = ctx.bounds();
        let row = self.row_at(bounds, p.pos);
        let mode = self.app.config.borrow().selection_mode;
        match p.kind {
            PointerKind::Enter | PointerKind::Move => {
                #[cfg(not(windows))]
                if self.app.drag.borrow().is_some() {
                    self.update_drag(ctx, p.pos);
                    return true;
                }
                if self.rubber.is_some() {
                    self.update_rubber(ctx, bounds, p.pos);
                    return true;
                }
                if let Some((origin, r)) = self.press {
                    let dx = (p.pos.x - origin.x).abs();
                    let dy = (p.pos.y - origin.y).abs();
                    if dx.max(dy) >= DRAG_THRESHOLD {
                        self.press = None;
                        self.begin_drag(ctx, r, p.pos);
                        return true;
                    }
                }
                if let Some(rd) = self.right.as_mut() {
                    rd.pos = p.pos;
                    if let Some(r) = row {
                        if r != rd.last_row {
                            rd.moved = true;
                            let (lo, hi) = if rd.last_row < r {
                                (rd.last_row, r)
                            } else {
                                (r, rd.last_row)
                            };
                            let mut ps = self.app.pane(self.pane).borrow_mut();
                            let entries = std::mem::take(&mut ps.entries);
                            ps.sel.set_range(&entries, lo, hi, rd.mark_on);
                            ps.entries = entries;
                            ps.sel.cursor = r;
                            rd.last_row = r;
                            drop(ps);
                            self.app.update_status(self.pane);
                        }
                    }
                    ctx.mark_dirty();
                    return true;
                }
                if self.hover != row {
                    let old = self.hover;
                    self.hover = row;
                    // 只重绘新旧两行：整个正文重绘在软件光栅下每次要几毫秒，鼠标一划就是几十次。
                    for r in [old, row].into_iter().flatten() {
                        ctx.mark_dirty_rect(Rect::new(
                            bounds.x,
                            bounds.y + r as i32 * ROW_H,
                            bounds.w,
                            ROW_H,
                        ));
                    }
                }
                true
            }
            PointerKind::Leave => {
                self.hover = None;
                ctx.mark_dirty();
                true
            }
            PointerKind::Down if p.button == MouseButton::Left => {
                // 在别处按下就收掉就地编辑框（改了一半不提交，与资源管理器一致）
                self.app.end_inline_edit();
                log::trace!(
                    "pane{} 左键按下 {:?} 行 {:?} 正文 {:?}",
                    self.pane,
                    p.pos,
                    row,
                    bounds
                );
                if !self.is_preview() {
                    self.app.active.set(self.pane);
                }
                ctx.request_focus();
                if let Some(r) = row {
                    let with_mods = p.mods.ctrl || p.mods.shift;
                    {
                        let mut ps = self.app.pane(self.pane).borrow_mut();
                        let entries = std::mem::take(&mut ps.entries);
                        if p.mods.ctrl {
                            // Ctrl+点击：切换该行标记，锚点跟过来
                            ps.sel.toggle(&entries[r]);
                            ps.sel.anchor = Some(r);
                        } else if p.mods.shift {
                            // Shift+点击：锚点到该行整段标记；资源管理器模式先清旧标记
                            let a = ps.sel.anchor.unwrap_or(ps.sel.cursor);
                            if mode == SelectionMode::Explorer {
                                ps.sel.clear();
                            }
                            ps.sel.set_range(&entries, a, r, true);
                        } else {
                            // 裸点击：TC 模式只移光标；资源管理器模式单击即选中——但按在
                            // 已选中的行上先不动，松开时没拖出去再收成只选它（见 pending_select）
                            match mode {
                                SelectionMode::Tc => {}
                                SelectionMode::Explorer => {
                                    if ps.sel.is_marked(&entries[r].name) {
                                        self.pending_select = Some(r);
                                    } else {
                                        ps.sel.clear();
                                        ps.sel.set(&entries[r], true);
                                    }
                                }
                            }
                            ps.sel.anchor = Some(r);
                        }
                        ps.sel.cursor = r;
                        ps.entries = entries;
                    }
                    self.app.update_status(self.pane);
                    // 库侧的 click_count 到 2 就重新起算（1,2,1,2,…），所以同一轮的
                    // 第三下报的是 1，不会再被当成"又进一层"——这里写 `>= 2` 是安全的，
                    // 且与 windui 里 `TripleClick` 承诺的"平台可能给 >= 3"保持一致。
                    if p.click_count >= 2 && !with_mods {
                        self.press = None;
                        self.pending_select = None;
                        if self.is_preview() {
                            self.preview_key(ctx, Command::Enter);
                        } else {
                            commands::activate(&self.app, ctx, self.pane);
                        }
                    } else {
                        let draggable = self
                            .app
                            .pane(self.pane)
                            .borrow()
                            .entries
                            .get(r)
                            .is_some_and(|e| !e.is_parent());
                        if draggable {
                            // 捕获后指针出了正文也能收到移动 / 抬起
                            self.press = Some((p.pos, r));
                            ctx.capture();
                        }
                    }
                } else {
                    log::debug!("pane{} 空白处按下 {:?}，起橡皮筋框", self.pane, p.pos);
                    // 空白处：起橡皮筋框。不按 Ctrl 时先清掉旧标记（资源管理器手感），
                    // 按 Ctrl 在旧标记之上追加。
                    // TC 模式左键从不动标记（裸点击只移光标），框选按加法叠在旧标记上；
                    // 资源管理器模式不按 Ctrl 先清空
                    let base = {
                        let mut ps = self.app.pane(self.pane).borrow_mut();
                        if mode == SelectionMode::Explorer && !p.mods.ctrl {
                            ps.sel.clear();
                        }
                        let entries = std::mem::take(&mut ps.entries);
                        let base: std::collections::HashSet<String> =
                            ps.sel.marked_in_order(&entries).into_iter().collect();
                        ps.entries = entries;
                        base
                    };
                    let local = Point::new(p.pos.x - bounds.x, p.pos.y - bounds.y);
                    self.rubber = Some(RubberBand {
                        origin: local,
                        current: local,
                        base,
                    });
                    ctx.capture();
                    self.app.update_status(self.pane);
                }
                ctx.mark_dirty();
                true
            }
            PointerKind::Down if p.button == MouseButton::Right && self.is_preview() => {
                // 预览里不走 TC 的右键标记 / 长按：右键就是菜单，按资源管理器的选法
                ctx.request_focus();
                let Some(r) = row else { return true };
                {
                    let mut ps = self.app.pane(self.pane).borrow_mut();
                    let entries = std::mem::take(&mut ps.entries);
                    if !ps.sel.is_marked(&entries[r].name) {
                        ps.sel.clear();
                        ps.sel.set(&entries[r], true);
                    }
                    ps.sel.cursor = r;
                    ps.entries = entries;
                }
                self.app.update_status(self.pane);
                self.preview_menu(ctx, p.pos);
                ctx.mark_dirty();
                true
            }
            PointerKind::Down if p.button == MouseButton::Right => {
                self.app.active.set(self.pane);
                ctx.request_focus();
                let Some(r) = row else {
                    // 空白区：目录级菜单（新建、粘贴、刷新）
                    commands::open_context_menu(&self.app, ctx, self.pane, p.pos, true);
                    ctx.mark_dirty();
                    return true;
                };
                match mode {
                    SelectionMode::Tc => {
                        let mark_on = {
                            let mut ps = self.app.pane(self.pane).borrow_mut();
                            let entries = std::mem::take(&mut ps.entries);
                            ps.sel.toggle(&entries[r]);
                            let on = ps.sel.is_marked(&entries[r].name);
                            ps.sel.cursor = r;
                            ps.entries = entries;
                            on
                        };
                        self.right = Some(RightDrag {
                            mark_on,
                            moved: false,
                            down_ms: ctx.now_ms(),
                            last_row: r,
                            pos: p.pos,
                            frac: 0.0,
                            hint: false,
                        });
                        ctx.capture();
                    }
                    SelectionMode::Explorer => {
                        let mut ps = self.app.pane(self.pane).borrow_mut();
                        let entries = std::mem::take(&mut ps.entries);
                        if !ps.sel.is_marked(&entries[r].name) {
                            ps.sel.clear();
                            ps.sel.set(&entries[r], true);
                        }
                        ps.sel.cursor = r;
                        ps.entries = entries;
                        self.explorer_menu_pending = true;
                    }
                }
                self.app.update_status(self.pane);
                ctx.mark_dirty();
                true
            }
            PointerKind::Up if p.button == MouseButton::Right => {
                if let Some(rd) = self.right.take() {
                    ctx.release_capture();
                    // 走到这里说明没按够时长（够了的话 on_update 早就弹过菜单并把
                    // `self.right` 清空了）——那这次右键就只是"点一下标记"，无需再做什么。
                    // 松手才弹的旧做法有两个毛病：按住期间毫无反馈，不知道还要按多久；
                    // 以及"按住—松开"才生效，与所有系统的长按手势都不一样。
                    let _ = rd;
                    ctx.mark_dirty();
                    return true;
                }
                if self.explorer_menu_pending {
                    self.explorer_menu_pending = false;
                    self.context_menu(ctx, p.pos);
                    return true;
                }
                false
            }
            PointerKind::Up => {
                if self.rubber.is_some() {
                    // 松开点也算进框：按下后直接抬起（没有中间移动事件）也要落定一次
                    self.update_rubber(ctx, bounds, p.pos);
                    self.rubber = None;
                    ctx.release_capture();
                    ctx.mark_dirty();
                    return true;
                }
                let pending = self.pending_select.take();
                if self.press.take().is_some() {
                    ctx.release_capture();
                    // 资源管理器模式：按在已选行上且没拖出去，现在才收成只选它
                    if let Some(r) = pending {
                        let mut ps = self.app.pane(self.pane).borrow_mut();
                        let entries = std::mem::take(&mut ps.entries);
                        if let Some(e) = entries.get(r) {
                            ps.sel.clear();
                            ps.sel.set(e, true);
                        }
                        ps.entries = entries;
                        drop(ps);
                        self.app.update_status(self.pane);
                    }
                }
                #[cfg(not(windows))]
                if self.app.drag.borrow().is_some() {
                    ctx.release_capture();
                    let drag = self.app.drag.borrow_mut().take();
                    if let Some(d) = drag {
                        let viewports = self.app.drag_viewports(ctx);
                        if let Some(dest) =
                            commands::internal_drop_destination(&self.app, viewports, p.pos)
                        {
                            commands::start_drop(&self.app, ctx, d.sources, dest, !p.mods.shift);
                        }
                    }
                    ctx.mark_dirty_all();
                }
                true
            }
            PointerKind::Wheel(_) => false,
            _ => false,
        }
    }

    fn on_key(&mut self, ctx: &mut EventCtx, ev: &windui::event::KeyEvent) -> bool {
        if !ev.pressed {
            return false;
        }
        let plain = !ev.ctrl && !ev.alt && !ev.meta;
        // 键位表刚把 Space 这类键当命令用掉：系统随后补来的那个字符不是"打字"，吞掉。
        // 只认紧挨着的下一条——任何别的键事件都让这笔账作废。
        match (ev.key, self.swallow_char.take()) {
            // 中文输入法的全角标点状态下，Space 补来的是全角空格
            (Key::Char(c), Some(w)) if c == w || (w == ' ' && c == '\u{3000}') => return true,
            _ => {}
        }
        // 快速搜索：裸字符累积
        if let Key::Char(c) = ev.key {
            if plain && !c.is_control() {
                let (opts, auto_filter, stop_empty) = {
                    let cfg = self.app.config.borrow();
                    (
                        cfg.match_opts(),
                        cfg.quick_search_filter,
                        cfg.quick_search_stop_empty,
                    )
                };
                {
                    let mut p = self.app.pane(self.pane).borrow_mut();
                    if auto_filter {
                        p.begin_filter(&opts);
                    }
                    if !p.push_search(c, &opts, stop_empty) {
                        // 这个字会把列表筛空：原样不收，词、列表、光标都不动
                        return true;
                    }
                }
                self.quick_jump(ctx);
                return true;
            }
        }
        let (qs_active, qs_has_text) = {
            let p = self.app.pane(self.pane).borrow();
            (
                p.filtering || !p.quick_search.is_empty(),
                !p.quick_search.is_empty(),
            )
        };
        match ev.key {
            // 面板上的 Escape 永远被消费：不消费会触发宿主的"关窗兜底"。
            Key::Escape => {
                // 拖动进行中：Esc 取消，这是最自然的取消手势。
                //
                // 原生拖放由系统处理 Esc。这里也收尾仍由控件管理的拖动。
                if self.app.drag.borrow().is_some() {
                    *self.app.drag.borrow_mut() = None;
                    self.press = None;
                    ctx.mark_dirty_all();
                    return true;
                }
                if qs_active {
                    self.app.pane(self.pane).borrow_mut().clear_quick_search();
                    self.app.update_status(self.pane);
                    self.scroll_to_cursor(ctx);
                    ctx.mark_layout_dirty();
                    ctx.mark_dirty();
                } else if self.is_preview() {
                    // 回到"跟着面板光标走"，焦点也还给面板
                    self.app.focus_pane.set(Some(self.app.active.get()));
                    crate::preview::browse_reset(&self.app);
                    ctx.mark_layout_dirty();
                    ctx.mark_dirty_all();
                }
                return true;
            }
            // 词空着（刚按 Ctrl+S）时 Backspace 照旧是"回上级"，别把它吞掉
            Key::Backspace if qs_has_text && plain => {
                self.app.pane(self.pane).borrow_mut().quick_search.pop();
                self.quick_jump(ctx);
                return true;
            }
            Key::Up if plain => {
                let g = self.grid(ctx.bounds().w);
                let c = self.app.pane(self.pane).borrow().sel.cursor;
                self.move_cursor(ctx, g.up(c), ev.shift);
                return true;
            }
            Key::Down if plain => {
                let g = self.grid(ctx.bounds().w);
                let c = self.app.pane(self.pane).borrow().sel.cursor;
                self.move_cursor(ctx, g.down(c), ev.shift);
                return true;
            }
            // 左右键只在多列模式下移动光标：详细模式一行一项，"往右"没有含义
            Key::Left if plain && self.app.pane(self.pane).borrow().view.is_grid() => {
                let g = self.grid(ctx.bounds().w);
                let c = self.app.pane(self.pane).borrow().sel.cursor;
                self.move_cursor(ctx, g.left(c), ev.shift);
                return true;
            }
            Key::Right if plain && self.app.pane(self.pane).borrow().view.is_grid() => {
                let g = self.grid(ctx.bounds().w);
                let c = self.app.pane(self.pane).borrow().sel.cursor;
                self.move_cursor(ctx, g.right(c), ev.shift);
                return true;
            }
            Key::Home if plain => {
                self.move_cursor(ctx, 0, ev.shift);
                return true;
            }
            Key::End if plain => {
                let n = self.app.pane(self.pane).borrow().entries.len();
                self.move_cursor(ctx, n.saturating_sub(1), ev.shift);
                return true;
            }
            Key::PageUp if plain => {
                let page = self.page_rows(ctx);
                let c = self.app.pane(self.pane).borrow().sel.cursor;
                self.move_cursor(ctx, c.saturating_sub(page), ev.shift);
                return true;
            }
            Key::PageDown if plain => {
                let page = self.page_rows(ctx);
                let c = self.app.pane(self.pane).borrow().sel.cursor;
                self.move_cursor(ctx, c + page, ev.shift);
                return true;
            }
            _ => {}
        }
        let Some(chord) = crate::keys::chord_of(ev) else {
            return false;
        };
        let cmd = self.app.keymap.borrow().lookup(&chord);
        if self.is_preview() {
            let used = cmd.is_some_and(|c| self.preview_key(ctx, c));
            if used && !ev.alt {
                self.swallow_char = trailing_char(ev.key);
            }
            return used;
        }
        let used = match cmd {
            Some(cmd) => commands::dispatch(&self.app, ctx, cmd, self.pane),
            None => {
                let tool = self
                    .app
                    .keymap
                    .borrow()
                    .lookup_tool(&chord)
                    .map(String::from);
                match tool {
                    Some(id) => {
                        commands::run_tool_by_id(&self.app, ctx, &id, self.pane);
                        true
                    }
                    None => false,
                }
            }
        };
        if used && !ev.alt {
            self.swallow_char = trailing_char(ev.key);
        }
        used
    }
}

/// 这个键按下后，系统还会**另外**补一条什么字符（Windows 的 `TranslateMessage`
/// 把 WM_KEYDOWN 翻成 WM_CHAR，windui 把它当 `Key::Char` 再发一遍）。
///
/// 键位表把这类键当命令用掉时，那条字符不能再流进快速搜索：Space 标记并算容量之后
/// 紧跟的 `' '` 曾被当成搜索词——目录里有带空格的名字时，光标就跳去第一个匹配项
/// （打字即过滤的模式下更是把列表筛成只剩带空格的名字）。第二次再按，搜索词变成两个
/// 空格匹配不上，于是只有"第一次"出事。Enter / Backspace 补来的是控制字符，windui
/// 已经滤掉，不必列。
fn trailing_char(key: Key) -> Option<char> {
    match key {
        Key::Space => Some(' '),
        Key::NumpadAdd => Some('+'),
        Key::NumpadSubtract => Some('-'),
        Key::NumpadMultiply => Some('*'),
        Key::NumpadDivide => Some('/'),
        _ => None,
    }
}

impl Widget for Body {
    fn measure(&self, avail: Size, _style: &Style, _text: &mut dyn TextEngine) -> Size {
        let h = self.grid(avail.w).content_h();
        Size::new(avail.w, h.max(self.view_h.get()))
    }

    fn on_update(&mut self, ctx: &mut EventCtx) {
        // 认领 `refocus_panel` / `SwitchPane` 留下的焦点请求。只有被点名的那一栏
        // 动手，认领完就清掉，免得每帧都抢
        if self.app.focus_pane.get() == Some(self.pane) {
            self.app.focus_pane.set(None);
            ctx.request_focus();
        }

        // 拖动中停在别栏的某个标签上够久：切到那个标签，接着可以拖进它的子目录。
        // 理由同下面的右键长按——指针不动就没有事件，只有每帧这一趟能发现时间到了。
        // 只由来源那一栏的正文做，免得两栏各切一次。
        #[cfg(windows)]
        self.update_native_drag_target(ctx);
        self.drag_tab_tick(ctx);

        // 右键按住够时长就**当场**弹菜单，不等松手。
        //
        // 放在 on_update 而不是某个事件里：按住不动时根本没有事件进来，只有每帧的
        // 这一趟能发现"时间到了"。paint 里那圈进度环会持续请求下一帧（见
        // `paint_right_hold`），这条路才有人走。
        let fire_at = if let Some(rd) = self.right.as_mut() {
            let (delay, hint_ms) = {
                let c = self.app.config.borrow();
                (
                    c.right_menu_delay_ms,
                    hold_hint_ms(c.right_menu_delay_ms, c.right_menu_hint_ms),
                )
            };
            let held = ctx.now_ms().saturating_sub(rd.down_ms);
            rd.frac = (held as f32 / delay.max(1) as f32).clamp(0.0, 1.0);
            rd.hint = held >= hint_ms;
            // 按住不动时没有任何事件进来，这一帧是靠上一帧请求出来的；不续上就停在
            // 这儿，时间到了也没人发现。此前这句在 paint 的画环处，静默期一旦不画
            // 就会把这条链掐断——保活与"看得见的提示"是两回事，分开。
            if !rd.moved {
                windui::anim::request_repaint();
            }
            (!rd.moved && held >= delay).then_some(rd.pos)
        } else {
            None
        };
        if let Some(pos) = fire_at {
            // 菜单弹出**即结束**这次右键交互：状态清空、捕获放开。
            //
            // 只标一个"已弹过"是不够的：那样状态上仍是"右键按着"，菜单开着时移动
            // 鼠标照样走右键拖动刷选那条路。而且菜单是模态的，这次按下的 Up 很可能
            // 永远回不到面板——状态就一直挂着，直到下一次右键才被顶掉。
            //
            // 先放捕获再弹：还握着捕获的话，弹出的菜单收不到鼠标。
            self.right = None;
            ctx.release_capture();
            self.context_menu(ctx, pos);
            ctx.mark_dirty();
        }
        commands::run_pending(&self.app, ctx);
        // 就地编辑框刚收掉：焦点跟着它一起没了，按键分发会无处可去（windui 的
        // dispatch_key 目标是 Option<NodeId>，None 时整个事件被丢弃），抢回来。
        if self.app.refocus_panel.get() && self.app.active.get() == self.pane {
            self.app.refocus_panel.set(false);
            ctx.request_focus();
        }
        if let Some((_, h)) = self.scroll_parent(ctx) {
            if h != self.view_h.get() {
                self.view_h.set(h);
                ctx.mark_layout_dirty();
            }
        }
        // 预览列表不是落点：拖进来要放到哪个目录、能不能写（压缩包）都说不清
        if !self.is_preview() {
            self.app.pane_nodes[self.pane].set(Some(ctx.id()));
        }
        let pending = {
            let mut p = self.app.pane(self.pane).borrow_mut();
            std::mem::replace(&mut p.ensure_visible, false)
        };
        if pending {
            self.scroll_to_cursor(ctx);
        }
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
        // 焦点跟着 Tab 走到这里时，活动面板随之更新（Cell，不触发重绘循环）。
        if focused && !self.is_preview() && self.app.active.get() != self.pane {
            self.app.active.set(self.pane);
        }
        let p = self.app.pane(self.pane).borrow();
        let cull = canvas.cull_rect().unwrap_or(bounds);
        let n = p.entries.len();
        if n == 0 {
            let msg = if p.loading {
                "读取中…"
            } else if p.error.is_some() {
                "无法读取此目录"
            } else {
                "空目录"
            };
            draw_cell_text(
                canvas,
                Rect::new(bounds.x, bounds.y, bounds.w, ROW_H),
                msg,
                pal.text_muted,
                Align::Start,
            );
            return;
        }
        let g = Grid::new(p.view, n, bounds.w);
        let (first, last) = g.visible_range(cull.y - bounds.y, cull.bottom() - bounds.y);
        let cols = column_rects(&p.columns, bounds.x, bounds.w);
        // 记下光标那一项名字的位置（内容坐标，即相对本节点左上角）：就地重命名的
        // 输入框据此盖上去，不必再去猜列宽或行高。按光标项而不是"所有行都一样"记，
        // 是因为网格模式下每一格的 x 都不同。
        {
            let cur = g
                .cell(p.sel.cursor)
                .unwrap_or(Rect::new(0, 0, bounds.w, g.cell_h));
            let nc = match p.view {
                ViewMode::Details => cols
                    .iter()
                    .find(|(id, _, _)| *id == ColumnId::Name)
                    .map(|&(_, cx, cw)| {
                        (cx + ICON + PAD - bounds.x, cur.y, (cw - ICON - PAD).max(80))
                    })
                    .unwrap_or((0, cur.y, 200)),
                ViewMode::List => (cur.x + ICON + PAD, cur.y, (cur.w - ICON - PAD).max(80)),
                // 图标模式：输入框压在名字那两行上，与格子同宽
                ViewMode::Icons => (cur.x, cur.y + 6 + crate::view::ICON_IMAGE, cur.w),
            };
            if !self.is_preview() {
                self.app.name_cell[self.pane].set(nc);
            }
        }
        let has_ext_col = p.columns.iter().any(|c| c.id == ColumnId::Ext);
        // 搜索结果：名字是完整路径，画成「文件名 + 淡色的所在目录」
        let results = windfm_vfs::results::is_results(&p.path);
        let (date_fmt, size_fmt, zebra) = {
            let c = self.app.config.borrow();
            (c.date_format.clone(), c.size_format, c.zebra)
        };
        let cursor_row = p.sel.cursor;
        let mut icons = self.app.icons.borrow_mut();
        let colors = self.app.colors.borrow();
        // 深色主题用规则里的 fg_dark：按表面亮度判，不依赖配置里的 theme（system 模式下
        // 只有调色板知道现在是明是暗）
        let dark = (pal.bg.r as u32 + pal.bg.g as u32 + pal.bg.b as u32) < 3 * 128;
        let now = std::time::SystemTime::now();
        // 高亮底缩进两边、圆角——现代列表的"胶囊行"，而不是通栏色块；斑马纹仍通栏。
        let inset = |r: Rect| Rect::new(r.x + 3, r.y + 1, r.w - 6, r.h - 2);

        for i in first..last {
            let e: &Entry = &p.entries[i];
            let Some(c) = g.cell(i) else { continue };
            let row = Rect::new(bounds.x + c.x, bounds.y + c.y, c.w, c.h);
            let y = row.y;
            let marked = p.sel.is_marked(&e.name);
            let is_cursor = i == cursor_row;
            // 斑马纹只在详细模式有意义：多列排布下按项号隔一个上色会变成棋盘格
            if zebra && p.view == ViewMode::Details && i % 2 == 1 {
                canvas.fill_rect(
                    row.x as f32,
                    row.y as f32,
                    row.w as f32,
                    row.h as f32,
                    &Paint::fill(pal.surface_alt.scale_alpha(0.45)),
                );
            }
            // 高亮：悬停 → 标记 → 光标（聚焦栏用强调色，非聚焦栏用中性淡底）。
            // 选中底取设计稿那种很淡的蓝（强调色 12% 左右叠在白底上），字不反白——
            // 高亮只是"标一下"，不该把整行变成一块需要重新辨认的色块。
            let mut bg: Option<Color> = None;
            if self.hover == Some(i) {
                bg = Some(pal.text.scale_alpha(0.045));
            }
            if marked {
                bg = Some(pal.accent.scale_alpha(0.14));
            }
            if is_cursor {
                bg = Some(if focused {
                    pal.accent.scale_alpha(if marked { 0.24 } else { 0.12 })
                } else if marked {
                    pal.accent.scale_alpha(0.14)
                } else {
                    pal.text.scale_alpha(0.06)
                });
            }
            let hi = inset(row);
            if let Some(c) = bg {
                canvas.fill_round_rect(
                    hi.x as f32,
                    hi.y as f32,
                    hi.w as f32,
                    hi.h as f32,
                    4.0,
                    &Paint::fill(c),
                );
            }
            if is_cursor && focused {
                canvas.stroke_round_rect(
                    hi.x as f32,
                    hi.y as f32,
                    hi.w as f32,
                    hi.h as f32,
                    4.0,
                    1.0,
                    // 光标框收淡：设计稿的选中行没有描边，但 TC 的光标与标记是两回事，
                    // 得留一道能分辨"光标在这、但它没被标记"的细边
                    &Paint::fill(pal.accent.scale_alpha(0.45)),
                );
            }
            // 前景分两段：主名说"多新"、后缀说"是什么类型"（见 windfm_core::colors）。
            // 标记项整行强调色——它此刻表达的是"我选了它"，压过其余一切。
            // 两段各自缺省时：隐藏 / 系统文件淡字，普通文件正文色。
            let base = if e.attrs.hidden || e.attrs.system {
                pal.text_muted
            } else {
                pal.text
            };
            let ec = colors.colors_for(e, dark, now);
            let pick = |c: Option<(u8, u8, u8)>| match c {
                _ if marked => pal.accent,
                Some((r, g, b)) => Color::rgb(r, g, b),
                None => base,
            };
            let fg = pick(ec.stem);
            let ext_fg = pick(ec.ext);
            // 大小、时间这些次要列退到灰字（设计稿的层次：先看到名字，再看到别的）。
            // 标记项照旧整行强调色。
            let meta_fg = if marked { pal.accent } else { pal.text_muted };
            if p.view != ViewMode::Details {
                let icon_px = if p.view == ViewMode::Icons {
                    crate::view::ICON_IMAGE
                } else {
                    ICON
                };
                let (ix, iy) = if p.view == ViewMode::Icons {
                    (row.x + (row.w - icon_px) / 2, row.y + 6)
                } else {
                    (row.x + PAD, row.y + (row.h - icon_px) / 2)
                };
                let icon = if e.is_parent() {
                    None
                } else {
                    // 大图标模式才要内容缩略图：16 像素的缩略图既看不清，
                    // 又要为一屏几十个文件各读一次盘
                    let want_thumb = p.view == ViewMode::Icons;
                    icons.get(
                        IconKey::for_entry(&p.path, &e.name, e.is_dir_like(), want_thumb),
                        icon_px as u32,
                    )
                };
                match icon {
                    Some(img) => canvas.draw_image(
                        &img,
                        Rect::new(ix, iy, icon_px, icon_px),
                        Fit::Contain,
                        0.0,
                        1.0,
                    ),
                    None => draw_fallback_icon(canvas, ix, iy, icon_px, e, pal),
                }
                let text = if e.is_parent() {
                    ".."
                } else if results {
                    e.display_name()
                } else {
                    &e.name
                };
                if p.view == ViewMode::Icons {
                    let top = row.y + 6 + icon_px + 2;
                    let h = (row.bottom() - top - 4).max(0);
                    // 大图标模式名字要折成两行，折点落在后缀中间的话分段色就成了
                    // 一道莫名其妙的断色。这个模式退回单色，且**取类型色**——
                    // 一屏几十个缩略图，"这是什么"比"这有多新"更要紧。
                    draw_name_lines(canvas, Rect::new(row.x, top, row.w, h), text, ext_fg);
                } else {
                    let tc = Rect::new(
                        row.x + icon_px + PAD,
                        row.y,
                        (row.w - icon_px - PAD).max(0),
                        row.h,
                    );
                    draw_split_name(canvas, tc, text, e.ext(), fg, ext_fg);
                }
                continue;
            }
            for &(id, cx, cw) in &cols {
                let cell = Rect::new(cx, y, cw, ROW_H);
                match id {
                    ColumnId::Name => {
                        // 图标
                        let ix = cx + PAD;
                        let iy = y + (ROW_H - ICON) / 2;
                        let icon = if e.is_parent() {
                            None
                        } else {
                            icons.get(
                                IconKey::for_entry(&p.path, &e.name, e.is_dir_like(), false),
                                ICON as u32,
                            )
                        };
                        match icon {
                            Some(img) => canvas.draw_image(
                                &img,
                                Rect::new(ix, iy, ICON, ICON),
                                Fit::Contain,
                                0.0,
                                1.0,
                            ),
                            None => draw_fallback_icon(canvas, ix, iy, ICON, e, pal),
                        }
                        let text_cell = Rect::new(cx + ICON + PAD, y, cw - ICON - PAD, ROW_H);
                        if results && !e.is_parent() {
                            let split_ext = if has_ext_col { "" } else { e.ext() };
                            draw_result_name(
                                canvas,
                                text_cell,
                                &e.name,
                                has_ext_col,
                                split_ext,
                                (fg, ext_fg, pal.text_subtle),
                            );
                            continue;
                        }
                        let text = if e.is_parent() {
                            ".."
                        } else if has_ext_col {
                            e.stem()
                        } else {
                            &e.name
                        };
                        // 有独立的"扩展名"列时名称列只剩主名，后缀色归那一列管，
                        // 这里就没有可分的了（传空后缀 → 走单段快路）。
                        let split_ext = if has_ext_col { "" } else { e.ext() };
                        draw_split_name(canvas, text_cell, text, split_ext, fg, ext_fg);
                    }
                    ColumnId::Ext => {
                        draw_cell_text(canvas, cell, e.ext(), ext_fg, Align::Start);
                    }
                    ColumnId::Size => {
                        let s = match (e.is_dir_like(), e.size) {
                            (_, Some(b)) => format_size(b, size_fmt),
                            (true, None) => {
                                if e.is_parent() {
                                    String::new()
                                } else {
                                    "<DIR>".to_string()
                                }
                            }
                            (false, None) => String::new(),
                        };
                        draw_cell_text(canvas, cell, &s, meta_fg, Align::End);
                    }
                    ColumnId::Modified => {
                        let s = e
                            .modified
                            .map(|t| format_time(t, &date_fmt))
                            .unwrap_or_default();
                        draw_cell_text(canvas, cell, &s, meta_fg, Align::Start);
                    }
                }
            }
        }
        drop(p);
        self.paint_rubber_band(bounds, canvas, pal);
        self.paint_drag_overlay(bounds, canvas, pal);
        self.paint_right_hold(canvas, pal);
    }

    fn on_event(&mut self, ctx: &mut EventCtx, ev: &Event) -> bool {
        match ev {
            Event::Pointer(p) => self.on_pointer(ctx, p),
            Event::Key(k) => self.on_key(ctx, k),
        }
    }

    fn focusable(&self) -> bool {
        true
    }

    fn cursor(&self) -> CursorShape {
        if self.app.drag.borrow().is_some() {
            CursorShape::Hand
        } else {
            CursorShape::Arrow
        }
    }

    fn wants_right_click(&self) -> bool {
        true
    }
}

/// 没有系统图标时的通用图标：目录画文件夹形，文件画带折角的纸。
/// 取不到系统图标时的兜底图形。
///
/// 所有坐标按 16 像素见方写，再统一乘 `size / 16` 铺到实际坑位上。别把这些数字
/// 直接当像素用：大图标模式给的是 48 像素的坑，照 16 画出来就是一小团缩在左上角，
/// 看着像整个图标漏画了。
fn draw_fallback_icon(
    canvas: &mut dyn Canvas,
    x: i32,
    y: i32,
    size: i32,
    e: &Entry,
    pal: &windui::theme::Palette,
) {
    let s = size as f32 / 16.0;
    let (ox, oy) = (x as f32, y as f32);
    // 基准坐标 -> 实际坐标
    let px = |u: f32| ox + u * s;
    let py = |u: f32| oy + u * s;

    if e.is_parent() {
        draw_parent_icon(canvas, &px, &py, s, pal);
    } else if e.is_dir_like() {
        let c = pal.accent.scale_alpha(0.85);
        canvas.fill_round_rect(
            px(1.0),
            py(3.0),
            14.0 * s,
            11.0 * s,
            2.0 * s,
            &Paint::fill(c),
        );
        canvas.fill_round_rect(px(1.0), py(2.0), 7.0 * s, 4.0 * s, 1.5 * s, &Paint::fill(c));
    } else {
        canvas.stroke_round_rect(
            px(3.5),
            py(1.5),
            10.0 * s,
            13.0 * s,
            1.5 * s,
            1.0 * s,
            &Paint::fill(pal.text_muted),
        );
    }
}

/// `..` 的图标：淡文件夹底 + 一个向上的箭头。
///
/// 它不是磁盘上的东西，问系统要不到图标，只能自己画。画成"文件夹里往上走"而不是
/// 光秃秃一个箭头，是为了在大图标模式下跟同屏的目录看着是一类东西。
fn draw_parent_icon(
    canvas: &mut dyn Canvas,
    px: &dyn Fn(f32) -> f32,
    py: &dyn Fn(f32) -> f32,
    s: f32,
    pal: &windui::theme::Palette,
) {
    let base = pal.accent.scale_alpha(0.30);
    canvas.fill_round_rect(
        px(1.0),
        py(3.0),
        14.0 * s,
        11.0 * s,
        2.0 * s,
        &Paint::fill(base),
    );
    canvas.fill_round_rect(
        px(1.0),
        py(2.0),
        7.0 * s,
        4.0 * s,
        1.5 * s,
        &Paint::fill(base),
    );

    // 箭头压在文件夹上。线宽也得跟着缩，否则 48 像素上是根细丝、16 像素上糊成一坨
    let arrow = Paint::fill(pal.accent);
    let w = (1.7 * s).max(1.0);
    canvas.draw_polyline(&[(px(8.0), py(12.5)), (px(8.0), py(5.5))], w, &arrow);
    canvas.draw_polyline(
        &[(px(4.6), py(8.9)), (px(8.0), py(5.3)), (px(11.4), py(8.9))],
        w,
        &arrow,
    );
}

#[cfg(test)]
mod pure_tests {
    use super::*;

    #[test]
    fn 列矩形_名称列吃掉剩余宽度_最窄80_x累加() {
        let cols = vec![
            Column {
                id: ColumnId::Name,
                width: 0,
            },
            Column {
                id: ColumnId::Ext,
                width: 60,
            },
            Column {
                id: ColumnId::Size,
                width: 90,
            },
        ];
        let r = column_rects(&cols, 10, 400);
        assert_eq!(
            r,
            vec![
                (ColumnId::Name, 10, 250),
                (ColumnId::Ext, 260, 60),
                (ColumnId::Size, 320, 90)
            ]
        );
        // 窗口太窄：名称列不小于 80，其余列溢出到右边（由裁剪处理）
        let r = column_rects(&cols, 0, 100);
        assert_eq!(r[0], (ColumnId::Name, 0, 80));
        assert_eq!(r[1].1, 80);
        // 名称列不在最前也一样按剩余算
        let cols2 = vec![cols[1].clone(), cols[0].clone()];
        let r = column_rects(&cols2, 0, 300);
        assert_eq!(r, vec![(ColumnId::Ext, 0, 60), (ColumnId::Name, 60, 240)]);
    }

    #[test]
    fn 对齐靠平移矩形_居中不会把文字甩出屏幕() {
        // 回归：排版矩形宽 WIDE（逼文字排成一行），若把 Center 交给文字引擎，
        // 它会在这个三万像素宽的矩形里居中——图标画得好好的，名字一个字看不见。
        let inner = Rect::new(100, 10, 200, 20);

        let (start, a) = line_rect(inner, 0, Align::Start);
        assert_eq!(start.x, inner.x, "左对齐从单元格左沿起");
        assert_eq!(a, Align::Start);

        let (end, a) = line_rect(inner, 0, Align::End);
        assert_eq!(
            end.x + end.w,
            inner.x + inner.w,
            "右对齐让排版矩形的右端贴住单元格右沿"
        );
        // 回归：这里必须仍是 End。矩形左沿在负三万像素处，交给引擎左对齐就是画到
        // 那儿去——症状是右对齐的列整列空白，而左对齐的列一切正常。
        assert_eq!(a, Align::End, "右对齐要让引擎也右对齐，两头才对得上");

        // 文字宽 60，居中后左沿应在 100 + (200-60)/2 = 170
        let (mid, a) = line_rect(inner, 60, Align::Center);
        assert_eq!(mid.x, 170);
        // 居中是唯一要自己算起点的：交给引擎会居中到三万像素宽矩形的中间去
        assert_eq!(a, Align::Start, "居中已经算进矩形起点，引擎按左对齐画");
        assert!(
            mid.x >= inner.x && mid.x < inner.x + inner.w,
            "居中起点跑出了单元格：{}",
            mid.x
        );
        // 文字放不下时不让起点跑到单元格左边去（裁剪矩形会把左半截切掉）
        let (wide_text, _) = line_rect(inner, 999, Align::Center);
        assert_eq!(wide_text.x, inner.x);
    }

    #[test]
    fn 最长前缀二分_在字符边界上切() {
        // 每个字符按 10 宽算
        let w = |s: &str| s.chars().count() as i32 * 10;
        assert_eq!(fit_prefix("abcdef", 35, w), 3);
        assert_eq!(fit_prefix("abcdef", 60, w), 6);
        assert_eq!(fit_prefix("abcdef", 5, w), 0);
        // 多字节字符不能切在字节中间——切了就 panic，这里能跑完即证明按字符切
        let s = "中文名字很长";
        let n = fit_prefix(s, 35, w);
        let byte = s.char_indices().nth(n).map(|(i, _)| i).unwrap_or(s.len());
        let _ = s.split_at(byte);
        assert_eq!(n, 3);
    }

    #[test]
    fn 省略号截断_按字符二分_取能放下的最长前缀() {
        // 每个字符 10 px 宽（省略号也算一个字符）
        let m = |s: &str| s.chars().count() as i32 * 10;
        assert_eq!(ellipsize("abcdefgh", 50, m), "abcd…");
        assert_eq!(ellipsize("abcdefgh", 10, m), "…", "只放得下省略号");
        assert_eq!(ellipsize("abcdefgh", 0, m), "…", "再窄也画个省略号，不能空");
        assert_eq!(
            ellipsize("报告最终版.docx", 40, m),
            "报告最…",
            "按字符不按字节切，不会切坏多字节"
        );
        assert_eq!(ellipsize("", 100, m), "…");
        assert_eq!(
            ellipsize("ab", 30, m),
            "a…",
            "全文视为恒放不下（调用方只在整段放不下时才调），最多给 n-1 个字符"
        );
    }
}

/// 面板键盘分发的集成测试：真 AppCtx（临时目录、真 VFS）+ windui 借出的 EventCtx。
/// 这里是 Delete / F2 / Enter / 方向键的分发入口，出错就是删错、改错、进错目录。
#[cfg(test)]
mod key_tests {
    use super::*;
    use crate::app::AppCtx;
    use windui::core::DispatchResult;
    use windui::event::KeyEvent;

    struct Fx {
        dir: PathBuf,
        app: Rc<AppCtx>,
        body: Body,
    }

    fn fixture(name: &str) -> Fx {
        let (_root, dir, app) = crate::app::test_fixture::app_in_temp(&format!("key-{name}"));
        let body = Body::new(app.clone(), 0);
        Fx { dir, app, body }
    }

    impl Fx {
        fn names(&self) -> Vec<String> {
            self.app
                .pane(0)
                .borrow()
                .entries
                .iter()
                .map(|e| e.name.clone())
                .collect()
        }
        fn cursor(&self) -> String {
            self.app
                .pane(0)
                .borrow()
                .cursor_entry()
                .unwrap()
                .name
                .clone()
        }
        fn press(&mut self, key: Key) -> DispatchResult {
            self.press_mod(key, false, false)
        }
        /// 控件**自己**是否要了这个键。
        ///
        /// 不能看 `DispatchResult::consumed`：那是 `Tree::dispatch_key` 按控件返回值
        /// 填的，而这里是直接调 `on_key`，绕过了那一层——它恒为 false，据它断言的
        /// 测试全都恒真。
        fn handled(&mut self, key: Key, shift: bool, ctrl: bool) -> bool {
            let ev = KeyEvent {
                key,
                pressed: true,
                shift,
                ctrl,
                alt: false,
                meta: false,
            };
            let body = &mut self.body;
            let mut out = false;
            windui::testing::run_with_ctx(|ctx| {
                out = body.on_key(ctx, &ev);
            });
            out
        }
        fn press_mod(&mut self, key: Key, shift: bool, ctrl: bool) -> DispatchResult {
            let ev = KeyEvent {
                key,
                pressed: true,
                shift,
                ctrl,
                alt: false,
                meta: false,
            };
            let body = &mut self.body;
            windui::testing::run_with_ctx(|ctx| {
                body.on_key(ctx, &ev);
            })
        }
    }

    impl Drop for Fx {
        fn drop(&mut self) {
            if let Some(root) = self.dir.parent() {
                let _ = std::fs::remove_dir_all(root);
            }
        }
    }

    /// Space 标记并算容量后，系统补来的 `' '` 不能流进快速搜索。
    ///
    /// 曾经的现象：一个目录里**第一次**按 Space 算容量，光标跳到别处——那个空格成了
    /// 搜索词，跳到第一个名字带空格的项上；打字即过滤的模式下更是把列表筛了一遍。
    /// 第二次按时搜索词变成两个空格、匹配不上，所以"再按就好了"。
    #[test]
    fn 空格算容量后_补来的空格字符不进快速搜索() {
        for filter in [false, true] {
            let mut fx = fixture(&format!("space-char-{filter}"));
            std::fs::create_dir(fx.dir.join("with space")).unwrap();
            fx.app.load_initial(0); // 同步重读，让它进列表
            fx.app.config.borrow_mut().quick_search_filter = filter;
            fx.press(Key::Down);
            let before = fx.cursor();
            assert_eq!(before, "sub");
            // 真机上的顺序：WM_KEYDOWN(Space) → WM_CHAR(' ')
            fx.press(Key::Space);
            fx.press(Key::Char(' '));
            // 全角标点状态下补来的是全角空格，同样要吞
            fx.press(Key::Space);
            fx.press(Key::Char('\u{3000}'));
            fx.press(Key::Space);
            let p = fx.app.pane(0).borrow();
            assert!(p.sel.is_marked("sub"), "Space 本身照常标记");
            assert_eq!(
                p.cursor_entry().map(|e| e.name.as_str()),
                Some("sub"),
                "filter={filter}：光标不该跳走"
            );
            assert!(
                p.quick_search.is_empty(),
                "filter={filter}：没打字就不该有搜索词"
            );
            assert!(!p.filtering, "filter={filter}：也不该进入过滤态");
        }
    }

    /// 只吞**紧挨着**的那一个：之后正常打的空格（名字里本来就有空格）照常收。
    #[test]
    fn 只吞紧随命令键的那个字符() {
        let mut fx = fixture("space-char-once");
        fx.press(Key::Space);
        fx.press(Key::Char(' '));
        fx.press(Key::Char('a'));
        fx.press(Key::Char(' '));
        assert_eq!(fx.app.pane(0).borrow().quick_search, "a ");
    }

    #[test]
    fn 方向键_移光标_shift扩展标记_home_end() {
        let mut fx = fixture("nav");
        assert_eq!(fx.names(), vec!["..", "sub", "a.txt", "b.txt"]);
        assert_eq!(fx.cursor(), "..");
        fx.press(Key::Down);
        assert_eq!(fx.cursor(), "sub");
        fx.press(Key::End);
        assert_eq!(fx.cursor(), "b.txt");
        fx.press(Key::Down);
        assert_eq!(fx.cursor(), "b.txt", "到底不越界");
        fx.press(Key::Home);
        assert_eq!(fx.cursor(), "..");
        fx.press(Key::Up);
        assert_eq!(fx.cursor(), "..", "到顶不越界");
        // Shift+Down 从 sub 起扩展标记
        fx.press(Key::Down);
        fx.press_mod(Key::Down, true, false);
        fx.press_mod(Key::Down, true, false);
        let p = fx.app.pane(0).borrow();
        assert!(p.sel.is_marked("sub") && p.sel.is_marked("a.txt"));
        assert!(!p.sel.is_marked(".."), "`..` 永远不被标记");
    }

    #[test]
    fn insert_标记并下移_目标集合按标记算() {
        let mut fx = fixture("mark");
        fx.press(Key::Down);
        fx.press(Key::Insert);
        assert_eq!(fx.cursor(), "a.txt", "Insert 后下移");
        let p = fx.app.pane(0).borrow();
        assert!(p.sel.is_marked("sub"));
        assert_eq!(
            p.target_paths(),
            vec![fx.dir.join("sub")],
            "有标记时操作对象是标记集"
        );
        drop(p);
        fx.press(Key::Insert);
        assert!(fx.app.pane(0).borrow().sel.is_marked("a.txt"));
    }

    #[test]
    fn delete_先弹确认_不直接删() {
        let mut fx = fixture("delete");
        fx.press(Key::End); // b.txt
        let res = fx.press(Key::Delete);
        assert_eq!(res.open_windows.len(), 1, "应弹确认窗口");
        assert!(fx.dir.join("b.txt").exists(), "确认之前文件不能动");
        let kind = fx.app.dialogs.confirm_kind.borrow().clone();
        match kind {
            Some(crate::app::ConfirmKind::DeleteTrash(paths)) => {
                assert_eq!(paths, vec![fx.dir.join("b.txt")]);
            }
            other => panic!("应是回收站删除确认，得到 {other:?}"),
        }
        // 光标在 `..` 上：没有操作对象，只提示，不弹窗
        fx.press(Key::Home);
        let res = fx.press(Key::Delete);
        assert!(res.open_windows.is_empty());
        assert!(res.toast.is_some());
    }

    /// F2 就地改名：不弹窗，输入框的状态落在光标那一行上，正文预填旧名。
    /// 选主名 / 全选的分寸在 `windfm_core::stem_range`（有单测），这里只管触发。
    #[test]
    fn f2_就地重命名_不弹窗_落在光标行() {
        let mut fx = fixture("rename");
        fx.press(Key::End); // b.txt，第 3 行（`..`, sub, a.txt, b.txt）
                            // 输入框的位置取自绘制时记下的光标格子；测试里不跑 paint，直接摆一个进去
        fx.app.name_cell[0].set((12, 3 * ROW_H, 180));
        let res = fx.press(Key::F(2));
        assert!(res.open_windows.is_empty(), "就地改名不该弹窗");
        assert_eq!(fx.app.rename_text.get(), "b.txt");
        let st = fx
            .app
            .inline_rename
            .with(|v| v.first().cloned())
            .expect("应在就地编辑");
        assert_eq!(st.old, "b.txt");
        assert_eq!(st.pane, 0);
        // 位置直接来自绘制记下的内容坐标——网格模式下"第几项"乘行高已不是纵坐标
        assert_eq!((st.x, st.y, st.w), (12, 3 * ROW_H, 180));

        // 收掉编辑框时要安排把焦点还给面板，否则按键分发无处可去
        fx.app.end_inline_edit();
        assert!(fx.app.inline_rename.with(|v| v.is_empty()));
        assert!(fx.app.refocus_panel.get(), "结束编辑应请求把焦点抢回面板");
    }

    /// Ctrl+L 让地址栏就地变输入框，同样不弹窗。
    #[test]
    fn ctrl_l_地址栏就地编辑() {
        let mut fx = fixture("goto");
        let res = fx.press_mod(Key::Other(u32::from(b'L')), false, true);
        assert!(res.open_windows.is_empty(), "就地编辑路径不该弹窗");
        assert_eq!(
            fx.app.edit_path[0].with(|v| v.first().cloned()),
            Some(fx.dir.to_string_lossy().into_owned())
        );
        assert_eq!(fx.app.path_text[0].get(), fx.dir.to_string_lossy());
        fx.app.end_inline_edit();
        assert!(fx.app.edit_path[0].with(|v| v.is_empty()));
    }

    #[test]
    fn 打字快速搜索_跳到匹配_esc清除_backspace无词时回上级() {
        let mut fx = fixture("quick");
        fx.press(Key::Char('b'));
        // 目录是 [.., sub, a.txt, b.txt]。默认只从名字开头匹配，所以落在 b.txt 上；
        // 打开「任意位置」后同样一下会先停在 `sub`（它里头也有个 b）——那条路子由
        // core 的 `name_matches` 用例覆盖
        assert_eq!(fx.cursor(), "b.txt");
        assert_eq!(fx.app.pane(0).borrow().quick_search, "b");
        fx.press(Key::Backspace);
        assert_eq!(
            fx.app.pane(0).borrow().quick_search,
            "",
            "有词时 Backspace 删词"
        );
        assert!(fx.app.pane(0).borrow().pending_path.is_none(), "不是回上级");
        fx.press(Key::Char('s'));
        fx.press(Key::Escape);
        assert_eq!(fx.app.pane(0).borrow().quick_search, "");
        // 没词：Backspace = 回上级目录
        fx.press(Key::Backspace);
        assert_eq!(
            fx.app.pane(0).borrow().pending_path.as_deref(),
            fx.dir.parent(),
            "应开始导航到父目录"
        );
    }

    #[test]
    fn enter_进目录_文件不导航() {
        let mut fx = fixture("enter");
        fx.press(Key::Down); // sub
        fx.press(Key::Enter);
        assert_eq!(
            fx.app.pane(0).borrow().pending_path,
            Some(fx.dir.join("sub"))
        );
    }

    #[test]
    fn 删除到不支持回收站的位置时_提示说永久删除() {
        // 临时目录在本地盘上，必然有回收站 -> 普通删除应当还是"移到回收站"。
        let mut fx = fixture("del-recycle");
        fx.press(Key::Down); // sub
        fx.press(Key::Delete);
        let text = fx.app.dialogs.confirm_text.get();
        assert!(
            text.contains("回收站") && !text.contains("不可恢复"),
            "本地盘上应当提示移到回收站，实为：{text}"
        );
    }

    #[test]
    fn shift变体只作用于删除() {
        use windfm_core::Command;
        assert_eq!(
            commands::shift_variant(Command::Delete),
            Some(Command::DeletePermanent),
            "Shift+删除 = 永久删除，Windows 通行约定"
        );
        // 别的命令不能被悄悄换掉：按住 Shift 点复制仍应是复制
        assert_eq!(commands::shift_variant(Command::Copy), None);
        assert_eq!(commands::shift_variant(Command::Move), None);
        assert_eq!(commands::shift_variant(Command::DeletePermanent), None);
    }

    #[test]
    fn 右键长按弹出菜单后_不再处于按下态() {
        // 回归：此前弹完只标一个"已弹过"，`self.right` 仍是 Some——状态上还是
        // 右键按着，菜单开着时一动鼠标就走右键拖动刷选那条路。而菜单是模态的，
        // 这次按下的 Up 很可能永远回不到面板，状态便一直挂着。
        let mut fx = fixture("right-hold");
        fx.app.config.borrow_mut().right_menu_delay_ms = 0;

        fx.body.right = Some(RightDrag {
            mark_on: true,
            moved: false,
            down_ms: 0,
            last_row: 1,
            pos: Point::new(20, 30),
            frac: 0.0,
            hint: false,
        });

        let body = &mut fx.body;
        let res = windui::testing::run_with_ctx(|ctx| {
            body.on_update(ctx);
        });

        assert!(res.menu.is_some(), "按住够时长应当弹出菜单");
        assert!(
            fx.body.right.is_none(),
            "弹出后必须结束这次右键交互，否则移动鼠标会继续刷选"
        );
    }

    #[test]
    fn 没按够时长不弹菜单_状态留着等松手() {
        let mut fx = fixture("right-short");
        fx.app.config.borrow_mut().right_menu_delay_ms = 60_000;

        fx.body.right = Some(RightDrag {
            mark_on: true,
            moved: false,
            down_ms: 0,
            last_row: 1,
            pos: Point::new(20, 30),
            frac: 0.0,
            hint: false,
        });

        let body = &mut fx.body;
        let res = windui::testing::run_with_ctx(|ctx| {
            body.on_update(ctx);
        });
        assert!(res.menu.is_none(), "没按够就不该弹");
        assert!(fx.body.right.is_some(), "还按着，状态得留着");
    }

    #[test]
    fn 静默期内不给长按提示() {
        // TC 模式下右键点一下是"标记这一项"，连点十项不该闪十次进度环。
        let mut fx = fixture("right-hint-quiet");
        {
            let mut c = fx.app.config.borrow_mut();
            c.right_menu_delay_ms = 60_000;
            c.right_menu_hint_ms = 60_000; // 永远到不了
        }
        fx.body.right = Some(RightDrag {
            mark_on: true,
            moved: false,
            down_ms: 0,
            last_row: 1,
            pos: Point::new(20, 30),
            frac: 0.0,
            hint: true, // 先置真，证明是 on_update 把它按下去的
        });

        let body = &mut fx.body;
        windui::testing::run_with_ctx(|ctx| {
            body.on_update(ctx);
        });
        assert!(
            !fx.body.right.as_ref().unwrap().hint,
            "没过静默期就不该给提示"
        );
    }

    #[test]
    fn 过了静默期才给长按提示() {
        let mut fx = fixture("right-hint-on");
        {
            let mut c = fx.app.config.borrow_mut();
            c.right_menu_delay_ms = 60_000;
            c.right_menu_hint_ms = 0; // 立刻就过
        }
        fx.body.right = Some(RightDrag {
            mark_on: true,
            moved: false,
            down_ms: 0,
            last_row: 1,
            pos: Point::new(20, 30),
            frac: 0.0,
            hint: false,
        });

        let body = &mut fx.body;
        windui::testing::run_with_ctx(|ctx| {
            body.on_update(ctx);
        });
        // 测试时钟固定在 0，按住时长量不出中间态，这里只验"该不该给提示"这一位。
        assert!(fx.body.right.as_ref().unwrap().hint, "过了静默期就该给提示");
    }

    #[test]
    fn 静默期长于总时长时按总时长截断() {
        // 配歪了也不能让提示永远不出现——否则用户只会以为长按坏了。
        assert_eq!(hold_hint_ms(500, 60_000), 500);
        // 正常配比原样透传
        assert_eq!(hold_hint_ms(500, 120), 120);
        // 两头的极端值都不该恐慌
        assert_eq!(hold_hint_ms(0, 0), 0);
        assert_eq!(hold_hint_ms(0, 120), 0);
    }

    #[test]
    fn 按住期间移动过就不再弹菜单() {
        // 右键拖着刷选是另一种手势，刷完松手不该冒出个菜单。
        let mut fx = fixture("right-moved");
        fx.app.config.borrow_mut().right_menu_delay_ms = 0;

        fx.body.right = Some(RightDrag {
            mark_on: true,
            moved: true,
            down_ms: 0,
            last_row: 1,
            pos: Point::new(20, 30),
            frac: 0.0,
            hint: false,
        });

        let body = &mut fx.body;
        let res = windui::testing::run_with_ctx(|ctx| {
            body.on_update(ctx);
        });
        assert!(res.menu.is_none(), "移动过就是刷选手势，不弹菜单");
        assert!(fx.body.right.is_some());
    }

    #[test]
    fn 拖动中按esc取消_不再落下() {
        let mut fx = fixture("drag-esc");
        // 造一个进行中的拖动（等价于 begin_drag 的结果）
        *fx.app.drag.borrow_mut() = Some(crate::app::DragState {
            #[cfg(windows)]
            native_pos: None,
            #[cfg(windows)]
            native_viewports: Default::default(),
            from_pane: 0,
            sources: vec![fx.dir.join("a.txt")],
            pos: windui::geometry::Point::new(10, 10),
            target: None,
            viewport: Default::default(),
            tab: None,
            tab_since_ms: 0,
        });
        assert!(fx.app.drag.borrow().is_some());

        fx.press(Key::Escape);
        assert!(
            fx.app.drag.borrow().is_none(),
            "Esc 必须把拖动状态清掉，否则角标还挂在指针旁、松手还会真的落下"
        );

        // 没有拖动时，Esc 仍走原来的快速搜索清除那条路，且照旧被消费
        assert!(
            fx.handled(Key::Escape, false, false),
            "面板上的 Esc 永远消费，不消费会触发宿主的关窗兜底"
        );
    }

    #[cfg(windows)]
    #[test]
    fn native_drag_hover_switches_tab_and_resolves_drop_at_final_position() {
        use crate::app::{InputKind, UiMsg, DRAG_TAB_SWITCH_MS};

        let mut fx = fixture("native-drag-hover");
        let target = fx.dir.join("sub");
        fx.app.new_tab(1, Some(target.clone()));
        fx.app.switch_tab(1, 0);
        fx.app.config.borrow_mut().confirm_copy = true;
        fx.app.tab_rects[1]
            .borrow_mut()
            .push((Rect::new(50, 0, 50, 20), 1));

        let source = fx.dir.join("a.txt");
        let over_tab = Point::new(60, 10);
        *fx.app.drag.borrow_mut() = Some(crate::app::DragState {
            native_pos: Some(over_tab),
            native_viewports: Default::default(),
            from_pane: 0,
            sources: vec![source.clone()],
            pos: Point::new(0, 0),
            target: None,
            viewport: Default::default(),
            tab: None,
            tab_since_ms: 0,
        });
        let frame = |body: &mut Body, ms| {
            windui::testing::set_frame_clock_ms(ms);
            windui::testing::run_with_ctx(|ctx| body.on_update(ctx));
        };
        frame(&mut fx.body, 100);
        assert_eq!(fx.app.drag.borrow().as_ref().unwrap().tab, Some((1, 1)));
        assert_eq!(fx.app.cur_tab[1].get(), 0);

        fx.app.drag.borrow_mut().as_mut().unwrap().native_pos = None;
        frame(&mut fx.body, 100 + DRAG_TAB_SWITCH_MS);
        assert_eq!(fx.app.drag.borrow().as_ref().unwrap().tab, None);
        assert_eq!(fx.app.cur_tab[1].get(), 0);

        fx.app.drag.borrow_mut().as_mut().unwrap().native_pos = Some(over_tab);
        frame(&mut fx.body, 200 + DRAG_TAB_SWITCH_MS);
        assert_eq!(fx.app.cur_tab[1].get(), 0);
        frame(&mut fx.body, 200 + 2 * DRAG_TAB_SWITCH_MS);
        assert_eq!(fx.app.cur_tab[1].get(), 1);

        fx.app.switch_tab(1, 0);
        fx.app.drag.borrow_mut().take();
        let dest = commands::internal_drop_destination(&fx.app, [None; 2], over_tab).unwrap();
        windui::testing::run_with_ctx(|ctx| {
            fx.app.on_msg(
                ctx,
                UiMsg::NativeDrop {
                    sources: vec![source.clone()],
                    dest,
                    shift: true,
                },
            );
        });
        assert_eq!(fx.app.dialogs.input_text.get(), target.to_string_lossy());
        assert!(
            matches!(&*fx.app.dialogs.input_kind.borrow(), Some(InputKind::Drop { sources, copy: false }) if sources == &[source])
        );
        windui::testing::set_frame_clock_ms(0);
    }

    #[cfg(windows)]
    #[test]
    fn native_drop_keeps_directory_hit_even_if_entries_change_before_dispatch() {
        use crate::app::UiMsg;

        let fx = fixture("native-drag-dir");
        fx.app.config.borrow_mut().confirm_copy = true;
        let viewport = Rect::new(40, 20, 300, 200);
        let viewports = [Some((viewport, viewport.y)), None];
        let pos = {
            let pane = fx.app.pane(0).borrow();
            let row = pane.entries.iter().position(|e| e.name == "sub").unwrap();
            let cell = Grid::new(pane.view, pane.entries.len(), viewport.w)
                .cell(row)
                .unwrap();
            Point::new(viewport.x + cell.x + 1, viewport.y + cell.y + 1)
        };
        let dest = commands::internal_drop_destination(&fx.app, viewports, pos).unwrap();
        assert_eq!(dest, fx.dir.join("sub"));
        fx.app.pane(0).borrow_mut().entries.clear();
        windui::testing::run_with_ctx(|ctx| {
            fx.app.on_msg(
                ctx,
                UiMsg::NativeDrop {
                    sources: vec![fx.dir.join("a.txt")],
                    dest,
                    shift: false,
                },
            );
        });
        assert_eq!(
            fx.app.dialogs.input_text.get(),
            fx.dir.join("sub").to_string_lossy()
        );
    }

    #[test]
    fn 未绑定的键不消费() {
        let mut fx = fixture("unbound");
        assert!(
            !fx.handled(Key::F(11), true, true),
            "没绑定的键必须放行，否则宿主的兜底（Tab 导航、菜单栏热键）全被吞"
        );
    }

    #[test]
    fn f7新建目录_预填光标处的名字_在_上则留空() {
        let mut fx = fixture("mkdir-seed");
        // 光标停在 `..` 上：不该拿父目录的名字当种子。
        assert_eq!(fx.cursor(), "..");
        let res = fx.press(Key::F(7));
        assert_eq!(res.open_windows.len(), 1, "F7 应开出新建目录对话框");
        assert_eq!(fx.app.dialogs.input_text.get(), "", "光标在 `..` 上时留空");

        fx.press(Key::Down); // sub
        assert_eq!(fx.cursor(), "sub");
        fx.press(Key::F(7));
        assert_eq!(
            fx.app.dialogs.input_text.get(),
            "sub",
            "预填光标处那一项的名字，供直接覆盖或改几个字符"
        );
        assert_eq!(
            fx.app.dialogs.input_select.get(),
            None,
            "不指定选区即全选：打字直接覆盖"
        );
    }

    #[test]
    fn 要目标目录的输入框才挂快捷区() {
        use crate::app::{DestMode, InputKind};
        assert_eq!(InputKind::MkDir.dest_mode(), DestMode::None);
        assert_eq!(
            InputKind::Rename { old: "a".into() }.dest_mode(),
            DestMode::None
        );
        assert_eq!(InputKind::GoTo.dest_mode(), DestMode::Dir);
        assert_eq!(
            InputKind::Drop {
                sources: vec![],
                copy: true
            }
            .dest_mode(),
            DestMode::Dir
        );
    }
}
