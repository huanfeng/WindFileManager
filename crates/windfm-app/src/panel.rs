//! 文件面板：自绘表头（`Header`）与正文（`Body`）。
//!
//! 为什么自绘而不用 windui 的 `table_virtual`：TC 的面板语义——光标与标记独立、右键
//! 标记、像素级列宽拖拽、按名字保持标记——与表格控件"每行一棵节点树 + 首列复选框"
//! 的模型不兼容。正文放在 windui `scroll` 容器里，`measure` 报出总高，`paint` 只画
//! `cull_rect` 内的行；滚动条、滚轮、惯性、拖拽捕获全部复用框架。

use std::cell::Cell;
use std::rc::Rc;

use windui::core::{EventCtx, Layout, Widget};
use windui::event::{CursorShape, Event, Key, MouseButton, PointerKind};
use windui::geometry::{Color, Point, Rect, Size};
use windui::render::image::Fit;
use windui::render::{Canvas, Paint};
use windui::spec::Align;
use windui::style::Style;
use windui::text::{TextEngine, TextStyle};

use windfm_core::format::{format_time, grouped};
use windfm_core::{Entry, SelectionMode, SortKey, SortOrder};
use windfm_shell::IconKey;

use crate::app::AppCtx;
use crate::commands;

pub const ROW_H: i32 = 24;
pub const HEADER_H: i32 = 26;
const ICON: i32 = 16;
const PAD: i32 = 6;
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

/// 在 `cell` 内画一行单行文字，超宽裁掉。
fn draw_cell_text(canvas: &mut dyn Canvas, cell: Rect, text: &str, color: Color, align: Align) {
    if text.is_empty() || cell.w <= 0 {
        return;
    }
    let inner = Rect::new(cell.x + PAD, cell.y, (cell.w - PAD * 2).max(0), cell.h);
    canvas.save();
    canvas.clip_rect(inner);
    canvas.draw_text(text, inner, color, align, &text_style());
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
}

