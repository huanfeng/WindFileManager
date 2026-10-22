//! 外壳：工具栏、驱动器栏、标签条、功能键栏。
//!
//! 驱动器栏与标签条是自绘控件：它们的"当前项"随面板路径 / 当前标签每帧变化，用声明式
//! 按钮做要靠 `host_signal` 整条重建，而自绘只是每帧读一下状态；hover / 当前项的圆角
//! 底、图标着色也都由一处代码决定，两栏、明暗主题下观感一致。工具栏用 windui 的
//! `icon_button`（每个按钮要独立的 tooltip，那是节点级能力），开关态靠重建。

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use windui::core::{EventCtx, Widget};
use windui::event::{CursorShape, Event, MenuItem, MouseButton, PointerKind};
use windui::geometry::{Color, Insets, Point, Rect, Size};
use windui::prelude::*;
use windui::render::image::Fit;
use windui::render::{Canvas, Paint};
use windui::style::Style;
use windui::text::{TextEngine, TextStyle};

use windfm_core::Command;
use windfm_shell::DriveKind;

use crate::app::AppCtx;
use crate::commands;
use crate::svg_icons;

/// 悬停底：主题文字色的低 alpha，明暗自适应。
const HOVER_A: f32 = 0.07;
const PRESS_A: f32 = 0.12;

// ---------------------------------------------------------------------------
// 工具栏
// ---------------------------------------------------------------------------

/// 工具栏：内容来自 `toolbar.toml`（缺省内置一套）。重新加载配置、切主题、按开关类
/// 命令时整条重建（`AppCtx::refresh_chrome`）——按钮的着色随主题、开关态随状态。
///
/// 宽度不够时分两步退让，所有命令始终点得到：
/// 1. 带文字的按钮先收成纯图标；
/// 2. 还放不下，就从末尾起把按钮收进最右侧的「…」菜单。
///
/// 放得下多少由一个看不见的探针（[`ToolbarProbe`]）在测量时算：测量阶段既有可用宽度、
/// 又有文字引擎，能逐个量准按钮文字，不必按字数估。算出的方案（[`ToolbarFit`]）只在
/// 真正变了时才写回信号，于是只有窗口宽度跨过某个按钮的边界时才重建这条栏。
pub fn toolbar(app: Rc<AppCtx>) -> Element {
    let app_v = app.clone();
    Element::row()
        .width_match()
        .height(42)
        .padding_xy(6, 4)
        .cross(Align::Center)
        // 命令带：比外壳浅一档，与菜单栏、下面的盘符条分成两层（底边线在 ui.rs 里，
        // 工具栏关掉时那条线照样把菜单栏和工作区隔开）
        .bg_role(Role::SurfaceAlt)
        .visible_when(move || app_v.config.borrow().show_toolbar)
        .child(toolbar_strip(app).weight(1.0))
}

/// 工具栏的按钮那一排（不含外框、底色与显隐）：顶部工具栏行与紧凑标题栏共用。
pub fn toolbar_strip(app: Rc<AppCtx>) -> Element {
    let items_sig = app.toolbar;
    Element::host_signal(
        items_sig,
        move |items: Vec<windfm_core::config::ToolbarItem>| {
            let fit = signal(vec![ToolbarFit {
                labels: true,
                keep: items.len(),
            }]);
            let items = Rc::new(items);
            let app_row = app.clone();
            let items_row = items.clone();
            Element::stack()
                .width_match()
                .child(ToolbarProbe::element(app.clone(), items, fit))
                .child(
                    Element::host_signal(fit, move |f: ToolbarFit| {
                        toolbar_row(&app_row, &items_row, f)
                    })
                    .width_match(),
                )
        },
    )
}

/// 工具栏这一刻怎么摆：带不带文字、前几项留在栏上（其余进「…」）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolbarFit {
    pub labels: bool,
    pub keep: usize,
}

/// 工具栏按钮的高（图标按钮、带字按钮、视图切换都是这个高）。
pub const TB_BUTTON_H: i32 = 30;
/// 按钮之间的间距（工具栏行的 `spacing`）。
const TB_SPACING: i32 = 2;
/// 纯图标按钮宽。
const TB_ICON_W: i32 = 32;
/// 分隔线连同两侧外边距的宽。
const TB_SEP_W: i32 = 1 + 4 * 2;
/// 收进「…」时额外留出的余量，见 [`plan_toolbar`]。
const TB_SLACK: i32 = 16;
/// 文字小按钮（没有图标的命令 / 工具）在文字宽度之外的内边距。
const TB_TEXT_PAD: i32 = 24;

/// 一项在栏上占多宽。`text_w` 量文字宽（字号 [`LB_FONT`]）。
fn toolbar_item_w(
    app: &AppCtx,
    it: &windfm_core::config::ToolbarItem,
    labels: bool,
    text_w: &mut dyn FnMut(&str) -> i32,
) -> i32 {
    match it.kind.as_str() {
        "separator" => TB_SEP_W,
        "spacer" => 0,
        "view_switch" => VS_SEG * crate::view::ViewMode::ALL.len() as i32,
        "tool" => match icon_name(&it.icon, None) {
            Some(_) => TB_ICON_W,
            None => text_w(&tool_title(app, it)) + TB_TEXT_PAD,
        },
        _ => {
            let label = item_label(it);
            match icon_name(&it.icon, Some(&it.id)) {
                Some(_) if labels && it.show_label && app.config.borrow().toolbar_labels => {
                    LB_PAD + LB_ICON + LB_GAP + text_w(&label) + LB_PAD + 2
                }
                Some(_) => TB_ICON_W,
                None => text_w(&label) + TB_TEXT_PAD,
            }
        }
    }
}

/// 命令项的显示名：配置里写了就用配置的，否则用命令自己的名字。
pub fn item_label(it: &windfm_core::config::ToolbarItem) -> String {
    if !it.label.is_empty() {
        return it.label.clone();
    }
    match it.kind.as_str() {
        "view_switch" => "视图切换".into(),
        "separator" => "分隔线".into(),
        "spacer" => "弹性空白".into(),
        _ => Command::from_id(&it.id)
            .map(|c| c.label().to_string())
            .unwrap_or_else(|| it.id.clone()),
    }
}

/// 工具项的显示名：配置里写了 `label` 用它，否则用工具标题，再否则用 id。
pub fn tool_title(app: &AppCtx, it: &windfm_core::config::ToolbarItem) -> String {
    if !it.label.is_empty() {
        return it.label.clone();
    }
    app.config
        .borrow()
        .tools
        .iter()
        .find(|t| t.id == it.id)
        .map(|t| {
            if t.title.is_empty() {
                t.id.clone()
            } else {
                t.title.clone()
            }
        })
        .unwrap_or_else(|| it.id.clone())
}

/// 给定可用宽度，算出工具栏怎么摆（纯计算，便于单测）。
///
/// `widths(labels)` 给出每项在带 / 不带文字时的宽度。先试带文字全放；不行就全收
/// 成图标再试；还不行，就留出「…」的位置，从头往后能放几项放几项。
pub fn plan_toolbar(avail: i32, widths: impl Fn(bool) -> Vec<i32>) -> ToolbarFit {
    let total = |ws: &[i32]| -> i32 {
        let n = ws.len() as i32;
        ws.iter().sum::<i32>() + TB_SPACING * (n - 1).max(0)
    };
    let full = widths(true);
    let n = full.len();
    if total(&full) <= avail {
        return ToolbarFit {
            labels: true,
            keep: n,
        };
    }
    let compact = widths(false);
    if total(&compact) <= avail {
        return ToolbarFit {
            labels: false,
            keep: n,
        };
    }
    // 留一点余量：图标按钮、视图切换各自的内边距与描边在估算里没算全，
    // 宁可多收一个进「…」，也别让最后一个按钮只露半截
    let budget = avail - TB_ICON_W - TB_SPACING - TB_SLACK;
    let mut used = 0;
    let mut keep = 0;
    for (i, w) in compact.iter().enumerate() {
        let add = w + if i > 0 { TB_SPACING } else { 0 };
        if used + add > budget {
            break;
        }
        used += add;
        keep = i + 1;
    }
    ToolbarFit {
        labels: false,
        keep,
    }
}

/// 按方案摆出工具栏这一行；有项收起时最右侧挂「…」。
///
/// 「…」不排在按钮后面，而是单独放在行尾、先占好自己的宽度，按钮区 `weight(1)` 吃
/// 剩下的：宽度估算哪怕差几像素，挤掉的也只是按钮区末尾，「…」永远看得见。
fn toolbar_row(
    app: &Rc<AppCtx>,
    items: &Rc<Vec<windfm_core::config::ToolbarItem>>,
    f: ToolbarFit,
) -> Element {
    let mut row = Element::row().spacing(TB_SPACING).cross(Align::Center);
    let keep = f.keep.min(items.len());
    let folded = keep < items.len();
    // 收起一部分时，留在栏上的末尾若是分隔线 / 弹性空白就不画：分隔线后面紧跟「…」
    // 没有意义，弹性空白会把「…」推到最右、和前面的按钮隔开一大段
    let mut shown = keep;
    if folded {
        while shown > 0 && matches!(items[shown - 1].kind.as_str(), "separator" | "spacer") {
            shown -= 1;
        }
    }
    for it in &items[..shown] {
        row = row.child(toolbar_item(app, it, f.labels));
    }
    if !folded {
        return row.width_match();
    }
    Element::row()
        .width_match()
        .spacing(TB_SPACING)
        .cross(Align::Center)
        .child(row.weight(1.0))
        .child(overflow_button(app, items.clone(), keep))
}

/// 「…」按钮：点开列出收起的那些项。
fn overflow_button(
    app: &Rc<AppCtx>,
    items: Rc<Vec<windfm_core::config::ToolbarItem>>,
    from: usize,
) -> Element {
    let app = app.clone();
    let Some(b) = icon_button("ellipsis", "更多", None) else {
        return Element::leaf().width(0).height(0);
    };
    b.on_click(move |ctx| {
        let menu = overflow_menu(&app, &items[from..]);
        let bounds = ctx.bounds();
        ctx.show_dropdown_menu(bounds, menu);
    })
}

/// 菜单行前的图标：与工具栏按钮同一个，按菜单项文字色着色（模板色无所谓）。
fn menu_icon(name: &str) -> Option<Rc<windui::render::image::Image>> {
    svg_icons::image_once(name, Color::BLACK, 16)
}

/// 给菜单项挂上图标（取不到就原样返回）。
fn with_icon(mi: MenuItem, name: Option<&str>) -> MenuItem {
    match name.and_then(menu_icon) {
        Some(img) => mi.icon_image(img),
        None => mi,
    }
}

