//! 面板的视图模式与网格几何。
//!
//! 面板此前处处假设"一行一项、行高固定"：命中、滚动、翻页、框选、方向键各自按
//! `y / ROW_H` 算一遍。要再加两种排布，改法不是在那六处各写一个 `match`，而是把
//! "第 i 项在哪儿"收拢成一份几何（[`Grid`]），那六处都只问它。
//!
//! 好处不只是少写代码：几何是纯数据，不碰 canvas 也不碰面板状态，可以直接单测。
//! 光标在网格里往下走一格该落到哪一项这种事，靠肉眼看截图是验不准的。

use serde::{Deserialize, Serialize};
use windui::geometry::Rect;

/// 详细模式的行高（逻辑像素）。列表模式沿用同一个高度。
pub const ROW_H: i32 = 24;

/// 列表模式每列的目标宽度。实际宽度会把余量摊进各列，右侧不留空条。
const LIST_CELL_W: i32 = 220;
/// 图标模式每格的目标宽度与高度。高度 = 图标 + 两行名字的余量。
const ICON_CELL_W: i32 = 104;
/// 高度 = 上边距 6 + 图标 48 + 间隔 2 + 名字两行 44 + 下边距 4。
/// 名字每行留 22 而不是刚好一个字高：13px 字体的实际行高接近 18，给少了会被
/// 裁剪矩形整行切掉——症状是图标画出来了、名字一个字也不见。
const ICON_CELL_H: i32 = 104;
/// 图标模式里那张图的边长。
pub const ICON_IMAGE: i32 = 48;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewMode {
    /// 一行一项，带列（名称 / 扩展名 / 大小 / 修改时间）。
    #[default]
    Details,
    /// 多列紧凑排布，每项只有图标与名字。
    List,
    /// 大图标 / 缩略图。
    Icons,
}

impl ViewMode {
    /// 全部视图，顺序即界面上分段控件的顺序（下标 ↔ 枚举一一对应）。
    pub const ALL: [ViewMode; 3] = [ViewMode::Details, ViewMode::List, ViewMode::Icons];

    /// 在 [`ALL`](Self::ALL) 里的位置。
    pub fn index(self) -> usize {
        Self::ALL.iter().position(|v| *v == self).unwrap_or(0)
    }

    pub fn id(self) -> &'static str {
        match self {
            ViewMode::Details => "details",
            ViewMode::List => "list",
            ViewMode::Icons => "icons",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ViewMode::Details => "详细信息",
            ViewMode::List => "列表",
            ViewMode::Icons => "大图标",
        }
    }

    pub fn from_id(s: &str) -> Option<ViewMode> {
        match s {
            "details" => Some(ViewMode::Details),
            "list" => Some(ViewMode::List),
            "icons" => Some(ViewMode::Icons),
            _ => None,
        }
    }

    /// 依次轮换，供"切换视图"一个键用到底。
    pub fn next(self) -> ViewMode {
        match self {
            ViewMode::Details => ViewMode::List,
            ViewMode::List => ViewMode::Icons,
            ViewMode::Icons => ViewMode::Details,
        }
    }

    /// 这个模式还有没有列表头。
    pub fn has_header(self) -> bool {
        self == ViewMode::Details
    }

    /// 单列（详细）还是多列网格。多列模式下左右方向键才有意义。
    pub fn is_grid(self) -> bool {
        self != ViewMode::Details
    }
}

/// 第 i 项落在哪个格子。坐标相对内容区左上角。
///
/// 排布一律**行优先**（从左到右填满一行再换行）配纵向滚动。资源管理器的"列表"是
/// 列优先配横向滚动，我们没走那条路：横滚要么改滚动容器的方向，要么让用户按住
/// Shift 滚——而行优先 + 纵滚和滚轮的默认方向一致，代价只是排列顺序与资源管理器
/// 的列表模式不同。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grid {
    pub mode: ViewMode,
    /// 每行放几个（详细模式恒为 1）。至少 1——窗口再窄也不能除以零。
    pub cols: usize,
    pub cell_w: i32,
    pub cell_h: i32,
    pub n: usize,
}

