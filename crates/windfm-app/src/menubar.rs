//! 菜单栏与面包屑地址栏。
//!
//! 菜单栏用 windui 的 `Element::menu_bar`：手感同原生菜单栏——按下标题展开、展开期间
//! 滑到相邻标题即切换、←→ 跨菜单、F10 / 单击 Alt 键盘激活、Alt+助记字母直接展开。
//! 菜单项每次点开现建，`enabled` / 勾选因此总反映当前状态。面包屑把路径拆成可点击的段，
//! 每段旁一个小箭头展开该目录的子目录——资源管理器的地址栏手感。

use std::path::{Path, PathBuf};
use std::rc::Rc;

use windui::core::EventCtx;
use windui::event::MenuItem;
use windui::prelude::*;

use windfm_core::Command;

use crate::app::AppCtx;
use crate::commands;

// ---------------------------------------------------------------------------
// 菜单栏
// ---------------------------------------------------------------------------

/// 一组菜单：(标题, 助记字母, 项模板)。`None` 是分隔线。
type MenuDef = (&'static str, char, &'static [Option<Command>]);

const MENUS: &[MenuDef] = &[
    (
        "文件(F)",
        'F',
        &[
            Some(Command::Enter),
            Some(Command::View),
            Some(Command::Edit),
            None,
            Some(Command::Copy),
            Some(Command::Move),
            Some(Command::Pack),
            Some(Command::Unpack),
            Some(Command::UnpackSmartHere),
            Some(Command::UnpackSmartOther),
            Some(Command::Rename),
            Some(Command::MkDir),
            Some(Command::NewFile),
            Some(Command::Delete),
            Some(Command::DeletePermanent),
            None,
            Some(Command::ClipboardCopy),
            Some(Command::ClipboardCut),
            Some(Command::ClipboardPaste),
            Some(Command::CopyNames),
            Some(Command::CopyFullPaths),
            Some(Command::CopyDirPath),
            None,
            Some(Command::Properties),
            Some(Command::Quit),
        ],
    ),
    (
        "标记(M)",
        'M',
        &[
            Some(Command::Mark),
            Some(Command::MarkAll),
            Some(Command::UnmarkAll),
            Some(Command::InvertMark),
            Some(Command::MarkSameExt),
            None,
            Some(Command::MarkAndCalcSize),
            Some(Command::CalcAllSizes),
        ],
    ),
    (
        "命令(C)",
        'C',
        &[
            Some(Command::CommandPalette),
            None,
            Some(Command::GoTo),
            Some(Command::HotDirs),
            Some(Command::HistoryMenu),
            Some(Command::DriveMenuLeft),
            Some(Command::DriveMenuRight),
            Some(Command::DrivePrev),
            Some(Command::DriveNext),
            None,
            Some(Command::SwapPanes),
            Some(Command::TargetEqualSource),
            Some(Command::OpenInOtherPane),
            None,
            Some(Command::TabNew),
            Some(Command::TabDuplicate),
            Some(Command::TabLock),
            Some(Command::TabSettings),
            Some(Command::TabClose),
            Some(Command::TabCloseOthers),
            Some(Command::TabReopen),
            None,
            Some(Command::SearchFiles),
            Some(Command::CompareContent),
            Some(Command::OpenTerminal),
            Some(Command::QueueWindow),
            Some(Command::HistoryLog),
            Some(Command::Refresh),
        ],
    ),
    (
        "显示(S)",
        'S',
        &[
            Some(Command::ViewDetails),
            Some(Command::ViewList),
            Some(Command::ViewIcons),
            None,
            Some(Command::SortByName),
            Some(Command::SortByExt),
            Some(Command::SortBySize),
            Some(Command::SortByDate),
            None,
            Some(Command::ToggleHidden),
            Some(Command::QuickView),
            Some(Command::TogglePaneLayout),
            Some(Command::SplitEven),
            Some(Command::ToggleTree),
            None,
            Some(Command::ToggleToolbar),
            Some(Command::ToggleDriveBar),
            Some(Command::ToggleTabBar),
            Some(Command::ToggleVbar),
            Some(Command::ToggleFkeyBar),
        ],
    ),
    (
        "配置(O)",
        'O',
        &[
            Some(Command::Settings),
            None,
            Some(Command::EditConfig),
            Some(Command::EditKeymap),
            Some(Command::EditHotDirs),
            Some(Command::EditColors),
            Some(Command::OpenConfigDir),
            None,
            Some(Command::ReloadConfig),
        ],
    ),
    (
        "帮助(H)",
        'H',
        &[
            Some(Command::Help),
            Some(Command::CheckUpdate),
            Some(Command::About),
        ],
    ),
];