/// 收起的项 → 菜单项。分隔线保留（连续的、打头的去掉），弹性空白丢掉，
/// 视图切换展开成三个单选项。每项带上它在工具栏上的图标，两边对得上号。
fn overflow_menu(app: &Rc<AppCtx>, items: &[windfm_core::config::ToolbarItem]) -> Vec<MenuItem> {
    let mut out: Vec<MenuItem> = Vec::new();
    let mut pending_sep = false;
    let push = |out: &mut Vec<MenuItem>, pending: &mut bool, it: MenuItem| {
        if *pending && !out.is_empty() {
            out.push(MenuItem::separator());
        }
        *pending = false;
        out.push(it);
    };
    for it in items {
        match it.kind.as_str() {
            "separator" => pending_sep = true,
            "spacer" => {}
            "view_switch" => {
                let cur = app.pane(app.active_pane()).borrow().view;
                for v in crate::view::ViewMode::ALL {
                    let app2 = app.clone();
                    let cmd = commands::view_command(v);
                    push(
                        &mut out,
                        &mut pending_sep,
                        with_icon(
                            MenuItem::run(
                                format!("视图：{}", v.label()),
                                move |ctx| {
                                    commands::dispatch(&app2, ctx, cmd, app2.active_pane());
                                    app2.refocus_panel();
                                },
                                v == cur,
                            ),
                            Some(view_icon(v)),
                        ),
                    );
                }
            }
            "tool" => {
                let app2 = app.clone();
                let id = it.id.clone();
                push(
                    &mut out,
                    &mut pending_sep,
                    with_icon(
                        MenuItem::run(
                            tool_title(app, it),
                            move |ctx| {
                                commands::run_tool_by_id(&app2, ctx, &id, app2.active_pane());
                                app2.refocus_panel();
                            },
                            false,
                        ),
                        icon_name(&it.icon, None),
                    ),
                );
            }
            _ => {
                let Some(cmd) = Command::from_id(&it.id) else {
                    continue;
                };
                let app2 = app.clone();
                let pane = app.active_pane();
                let mut mi = MenuItem::run(
                    item_label(it),
                    move |ctx| {
                        commands::dispatch(&app2, ctx, cmd, app2.active_pane());
                        app2.refocus_panel();
                    },
                    toggle_state(app, cmd) == Some(true),
                )
                .enabled(commands::is_enabled(app, cmd, pane));
                if let Some(k) = app.keymap.borrow().chords_of(cmd).first() {
                    mi = mi.shortcut(k.clone());
                }
                let mi = with_icon(mi, icon_name(&it.icon, Some(&it.id)));
                push(&mut out, &mut pending_sep, mi);
            }
        }
    }
    out
}

/// 工具栏的测宽探针：铺满工具栏、高 0、什么也不画。测量时拿可用宽度与文字引擎算出
/// [`ToolbarFit`]，变了才写回信号（于是只在跨过某个按钮的边界时重建工具栏）。
struct ToolbarProbe {
    app: Rc<AppCtx>,
    items: Rc<Vec<windfm_core::config::ToolbarItem>>,
    fit: Signal<Vec<ToolbarFit>>,
}

impl ToolbarProbe {
    fn element(
        app: Rc<AppCtx>,
        items: Rc<Vec<windfm_core::config::ToolbarItem>>,
        fit: Signal<Vec<ToolbarFit>>,
    ) -> Element {
        Element::leaf()
            .widget(ToolbarProbe { app, items, fit })
            .width_match()
            .height(0)
    }
}

impl Widget for ToolbarProbe {
    fn measure(&self, avail: Size, _style: &Style, text: &mut dyn TextEngine) -> Size {
        // 还没拿到确定宽度（首轮测量的无限宽）时不动方案
        if avail.w <= 0 || avail.w >= i32::MAX / 2 {
            return Size::new(0, 0);
        }
        let ts = TextStyle::new(LB_FONT);
        let mut tw = |s: &str| text.measure(s, &ts, None).w;
        let full: Vec<i32> = self
            .items
            .iter()
            .map(|it| toolbar_item_w(&self.app, it, true, &mut tw))
            .collect();
        let compact: Vec<i32> = self
            .items
            .iter()
            .map(|it| toolbar_item_w(&self.app, it, false, &mut tw))
            .collect();
        let plan = plan_toolbar(avail.w, |labels| {
            if labels {
                full.clone()
            } else {
                compact.clone()
            }
        });
        if self.fit.get().first() != Some(&plan) {
            self.fit.set(vec![plan]);
        }
        Size::new(0, 0)
    }

    fn paint(
        &self,
        _bounds: Rect,
        _content: Rect,
        _focused: bool,
        _enabled: bool,
        _canvas: &mut dyn Canvas,
        _style: &Style,
    ) {
    }
}

/// 双栏之间的竖向快捷栏：与顶部工具栏同一套项定义（`toolbar.toml` 的 `[[vertical]]`），
/// 竖着排、只有图标。单栏模式、或设置里关掉时不显示。
///
/// 左边紧挨着分栏拖柄（拖动它调两栏比例），右边自己画一条线。图标在这两条线之间
/// 居中——拖柄那条线落在本栏之外，故左侧留白要相应少几像素才看着对称。
pub fn vbar(app: Rc<AppCtx>) -> Element {
    let items_sig = app.vbar;
    let single = app.single_layout;
    let app_v = app.clone();
    Element::row()
        .width(VBAR_W)
        .height_match()
        .cross(Align::Stretch)
        // 只画右边线：左边紧挨着的分栏拖柄本身就是一条同色细线（windui 的 SplitHandle
        // 静态画 1px 居中），再画一条就成了相距几像素的双线。右一条 + 拖柄那条，
        // 恰好一边一条。
        .border_role(Role::Divider, 1)
        .border_edges(Edges::RIGHT)
        // 右边线到右栏卡片的气口，要和左栏卡片到拖柄那条线的气口一样宽。左边那段是
        // 「卡片外边距 + 拖柄的左半边」（线画在拖柄正中），右边只有卡片外边距，
        // 差的正好是拖柄的半宽——用右外边距补上，两条线才对称地悬在留白中间。
        .margin_edges(Insets {
            left: 0,
            top: 0,
            right: VBAR_GAP_FIX,
            bottom: 0,
        })
        .visible_when(move || !single.get() && app_v.config.borrow().show_vbar)
        // 左边留白比右边少 VBAR_HANDLE_GAP：左侧那条线是拖柄画的，它落在本栏之外
        // （拖柄 6px 宽、线在正中），少留这几像素，图标才在**两条看得见的线**之间居中。
        .child(Element::leaf().width(VBAR_PAD_L).height(1))
        .child(
            Element::col()
                .width(VBAR_ICON)
                .height_match()
                .padding_xy(0, 4)
                .cross(Align::Center)
                .child(
                    Element::host_signal(
                        items_sig,
                        move |items: Vec<windfm_core::config::ToolbarItem>| {
                            let mut col =
                                Element::col().width_match().spacing(1).cross(Align::Center);
                            for it in items {
                                col = col.child(match it.kind.as_str() {
                                    "separator" => {
                                        Element::divider().height(1).width(16).margin_xy(0, 3)
                                    }
                                    "spacer" => Element::flex_spacer(),
                                    _ => toolbar_item(&app, &it, true),
                                });
                            }
                            col
                        },
                    )
                    .weight(1.0),
                ),
        )
}

/// 图标按钮的宽度（`icon_button` 里写死的 32）。
const VBAR_ICON: i32 = 32;
/// 分栏拖柄的线到竖栏左沿的距离：拖柄 6px 宽、线画在正中，故为 3。
const VBAR_HANDLE_GAP: i32 = 3;
/// 补在竖栏右边线之外的留白：等于拖柄线左侧那半条的宽度（拖柄 6px，线占中间 1px，
/// 左半 2px），使「左卡片—左线」与「右线—右卡片」两段留白等宽。
const VBAR_GAP_FIX: i32 = 2;
/// 活动栏活动标签的下划线：粗细与两端内缩。
const TAB_UNDERLINE_H: i32 = 2;
const TAB_UNDERLINE_INSET: i32 = 6;
/// 非活动标签之间那道竖线上下各缩进多少（线高 = `TAB_H - 2 * 它`）。
const TAB_SEP_INSET: i32 = 7;
/// 竖栏图标左边的留白。右边的留白是 `VBAR_W - VBAR_PAD_L - VBAR_ICON`，
/// 两者相差 `VBAR_HANDLE_GAP`——差出来的那几像素由拖柄那条线补上，图标于是在
/// 左右**两条看得见的线**之间居中。
const VBAR_PAD_L: i32 = 2;
/// 竖栏总宽（不含右边线，边框不参与布局）。
const VBAR_W: i32 = VBAR_PAD_L + VBAR_ICON + VBAR_PAD_L + VBAR_HANDLE_GAP;

/// 命令的提示：名字 + 快捷键。
fn cmd_tip(app: &AppCtx, cmd: Command, label: &str) -> String {
    let km = app.keymap.borrow();
    let chords = km.chords_of(cmd);
    let name = if label.is_empty() { cmd.label() } else { label };
    if chords.is_empty() {
        name.to_string()
    } else {
        format!("{name}  {}", chords.join(" / "))
    }
}

/// 地址行两侧的导航按钮（← → ↑ 与历史目录）：作用于**这一栏**，而不是工具栏那样
/// 作用于活动栏——它们就长在这一栏的卡片里，点哪一栏的就该动哪一栏。
pub fn pane_nav_button(app: &Rc<AppCtx>, pane: usize, cmd: Command) -> Element {
    let th = windui::theme::current();
    let icon = svg_icons::default_icon_for(cmd.id()).unwrap_or("circle-help");
    let Some(content) = svg_icons::content(icon, th.palette.text_muted) else {
        return Element::leaf().width(0).height(0);
    };
    let app_run = app.clone();
    let app_en = app.clone();
    Element::icon_button_content(content)
        .size(28, 26)
        .corner(6.0)
        .focusable(false)
        .tooltip(cmd_tip(app, cmd, ""))
        .on_click(move |ctx| {
            app_run.activate_pane(pane);
            ctx.mark_layout_dirty();
            if cmd == Command::HistoryMenu {
                commands::history_dropdown(&app_run, ctx, pane);
            } else {
                commands::dispatch(&app_run, ctx, cmd, pane);
            }
            app_run.refocus_panel();
        })
        .enabled_when(move || commands::is_enabled(&app_en, cmd, pane))
}

/// 开关类命令当前是否"开着"（图标用强调色）。
fn toggle_state(app: &AppCtx, cmd: Command) -> Option<bool> {
    Some(match cmd {
        Command::ToggleHidden => app.show_hidden.get(),
        Command::QuickView => app.quick_view.get(),
        Command::TogglePaneLayout => app.single_layout.get(),
        Command::ToggleTree => app.show_tree.get(),
        // 视图不走这里：`on` 是**建树时**算死的（工具栏只在重载配置时重建），
        // 而视图是随时会换的。它由自绘的 `ViewSwitch` 承担，每帧读当前标签。
        _ => return None,
    })
}