impl Grid {
    pub fn new(mode: ViewMode, n: usize, avail_w: i32) -> Self {
        let avail_w = avail_w.max(1);
        let (target_w, cell_h) = match mode {
            ViewMode::Details => (avail_w, ROW_H),
            ViewMode::List => (LIST_CELL_W, ROW_H),
            ViewMode::Icons => (ICON_CELL_W, ICON_CELL_H),
        };
        let cols = ((avail_w / target_w.max(1)) as usize).max(1);
        // 余量摊进各列而不是甩在右边：留一条 60px 的空白比列宽差几像素难看得多
        let cell_w = (avail_w / cols as i32).max(1);
        Self {
            mode,
            cols,
            cell_w,
            cell_h,
            n,
        }
    }

    /// 总行数（含放不满的最后一行）。
    pub fn rows(&self) -> usize {
        self.n.div_ceil(self.cols.max(1))
    }

    /// 内容总高。空目录也留一行的高度，"空目录"那行字才有地方画。
    pub fn content_h(&self) -> i32 {
        (self.rows().max(1) as i32) * self.cell_h
    }

    /// 第 i 项的格子（相对原点）。越界返回 `None`。
    pub fn cell(&self, i: usize) -> Option<Rect> {
        if i >= self.n {
            return None;
        }
        let (r, c) = (i / self.cols, i % self.cols);
        Some(Rect::new(
            c as i32 * self.cell_w,
            r as i32 * self.cell_h,
            self.cell_w,
            self.cell_h,
        ))
    }

    /// 点 (x, y)（相对原点）落在第几项上。落在空白格（最后一行的尾部）返回 `None`。
    pub fn index_at(&self, x: i32, y: i32) -> Option<usize> {
        if x < 0 || y < 0 || x >= self.cell_w * self.cols as i32 {
            return None;
        }
        let r = (y / self.cell_h) as usize;
        let c = (x / self.cell_w) as usize;
        let i = r * self.cols + c.min(self.cols - 1);
        (i < self.n).then_some(i)
    }

    /// 纵向区间 [y0, y1) 里要画的项下标区间 `[first, last)`。
    pub fn visible_range(&self, y0: i32, y1: i32) -> (usize, usize) {
        let first_row = (y0.max(0) / self.cell_h) as usize;
        let last_row = (y1.max(0) / self.cell_h) as usize + 1;
        let first = (first_row * self.cols).min(self.n);
        let last = (last_row * self.cols).min(self.n);
        (first, last)
    }

    /// 与矩形相交的所有项。框选用。
    ///
    /// 网格里的框选选的是"碰到的每一个格子"，不是一段连续下标——框住第二行中间两个
    /// 格子时，它们的下标并不相邻。
    pub fn hits_in_rect(&self, r: Rect) -> Vec<usize> {
        let mut out = Vec::new();
        if r.w <= 0 && r.h <= 0 {
            return out;
        }
        let (row0, row1) = (
            (r.y.max(0) / self.cell_h) as usize,
            (r.bottom().max(0) / self.cell_h) as usize,
        );
        // 整个框都在内容上方
        if r.bottom() < 0 {
            return out;
        }
        for row in row0..=row1 {
            for col in 0..self.cols {
                let i = row * self.cols + col;
                if i >= self.n {
                    return out;
                }
                let cell = self.cell(i).unwrap();
                if intersects(cell, r) {
                    out.push(i);
                }
            }
        }
        out
    }

    /// 一次翻页跨过多少项。
    pub fn page(&self, view_h: i32) -> usize {
        let rows = (view_h / self.cell_h).max(1) as usize;
        rows * self.cols
    }

    /// 方向键：往上一格。详细模式下就是上一项。
    pub fn up(&self, cur: usize) -> usize {
        cur.saturating_sub(self.cols)
    }