/// 菜单栏。`integrated` = 嵌在自绘标题栏那一行里（透明底、与标题栏同高），否则是
/// 系统标题栏下面独立的一行。
pub fn menu_bar(app: Rc<AppCtx>, integrated: bool) -> Element {
    let entries = menu_entries(&app);
    if integrated {
        // 行布局里 Match 宽会降级成 Wrap：菜单栏只占标题的宽度，右边留给拖动区与窗口按钮
        Element::menu_bar(entries)
            .height(TITLEBAR_H)
            .padding_xy(2, 0)
    } else {
        Element::menu_bar(entries)
            .height(28)
            .padding_xy(4, 0)
            .bg_role(Role::Surface)
    }
}

/// 紧凑标题栏用的菜单栏：被键盘激活或展开时把 `active` 置真，好让盖在上面的工具栏让开。
pub fn menu_bar_tracked(app: Rc<AppCtx>, active: Signal<bool>, h: i32) -> Element {
    Element::menu_bar_tracked(menu_entries(&app), active)
        .height(h)
        .padding_xy(2, 0)
}

/// 全部菜单收成一列，作为 ☰ 按钮的下拉：每个顶层菜单是一项子菜单。
pub fn all_menus(app: &Rc<AppCtx>) -> Vec<MenuItem> {
    let mut out = Vec::with_capacity(MENUS.len() + 1);
    for (title, mnemonic, items) in MENUS {
        if *mnemonic == 'H' {
            out.push(MenuItem::submenu("工具(T)", tools_menu(app)).mnemonic('T'));
        }
        out.push(MenuItem::submenu(*title, build_menu(app, items)).mnemonic(*mnemonic));
    }
    out
}

/// 菜单栏的各个顶层菜单（「工具」排在「帮助」之前）。
fn menu_entries(app: &Rc<AppCtx>) -> Vec<MenuBarEntry> {
    let mut entries = Vec::with_capacity(MENUS.len() + 1);
    for (title, mnemonic, items) in MENUS {
        if *mnemonic == 'H' {
            // 「工具」是动态菜单（config.toml 的 [[tools]]），排在帮助之前
            let app_t = app.clone();
            entries.push(MenuBarEntry::new("工具(T)", move || tools_menu(&app_t)).mnemonic('T'));
        }
        let app2 = app.clone();
        entries
            .push(MenuBarEntry::new(*title, move || build_menu(&app2, items)).mnemonic(*mnemonic));
    }
    entries
}

/// 自绘标题栏的高度（与菜单栏同高）。
pub const TITLEBAR_H: i32 = 34;

/// 外部工具菜单：`config.toml` 里每个 `[[tools]]` 一项，末尾附「编辑 config.toml」。
fn tools_menu(app: &Rc<AppCtx>) -> Vec<MenuItem> {
    let tools = app.config.borrow().tools.clone();
    let km = app.keymap.borrow();
    let mut items: Vec<MenuItem> = tools
        .iter()
        .map(|t| {
            let app2 = app.clone();
            let id = t.id.clone();
            let label = if t.title.is_empty() {
                t.id.clone()
            } else {
                t.title.clone()
            };
            let mut mi = MenuItem::run(
                label,
                move |ctx| commands::run_tool_by_id(&app2, ctx, &id, app2.active_pane()),
                false,
            );
            if let Some(k) = km.chords_of_tool(&t.id).first() {
                mi = mi.shortcut(k.clone());
            }
            mi
        })
        .collect();
    if items.is_empty() {
        items.push(
            MenuItem::run("（config.toml 里还没有 [[tools]]）", |_| {}, false).enabled(false),
        );
    }
    items.push(MenuItem::separator());
    let app3 = app.clone();
    items.push(MenuItem::run(
        "编辑 config.toml…",
        move |ctx| {
            commands::dispatch(&app3, ctx, Command::EditConfig, app3.active_pane());
        },
        false,
    ));
    items
}