/// 不进 Tab 焦点环的文字小按钮（没有图标的命令 / 工具退回这个）。
fn text_button(label: &str, tip: &str) -> Element {
    Element::button(label.to_string())
        .small()
        .outline_soft()
        .neutral()
        .focusable(false)
        .tooltip(tip)
}

/// 图标按钮：30×30 圆角，hover 淡底；开关态开着时图标与淡底用强调色。
fn icon_button(icon: &str, tip: &str, on: Option<bool>) -> Option<Element> {
    icon_button_impl(icon, tip, on)
}

fn icon_button_impl(icon: &str, tip: &str, on: Option<bool>) -> Option<Element> {
    let th = windui::theme::current();
    let pal = &th.palette;
    let color = if on == Some(true) {
        pal.accent
    } else {
        pal.text
    };
    let content = svg_icons::content(icon, color)?;
    let mut b = Element::icon_button_content(content)
        .size(32, 30)
        .corner(6.0)
        .focusable(false)
        .tooltip(tip);
    if on == Some(true) {
        b = b.bg(pal.accent.scale_alpha(0.14));
    }
    Some(b)
}

/// 工具栏的一项。`labels` 为假时带文字的按钮也只画图标（宽度不够时整条栏先收文字）。
fn toolbar_item(app: &Rc<AppCtx>, it: &windfm_core::config::ToolbarItem, labels: bool) -> Element {
    match it.kind.as_str() {
        "separator" => Element::divider().width(1).height(18).margin_xy(4, 0),
        "spacer" => Element::flex_spacer(),
        "view_switch" => ViewSwitch::element(app.clone()),
        "tool" => {
            let app2 = app.clone();
            let id = it.id.clone();
            let title = app
                .config
                .borrow()
                .tools
                .iter()
                .find(|t| t.id == id)
                .map(|t| {
                    if t.title.is_empty() {
                        t.id.clone()
                    } else {
                        t.title.clone()
                    }
                })
                .unwrap_or_else(|| id.clone());
            let label = if it.label.is_empty() {
                title.clone()
            } else {
                it.label.clone()
            };
            let tip = if it.tooltip.is_empty() {
                title
            } else {
                it.tooltip.clone()
            };
            let run = move |ctx: &mut EventCtx| {
                commands::run_tool_by_id(&app2, ctx, &id, app2.active_pane());
                app2.refocus_panel();
            };
            match icon_name(&it.icon, None) {
                Some(icon) => match icon_button(icon, &tip, None) {
                    Some(b) => b.on_click(run),
                    None => text_button(&label, &tip).on_click(run),
                },
                None => text_button(&label, &tip).on_click(run),
            }
        }
        _ => match Command::from_id(&it.id) {
            Some(cmd) => {
                let app2 = app.clone();
                let mut tip = if it.tooltip.is_empty() {
                    cmd_tip(app, cmd, &it.label)
                } else {
                    it.tooltip.clone()
                };
                // 藏起来的修饰键要说出来，否则没人会去试。
                if commands::shift_variant(cmd).is_some() {
                    tip.push_str("\n按住 Shift：永久删除");
                }
                let run = move |ctx: &mut EventCtx| {
                    let pane = app2.active_pane();
                    // 带修饰键：按住 Shift 点删除 = 永久删除（Windows 通行约定）。
                    commands::dispatch_with_mods(&app2, ctx, cmd, pane);
                    // 按下的那一刻焦点已经被按钮收走了，跑完还给面板，否则接着打字
                    // 会打进空气里
                    app2.refocus_panel();
                };
                let on = toggle_state(app, cmd);
                // 每帧求值：此刻做不了的命令（无历史可退、根目录没有上级、没选中文件）
                // 置灰。用 enabled_when 而不是重建工具栏，导航一次就不必重搭整条栏。
                let app_en = app.clone();
                let enabled = move || commands::is_enabled(&app_en, cmd, app_en.active_pane());
                let icon = icon_name(&it.icon, Some(&it.id));
                let want_label = labels && it.show_label && app.config.borrow().toolbar_labels;
                if let (Some(icon), true) = (icon, want_label) {
                    let label = if it.label.is_empty() {
                        cmd.label()
                    } else {
                        it.label.as_str()
                    };
                    if let Some(b) = LabeledButton::element(icon, label, on, run.clone()) {
                        return b.tooltip(tip).enabled_when(enabled);
                    }
                }
                match icon {
                    Some(icon) => match icon_button(icon, &tip, on) {
                        Some(b) => b.on_click(run).enabled_when(enabled),
                        None => text_button(&it.label, &tip)
                            .on_click(run)
                            .enabled_when(enabled),
                    },
                    None => {
                        let label = if it.label.is_empty() {
                            cmd.label()
                        } else {
                            it.label.as_str()
                        };
                        text_button(label, &tip).on_click(run).enabled_when(enabled)
                    }
                }
            }
            None => text_button(&format!("?{}", it.id), "toolbar.toml 里无法识别的命令"),
        },
    }
}

/// 图标 + 文字的工具栏按钮（设计稿里"新建 / 剪切 / 复制…"那一排）。
///
/// 自绘而不是拿 `row().clickable()` 拼：置灰时图标与文字要一起变淡，而拼出来的
/// 图片子节点不认父节点的禁用态；hover / 按下 / 开关态的底色也要与旁边的纯图标
/// 按钮是同一套。
pub struct LabeledButton {
    label: String,
    /// 三种状态的图标：正常 / 开着（强调色）/ 置灰。构造时各光栅一次。
    icons: [Option<Rc<windui::render::image::Image>>; 3],
    on: Option<bool>,
    run: Box<dyn FnMut(&mut EventCtx)>,
    hover: bool,
    pressed: bool,
}

const LB_ICON: i32 = 18;
const LB_PAD: i32 = 8;
const LB_GAP: i32 = 5;
const LB_FONT: f32 = 13.0;

impl LabeledButton {
    fn element(
        icon: &str,
        label: &str,
        on: Option<bool>,
        run: impl FnMut(&mut EventCtx) + 'static,
    ) -> Option<Element> {
        let th = windui::theme::current();
        let pal = &th.palette;
        let px = LB_ICON as u32;
        let normal = svg_icons::image_once(icon, pal.text, px)?;
        let b = LabeledButton {
            label: label.to_string(),
            icons: [
                Some(normal),
                svg_icons::image_once(icon, pal.accent, px),
                svg_icons::image_once(icon, pal.text_disabled, px),
            ],
            on,
            run: Box::new(run),
            hover: false,
            pressed: false,
        };
        Some(
            Element::leaf()
                .widget(b)
                .height(30)
                .margin_xy(1, 0)
                .focusable(false),
        )
    }
}

impl Widget for LabeledButton {
    /// 必须答"可聚焦"：紧凑标题栏里工具栏整层是窗口拖动区（`window_drag`），windui
    /// 判定拖动区时沿父链找最近的裁决者，不可聚焦的控件会被判成标题栏，`WM_NCHITTEST`
    /// 答 HTCAPTION，点击根本到不了这里。Tab 焦点环用节点上的 `.focusable(false)` 退出。
    fn focusable(&self) -> bool {
        true
    }

    fn measure(&self, _avail: Size, _style: &Style, text: &mut dyn TextEngine) -> Size {
        let tw = text.measure(&self.label, &TextStyle::new(LB_FONT), None).w;
        Size::new(LB_PAD + LB_ICON + LB_GAP + tw + LB_PAD + 2, 30)
    }

    fn paint(
        &self,
        bounds: Rect,
        _content: Rect,
        _focused: bool,
        enabled: bool,
        canvas: &mut dyn Canvas,
        _style: &Style,
    ) {
        let th = windui::theme::current();
        let pal = &th.palette;
        let on = enabled && self.on == Some(true);
        if on {
            chip_bg(canvas, bounds, pal.accent.scale_alpha(0.14), 6.0);
        } else if enabled && self.pressed {
            chip_bg(canvas, bounds, pal.text.scale_alpha(PRESS_A), 6.0);
        } else if enabled && self.hover {
            chip_bg(canvas, bounds, pal.text.scale_alpha(HOVER_A), 6.0);
        }
        let k = if !enabled {
            2
        } else if on {
            1
        } else {
            0
        };
        let ix = bounds.x + LB_PAD;
        let iy = bounds.y + (bounds.h - LB_ICON) / 2;
        if let Some(img) = self.icons[k].as_ref().or(self.icons[0].as_ref()) {
            canvas.draw_image(
                img,
                Rect::new(ix, iy, LB_ICON, LB_ICON),
                Fit::Contain,
                0.0,
                1.0,
            );
        }
        let fg = if !enabled {
            pal.text_disabled
        } else if on {
            pal.accent
        } else {
            pal.text
        };
        let tx = ix + LB_ICON + LB_GAP;
        canvas.draw_text(
            &self.label,
            Rect::new(tx, bounds.y, bounds.right() - tx, bounds.h),
            fg,
            Align::Start,
            &TextStyle::new(LB_FONT),
        );
    }

    fn on_event(&mut self, ctx: &mut EventCtx, ev: &Event) -> bool {
        let Event::Pointer(p) = ev else {
            return false;
        };
        match p.kind {
            PointerKind::Enter | PointerKind::Move => {
                if !self.hover {
                    self.hover = true;
                    ctx.mark_dirty();
                }
                true
            }
            PointerKind::Leave => {
                self.hover = false;
                self.pressed = false;
                ctx.mark_dirty();
                true
            }
            PointerKind::Down if p.button == MouseButton::Left => {
                self.pressed = true;
                ctx.mark_dirty();
                true
            }
            PointerKind::Up if p.button == MouseButton::Left => {
                if std::mem::take(&mut self.pressed) {
                    ctx.mark_dirty();
                    (self.run)(ctx);
                }
                true
            }
            _ => false,
        }
    }

    fn cursor(&self) -> CursorShape {
        CursorShape::Hand
    }
}

/// 配置里的 `icon` 字段 → 图标名：空串按命令默认表，`none` 强制文字。
fn icon_name<'a>(field: &'a str, cmd_id: Option<&str>) -> Option<&'a str> {
    match field.trim() {
        "none" => None,
        "" => cmd_id.and_then(svg_icons::default_icon_for),
        s => Some(s),
    }
}

// ---------------------------------------------------------------------------
// 驱动器栏（自绘）
// ---------------------------------------------------------------------------

const DB_H: i32 = 28;
const CHIP_H: i32 = 24;
const CHIP_PAD: i32 = 7;
const CHIP_GAP: i32 = 3;
const CHIP_ICON: i32 = 14;
const DB_FONT: f32 = 12.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DriveHit {
    Drive(usize),
    Menu,
}