impl Header {
    pub fn new(app: Rc<AppCtx>, pane: usize) -> Self {
        Self {
            app,
            pane,
            drag: None,
            on_border: Cell::new(false),
            pressed_col: None,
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
        canvas.fill_rect(
            bounds.x as f32,
            bounds.y as f32,
            bounds.w as f32,
            bounds.h as f32,
            &Paint::fill(pal.surface_alt),
        );
        let p = self.app.pane(self.pane).borrow();
        let rects = column_rects(&p.columns, bounds.x, bounds.w);
        for (id, x, w) in rects {
            let cell = Rect::new(x, bounds.y, w, bounds.h);
            let mut title = id.title().to_string();
            if p.sort.key == id.sort_key() {
                title.push(' ');
                title.push(match p.sort.order {
                    SortOrder::Asc => '▲',
                    SortOrder::Desc => '▼',
                });
            }
            let align = if id.right_aligned() {
                Align::End
            } else {
                Align::Start
            };
            draw_cell_text(canvas, cell, &title, pal.text_muted, align);
            if id != ColumnId::Name {
                canvas.fill_rect(
                    x as f32,
                    (bounds.y + 5) as f32,
                    1.0,
                    (bounds.h - 10) as f32,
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
            PointerKind::Down if p.button == MouseButton::Right => {
                let items = commands::columns_menu_items(&self.app, self.pane);
                ctx.show_context_menu(p.pos, items);
                true
            }
            PointerKind::Leave => {
                self.on_border.set(false);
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
}

pub struct Body {
    app: Rc<AppCtx>,
    pane: usize,
    /// 左键在某行按下的位置与行号：移动超过阈值就变成拖放。
    press: Option<(Point, usize)>,
    /// 上一帧滚动容器的视口高：正文至少撑到这么高，行下方的空白才归正文（点空白聚焦、
    /// 右键背景菜单）。`measure` 拿到的可用高是无限的，只能从上一帧取。
    view_h: Cell<i32>,
    hover: Option<usize>,
    right: Option<RightDrag>,
    /// 资源管理器模式：右键按下后等松开再弹菜单。
    explorer_menu_pending: bool,
}

impl Body {
    pub fn new(app: Rc<AppCtx>, pane: usize) -> Self {
        Self {
            app,
            pane,
            press: None,
            view_h: Cell::new(0),
            hover: None,
            right: None,
            explorer_menu_pending: false,
        }
    }

    fn row_at(&self, bounds: Rect, pos: Point) -> Option<usize> {
        if pos.x < bounds.x || pos.x >= bounds.right() || pos.y < bounds.y {
            return None;
        }
        let i = ((pos.y - bounds.y) / ROW_H) as usize;
        let n = self.app.pane(self.pane).borrow().entries.len();
        (i < n).then_some(i)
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

    fn page_rows(&self, ctx: &mut EventCtx) -> usize {
        self.scroll_parent(ctx)
            .map(|(_, h)| (h / ROW_H).max(1) as usize)
            .unwrap_or(20)
    }

    /// 把光标行滚进视口。
    fn scroll_to_cursor(&self, ctx: &mut EventCtx) {
        let cursor = self.app.pane(self.pane).borrow().sel.cursor as i32;
        let Some((sid, view_h)) = self.scroll_parent(ctx) else {
            return;
        };
        let top = cursor * ROW_H;
        let bottom = top + ROW_H;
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

    /// 快速搜索：从光标之后找第一个以前缀开头的条目（不区分大小写），找不到再从头找。
    fn quick_jump(&mut self, ctx: &mut EventCtx) {
        let hit = {
            let p = self.app.pane(self.pane).borrow();
            let q = p.quick_search.to_lowercase();
            if q.is_empty() {
                None
            } else {
                let n = p.entries.len();
                let start = p.sel.cursor;
                (0..n)
                    .map(|k| (start + k) % n)
                    .find(|&i| p.entries[i].name.to_lowercase().starts_with(&q))
            }
        };
        if let Some(i) = hit {
            self.move_cursor(ctx, i, false);
        } else {
            self.app.update_status(self.pane);
            ctx.mark_dirty();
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
        *self.app.drag.borrow_mut() = Some(crate::app::DragState {
            from_pane: self.pane,
            sources,
            pos,
            target: self.app.drag_target_at(pos),
        });
        ctx.capture();
        ctx.mark_dirty_all();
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
            let y = bounds.y + r as i32 * ROW_H;
            canvas.stroke_round_rect(
                bounds.x as f32 + 1.5,
                y as f32 + 0.5,
                bounds.w as f32 - 3.0,
                ROW_H as f32 - 1.0,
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
                    e.name.clone()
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

    fn update_drag(&mut self, ctx: &mut EventCtx, pos: Point) {
        let target = self.app.drag_target_at(pos);
        let mut d = self.app.drag.borrow_mut();
        if let Some(d) = d.as_mut() {
            let changed = d.target != target;
            d.pos = pos;
            d.target = target;
            drop(d);
            // 角标跟着指针走，落点变了才两栏都重绘
            if changed {
                ctx.mark_dirty_all();
            } else {
                ctx.mark_dirty();
            }
        }
    }

    fn context_menu(&self, ctx: &mut EventCtx, pos: Point) {
        commands::open_context_menu(&self.app, ctx, self.pane, pos, false);
    }

    fn on_pointer(&mut self, ctx: &mut EventCtx, p: &windui::event::PointerEvent) -> bool {
        let bounds = ctx.bounds();
        let row = self.row_at(bounds, p.pos);
        let mode = self.app.config.borrow().selection_mode;
        match p.kind {
            PointerKind::Enter | PointerKind::Move => {
                if self.app.drag.borrow().is_some() {
                    self.update_drag(ctx, p.pos);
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
                self.app.active.set(self.pane);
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
                            // 裸点击：TC 模式只移光标；资源管理器模式单击即选中
                            match mode {
                                SelectionMode::Tc => {}
                                SelectionMode::Explorer => {
                                    ps.sel.clear();
                                    ps.sel.set(&entries[r], true);
                                }
                            }
                            ps.sel.anchor = Some(r);
                        }
                        ps.sel.cursor = r;
                        ps.entries = entries;
                    }
                    self.app.update_status(self.pane);
                    if p.click_count >= 2 && !with_mods {
                        self.press = None;
                        commands::activate(&self.app, ctx, self.pane);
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
                }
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
                    let delay = self.app.config.borrow().right_menu_delay_ms;
                    if !rd.moved && ctx.now_ms().saturating_sub(rd.down_ms) >= delay {
                        self.context_menu(ctx, p.pos);
                    }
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
                if self.press.take().is_some() {
                    ctx.release_capture();
                }
                if self.app.drag.borrow().is_some() {
                    ctx.release_capture();
                    self.update_drag(ctx, p.pos);
                    let drag = self.app.drag.borrow_mut().take();
                    if let Some(d) = drag {
                        commands::drop_internal(&self.app, ctx, d, p.mods.shift);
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
        // 快速搜索：裸字符累积
        if let Key::Char(c) = ev.key {
            if plain && !c.is_control() {
                self.app.pane(self.pane).borrow_mut().quick_search.push(c);
                self.quick_jump(ctx);
                return true;
            }
        }
        let qs_active = !self.app.pane(self.pane).borrow().quick_search.is_empty();
        match ev.key {
            // 面板上的 Escape 永远被消费：不消费会触发宿主的"关窗兜底"。
            Key::Escape => {
                if qs_active {
                    self.app.pane(self.pane).borrow_mut().quick_search.clear();
                    self.app.update_status(self.pane);
                    ctx.mark_dirty();
                }
                return true;
            }
            Key::Backspace if qs_active && plain => {
                self.app.pane(self.pane).borrow_mut().quick_search.pop();
                self.quick_jump(ctx);
                return true;
            }
            Key::Up if plain => {
                let c = self.app.pane(self.pane).borrow().sel.cursor;
                self.move_cursor(ctx, c.saturating_sub(1), ev.shift);
                return true;
            }
            Key::Down if plain => {
                let c = self.app.pane(self.pane).borrow().sel.cursor;
                self.move_cursor(ctx, c + 1, ev.shift);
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
        match cmd {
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
        }
    }
}

impl Widget for Body {
    fn measure(&self, avail: Size, _style: &Style, _text: &mut dyn TextEngine) -> Size {
        let n = self.app.pane(self.pane).borrow().entries.len().max(1) as i32;
        Size::new(avail.w, (n * ROW_H).max(self.view_h.get()))
    }

    fn on_update(&mut self, ctx: &mut EventCtx) {
        self.app.tick();
        commands::run_pending(&self.app, ctx);
        if let Some((_, h)) = self.scroll_parent(ctx) {
            if h != self.view_h.get() {
                self.view_h.set(h);
                ctx.mark_layout_dirty();
            }
        }
        self.app.pane_nodes[self.pane].set(Some(ctx.id()));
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
        if focused && self.app.active.get() != self.pane {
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
        let first = ((cull.y - bounds.y).max(0) / ROW_H) as usize;
        let last = (((cull.bottom() - bounds.y) / ROW_H) as usize + 1).min(n);
        let cols = column_rects(&p.columns, bounds.x, bounds.w);
        let has_ext_col = p.columns.iter().any(|c| c.id == ColumnId::Ext);
        let date_fmt = self.app.config.borrow().date_format.clone();
        let cursor_row = p.sel.cursor;
        let mut icons = self.app.icons.borrow_mut();

        for i in first..last {
            let e: &Entry = &p.entries[i];
            let y = bounds.y + i as i32 * ROW_H;
            let row = Rect::new(bounds.x, y, bounds.w, ROW_H);
            let marked = p.sel.is_marked(&e.name);
            let is_cursor = i == cursor_row;
            // 底色：斑马纹 → 悬停 → 标记 → 光标
            let mut bg: Option<Color> = if i % 2 == 1 {
                Some(pal.surface_alt.scale_alpha(0.55))
            } else {
                None
            };
            if self.hover == Some(i) {
                bg = Some(pal.surface_alt);
            }
            if marked {
                bg = Some(pal.accent.scale_alpha(0.16));
            }
            if is_cursor && focused {
                bg = Some(pal.accent.scale_alpha(if marked { 0.30 } else { 0.22 }));
            }
            if let Some(c) = bg {
                canvas.fill_rect(
                    row.x as f32,
                    row.y as f32,
                    row.w as f32,
                    row.h as f32,
                    &Paint::fill(c),
                );
            }
            if is_cursor {
                let c = if focused { pal.accent } else { pal.border };
                canvas.stroke_round_rect(
                    row.x as f32 + 0.5,
                    row.y as f32 + 0.5,
                    row.w as f32 - 1.0,
                    row.h as f32 - 1.0,
                    2.0,
                    1.0,
                    &Paint::fill(c),
                );
            }
            let fg = if marked {
                pal.accent
            } else if e.attrs.hidden || e.attrs.system {
                pal.text_muted
            } else {
                pal.text
            };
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
                            icons.get(IconKey::for_entry(&p.path, &e.name, e.is_dir_like()))
                        };
                        match icon {
                            Some(img) => canvas.draw_image(
                                &img,
                                Rect::new(ix, iy, ICON, ICON),
                                Fit::Contain,
                                0.0,
                                1.0,
                            ),
                            None => draw_fallback_icon(canvas, ix, iy, e, pal),
                        }
                        let text = if e.is_parent() {
                            ".."
                        } else if has_ext_col {
                            e.stem()
                        } else {
                            &e.name
                        };
                        let text_cell = Rect::new(cx + ICON + PAD, y, cw - ICON - PAD, ROW_H);
                        draw_cell_text(canvas, text_cell, text, fg, Align::Start);
                    }
                    ColumnId::Ext => {
                        draw_cell_text(canvas, cell, e.ext(), fg, Align::Start);
                    }
                    ColumnId::Size => {
                        let s = match (e.is_dir_like(), e.size) {
                            (true, Some(b)) => grouped(b),
                            (true, None) => {
                                if e.is_parent() {
                                    String::new()
                                } else {
                                    "<DIR>".to_string()
                                }
                            }
                            (false, Some(b)) => grouped(b),
                            (false, None) => String::new(),
                        };
                        draw_cell_text(canvas, cell, &s, fg, Align::End);
                    }
                    ColumnId::Modified => {
                        let s = e
                            .modified
                            .map(|t| format_time(t, &date_fmt))
                            .unwrap_or_default();
                        draw_cell_text(canvas, cell, &s, fg, Align::Start);
                    }
                }
            }
        }
        drop(p);
        self.paint_drag_overlay(bounds, canvas, pal);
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
fn draw_fallback_icon(
    canvas: &mut dyn Canvas,
    x: i32,
    y: i32,
    e: &Entry,
    pal: &windui::theme::Palette,
) {
    let (x, y) = (x as f32, y as f32);
    if e.is_dir_like() {
        let c = pal.accent.scale_alpha(0.85);
        canvas.fill_round_rect(x + 1.0, y + 3.0, 14.0, 11.0, 2.0, &Paint::fill(c));
        canvas.fill_round_rect(x + 1.0, y + 2.0, 7.0, 4.0, 1.5, &Paint::fill(c));
    } else {
        canvas.stroke_round_rect(
            x + 3.5,
            y + 1.5,
            10.0,
            13.0,
            1.5,
            1.0,
            &Paint::fill(pal.text_muted),
        );
    }
}