/// 按模板现建菜单项：带当前绑定的快捷键，按状态置灰。
fn build_menu(app: &Rc<AppCtx>, items: &[Option<Command>]) -> Vec<MenuItem> {
    let pane = app.active_pane();
    let km = app.keymap.borrow();
    items
        .iter()
        .map(|it| match it {
            None => MenuItem::separator(),
            Some(cmd) => {
                let cmd = *cmd;
                let app2 = app.clone();
                let mut mi = MenuItem::run(
                    cmd.label(),
                    move |ctx| {
                        commands::dispatch(&app2, ctx, cmd, app2.active_pane());
                    },
                    false,
                );
                if let Some(k) = km.chords_of(cmd).first() {
                    mi = mi.shortcut(k.clone());
                }
                let enabled = commands::is_enabled(app, cmd, pane);
                // `None` = 这不是个开关项。要区分出来而不是一律 `check(false)`：
                // 菜单按"本级有没有开关项"决定让不让出勾选列，全都声明成开关的话，
                // 「文件」这种一个开关都没有的菜单也会白白缩进一列。
                let checked: Option<bool> = match cmd {
                    Command::TabLock => Some(app.pane(pane).borrow().lock.is_locked()),
                    Command::ToggleToolbar => Some(app.config.borrow().show_toolbar),
                    Command::ToggleDriveBar => Some(app.config.borrow().show_drive_bar),
                    Command::ToggleTabBar => Some(app.config.borrow().tabs_always_show),
                    Command::ToggleVbar => Some(app.config.borrow().show_vbar),
                    Command::ToggleFkeyBar => Some(app.config.borrow().show_fkey_bar),
                    Command::ToggleTree => Some(app.show_tree.get()),
                    Command::ToggleHidden => Some(app.show_hidden.get()),
                    Command::QuickView => Some(app.quick_view.get()),
                    Command::TogglePaneLayout => Some(app.single_layout.get()),
                    // 视图三项是一组单选：当前那个带勾
                    cmd => {
                        commands::view_of_command(cmd).map(|v| app.pane(pane).borrow().view == v)
                    }
                };
                mi = mi.enabled(enabled);
                match checked {
                    Some(on) => mi.check(on),
                    None => mi,
                }
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 面包屑
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Crumb {
    pub label: String,
    pub path: PathBuf,
}

/// 把路径拆成段：`D:\a\b` → `[D:, a, b]`；Unix `/usr/bin` → `[/, usr, bin]`。
pub fn crumbs_of(path: &Path) -> Vec<Crumb> {
    // 搜索结果的虚拟目录只有一段：它的名字（拆开是一串无意义的内部路径）
    if windfm_vfs::results::is_results(path) {
        let label = windfm_vfs::results::label(path).unwrap_or_else(|| "已失效".into());
        return vec![Crumb {
            label: format!("搜索结果：{label}"),
            path: path.to_path_buf(),
        }];
    }
    let mut out = Vec::new();
    for anc in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let label = match anc.file_name() {
            Some(n) => n.to_string_lossy().into_owned(),
            None => {
                // 根：Windows 盘符 `D:\`、Unix `/`
                let s = anc.to_string_lossy();
                let t = s.trim_end_matches(['\\', '/']);
                if t.is_empty() {
                    "/".to_string()
                } else {
                    t.to_string()
                }
            }
        };
        if label.is_empty() {
            continue;
        }
        out.push(Crumb {
            label,
            path: anc.to_path_buf(),
        });
    }
    out
}

/// 面包屑地址栏：自绘控件。按钮拼行没法知道可用宽度，窗口一窄末段就被挤出；自绘可以
/// 按实际宽度从末段往前放，放不下的前缀折成"…"。每段右侧一小块箭头区展开子目录，
/// 点空白处进入编辑（跳转对话框）。
pub fn breadcrumb(app: Rc<AppCtx>, idx: usize) -> Element {
    Element::leaf()
        .widget(Breadcrumb::new(app, idx))
        .width_match()
        .margin_xy(4, 2)
}

const BC_H: i32 = 26;
const BC_PAD: i32 = 8;
const BC_ARROW_W: i32 = 16;
const BC_FONT: f32 = 13.0;
/// 段悬停底的不透明度（文字色按此淡化）；空白处的悬停底再淡一些。
const BC_HOVER_A: f32 = 0.07;

/// 命中区：段本体或段旁的箭头。
#[derive(Clone, Debug)]
struct Hit {
    rect: windui::geometry::Rect,
    path: PathBuf,
    arrow: bool,
}

pub struct Breadcrumb {
    app: Rc<AppCtx>,
    idx: usize,
    /// 上一次 paint 算出的命中区（paint 是 &self，故用 RefCell）。
    hits: std::cell::RefCell<Vec<Hit>>,
    hover: Option<usize>,
    /// 指针在地址栏里（不论是否在某一段上）。
    inside: bool,
}

impl Breadcrumb {
    pub fn new(app: Rc<AppCtx>, idx: usize) -> Self {
        Self {
            app,
            idx,
            hits: std::cell::RefCell::new(Vec::new()),
            hover: None,
            inside: false,
        }
    }

    fn hit_at(&self, pos: windui::geometry::Point) -> Option<usize> {
        self.hits.borrow().iter().position(|h| h.rect.contains(pos))
    }
}

impl windui::core::Widget for Breadcrumb {
    /// 见  上的同名实现：不声明就收不到右键按下。
    fn wants_right_click(&self) -> bool {
        true
    }

    fn measure(
        &self,
        avail: windui::geometry::Size,
        _style: &windui::style::Style,
        _text: &mut dyn windui::text::TextEngine,
    ) -> windui::geometry::Size {
        windui::geometry::Size::new(avail.w, BC_H)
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
        use windui::geometry::Rect;
        use windui::render::Paint;
        use windui::text::TextStyle;
        let th = windui::theme::current();
        let pal = &th.palette;
        // 地址栏是一块淡灰底 + 细边框的输入区：落在白色内容区上，一眼认得出"这一条
        // 可以点、可以输入"。不带框时它和表头、列表混成一片（试过，分不清）。
        // 活动栏已由面板顶上的强调色细线与标签下划线标出，这里的边框不再跟着变色。
        // 指针停在空白处（点一下就变输入框的地方）时底色再深一点。
        let fill = if self.inside && self.hover.is_none() {
            pal.text.scale_alpha(BC_HOVER_A * 0.6)
        } else {
            pal.surface_alt
        };
        canvas.fill_round_rect(
            bounds.x as f32,
            bounds.y as f32,
            bounds.w as f32,
            bounds.h as f32,
            th.metrics.corner_md,
            &Paint::fill(fill),
        );
        canvas.stroke_round_rect(
            bounds.x as f32,
            bounds.y as f32,
            bounds.w as f32,
            bounds.h as f32,
            th.metrics.corner_md,
            1.0,
            &Paint::fill(pal.border),
        );
        let path = self.app.pane(self.idx).borrow().path.clone();
        let crumbs = crumbs_of(&path);
        let ts = TextStyle::new(BC_FONT);
        let mut bold = TextStyle::new(BC_FONT);
        bold.weight = 600;
        // 每段宽 = 文字 + 内边距，再加箭头区
        let widths: Vec<i32> = crumbs
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let style = if i + 1 == crumbs.len() { &bold } else { &ts };
                canvas.measure_text(&c.label, style).w + BC_PAD * 2 + BC_ARROW_W
            })
            .collect();
        let ell_w = canvas.measure_text("…", &ts).w + BC_PAD * 2;
        let avail = bounds.w - 4;
        // 从末段往前放；放不下就停，前面折成省略号
        let mut first = crumbs.len();
        let mut used = 0;
        while first > 0 {
            let w = widths[first - 1];
            let need = if first - 1 > 0 { ell_w } else { 0 };
            if used + w + need > avail && first < crumbs.len() {
                break;
            }
            used += w;
            first -= 1;
        }
        let mut hits = Vec::new();
        let mut x = bounds.x + 2;
        let y = bounds.y;
        if first > 0 {
            let r = Rect::new(x, y, ell_w, bounds.h);
            canvas.draw_text("…", r, pal.text_muted, windui::spec::Align::Center, &ts);
            x += ell_w;
        }
        for (i, c) in crumbs.iter().enumerate().skip(first) {
            let is_last = i + 1 == crumbs.len();
            let seg_w = widths[i] - BC_ARROW_W;
            let seg = Rect::new(x, y + 2, seg_w, bounds.h - 4);
            let arrow = Rect::new(x + seg_w, y + 2, BC_ARROW_W, bounds.h - 4);
            let hi = hits.len();
            for (r, on) in [
                (seg, self.hover == Some(hi)),
                (arrow, self.hover == Some(hi + 1)),
            ] {
                if on {
                    canvas.fill_round_rect(
                        r.x as f32,
                        r.y as f32,
                        r.w as f32,
                        r.h as f32,
                        th.metrics.corner_sm,
                        &Paint::fill(pal.text.scale_alpha(BC_HOVER_A)),
                    );
                }
            }
            let text_r = Rect::new(seg.x + BC_PAD, seg.y, seg.w - BC_PAD * 2, seg.h);
            canvas.draw_text(
                &c.label,
                text_r,
                pal.text,
                windui::spec::Align::Start,
                if is_last { &bold } else { &ts },
            );
            canvas.draw_text("›", arrow, pal.text_muted, windui::spec::Align::Center, &ts);
            hits.push(Hit {
                rect: seg,
                path: c.path.clone(),
                arrow: false,
            });
            hits.push(Hit {
                rect: arrow,
                path: c.path.clone(),
                arrow: true,
            });
            x += widths[i];
        }
        *self.hits.borrow_mut() = hits;
    }

    fn on_event(&mut self, ctx: &mut EventCtx, ev: &windui::event::Event) -> bool {
        use windui::event::{MouseButton, PointerKind};
        let windui::event::Event::Pointer(p) = ev else {
            return false;
        };
        match p.kind {
            PointerKind::Move | PointerKind::Enter => {
                let h = self.hit_at(p.pos);
                if h != self.hover || !self.inside {
                    self.hover = h;
                    self.inside = true;
                    ctx.mark_dirty();
                }
                true
            }
            PointerKind::Leave => {
                self.hover = None;
                self.inside = false;
                ctx.mark_dirty();
                true
            }
            PointerKind::Down if p.button == MouseButton::Right => {
                // 命中某一段就对那一段给菜单；空白处按当前目录算。此前没接右键。
                let hit = self
                    .hit_at(p.pos)
                    .and_then(|i| self.hits.borrow().get(i).cloned());
                let idx = self.idx;
                self.app.activate_pane(idx);
                ctx.mark_layout_dirty();
                let path = match hit {
                    Some(h) => h.path,
                    None => self.app.pane(idx).borrow().path.clone(),
                };
                commands::location_menu(&self.app, ctx, idx, path, p.pos);
                ctx.mark_dirty();
                true
            }
            PointerKind::Down if p.button == MouseButton::Left => {
                let hit = self
                    .hit_at(p.pos)
                    .and_then(|i| self.hits.borrow().get(i).cloned());
                let idx = self.idx;
                self.app.activate_pane(idx);
                ctx.mark_layout_dirty();
                match hit {
                    Some(h) if h.arrow => subdir_menu_at(&self.app, ctx, idx, &h.path, h.rect),
                    Some(h) => self.app.navigate(idx, h.path, None, true),
                    None => {
                        commands::dispatch(&self.app, ctx, Command::GoTo, idx);
                    }
                }
                true
            }
            _ => false,
        }
    }

    fn cursor(&self) -> windui::event::CursorShape {
        if self.hover.is_some() {
            windui::event::CursorShape::Hand
        } else {
            windui::event::CursorShape::Arrow
        }
    }
}

/// 某目录下的子目录列表，作为面包屑段旁的下拉，锚在 `anchor` 下方。
fn subdir_menu_at(
    app: &Rc<AppCtx>,
    ctx: &mut EventCtx,
    idx: usize,
    dir: &Path,
    anchor: windui::geometry::Rect,
) {
    let show_hidden = app.show_hidden.get();
    let mut dirs: Vec<String> = app
        .vfs
        .list(dir, show_hidden)
        .map(|v| {
            v.into_iter()
                .filter(|e| e.is_dir_like())
                .map(|e| e.name)
                .collect()
        })
        .unwrap_or_default();
    dirs.sort_by(|a, b| windfm_core::natural_cmp(a, b));
    if dirs.is_empty() {
        ctx.toast("没有子目录");
        return;
    }
    let more = dirs.len() > 40;
    let items: Vec<MenuItem> = dirs
        .into_iter()
        .take(40)
        .map(|name| {
            let app2 = app.clone();
            let target = dir.join(&name);
            MenuItem::run(
                name,
                move |_| app2.navigate(idx, target.clone(), None, true),
                false,
            )
        })
        .chain(more.then(|| MenuItem::run("（更多请进入目录查看）", |_| {}, false).enabled(false)))
        .collect();
    ctx.show_dropdown_menu(anchor, items);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 路径拆段() {
        let v = crumbs_of(Path::new(r"D:\Develop\ws"));
        let labels: Vec<&str> = v.iter().map(|c| c.label.as_str()).collect();
        if cfg!(windows) {
            assert_eq!(labels, vec!["D:", "Develop", "ws"]);
            assert_eq!(v[0].path, PathBuf::from(r"D:\"));
        }
        let u = crumbs_of(Path::new("/usr/bin"));
        let ul: Vec<&str> = u.iter().map(|c| c.label.as_str()).collect();
        if !cfg!(windows) {
            assert_eq!(ul, vec!["/", "usr", "bin"]);
        }
    }
}