pub struct DriveBar {
    app: Rc<AppCtx>,
    pane: usize,
    hover: Option<DriveHit>,
    pressed: Option<DriveHit>,
    hits: RefCell<Vec<(Rect, DriveHit)>>,
}

impl DriveBar {
    pub fn new(app: Rc<AppCtx>, pane: usize) -> Self {
        Self {
            app,
            pane,
            hover: None,
            pressed: None,
            hits: RefCell::new(Vec::new()),
        }
    }

    pub fn element(app: Rc<AppCtx>, pane: usize) -> Element {
        let app_v = app.clone();
        // 这一栏自己的命令带：与工具栏同一档浅色，底边一条线把它和下面灰底的标签条
        // 分成两层。控件本身不铺底（透出外壳灰的话就和标签条粘成一片），底色铺在外层
        Element::row()
            .width_match()
            .bg_role(Role::SurfaceAlt)
            .border_role(Role::Border, 1)
            .border_edges(Edges::BOTTOM)
            .visible_when(move || app_v.config.borrow().show_drive_bar)
            .child(
                Element::leaf()
                    .widget(DriveBar::new(app, pane))
                    .width_match()
                    .margin_xy(4, 0),
            )
    }

    fn hit_at(&self, pos: Point) -> Option<DriveHit> {
        self.hits
            .borrow()
            .iter()
            .find(|(r, _)| r.contains(pos))
            .map(|(_, h)| *h)
    }

    /// 面板当前路径所在的驱动器（最长前缀匹配）。
    fn active_drive(&self, drives: &[windfm_shell::Drive]) -> Option<usize> {
        let path = self.app.pane(self.pane).borrow().path.clone();
        let p = path.to_string_lossy().to_lowercase().replace('/', "\\");
        let mut best: Option<(usize, usize)> = None;
        for (i, d) in drives.iter().enumerate() {
            let root = d.path.to_string_lossy().to_lowercase().replace('/', "\\");
            let root_t = root.trim_end_matches('\\');
            let matches = p == root_t
                || p.starts_with(&root)
                || (p.starts_with(root_t) && p[root_t.len()..].starts_with('\\'));
            if matches && best.is_none_or(|(_, l)| root_t.len() > l) {
                best = Some((i, root_t.len()));
            }
        }
        best.map(|(i, _)| i)
    }
}

fn drive_icon(kind: DriveKind) -> &'static str {
    match kind {
        DriveKind::Fixed => "hard-drive",
        DriveKind::Removable => "usb",
        DriveKind::Network => "network",
        DriveKind::Optical => "disc",
        DriveKind::RamDisk => "memory-stick",
        DriveKind::Unknown => "hard-drive",
    }
}

fn draw_icon(canvas: &mut dyn Canvas, name: &'static str, color: Color, x: i32, y: i32, px: i32) {
    if let Some(img) = svg_icons::image(name, color, px as u32) {
        canvas.draw_image(&img, Rect::new(x, y, px, px), Fit::Contain, 0.0, 1.0);
    }
}

// ---------------------------------------------------------------------------
// 视图模式分段控件
// ---------------------------------------------------------------------------

/// 一段的边长（正方，与工具栏图标按钮同高）。
const VS_SEG: i32 = 30;

/// 工具栏上的视图切换：详细 / 列表 / 大图标三段单选，当前那段点亮。
///
/// 为什么自绘而不是三个 `icon_button`：工具栏的按钮是**建树时**把开关态算死的
/// （整条栏只在重载配置、换主题时重建），而视图既随命令换、也随"切到另一栏 /
/// 另一个标签"换。声明式做法得在每一处状态变更后重建整条工具栏，包括每一次
/// 面板焦点切换——代价和遗漏的风险都不划算。自绘每帧读一下当前标签，就完了。
pub struct ViewSwitch {
    app: Rc<AppCtx>,
    hover: Option<usize>,
    /// paint 时记下的各段矩形（paint 是 &self，故 RefCell）。
    hits: RefCell<Vec<Rect>>,
}

impl ViewSwitch {
    pub fn element(app: Rc<AppCtx>) -> Element {
        Element::leaf()
            .widget(ViewSwitch {
                app,
                hover: None,
                hits: RefCell::new(Vec::new()),
            })
            .width(VS_SEG * crate::view::ViewMode::ALL.len() as i32)
            .height(VS_SEG)
            .margin_xy(2, 0)
            .focusable(false)
    }

    /// 当前活动栏的视图。工具栏在两栏之上，它该说的是"你正看着的那一栏是什么模式"。
    fn current(&self) -> crate::view::ViewMode {
        self.app.pane(self.app.active_pane()).borrow().view
    }

    fn hit_at(&self, pos: Point) -> Option<usize> {
        self.hits.borrow().iter().position(|r| r.contains(pos))
    }
}

/// 三种视图各自的工具栏图标。与 `svg_icons::default_icon_for` 同一份命名。
fn view_icon(v: crate::view::ViewMode) -> &'static str {
    match v {
        crate::view::ViewMode::Details => "table",
        crate::view::ViewMode::List => "list",
        crate::view::ViewMode::Icons => "layout-grid",
    }
}

impl Widget for ViewSwitch {
    /// 必须答"可聚焦"：紧凑标题栏里工具栏整层是窗口拖动区（`window_drag`），windui
    /// 判定拖动区时沿父链找最近的裁决者，不可聚焦的控件会被判成标题栏，`WM_NCHITTEST`
    /// 答 HTCAPTION，点击根本到不了这里。Tab 焦点环用节点上的 `.focusable(false)` 退出。
    fn focusable(&self) -> bool {
        true
    }

    fn measure(&self, _avail: Size, _style: &Style, _text: &mut dyn TextEngine) -> Size {
        Size::new(VS_SEG * crate::view::ViewMode::ALL.len() as i32, VS_SEG)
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
        let cur = self.current();
        let mut hits = Vec::with_capacity(crate::view::ViewMode::ALL.len());
        for (i, v) in crate::view::ViewMode::ALL.iter().enumerate() {
            let r = Rect::new(bounds.x + i as i32 * VS_SEG, bounds.y, VS_SEG, VS_SEG);
            let on = *v == cur;
            if on {
                chip_bg(canvas, r, pal.accent.scale_alpha(0.14), 6.0);
            } else if self.hover == Some(i) {
                chip_bg(canvas, r, pal.text.scale_alpha(HOVER_A), 6.0);
            }
            const PX: i32 = 16;
            draw_icon(
                canvas,
                view_icon(*v),
                if on { pal.accent } else { pal.text },
                r.x + (VS_SEG - PX) / 2,
                r.y + (VS_SEG - PX) / 2,
                PX,
            );
            hits.push(r);
        }
        *self.hits.borrow_mut() = hits;
    }

    fn on_event(&mut self, ctx: &mut EventCtx, ev: &Event) -> bool {
        let Event::Pointer(p) = ev else {
            return false;
        };
        match p.kind {
            PointerKind::Move | PointerKind::Enter => {
                let h = self.hit_at(p.pos);
                if h != self.hover {
                    self.hover = h;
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
                let Some(i) = self.hit_at(p.pos) else {
                    return false;
                };
                let Some(v) = crate::view::ViewMode::ALL.get(i).copied() else {
                    return false;
                };
                let pane = self.app.active_pane();
                commands::dispatch(&self.app, ctx, commands::view_command(v), pane);
                // 点工具栏时焦点已被这里收走，换完还给面板——否则接着打字打进空气里
                self.app.refocus_panel();
                true
            }
            _ => false,
        }
    }

    fn cursor(&self) -> CursorShape {
        if self.hover.is_some() {
            CursorShape::Hand
        } else {
            CursorShape::Arrow
        }
    }
}

fn chip_bg(canvas: &mut dyn Canvas, r: Rect, color: Color, radius: f32) {
    canvas.fill_round_rect(
        r.x as f32,
        r.y as f32,
        r.w as f32,
        r.h as f32,
        radius,
        &Paint::fill(color),
    );
}

impl Widget for DriveBar {
    fn measure(&self, avail: Size, _style: &Style, _text: &mut dyn TextEngine) -> Size {
        Size::new(avail.w, DB_H)
    }

