//! 目录树侧栏：资源管理器习惯的那棵树。自绘 Widget，与面板正文同一套做法。
//!
//! 节点懒加载：展开时才读该目录下的子目录（经 vfs，隐藏项按全局开关过滤）。
//! 树跟着活动栏走：每帧比一次活动栏的路径，变了就把祖先逐级展开并选中它；
//! 反过来点树上的节点就是导航活动栏。

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use windui::core::{EventCtx, Layout, Widget};
use windui::event::{CursorShape, Event, Key, MouseButton, PointerKind};
use windui::geometry::{Point, Rect, Size};
use windui::render::{Canvas, Paint};
use windui::spec::Align;
use windui::style::Style;
use windui::text::{TextEngine, TextStyle};

use windfm_core::sort::natural_cmp;
use windfm_core::EntryKind;

use crate::app::AppCtx;
use crate::panel::ROW_H;

const INDENT: i32 = 16;
const FONT: f32 = 13.0;

struct Node {
    path: PathBuf,
    name: String,
    expanded: bool,
    /// `None` = 还没读过。
    children: Option<Vec<Node>>,
}

/// 展平后的一行（绘制与命中都用它）。
#[derive(Clone, Debug)]
struct Row {
    path: PathBuf,
    name: String,
    depth: i32,
    expanded: bool,
    /// 已读过且没有子目录：不画展开箭头。
    leaf: bool,
}

pub struct DirTree {
    app: Rc<AppCtx>,
    roots: Vec<Node>,
    rows: Vec<Row>,
    /// 选中行（键盘游标）。
    sel: usize,
    hover: Option<usize>,
    /// 上次同步过的活动栏路径。
    synced: Option<PathBuf>,
    ensure_visible: Cell<bool>,
    /// 上一帧记的视口高（撑满正文，空白处也可点）。
    view_h: Cell<i32>,
    /// 根列表（驱动器）上次构建时的快照，驱动器增减时重建。
    roots_key: RefCell<Vec<PathBuf>>,
}

fn same(a: &Path, b: &Path) -> bool {
    crate::app::same_dir(a, b)
}

impl DirTree {
    pub fn new(app: Rc<AppCtx>) -> Self {
        let mut t = Self {
            app,
            roots: Vec::new(),
            rows: Vec::new(),
            sel: 0,
            hover: None,
            synced: None,
            ensure_visible: Cell::new(false),
            view_h: Cell::new(0),
            roots_key: RefCell::new(Vec::new()),
        };
        t.rebuild_roots();
        t
    }

    fn rebuild_roots(&mut self) {
        // 克隆一份：下面要 `self.flatten()`（可变借用 self），不能同时持着 drives 的借用。
        let drives = self.app.drives.borrow().clone();
        let key: Vec<PathBuf> = drives.iter().map(|d| d.path.clone()).collect();
        if key == *self.roots_key.borrow() && !self.roots.is_empty() {
            return;
        }
        // 已展开的根尽量保留
        let mut old = std::mem::take(&mut self.roots);
        self.roots = drives
            .iter()
            .map(|d| {
                if let Some(i) = old.iter().position(|n| same(&n.path, &d.path)) {
                    let mut n = old.remove(i);
                    n.name = root_name(&d.short, &d.label);
                    n
                } else {
                    Node {
                        path: d.path.clone(),
                        name: root_name(&d.short, &d.label),
                        expanded: false,
                        children: None,
                    }
                }
            })
            .collect();
        *self.roots_key.borrow_mut() = key;
        self.synced = None;
        self.flatten();
    }

    fn load_children(app: &AppCtx, node: &mut Node) {
        if node.children.is_some() {
            return;
        }
        let show_hidden = app.show_hidden.get();
        let mut kids: Vec<Node> = app
            .vfs
            .list(&node.path, show_hidden)
            .unwrap_or_default()
            .into_iter()
            .filter(|e| matches!(e.kind, EntryKind::Dir | EntryKind::Symlink { to_dir: true }))
            .map(|e| Node {
                path: node.path.join(&e.name),
                name: e.name,
                expanded: false,
                children: None,
            })
            .collect();
        kids.sort_by(|a, b| natural_cmp(&a.name, &b.name));
        node.children = Some(kids);
    }