    /// 往下一格。越过末尾时停在最后一项——真到了底还纹丝不动会让人以为按键没反应。
    pub fn down(&self, cur: usize) -> usize {
        let to = cur + self.cols;
        if to < self.n {
            to
        } else if self.n == 0 {
            0
        } else {
            // 已经在最后一行了：跳到最后一项（资源管理器与 TC 都是这个行为）
            self.n - 1
        }
    }

    /// 往左一项。网格模式下行首会跨到上一行末尾；详细模式下左右键不动光标。
    pub fn left(&self, cur: usize) -> usize {
        if self.mode.is_grid() {
            cur.saturating_sub(1)
        } else {
            cur
        }
    }

    pub fn right(&self, cur: usize) -> usize {
        if self.mode.is_grid() && cur + 1 < self.n {
            cur + 1
        } else {
            cur
        }
    }
}

fn intersects(a: Rect, b: Rect) -> bool {
    a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom()
}

/// 把一个矩形按 (x0,y0)-(x1,y1) 两点归一化（拖框时终点可能在起点左上角）。
pub fn normalized(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
    Rect::new(
        x0.min(x1),
        y0.min(y1),
        (x1 - x0).abs(),
        (y1 - y0).abs(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 详细模式恒为单列() {
        let g = Grid::new(ViewMode::Details, 10, 800);
        assert_eq!(g.cols, 1);
        assert_eq!(g.cell_w, 800);
        assert_eq!(g.cell_h, ROW_H);
        assert_eq!(g.cell(3).unwrap(), Rect::new(0, 3 * ROW_H, 800, ROW_H));
        assert_eq!(g.content_h(), 10 * ROW_H);
    }

    #[test]
    fn 列表模式按可用宽度分列_余量摊进各列() {
        // 800 / 220 = 3 列；800 / 3 = 266，右侧不该留下 800-3*220=140 的空白
        let g = Grid::new(ViewMode::List, 10, 800);
        assert_eq!(g.cols, 3);
        assert_eq!(g.cell_w, 266);
        // 第 4 项换到第二行第一列
        assert_eq!(g.cell(3).unwrap(), Rect::new(0, ROW_H, 266, ROW_H));
        assert_eq!(g.cell(4).unwrap(), Rect::new(266, ROW_H, 266, ROW_H));
    }

    #[test]
    fn 窗口再窄也至少一列() {
        // 除以零与负数列宽是这里唯一会 panic 的路
        let g = Grid::new(ViewMode::Icons, 5, 10);
        assert_eq!(g.cols, 1);
        assert!(g.cell_w >= 1);
        let g = Grid::new(ViewMode::List, 5, 0);
        assert_eq!(g.cols, 1);
        assert!(g.cell_w >= 1);
    }

    #[test]
    fn 行数按上取整_最后一行不满也算一行() {
        let g = Grid::new(ViewMode::List, 7, 660); // 3 列
        assert_eq!(g.cols, 3);
        assert_eq!(g.rows(), 3);
        assert_eq!(g.content_h(), 3 * ROW_H);
        // 空目录仍留一行，"空目录"那行字才有地方画
        let g = Grid::new(ViewMode::List, 0, 660);
        assert_eq!(g.content_h(), ROW_H);
    }

    #[test]
    fn 命中测试_空白格不算命中() {
        let g = Grid::new(ViewMode::List, 4, 660); // 3 列，第二行只有 1 项
        assert_eq!(g.index_at(10, 2), Some(0));
        assert_eq!(g.index_at(230, 2), Some(1));
        assert_eq!(g.index_at(10, ROW_H + 2), Some(3));
        // 第二行第二格是空的
        assert_eq!(g.index_at(230, ROW_H + 2), None);
        // 内容之外
        assert_eq!(g.index_at(-1, 2), None);
        assert_eq!(g.index_at(10, -1), None);
        assert_eq!(g.index_at(10, 99 * ROW_H), None);
    }

    #[test]
    fn 可见区间按整行取_两端都留余量() {
        let g = Grid::new(ViewMode::List, 30, 660); // 3 列 10 行
        let (first, last) = g.visible_range(ROW_H, ROW_H * 3);
        // 从第 1 行（下标 3）起，到第 3 行末（下标 12）
        assert_eq!(first, 3);
        assert_eq!(last, 12);
        // 越界被夹住
        let (_, last) = g.visible_range(0, 9999);
        assert_eq!(last, 30);
    }

    #[test]
    fn 框选选的是碰到的每个格子_不是连续区间() {
        // 3 列。框住第 0、1 行的中间一列 -> 下标 1 与 4，它们并不相邻
        let g = Grid::new(ViewMode::List, 9, 660);
        let hits = g.hits_in_rect(Rect::new(230, 2, 20, ROW_H));
        assert_eq!(hits, vec![1, 4]);
    }

    #[test]
    fn 框选跨过顶端时从第一项起() {
        let g = Grid::new(ViewMode::Details, 5, 800);
        // 起点在内容上方（负 y）
        let hits = g.hits_in_rect(Rect::new(0, -50, 100, 60));
        assert_eq!(hits, vec![0]);
        // 整个框都在上方：一项也不选
        assert!(g.hits_in_rect(Rect::new(0, -50, 100, 10)).is_empty());
    }

    #[test]
    fn 方向键在网格里按列走() {
        let g = Grid::new(ViewMode::List, 10, 660); // 3 列
        assert_eq!(g.down(0), 3);
        assert_eq!(g.up(4), 1);
        assert_eq!(g.right(0), 1);
        assert_eq!(g.left(4), 3);
        // 行首往左跨到上一行末尾
        assert_eq!(g.left(3), 2);
        // 顶行往上不动
        assert_eq!(g.up(1), 0);
        assert_eq!(g.up(0), 0);
    }

    #[test]
    fn 最后一行往下时停在最后一项() {
        // 10 项 3 列：下标 9 独占第 4 行。从 8 往下越界，该停在 9 而不是纹丝不动
        let g = Grid::new(ViewMode::List, 10, 660);
        assert_eq!(g.down(8), 9);
        assert_eq!(g.down(9), 9);
        // 空目录不该 panic
        let g = Grid::new(ViewMode::List, 0, 660);
        assert_eq!(g.down(0), 0);
    }

    #[test]
    fn 详细模式下左右键不动光标() {
        // 一行一项时"往右"没有含义，按了不该跳到下一项
        let g = Grid::new(ViewMode::Details, 10, 800);
        assert_eq!(g.left(5), 5);
        assert_eq!(g.right(5), 5);
        assert_eq!(g.down(5), 6);
        assert_eq!(g.up(5), 4);
    }

    #[test]
    fn 翻页跨过整屏的项数() {
        let g = Grid::new(ViewMode::List, 100, 660); // 3 列
        assert_eq!(g.page(ROW_H * 10), 30);
        // 视口比一行还矮时也至少翻一行
        assert_eq!(g.page(1), 3);
    }

    #[test]
    fn 模式轮换走完三种就回到起点() {
        let mut m = ViewMode::Details;
        let mut seen = vec![m];
        for _ in 0..3 {
            m = m.next();
            seen.push(m);
        }
        assert_eq!(
            seen,
            vec![
                ViewMode::Details,
                ViewMode::List,
                ViewMode::Icons,
                ViewMode::Details
            ]
        );
    }

    #[test]
    fn 模式与id互转() {
        for m in [ViewMode::Details, ViewMode::List, ViewMode::Icons] {
            assert_eq!(ViewMode::from_id(m.id()), Some(m));
        }
        assert_eq!(ViewMode::from_id("nope"), None);
    }

    #[test]
    fn 只有详细模式有列表头() {
        assert!(ViewMode::Details.has_header());
        assert!(!ViewMode::List.has_header());
        assert!(!ViewMode::Icons.has_header());
    }

    #[test]
    fn 矩形归一化不产生负宽高() {
        assert_eq!(normalized(10, 10, 4, 2), Rect::new(4, 2, 6, 8));
        assert_eq!(normalized(4, 2, 10, 10), Rect::new(4, 2, 6, 8));
    }
}