    /// 非左键的按下默认根本不投递给控件（windui 的桌面习惯）。不声明这条，
    /// 下面那个右键分支永远收不到事件——表现正是在盘符栏右键完全没反应。
    fn wants_right_click(&self) -> bool {
        true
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
        let drives = self.app.drives.borrow();
        let active = self.active_drive(&drives);
        let ts = TextStyle::new(DB_FONT);
        let mut bold = TextStyle::new(DB_FONT);
        bold.weight = 600;

        // 菜单按钮固定在最右
        let menu_r = Rect::new(
            bounds.right() - CHIP_H,
            bounds.y + (DB_H - CHIP_H) / 2,
            CHIP_H,
            CHIP_H,
        );
        let avail = menu_r.x - bounds.x - CHIP_GAP;

        // 先量"带卷标"的总宽，放得下就显示卷标，否则只显示盘符
        let short_w: Vec<i32> = drives
            .iter()
            .map(|d| canvas.measure_text(&d.short, &bold).w)
            .collect();
        let label_w: Vec<i32> = drives
            .iter()
            .map(|d| {
                if d.label.is_empty() {
                    0
                } else {
                    canvas.measure_text(&d.label, &ts).w + 5
                }
            })
            .collect();
        let width_of = |i: usize, with_label: bool| -> i32 {
            CHIP_PAD * 2 + CHIP_ICON + 4 + short_w[i] + if with_label { label_w[i] } else { 0 }
        };
        let total_with: i32 = (0..drives.len())
            .map(|i| width_of(i, true) + CHIP_GAP)
            .sum();
        // 与下面的循环同一口径：全部带卷标放得下才显示卷标（放不下时循环会留省略号位）
        let with_label = total_with <= avail;

        let mut hits = Vec::with_capacity(drives.len() + 1);
        let mut x = bounds.x;
        let y = bounds.y + (DB_H - CHIP_H) / 2;
        // 放不下的盘只截断不硬挤；末尾画个"…"提示还有，点右侧菜单能看到全部
        let ell_w = canvas.measure_text("…", &ts).w + CHIP_PAD * 2;
        let mut overflow = false;
        for (i, d) in drives.iter().enumerate() {
            let w = width_of(i, with_label);
            // 只有"下一个盘放不下"时才给省略号预留位置，否则刚好放得下的最后一个盘会被挤掉
            let next_fits =
                i + 1 >= drives.len() || x + w + CHIP_GAP + width_of(i + 1, with_label) <= menu_r.x;
            let reserve = if next_fits { 0 } else { ell_w };
            if x + w + reserve > menu_r.x {
                overflow = true;
                break;
            }
            let r = Rect::new(x, y, w, CHIP_H);
            let is_active = active == Some(i);
            let hit = DriveHit::Drive(i);
            let hovered = self.hover == Some(hit);
            let pressed = self.pressed == Some(hit);
            if is_active {
                chip_bg(
                    canvas,
                    r,
                    pal.accent.scale_alpha(if hovered { 0.22 } else { 0.15 }),
                    6.0,
                );
            } else if pressed {
                chip_bg(canvas, r, pal.text.scale_alpha(PRESS_A), 6.0);
            } else if hovered {
                chip_bg(canvas, r, pal.text.scale_alpha(HOVER_A), 6.0);
            }
            let fg = if is_active { pal.accent } else { pal.text };
            let icon_c = if is_active {
                pal.accent
            } else {
                pal.text_muted
            };
            let mut cx = x + CHIP_PAD;
            draw_icon(
                canvas,
                drive_icon(d.kind),
                icon_c,
                cx,
                y + (CHIP_H - CHIP_ICON) / 2,
                CHIP_ICON,
            );
            cx += CHIP_ICON + 4;
            let tr = Rect::new(cx, y, short_w[i], CHIP_H);
            canvas.draw_text(&d.short, tr, fg, Align::Start, &bold);
            cx += short_w[i];
            if with_label && !d.label.is_empty() {
                let lr = Rect::new(cx + 5, y, label_w[i], CHIP_H);
                canvas.draw_text(
                    &d.label,
                    lr,
                    if is_active {
                        pal.accent
                    } else {
                        pal.text_muted
                    },
                    Align::Start,
                    &ts,
                );
            }
            hits.push((r, hit));
            x += w + CHIP_GAP;
        }
        if overflow {
            let r = Rect::new(x, y, ell_w.min((menu_r.x - x).max(0)), CHIP_H);
            if r.w > 0 {
                canvas.save();
                canvas.clip_rect(r);
                canvas.draw_text("…", r, pal.text_muted, Align::Center, &ts);
                canvas.restore();
            }
        }
        // 右侧：驱动器菜单
        let mh = self.hover == Some(DriveHit::Menu);
        if self.pressed == Some(DriveHit::Menu) {
            chip_bg(canvas, menu_r, pal.text.scale_alpha(PRESS_A), 6.0);
        } else if mh {
            chip_bg(canvas, menu_r, pal.text.scale_alpha(HOVER_A), 6.0);
        }
        draw_icon(
            canvas,
            "chevron-down",
            pal.text_muted,
            menu_r.x + (CHIP_H - CHIP_ICON) / 2,
            menu_r.y + (CHIP_H - CHIP_ICON) / 2,
            CHIP_ICON,
        );
        hits.push((menu_r, DriveHit::Menu));
        *self.hits.borrow_mut() = hits;
    }

    fn on_event(&mut self, ctx: &mut EventCtx, ev: &Event) -> bool {
        let Event::Pointer(p) = ev else {
            return false;
        };
        match p.kind {
            PointerKind::Move | PointerKind::Enter => {
                let h = self.hit_at(p.pos);
                if h != self.hover {
                    self.hover = h;
                    ctx.mark_dirty();
                }
                true
            }
            PointerKind::Leave => {
                if self.hover.is_some() {
                    self.hover = None;
                    ctx.mark_dirty();
                }
                true
            }
            PointerKind::Down if p.button == MouseButton::Right => {
                // 按目标给菜单：盘符上是"去哪儿打开 + 属性"，空白处与下拉钮上是驱动器列表。
                // 此前这里根本没接右键（走 `_ => false`），点了毫无反应。
                self.app.activate_pane(self.pane);
                ctx.mark_layout_dirty();
                match self.hit_at(p.pos) {
                    Some(DriveHit::Drive(i)) => {
                        let path = self.app.drives.borrow().get(i).map(|d| d.path.clone());
                        if let Some(path) = path {
                            commands::location_menu(&self.app, ctx, self.pane, path, p.pos);
                        }
                    }
                    _ => commands::drive_menu_at(&self.app, ctx, self.pane, p.pos),
                }
                ctx.mark_dirty();
                true
            }
            PointerKind::Down if p.button == MouseButton::Left => {
                self.pressed = self.hit_at(p.pos);
                ctx.capture();
                ctx.mark_dirty();
                true
            }
            PointerKind::Up if p.button == MouseButton::Left => {
                ctx.release_capture();
                let pressed = self.pressed.take();
                ctx.mark_dirty();
                let hit = self.hit_at(p.pos);
                if pressed.is_some() && hit == pressed {
                    let idx = self.pane;
                    self.app.activate_pane(idx);
                    ctx.mark_layout_dirty();
                    match hit {
                        Some(DriveHit::Drive(i)) => {
                            let path = self.app.drives.borrow().get(i).map(|d| d.path.clone());
                            if let Some(path) = path {
                                self.app.navigate(idx, path, None, true);
                            }
                        }
                        Some(DriveHit::Menu) => {
                            // 锚在按钮正下方。走 `Command::DriveMenu` 的话菜单会贴到
                            // 整条盘符栏的左沿去——那条路拿不到按钮的位置。
                            let at = self
                                .hits
                                .borrow()
                                .iter()
                                .find(|(_, h)| *h == DriveHit::Menu)
                                .map(|(r, _)| Point::new(r.x, r.bottom()))
                                .unwrap_or(p.pos);
                            commands::drive_menu_at(&self.app, ctx, idx, at);
                        }
                        None => {}
                    }
                }
                true
            }
            _ => false,
        }
    }

    fn cursor(&self) -> CursorShape {
        if self.hover.is_some() {
            CursorShape::Hand
        } else {
            CursorShape::Arrow
        }
    }
}

// ---------------------------------------------------------------------------
// 标签条（自绘）
// ---------------------------------------------------------------------------

const TS_H: i32 = 30;
/// 标签相对卡片左右边框的内缩。缝合线**不**内缩：它要横贯整张卡片，
/// 才像是面板顶边被活动标签咬开了一个口子。
const TS_INSET: i32 = 6;
const TAB_H: i32 = 26;
const TAB_PAD: i32 = 10;
const TAB_GAP: i32 = 2;
const TAB_CLOSE: i32 = 16;
const TAB_LOCK: i32 = 12;
const TAB_FONT: f32 = 12.5;
const TAB_MAX_W: i32 = 180;
/// 压缩的下限：再挤也要看得见几个字，否则一排缝隙式的标签谁也认不出来。
/// 到这个宽度还放不下就改为滚动 + 右侧的标签列表钮。
const TAB_MIN_W: i32 = 72;
/// 按下后移动超过这么多像素才算拖拽换序。
const TAB_DRAG_THRESHOLD: i32 = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TabHit {
    Tab(usize),
    Close(usize),
    New,
    /// 右侧的"全部标签"下拉：标签多到放不下时才出现。
    List,
    /// 标签区两端的 ‹ ›：压到最窄仍放不下时才出现，滚到头的那一侧不可点。
    ScrollPrev,
    ScrollNext,
}

/// 标签区两端滚动箭头的宽。
const TS_ARROW_W: i32 = 20;

pub struct TabStrip {
    app: Rc<AppCtx>,
    pane: usize,
    hover: Option<TabHit>,
    pressed: Option<TabHit>,
    /// 按下时的指针 x；拖过阈值就进入换序。
    press_x: i32,
    /// 正在拖拽换序的标签下标（随换序更新）。
    dragging: Option<usize>,
    /// 首个可见标签的下标（标签多到放不下时才非 0）。
    scroll: Cell<usize>,
    /// 当前能滚到的最大 `scroll`（paint 时算，事件里用来判断还能不能往后翻）。
    max_scroll: Cell<usize>,
    /// 上次跟随时的（活动标签下标, 标签数）。只有它变了才把活动标签滚进视野——
    /// 每帧都跟的话，用户用箭头 / 滚轮翻开的位置下一帧就被拽回去。
    follow: Cell<(usize, usize)>,
    /// 滚轮余量（1/120 格），触控板的小步进攒满一格才翻一个标签。
    wheel_acc: i32,
    /// 上一帧的绘制边界（拖放角标要知道右边界在哪）。
    last_bounds: Cell<Rect>,
    hits: RefCell<Vec<(Rect, TabHit)>>,
}

impl TabStrip {
    pub fn new(app: Rc<AppCtx>, pane: usize) -> Self {
        Self {
            app,
            pane,
            hover: None,
            pressed: None,
            press_x: 0,
            dragging: None,
            scroll: Cell::new(0),
            max_scroll: Cell::new(0),
            follow: Cell::new((usize::MAX, 0)),
            wheel_acc: 0,
            last_bounds: Cell::new(Rect::new(0, 0, 0, 0)),
            hits: RefCell::new(Vec::new()),
        }
    }

    /// 始终显示，或只有一个标签时隐藏（`tabs_always_show`）。
    pub fn element(app: Rc<AppCtx>, pane: usize) -> Element {
        let labels = app.tab_labels[pane];
        let app_v = app.clone();
        Element::leaf()
            .widget(TabStrip::new(app, pane))
            .width_match()
            .visible_when(move || {
                app_v.config.borrow().tabs_always_show
                    || labels.with(|v| v.first().map(|l| l.len() > 1).unwrap_or(false))
            })
    }

    fn hit_at(&self, pos: Point) -> Option<TabHit> {
        // 关闭钮压在标签之上：先找它
        let hits = self.hits.borrow();
        hits.iter()
            .filter(|(_, h)| matches!(h, TabHit::Close(_)))
            .chain(hits.iter().filter(|(_, h)| !matches!(h, TabHit::Close(_))))
            .find(|(r, _)| r.contains(pos))
            .map(|(_, h)| *h)
    }

    /// 拖拽换序：指针落进别的标签的矩形就把拖着的标签挪过去。
    fn drag_to(&mut self, pos: Point) {
        let Some(from) = self.dragging else { return };
        let over = self.hits.borrow().iter().find_map(|(r, h)| match h {
            TabHit::Tab(k) if r.contains(pos) => Some(*k),
            _ => None,
        });
        if let Some(to) = over {
            if to != from {
                self.app.move_tab(self.pane, from, to);
                self.dragging = Some(to);
            }
        }
    }