    fn flatten(&mut self) {
        fn walk(n: &Node, depth: i32, out: &mut Vec<Row>) {
            out.push(Row {
                path: n.path.clone(),
                name: n.name.clone(),
                depth,
                expanded: n.expanded,
                leaf: n.children.as_ref().is_some_and(|c| c.is_empty()),
            });
            if n.expanded {
                if let Some(c) = &n.children {
                    for k in c {
                        walk(k, depth + 1, out);
                    }
                }
            }
        }
        let mut rows = Vec::new();
        for r in &self.roots {
            walk(r, 0, &mut rows);
        }
        self.rows = rows;
        if self.sel >= self.rows.len() {
            self.sel = self.rows.len().saturating_sub(1);
        }
    }

    /// 沿路径找到节点（按目录名逐级比对，需要时读子目录）。`expand` 为真时把途经的
    /// 祖先都展开；途中缺的那一级（隐藏目录被过滤掉了、或列表已过期）只要磁盘上真有
    /// 就补进树里——否则活动栏一进 `AppData` 之类的目录树就跟不上了。
    fn node_mut<'a>(
        app: &AppCtx,
        roots: &'a mut [Node],
        path: &Path,
        expand: bool,
    ) -> Option<&'a mut Node> {
        let root = roots.iter_mut().find(|r| path.starts_with(&r.path))?;
        let mut cur = root;
        loop {
            if same(&cur.path, path) {
                return Some(cur);
            }
            let rest = path.strip_prefix(&cur.path).ok()?;
            let next_name = rest
                .components()
                .next()?
                .as_os_str()
                .to_string_lossy()
                .into_owned();
            if expand {
                Self::load_children(app, cur);
                cur.expanded = true;
            }
            let next_path = cur.path.join(&next_name);
            let kids = cur.children.as_mut()?;
            let found = kids
                .iter()
                .position(|k| k.name.eq_ignore_ascii_case(&next_name));
            let idx = match found {
                Some(i) => i,
                None if expand && next_path.is_dir() => {
                    kids.push(Node {
                        path: next_path,
                        name: next_name.clone(),
                        expanded: false,
                        children: None,
                    });
                    kids.sort_by(|a, b| natural_cmp(&a.name, &b.name));
                    kids.iter().position(|k| k.name == next_name)?
                }
                None => return None,
            };
            cur = &mut kids[idx];
        }
    }

    fn toggle_row(&mut self, i: usize) {
        let Some(row) = self.rows.get(i).cloned() else {
            return;
        };
        let app = self.app.clone();
        if let Some(n) = Self::node_mut(&app, &mut self.roots, &row.path, false) {
            if !n.expanded {
                Self::load_children(&app, n);
            }
            n.expanded = !n.expanded;
        }
        self.flatten();
    }

    fn set_expanded(&mut self, i: usize, on: bool) {
        let Some(row) = self.rows.get(i).cloned() else {
            return;
        };
        let app = self.app.clone();
        if let Some(n) = Self::node_mut(&app, &mut self.roots, &row.path, false) {
            if on {
                Self::load_children(&app, n);
            }
            n.expanded = on;
        }
        self.flatten();
    }

    /// 展开到 `path` 并选中它；路径不在树里（网络路径、压缩包内）就只取消同步。
    fn reveal(&mut self, path: &Path) {
        // 压缩包内的路径落到包所在目录
        let target = windfm_vfs::split_archive_path(path)
            .and_then(|(a, _)| a.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| path.to_path_buf());
        let app = self.app.clone();
        if Self::node_mut(&app, &mut self.roots, &target, true).is_none() {
            return;
        }
        self.flatten();
        if let Some(i) = self.rows.iter().position(|r| same(&r.path, &target)) {
            self.sel = i;
            self.ensure_visible.set(true);
        }
    }

    fn navigate_sel(&self) {
        if let Some(r) = self.rows.get(self.sel) {
            let pane = self.app.active.get();
            let cur = self.app.pane(pane).borrow().path.clone();
            if !same(&cur, &r.path) {
                self.app.navigate(pane, r.path.clone(), None, true);
            }
        }
    }

    fn row_at(&self, bounds: Rect, pos: Point) -> Option<usize> {
        if pos.x < bounds.x || pos.x >= bounds.right() || pos.y < bounds.y {
            return None;
        }
        let i = ((pos.y - bounds.y) / ROW_H) as usize;
        (i < self.rows.len()).then_some(i)
    }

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

    fn scroll_to_sel(&self, ctx: &mut EventCtx) {
        let Some((sid, view_h)) = self.scroll_parent(ctx) else {
            return;
        };
        let top = self.sel as i32 * ROW_H;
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

    fn on_pointer(&mut self, ctx: &mut EventCtx, p: &windui::event::PointerEvent) -> bool {
        let bounds = ctx.bounds();
        let row = self.row_at(bounds, p.pos);
        match p.kind {
            PointerKind::Enter | PointerKind::Move => {
                if self.hover != row {
                    self.hover = row;
                    ctx.mark_dirty();
                }
                true
            }
            PointerKind::Leave => {
                self.hover = None;
                ctx.mark_dirty();
                true
            }
            PointerKind::Down if p.button == MouseButton::Left => {
                ctx.request_focus();
                let Some(i) = row else {
                    ctx.mark_dirty();
                    return true;
                };
                let r = &self.rows[i];
                let arrow_x = bounds.x + 4 + r.depth * INDENT;
                if p.pos.x >= arrow_x && p.pos.x < arrow_x + INDENT && !r.leaf {
                    // 点在箭头上：只展开 / 收起，不导航
                    self.toggle_row(i);
                } else {
                    self.sel = i;
                    if p.click_count >= 2 {
                        self.toggle_row(i);
                    }
                    self.navigate_sel();
                }
                ctx.mark_dirty();
                true
            }
            PointerKind::Down => true,
            PointerKind::Up => true,
            _ => false,
        }
    }

    fn on_key(&mut self, ctx: &mut EventCtx, ev: &windui::event::KeyEvent) -> bool {
        if !ev.pressed || ev.ctrl || ev.alt {
            return false;
        }
        let n = self.rows.len();
        if n == 0 {
            return false;
        }
        let handled = match ev.key {
            Key::Up => {
                self.sel = self.sel.saturating_sub(1);
                true
            }
            Key::Down => {
                self.sel = (self.sel + 1).min(n - 1);
                true
            }
            Key::Home => {
                self.sel = 0;
                true
            }
            Key::End => {
                self.sel = n - 1;
                true
            }
            Key::Right => {
                if self.rows[self.sel].expanded {
                    self.sel = (self.sel + 1).min(n - 1);
                } else {
                    self.set_expanded(self.sel, true);
                }
                true
            }
            Key::Left => {
                if self.rows[self.sel].expanded {
                    self.set_expanded(self.sel, false);
                } else {
                    // 回到父节点
                    let d = self.rows[self.sel].depth;
                    if let Some(p) = (0..self.sel).rev().find(|&i| self.rows[i].depth < d) {
                        self.sel = p;
                    }
                }
                true
            }
            Key::Enter | Key::Space => {
                self.navigate_sel();
                true
            }
            _ => false,
        };
        if handled {
            self.ensure_visible.set(true);
            ctx.mark_dirty();
        }
        handled
    }
}