    /// 文件拖放瞄准本栏某个标签时的反馈：强调色描边 +「复制 N 项 → 标签名」角标；
    /// 是别栏、且不是当前标签时，底边再画一条停留进度（满了就切过去）。
    fn paint_drop_target(
        &self,
        canvas: &mut dyn Canvas,
        hits: &[(Rect, TabHit)],
        labels: &[crate::app::TabLabel],
        pal: &windui::theme::Palette,
    ) {
        let drag = self.app.drag.borrow();
        let Some(d) = drag.as_ref() else { return };
        let Some((pane, k)) = d.tab else { return };
        if pane != self.pane {
            return;
        }
        let Some(r) = hits
            .iter()
            .find_map(|(r, h)| (*h == TabHit::Tab(k)).then_some(*r))
        else {
            return;
        };
        let accent = Paint::fill(pal.accent);
        canvas.stroke_round_rect(
            r.x as f32 + 1.0,
            r.y as f32 + 1.0,
            r.w as f32 - 2.0,
            r.h as f32 - 2.0,
            6.0,
            2.0,
            &accent,
        );
        let switching = pane != d.from_pane && labels.get(k).is_some_and(|l| !l.active);
        if switching {
            let held = windui::anim::clock_ms().saturating_sub(d.tab_since_ms);
            let frac = (held as f32 / crate::app::DRAG_TAB_SWITCH_MS as f32).clamp(0.0, 1.0);
            canvas.fill_rect(
                r.x as f32 + 4.0,
                (r.bottom() - 4) as f32,
                (r.w as f32 - 8.0) * frac,
                2.0,
                &accent,
            );
        }
        let name = labels.get(k).map(|l| l.title.as_str()).unwrap_or("");
        let text = format!("复制 {} 项 → {name}（按住 Shift 移动）", d.sources.len());
        let ts = TextStyle::new(12.0);
        let sz = canvas.measure_text(&text, &ts);
        let (bw, bh) = (sz.w + 12, sz.h + 6);
        // 放在指针右边、与标签同一行：标签条就这么高，往下画会压到地址栏
        let bounds = self.last_bounds.get();
        let mut bx = d.pos.x + 16;
        if bx + bw > bounds.right() {
            bx = (d.pos.x - 16 - bw).max(bounds.x);
        }
        let by = r.y + (r.h - bh) / 2;
        canvas.fill_round_rect(bx as f32, by as f32, bw as f32, bh as f32, 4.0, &accent);
        canvas.draw_text(
            &text,
            Rect::new(bx + 6, by + 3, sz.w, sz.h),
            pal.on_accent,
            Align::Start,
            &ts,
        );
    }

    /// 横向翻 `delta` 个标签（负 = 往前），钳在 `[0, max_scroll]`。
    fn scroll_by(&mut self, delta: isize) {
        let cur = self.scroll.get() as isize;
        let max = self.max_scroll.get() as isize;
        self.scroll.set((cur + delta).clamp(0, max) as usize);
    }

    /// 关闭当前标签并在拒绝时说明原因——静默不动会让人以为点漏了。
    fn close_current(&self, ctx: &mut EventCtx) {
        match self.app.close_tab(self.pane) {
            crate::app::CloseTab::Closed => {}
            crate::app::CloseTab::Locked => ctx.toast("标签已锁定，先解锁再关闭"),
            crate::app::CloseTab::Last => ctx.toast("只剩一个标签了"),
        }
    }

    /// 全部标签的列表菜单：标签多到放不下时的主要导航方式（右侧 ▾ 钮、标签条空白处
    /// 右键都到这里）。当前标签打勾，锁定的标注一下。
    fn tab_list_menu(&self, ctx: &mut EventCtx, pos: Point) {
        use windui::event::MenuItem;
        let idx = self.pane;
        let app = &self.app;
        app.activate_pane(idx);
        let cur = app.cur_tab[idx].get();
        let labels: Vec<crate::app::TabLabel> =
            app.tab_labels[idx].with(|v| v.first().cloned().unwrap_or_default());
        let mut items: Vec<MenuItem> = labels
            .into_iter()
            .enumerate()
            .map(|(k, l)| {
                let label = match l.lock {
                    crate::app::TabLock::Off => l.title,
                    crate::app::TabLock::Locked => format!("{}  🔒", l.title),
                    crate::app::TabLock::Roam => format!("{}  📌", l.title),
                };
                let app2 = app.clone();
                MenuItem::run(
                    label,
                    move |_ctx| {
                        app2.switch_tab(idx, k);
                    },
                    false,
                )
                .check(k == cur)
            })
            .collect();
        items.push(MenuItem::separator());
        let app_new = app.clone();
        items.push(MenuItem::run(
            "新建标签",
            move |ctx| {
                commands::dispatch(&app_new, ctx, Command::TabNew, idx);
            },
            false,
        ));
        ctx.show_context_menu(pos, items);
    }

    /// 标签右键菜单：新建 / 复制 / 锁定 / 关闭 / 关闭其他 / 在另一栏打开。
    fn context_menu(&self, ctx: &mut EventCtx, k: usize, pos: Point) {
        use windui::event::MenuItem;
        let app = &self.app;
        let idx = self.pane;
        app.activate_pane(idx);
        if self.app.cur_tab[idx].get() != k {
            app.switch_tab(idx, k);
        }
        let locked = app.pane(idx).borrow().lock.is_locked();
        let path = app.pane(idx).borrow().path.clone();
        let many = app.tab_count(idx) > 1;
        let mk = |label: &str, cmd: Command, enabled: bool| {
            let app2 = app.clone();
            MenuItem::run(
                label,
                move |ctx| {
                    commands::dispatch(&app2, ctx, cmd, idx);
                },
                false,
            )
            .enabled(enabled)
        };
        let app_other = app.clone();
        let items = vec![
            mk("新建标签", Command::TabNew, true),
            mk("复制标签", Command::TabDuplicate, true),
            MenuItem::separator(),
            mk("重命名 / 锁定…", Command::TabSettings, true),
            mk(
                if locked {
                    "解锁标签"
                } else {
                    "锁定标签"
                },
                Command::TabLock,
                true,
            )
            .check(locked),
            MenuItem::run(
                "在另一栏打开此目录",
                move |_ctx| {
                    let other = AppCtx::other(idx);
                    app_other.navigate(other, path.clone(), None, true);
                },
                false,
            ),
            MenuItem::separator(),
            mk("关闭标签", Command::TabClose, many),
            mk("关闭其他标签", Command::TabCloseOthers, many),
        ];
        ctx.show_context_menu(pos, items);
    }
}

impl Widget for TabStrip {
    fn measure(&self, avail: Size, _style: &Style, _text: &mut dyn TextEngine) -> Size {
        Size::new(avail.w, TS_H)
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
        self.last_bounds.set(bounds);
        let th = windui::theme::current();
        let pal = &th.palette;
        let labels: Vec<crate::app::TabLabel> =
            self.app.tab_labels[self.pane].with(|v| v.first().cloned().unwrap_or_default());
        let ts = TextStyle::new(TAB_FONT);
        let mut bold = TextStyle::new(TAB_FONT);
        bold.weight = 600;
        // 标签**底对齐**到缝合线，不再竖直居中：活动标签要正好坐在那条线上，
        // 把它咬开一个口子——这就是"连体"的全部机关。下面留 1 像素给线本身。
        let seam_y = bounds.bottom() - 1;
        let y = seam_y - TAB_H;
        let left = bounds.x + TS_INSET;
        let right = bounds.right() - TS_INSET;
        let new_r = Rect::new(right - TAB_H, y, TAB_H, TAB_H);
        let active_pane = self.app.active.get() == self.pane;
        let want_close = self.app.config.borrow().tabs_show_close;

        // 每个标签：[锁] 文字 + 内边距 + 关闭钮位（配置开了才留）
        //
        // 一律按**粗体**量宽：活动标签用粗体画，要是按各自的字重量，点一下标签它就
        // 变宽几像素，右边的标签跟着整排挪动——切换标签时整条在抖。
        let ideal: Vec<i32> = labels
            .iter()
            .map(|l| {
                let style = &bold;
                let lock_w = if l.lock.is_locked() { TAB_LOCK + 4 } else { 0 };
                let close_w = if want_close { TAB_CLOSE + 4 } else { 0 };
                (canvas.measure_text(&l.title, style).w + TAB_PAD * 2 + close_w + lock_w)
                    .min(TAB_MAX_W)
            })
            .collect();
        let want: i32 = ideal.iter().map(|w| w + TAB_GAP).sum();
        // 放不下时右侧让出一个"全部标签"下拉钮
        let full_avail = (new_r.x - TAB_GAP - left).max(0);
        let overflow = want > full_avail;
        let avail = if overflow {
            (full_avail - TAB_H).max(0)
        } else {
            full_avail
        };
        // 等比压缩，但不低于 TAB_MIN_W：挤成一条缝的标签认不出是哪个目录，
        // 不如少显几个、余下的走下拉列表。短标题不拉宽（下界取它自己的宽）。
        let scale = if want > avail && want > 0 {
            avail as f32 / want as f32
        } else {
            1.0
        };
        let widths: Vec<i32> = ideal
            .iter()
            .map(|w| (((*w as f32) * scale) as i32).clamp(TAB_MIN_W.min(*w), *w))
            .collect();

        // 压到下限仍放不下 → 横向滚动：两端各让出一个箭头位，可用箭头 / 滚轮翻
        let need: i32 = widths.iter().map(|w| w + TAB_GAP).sum();
        let scrolling = need > avail;
        let (tabs_x, tabs_avail) = if scrolling {
            (
                left + TS_ARROW_W + TAB_GAP,
                (avail - 2 * (TS_ARROW_W + TAB_GAP)).max(0),
            )
        } else {
            (left, avail)
        };
        let mut first = 0usize;
        let mut max_first = 0usize;
        if scrolling {
            // 最大滚动位：从末尾往前数，能一排放下的最靠前那个——再往后滚右侧就空了
            max_first = labels.len().saturating_sub(1);
            let mut used = 0;
            for i in (0..labels.len()).rev() {
                used += widths[i] + TAB_GAP;
                if used > tabs_avail {
                    break;
                }
                max_first = i;
            }
            first = self.scroll.get().min(max_first);
            let act = labels.iter().position(|l| l.active);
            let key = (act.unwrap_or(usize::MAX), labels.len());
            if self.follow.get() != key {
                self.follow.set(key);
                // 活动标签换了（或开 / 关了标签）：把它滚进视野
                if let Some(act) = act {
                    if act < first {
                        first = act;
                    }
                    while first < act {
                        let used: i32 = widths[first..=act].iter().map(|w| w + TAB_GAP).sum();
                        if used <= tabs_avail {
                            break;
                        }
                        first += 1;
                    }
                }
                first = first.min(max_first);
            }
        } else {
            // 放得下时忘掉跟随记录：下次变得放不下时重新把活动标签滚进来
            self.follow.set((usize::MAX, 0));
        }
        self.max_scroll.set(max_first);
        self.scroll.set(first);

        // 缝合线：横贯整条，活动标签那一段留空——面板的顶边在那里被咬开，
        // 于是标签的内部与下面的列表是同一块地方。分两段画，中间的空档由活动
        // 标签自己的左右描边收口。
        let seam = |canvas: &mut dyn Canvas, x0: i32, x1: i32| {
            if x1 > x0 {
                canvas.fill_rect(
                    x0 as f32,
                    seam_y as f32,
                    (x1 - x0) as f32,
                    1.0,
                    &Paint::fill(pal.divider),
                );
            }
        };
        // 活动标签的 x 区间，画完标签才知道；先记下来，最后补缝合线
        let mut gap: Option<(i32, i32)> = None;

        // 缝合线以上是外壳的灰底：未选中的标签落在灰底上，活动标签是内容区的白，
        // 向下接上地址行与列表——它像从下面的内容里长出来的一块。
        canvas.fill_rect(
            bounds.x as f32,
            bounds.y as f32,
            bounds.w as f32,
            (seam_y - bounds.y) as f32,
            &Paint::fill(pal.bg),
        );

        let mut hits = Vec::with_capacity(labels.len() * 2 + 2);
        // 画出来的标签及它是否"自带底色"（活动 / 悬停 / 按下 / 拖动中），给分隔线用
        let mut drawn: Vec<(Rect, bool)> = Vec::with_capacity(labels.len());
        let mut x = tabs_x;
        for (i, l) in labels.iter().enumerate().skip(first) {
            let w = widths[i];
            // 放不下就停（至少画一个，否则窄窗口下标签条会整条空掉）
            if i > first && x + w > tabs_x + tabs_avail {
                break;
            }
            let r = Rect::new(x, y, w, TAB_H);
            let hit = TabHit::Tab(i);
            let hovered = matches!(self.hover, Some(TabHit::Tab(k) | TabHit::Close(k)) if k == i);
            let dragging = self.dragging == Some(i);
            if l.active {
                // 只有上面两个角是圆的、底边不封口：把矩形向下多画 6 像素，
                // 让下方的圆角落到裁剪区之外。比起"画圆角再拿方块补底"，这样
                // 描边也一并被切干净，不会在缝隙处留下两小截竖线头。
                //
                // 白底、不描边。活动栏的活动标签底边一条强调色下划线、缝合线在它下面断开，
                // 与内容区连成一片；非活动栏的活动标签只是白底，缝合线照常横过去——
                // 两栏哪个是活动栏，看标签就能分出来。
                let tall = Rect::new(r.x, r.y, r.w, r.h + 6);
                canvas.save();
                canvas.clip_rect(Rect::new(r.x - 1, r.y, r.w + 2, r.h));
                chip_bg(canvas, tall, pal.surface, 6.0);
                if dragging {
                    canvas.stroke_round_rect(
                        tall.x as f32,
                        tall.y as f32,
                        tall.w as f32,
                        tall.h as f32,
                        6.0,
                        1.0,
                        &Paint::fill(pal.accent),
                    );
                }
                canvas.restore();
                if active_pane {
                    canvas.fill_rect(
                        (r.x + TAB_UNDERLINE_INSET) as f32,
                        (seam_y + 1 - TAB_UNDERLINE_H) as f32,
                        (r.w - 2 * TAB_UNDERLINE_INSET).max(0) as f32,
                        TAB_UNDERLINE_H as f32,
                        &Paint::fill(pal.accent),
                    );
                    gap = Some((r.x, r.right()));
                }
            } else if self.pressed == Some(hit) {
                chip_bg(canvas, r, pal.text.scale_alpha(PRESS_A), 6.0);
            } else if hovered {
                chip_bg(canvas, r, pal.text.scale_alpha(HOVER_A), 6.0);
            }
            // 关闭钮：配置开了才画，且只在活动 / 悬停的标签上（锁定的不给——它关不掉）
            let show_close = want_close && (l.active || hovered) && !l.lock.is_locked();
            let mut tx = x + TAB_PAD;
            if l.lock.is_locked() {
                draw_icon(
                    canvas,
                    // 两种锁定一眼要分得开：锁 = 进目录开新标签；图钉 = 可以走开，切回来回家
                    if l.lock == crate::app::TabLock::Roam {
                        "pin"
                    } else {
                        "lock"
                    },
                    if l.active { pal.accent } else { pal.text_muted },
                    tx,
                    y + (TAB_H - TAB_LOCK) / 2,
                    TAB_LOCK,
                );
                tx += TAB_LOCK + 4;
            }
            let text_w = (x + w - TAB_PAD - tx - if show_close { TAB_CLOSE + 4 } else { 0 }).max(0);
            let tr = Rect::new(tx, y, text_w, TAB_H);
            canvas.save();
            canvas.clip_rect(tr);
            canvas.draw_text(
                &l.title,
                Rect::new(tr.x, tr.y, 1 << 15, tr.h),
                if l.active { pal.text } else { pal.text_muted },
                Align::Start,
                if l.active { &bold } else { &ts },
            );
            canvas.restore();
            if show_close {
                let cr = Rect::new(
                    x + w - TAB_PAD - TAB_CLOSE + 2,
                    y + (TAB_H - TAB_CLOSE) / 2,
                    TAB_CLOSE,
                    TAB_CLOSE,
                );
                let close_hover = self.hover == Some(TabHit::Close(i));
                if close_hover {
                    chip_bg(canvas, cr, pal.text.scale_alpha(0.12), 4.0);
                }
                draw_icon(
                    canvas,
                    "x",
                    if close_hover {
                        pal.text
                    } else {
                        pal.text_muted
                    },
                    cr.x + 2,
                    cr.y + 2,
                    TAB_CLOSE - 4,
                );
                hits.push((cr, TabHit::Close(i)));
            }
            hits.push((r, hit));
            drawn.push((
                r,
                l.active || hovered || dragging || self.pressed == Some(hit),
            ));
            x += w + TAB_GAP;
        }
        // 非活动标签之间一道短竖线（资源管理器 / Edge 的做法）：只有文字、没有底色的
        // 标签挨着排，哪段字属于哪个标签全靠猜。紧挨着有底色的那块就不画——底色块
        // 自己就是边界，再画一道线会在圆角旁边多出一截。
        for pair in drawn.windows(2) {
            let ((a, a_filled), (_, b_filled)) = (pair[0], pair[1]);
            if !a_filled && !b_filled {
                canvas.fill_rect(
                    (a.right() + TAB_GAP / 2 - 1) as f32,
                    (y + TAB_SEP_INSET) as f32,
                    1.0,
                    (TAB_H - 2 * TAB_SEP_INSET) as f32,
                    // 比 border 深一点：border 落在外壳灰上太淡，一眼扫过去还是一串字
                    &Paint::fill(pal.text_subtle.scale_alpha(0.55)),
                );
            }
        }
        // 两端滚动箭头：滚到头的那一侧画淡色、不进命中表（点了没反应，也不给悬停底）
        if scrolling {
            let arrows = [
                (
                    Rect::new(left, y, TS_ARROW_W, TAB_H),
                    "chevron-left",
                    TabHit::ScrollPrev,
                    first > 0,
                ),
                (
                    Rect::new(tabs_x + tabs_avail + TAB_GAP, y, TS_ARROW_W, TAB_H),
                    "chevron-right",
                    TabHit::ScrollNext,
                    first < max_first,
                ),
            ];
            for (r, icon, hit, enabled) in arrows {
                if enabled {
                    if self.pressed == Some(hit) {
                        chip_bg(canvas, r, pal.text.scale_alpha(PRESS_A), 6.0);
                    } else if self.hover == Some(hit) {
                        chip_bg(canvas, r, pal.text.scale_alpha(HOVER_A), 6.0);
                    }
                    hits.push((r, hit));
                }
                draw_icon(
                    canvas,
                    icon,
                    if enabled {
                        pal.text_muted
                    } else {
                        pal.text_disabled
                    },
                    r.x + (TS_ARROW_W - 14) / 2,
                    r.y + (TAB_H - 14) / 2,
                    14,
                );
            }
        }
        // 全部标签下拉（放不下时才有）：标签多到一屏排不下时，这是找到某个标签的正路
        if overflow {
            let list_r = Rect::new(new_r.x - TAB_H, y, TAB_H, TAB_H);
            if self.pressed == Some(TabHit::List) {
                chip_bg(canvas, list_r, pal.text.scale_alpha(PRESS_A), 6.0);
            } else if self.hover == Some(TabHit::List) {
                chip_bg(canvas, list_r, pal.text.scale_alpha(HOVER_A), 6.0);
            }
            draw_icon(
                canvas,
                "chevron-down",
                pal.text_muted,
                list_r.x + (TAB_H - 14) / 2,
                list_r.y + (TAB_H - 14) / 2,
                14,
            );
            hits.push((list_r, TabHit::List));
        }
        // 新建标签
        let nh = self.hover == Some(TabHit::New);
        if self.pressed == Some(TabHit::New) {
            chip_bg(canvas, new_r, pal.text.scale_alpha(PRESS_A), 6.0);
        } else if nh {
            chip_bg(canvas, new_r, pal.text.scale_alpha(HOVER_A), 6.0);
        }
        draw_icon(
            canvas,
            "plus",
            pal.text_muted,
            new_r.x + (TAB_H - 14) / 2,
            new_r.y + (TAB_H - 14) / 2,
            14,
        );
        hits.push((new_r, TabHit::New));
        match gap {
            Some((x0, x1)) => {
                seam(canvas, bounds.x, x0);
                seam(canvas, x1, bounds.right());
            }
            // 活动标签被滚动到视野之外：整条封口，别留一道无来由的缺口
            None => seam(canvas, bounds.x, bounds.right()),
        }
        // 拖文件经过标签：描边被瞄准的那个，别栏未激活的标签底下再画一条停留进度
        self.paint_drop_target(canvas, &hits, &labels, pal);
        // 交给拖放判定：只要标签本体（关闭钮、新建、箭头这些不算落点）
        *self.app.tab_rects[self.pane].borrow_mut() = hits
            .iter()
            .filter_map(|(r, h)| match h {
                TabHit::Tab(k) => Some((*r, *k)),
                _ => None,
            })
            .collect();
        *self.hits.borrow_mut() = hits;
    }

    /// 标签条藏起来（单栏模式、只剩一个标签时自动隐藏）：清掉留给拖放判定的矩形，
    /// 否则拖到它原来那块地方会被当成落在一个看不见的标签上。
    fn reset_interaction(&mut self) {
        self.hover = None;
        self.pressed = None;
        self.app.tab_rects[self.pane].borrow_mut().clear();
    }