fn root_name(short: &str, label: &str) -> String {
    if label.is_empty() {
        short.to_string()
    } else {
        format!("{short}  {label}")
    }
}

impl Widget for DirTree {
    fn measure(&self, avail: Size, _style: &Style, _text: &mut dyn TextEngine) -> Size {
        let n = self.rows.len().max(1) as i32;
        Size::new(avail.w, (n * ROW_H).max(self.view_h.get()))
    }

    fn on_update(&mut self, ctx: &mut EventCtx) {
        self.rebuild_roots();
        if let Some((_, h)) = self.scroll_parent(ctx) {
            if h != self.view_h.get() {
                self.view_h.set(h);
                ctx.mark_layout_dirty();
            }
        }
        // 跟着活动栏走
        let cur = self.app.pane(self.app.active.get()).borrow().path.clone();
        if self.synced.as_deref().is_none_or(|s| !same(s, &cur)) {
            self.synced = Some(cur.clone());
            self.reveal(&cur);
            ctx.mark_layout_dirty();
        }
        if self.ensure_visible.replace(false) {
            self.scroll_to_sel(ctx);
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
        let cull = canvas.cull_rect().unwrap_or(bounds);
        let ts = TextStyle::new(FONT);
        let first = ((cull.y - bounds.y) / ROW_H).max(0) as usize;
        let last = ((cull.bottom() - bounds.y) / ROW_H + 1).max(0) as usize;
        for (i, r) in self
            .rows
            .iter()
            .enumerate()
            .skip(first)
            .take(last.saturating_sub(first))
        {
            let y = bounds.y + i as i32 * ROW_H;
            if i == self.sel {
                let c = if focused {
                    pal.accent.scale_alpha(0.22)
                } else {
                    pal.accent.scale_alpha(0.12)
                };
                canvas.fill_rect(
                    bounds.x as f32,
                    y as f32,
                    bounds.w as f32,
                    ROW_H as f32,
                    &Paint::fill(c),
                );
            } else if self.hover == Some(i) {
                canvas.fill_rect(
                    bounds.x as f32,
                    y as f32,
                    bounds.w as f32,
                    ROW_H as f32,
                    &Paint::fill(pal.surface_alt),
                );
            }
            let x0 = bounds.x + 4 + r.depth * INDENT;
            // 展开箭头
            if !r.leaf {
                let cx = (x0 + INDENT / 2) as f32;
                let cy = (y + ROW_H / 2) as f32;
                let p = Paint::fill(pal.text_muted);
                if r.expanded {
                    canvas.draw_line(cx - 4.0, cy - 2.0, cx, cy + 2.0, 1.5, &p);
                    canvas.draw_line(cx, cy + 2.0, cx + 4.0, cy - 2.0, 1.5, &p);
                } else {
                    canvas.draw_line(cx - 2.0, cy - 4.0, cx + 2.0, cy, 1.5, &p);
                    canvas.draw_line(cx + 2.0, cy, cx - 2.0, cy + 4.0, 1.5, &p);
                }
            }
            // 文件夹图标
            let ix = (x0 + INDENT + 2) as f32;
            let iy = (y + (ROW_H - 16) / 2) as f32;
            let c = pal.accent.scale_alpha(0.85);
            canvas.fill_round_rect(ix + 1.0, iy + 3.0, 14.0, 11.0, 2.0, &Paint::fill(c));
            canvas.fill_round_rect(ix + 1.0, iy + 2.0, 7.0, 4.0, 1.5, &Paint::fill(c));
            let tx = x0 + INDENT + 22;
            // 单行、放不下截断加省略号：直接交给文字引擎的话长名字会按宽度折行，
            // 第二行压到下一行的名字上。单元格自带左右缩进，往左让出来对齐图标
            let pad = crate::panel::CELL_PAD;
            let cell = Rect::new(
                tx - pad,
                y,
                (bounds.right() - tx - 4 + pad * 2).max(0),
                ROW_H,
            );
            crate::panel::draw_cell_text_styled(canvas, cell, &r.name, pal.text, Align::Start, &ts);
        }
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
        CursorShape::Arrow
    }
}