    fn on_event(&mut self, ctx: &mut EventCtx, ev: &Event) -> bool {
        let Event::Pointer(p) = ev else {
            return false;
        };
        match p.kind {
            PointerKind::Move | PointerKind::Enter => {
                if self.dragging.is_some() {
                    self.drag_to(p.pos);
                    ctx.mark_dirty();
                    return true;
                }
                if let (Some(TabHit::Tab(k)), true) = (
                    self.pressed,
                    (p.pos.x - self.press_x).abs() >= TAB_DRAG_THRESHOLD,
                ) {
                    self.dragging = Some(k);
                    self.drag_to(p.pos);
                    ctx.mark_dirty();
                    return true;
                }
                let h = self.hit_at(p.pos);
                if h != self.hover {
                    self.hover = h;
                    ctx.mark_dirty();
                }
                true
            }
            PointerKind::Leave => {
                if self.hover.is_some() {
                    self.hover = None;
                    ctx.mark_dirty();
                }
                true
            }
            PointerKind::Down if p.button == MouseButton::Right => {
                match self.hit_at(p.pos) {
                    Some(TabHit::Tab(k) | TabHit::Close(k)) => self.context_menu(ctx, k, p.pos),
                    // 空白处右键 = 全部标签列表：标签一多，这是最快的切换方式
                    _ => self.tab_list_menu(ctx, p.pos),
                }
                true
            }
            // 空白处双击 = 复制当前标签（浏览器习惯：双击标签条空白开新页）
            PointerKind::Down
                if p.button == MouseButton::Left
                    && p.click_count >= 2
                    && self.hit_at(p.pos).is_none() =>
            {
                self.app.activate_pane(self.pane);
                self.app.duplicate_tab(self.pane);
                ctx.mark_layout_dirty();
                ctx.mark_dirty_all();
                true
            }
            PointerKind::Down
                if p.button == MouseButton::Left || p.button == MouseButton::Middle =>
            {
                self.pressed = self.hit_at(p.pos);
                self.press_x = p.pos.x;
                self.dragging = None;
                ctx.capture();
                ctx.mark_dirty();
                true
            }
            PointerKind::Up if p.button == MouseButton::Left || p.button == MouseButton::Middle => {
                ctx.release_capture();
                let pressed = self.pressed.take();
                let dragged = self.dragging.take().is_some();
                ctx.mark_dirty();
                if dragged {
                    ctx.mark_dirty_all();
                    return true;
                }
                let hit = self.hit_at(p.pos);
                if pressed.is_none() || hit != pressed {
                    return true;
                }
                let idx = self.pane;
                // 翻页箭头只是挪标签条的视口，不算"回到这一栏"：不激活，也就不关预览
                if !matches!(hit, Some(TabHit::ScrollPrev | TabHit::ScrollNext)) {
                    self.app.activate_pane(idx);
                    ctx.mark_layout_dirty();
                }
                match hit {
                    // 中键点标签 = 关闭它（浏览器习惯）
                    Some(TabHit::Tab(k)) if p.button == MouseButton::Middle => {
                        self.app.switch_tab(idx, k);
                        self.close_current(ctx);
                    }
                    Some(TabHit::Tab(k)) => self.app.switch_tab(idx, k),
                    Some(TabHit::Close(k)) => {
                        self.app.switch_tab(idx, k);
                        self.close_current(ctx);
                    }
                    Some(TabHit::New) => self.app.new_tab(idx, None),
                    Some(TabHit::List) => self.tab_list_menu(ctx, p.pos),
                    Some(TabHit::ScrollPrev) => self.scroll_by(-1),
                    Some(TabHit::ScrollNext) => self.scroll_by(1),
                    None => {}
                }
                ctx.mark_dirty_all();
                true
            }
            // 滚轮翻标签：放不下时才接（放得下时让给外层），一格翻一个
            PointerKind::Wheel(d) if self.max_scroll.get() > 0 => {
                self.wheel_acc += d;
                while self.wheel_acc >= 120 {
                    self.wheel_acc -= 120;
                    self.scroll_by(-1);
                }
                while self.wheel_acc <= -120 {
                    self.wheel_acc += 120;
                    self.scroll_by(1);
                }
                ctx.mark_dirty();
                true
            }
            _ => false,
        }
    }

    fn wants_right_click(&self) -> bool {
        true
    }

    fn cursor(&self) -> CursorShape {
        if self.hover.is_some() {
            CursorShape::Hand
        } else {
            CursorShape::Arrow
        }
    }
}

// ---------------------------------------------------------------------------
// 功能键栏
// ---------------------------------------------------------------------------

/// 底部功能键栏：键名徽标 + 动作名的可点击条目，等分整行。可在设置里关掉。
pub fn fkey_bar(app: Rc<AppCtx>) -> Element {
    let items = [
        ("F2", "重命名", Command::Rename),
        ("F3", "查看", Command::View),
        ("F4", "编辑", Command::Edit),
        ("F5", "复制", Command::Copy),
        ("F6", "移动", Command::Move),
        ("F7", "新建目录", Command::MkDir),
        ("F8", "删除", Command::Delete),
        ("Alt+F4", "退出", Command::Quit),
    ];
    let app_v = app.clone();
    let mut row = Element::row()
        .width_match()
        .height(34)
        .padding_xy(6, 4)
        .spacing(4)
        .cross(Align::Center)
        // 与顶上的工具栏同一层：浅色命令带 + 一条顶边线。`border_edges` 单写不画线，
        // 得配 `border_role`（此前漏了，这条线一直没出现）
        .bg_role(Role::SurfaceAlt)
        .border_role(Role::Border, 1)
        .border_edges(Edges::TOP)
        .visible_when(move || app_v.config.borrow().show_fkey_bar);
    for (key, label, cmd) in items {
        let app2 = app.clone();
        row = row.child(
            Element::row()
                .weight(1.0)
                .height(26)
                .spacing(6)
                .cross(Align::Center)
                .corner(6.0)
                .clickable()
                .focusable(false)
                .on_click(move |ctx| {
                    let pane = app2.active_pane();
                    commands::dispatch(&app2, ctx, cmd, pane);
                    app2.refocus_panel();
                })
                .child(Element::flex_spacer())
                .child(
                    Element::label(key)
                        .font_size(11.0)
                        .font_weight(600)
                        .fg_role(Role::TextMuted)
                        .bg_role(Role::Surface)
                        .border_role(Role::Divider, 1)
                        .corner(4.0)
                        .padding_xy(5, 1),
                )
                .child(Element::label(label).font_size(12.5))
                .child(Element::flex_spacer()),
        );
    }
    row
}

#[cfg(test)]
mod toolbar_fit_tests {
    use super::*;

    /// 三个带文字时各 60、不带时各 32 的按钮。
    fn ws(labels: bool) -> Vec<i32> {
        vec![if labels { 60 } else { 32 }; 3]
    }

    #[test]
    fn 放得下就带文字全放() {
        let f = plan_toolbar(60 * 3 + TB_SPACING * 2, ws);
        assert_eq!(
            f,
            ToolbarFit {
                labels: true,
                keep: 3
            }
        );
    }

    #[test]
    fn 先收文字() {
        let f = plan_toolbar(32 * 3 + TB_SPACING * 2, ws);
        assert_eq!(
            f,
            ToolbarFit {
                labels: false,
                keep: 3
            }
        );
    }

    #[test]
    fn 再收进省略菜单且给它留位() {
        // 只够两个图标：留出「…」与余量后只剩一个
        let avail = 32 * 2 + TB_SPACING;
        let f = plan_toolbar(avail, ws);
        assert!(!f.labels);
        assert!(f.keep < 3);
        let used = 32 * f.keep as i32 + TB_SPACING * (f.keep as i32 - 1).max(0);
        assert!(used + TB_SPACING + TB_ICON_W + TB_SLACK <= avail || f.keep == 0);
    }

    #[test]
    fn 极窄时一个不留() {
        assert_eq!(plan_toolbar(10, ws).keep, 0);
    }
}

#[cfg(test)]
mod tab_scroll_tests {
    use super::*;

    #[test]
    fn 标签滚动钳在范围内() {
        let (_root, _dir, app) = crate::app::test_fixture::app_in_temp("tab-scroll");
        let mut ts = TabStrip::new(app, 0);
        ts.max_scroll.set(3);
        ts.scroll_by(-1);
        assert_eq!(ts.scroll.get(), 0, "到头不再往前");
        ts.scroll_by(2);
        assert_eq!(ts.scroll.get(), 2);
        ts.scroll_by(5);
        assert_eq!(ts.scroll.get(), 3, "到尾不再往后");
    }
}

#[cfg(test)]
mod tab_drop_tests {
    use windui::geometry::{Point, Rect};

    /// 拖放命中标签：按标签条记下的矩形找；单栏模式下藏起来的那一栏不算。
    #[test]
    fn 拖放按标签矩形命中且跳过隐藏的栏() {
        let (_root, _dir, app) = crate::app::test_fixture::app_in_temp("tab-drop");
        *app.tab_rects[0].borrow_mut() =
            vec![(Rect::new(0, 0, 50, 20), 0), (Rect::new(52, 0, 50, 20), 1)];
        *app.tab_rects[1].borrow_mut() = vec![(Rect::new(300, 0, 50, 20), 0)];
        assert_eq!(app.drag_tab_at(Point::new(60, 10)), Some((0, 1)));
        assert_eq!(app.drag_tab_at(Point::new(310, 10)), Some((1, 0)));
        assert_eq!(
            app.drag_tab_at(Point::new(200, 10)),
            None,
            "标签之间的空隙不算"
        );
        app.active.set(0);
        app.single_layout.set(true);
        assert_eq!(
            app.drag_tab_at(Point::new(310, 10)),
            None,
            "单栏时另一栏不可见"
        );
    }
}

#[cfg(test)]
mod drag_region_tests {
    use super::*;
    use windui::core::Tree;

    /// 紧凑标题栏里工具栏整层是拖动区：自绘的工具栏控件必须仍算可交互，
    /// 否则 `WM_NCHITTEST` 把它们答成标题栏，点击被系统吞掉（视图切换点不动的根因）。
    #[test]
    fn 拖动区里的自绘按钮仍可点击() {
        let (_root, _dir, app) = crate::app::test_fixture::app_in_temp("dragregion");
        let labeled = LabeledButton::element("refresh-cw", "刷新", None, |_| {}).expect("图标存在");
        let el = Element::row()
            .width(400)
            .height(40)
            .window_drag()
            .child(Element::row().width(60).height(40))
            .child(labeled.width(80))
            .child(ViewSwitch::element(app));
        let mut tree = Tree::new();
        let root = el.build(&mut tree);
        tree.root = Some(root);
        tree.layout_root(Size::new(400, 40), &mut windui::text::NullTextEngine);
        assert!(tree.drag_hit_at(Point::new(30, 20)), "空白处仍可拖动窗口");
        assert!(
            !tree.drag_hit_at(Point::new(100, 20)),
            "带文字按钮不能被当成标题栏"
        );
        assert!(
            !tree.drag_hit_at(Point::new(160, 20)),
            "视图切换不能被当成标题栏"
        );
    }
}
