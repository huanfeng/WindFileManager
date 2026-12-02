//! 界面树：工具栏、两个面板（可拖分栏）、任务条、功能键栏、对话框。
//!
//! 除两个面板正文外，所有按钮与输入框都 `focusable(false)`：Tab 焦点环因此只剩
//! 左右两个面板，Tab 就是"切换活动栏"——TC 的手感。

use std::path::{Path, PathBuf};
use std::rc::Rc;

use windui::core::EventCtx;
use windui::prelude::*;
use windui::ui::split::{SplitHandle, SplitOpts};

use windfm_core::config::TitlebarMode;
use windfm_core::Command;
use windfm_ops::{AdminDecision, Decision};

use windfm_ops::JobId;

use crate::app::{AppCtx, ConfirmKind, DestMode, InputKind};
use crate::chrome;
use crate::commands;
use crate::menubar;
use crate::panel::{Body, Header};
use crate::preview;

pub fn build(app: Rc<AppCtx>) -> Element {
    let ratio = app.ratio;
    let single = app.single_layout;
    let app_l = app.clone();
    let app_r = app.clone();
    let app_h = app.clone();

    let handle = Element::leaf()
        .widget(SplitHandle::new(
            Axis::Horizontal,
            ratio,
            SplitOpts::default(),
        ))
        .width(6)
        .height_match()
        .visible_when(move || !single.get());

    let panes = Element::row()
        .fill()
        .cross(Align::Stretch)
        .child(
            pane_area(app.clone(), 0)
                .weight_when(move || if single.get() { 1.0 } else { ratio.get() })
                .visible_when(move || !single.get() || app_l.active.get() == 0),
        )
        .child(handle)
        .child(
            // 竖向快捷栏 + 右栏包成一个承载权重的容器，拖柄因此落在**竖栏左边**：
            // 手要抓的是那条分界线，而它在视觉上就是竖栏的左沿。
            //
            // 包一层还有个硬理由：SplitHandle 按"两个加权子 + 一条拖柄"反算比例，
            // 同一行里再插一个固定宽的节点会让拖柄跟不上指针（最多偏 31 px）。
            //
            // 单栏且显示左栏时，整个包装要跟着右栏一起收起：只藏里面的右栏的话，
            // 这层空壳仍按权重 1.0 分走一半宽度，左栏就只剩一半多一点。
            Element::row()
                .cross(Align::Stretch)
                .weight_when(move || if single.get() { 1.0 } else { 1.0 - ratio.get() })
                .visible_when(move || !single.get() || app_h.active.get() == 1)
                .child(chrome::vbar(app.clone()))
                .child(
                    pane_area(app.clone(), 1)
                        .weight(1.0)
                        .visible_when(move || !single.get() || app_r.active.get() == 1),
                ),
        );

    // 目录树侧栏：最左一列，可拖宽，随会话记忆
    let show_tree = app.show_tree;
    let tree_ratio = app.tree_ratio;
    let tree_handle = Element::leaf()
        .widget(SplitHandle::new(
            Axis::Horizontal,
            tree_ratio,
            SplitOpts::default(),
        ))
        .width(6)
        .height_match()
        .visible_when(move || show_tree.get());
    let tree_col = Element::col()
        .fill()
        .bg_role(Role::Surface)
        .child(
            Element::scroll().fill().child(
                Element::leaf()
                    .widget(crate::tree::DirTree::new(app.clone()))
                    .width_match()
                    .reactive(),
            ),
        )
        .weight_when(move || tree_ratio.get())
        .visible_when(move || show_tree.get());
    let workspace = Element::row()
        .fill()
        .cross(Align::Stretch)
        .child(tree_col)
        .child(tree_handle)
        .child(panes.weight_when(move || {
            if show_tree.get() {
                1.0 - tree_ratio.get()
            } else {
                1.0
            }
        }));

    let mode = app.config.borrow().titlebar;
    let top = match mode {
        TitlebarMode::Integrated => title_bar(app.clone()),
        TitlebarMode::Compact => compact_title_bar(app.clone()),
        TitlebarMode::System => menubar::menu_bar(app.clone(), false),
    };
    let mut main = Element::col().fill().bg_role(Role::Bg).child(top);
    // 紧凑模式下工具栏已经并进标题栏，不再单独占一行
    if mode != TitlebarMode::Compact {
        main = main.child(chrome::toolbar(app.clone()));
    }
    // 外框（标题栏 / 工具栏）与下面的工作区之间一条通栏细线。用 Border 而不是 Divider：
    // Divider 是给白底列表里用的淡线，落在灰底上几乎看不见，两层就粘在一起了
    let main = main
        .child(
            Element::leaf()
                .width_match()
                .height(1)
                .bg_role(Role::Border),
        )
        .child(workspace.weight(1.0))
        .child(job_bar(app.clone()))
        .child(chrome::fkey_bar(app.clone()));

    // 对话框不再是主窗里的浮层：都是独立的模态窗口（见下面的 open_*），能拖到主窗外。
    main
}

/// 自绘标题栏：应用图标 + 菜单栏 + 拖动区 + 最小化 / 最大化 / 关闭。
///
/// `window_drag()` 只挂在中间的空白拖动区和图标上，**不挂整行**：拖动裁决沿父链找最近的
/// 声明，菜单栏控件不可聚焦，整行挂上会把点菜单标题也判成拖窗。
fn title_bar(app: Rc<AppCtx>) -> Element {
    let h = menubar::TITLEBAR_H;
    let brand = Element::row()
        .height(h)
        .padding_xy(10, 0)
        .cross(Align::Center)
        .window_drag()
        // target_width 传 None 才走 DPI 感知路径（按物理尺寸光栅），布局尺寸由 size() 定
        .child(Element::image_svg(crate::svg_icons::BRAND_SVG.as_bytes(), None).size(18, 18));
    Element::row()
        .width_match()
        .height(h)
        .cross(Align::Stretch)
        .bg_role(Role::Bg)
        .on_context_menu(windui::event::system_menu_items)
        .child(brand)
        .child(menubar::menu_bar(app, true))
        .child(Element::row().weight(1.0).height(h).window_drag())
        // 退出 Tab 焦点环：原生标题栏按钮同样不参与 Tab，而按到它们上面的后果格外
        // 难受——焦点停在"关闭"上，接着敲空格就把窗口关了
        .child(
            Element::window_button(WindowButtonKind::Minimize)
                .fg_role(Role::Text)
                .focusable(false),
        )
        .child(
            Element::window_button(WindowButtonKind::Maximize)
                .fg_role(Role::Text)
                .focusable(false),
        )
        .child(
            Element::window_button(WindowButtonKind::Close)
                .fg_role(Role::Text)
                .focusable(false),
        )
}

/// 紧凑标题栏的高度：要装下工具栏按钮（30）上下各留几像素。
const COMPACT_TITLEBAR_H: i32 = 40;

/// 紧凑标题栏：应用图标 + [☰ 工具栏] + 拖动区 + 窗口按钮，单击 Alt 时整排菜单临时顶上来。
///
/// 中间是两层叠起来的：底层是真正的菜单栏，上层是 ☰ 与工具栏，平时盖住菜单栏。菜单栏
/// 不能藏（`visible_when`）——宿主只认可见的菜单栏，藏了 Alt / F10 / Alt+助记键就全失效；
/// 于是让它一直在、被盖着，激活或展开时（`menu_bar_tracked` 报告）上层让开。
fn compact_title_bar(app: Rc<AppCtx>) -> Element {
    let h = COMPACT_TITLEBAR_H;
    let active = signal(false);
    let brand = Element::row()
        .height(h)
        .padding_xy(10, 0)
        .cross(Align::Center)
        .window_drag()
        .child(Element::image_svg(crate::svg_icons::BRAND_SVG.as_bytes(), None).size(18, 18));
    // 底层：菜单栏 + 拖动区
    let bar = Element::row()
        .width_match()
        .height(h)
        .cross(Align::Stretch)
        .bg_role(Role::Bg)
        .child(menubar::menu_bar_tracked(app.clone(), active, h))
        .child(Element::row().weight(1.0).height(h).window_drag());
    // 上层：☰ + 工具栏；工具栏的空白处（弹性空白、按钮之间）照样能拖动窗口
    let app_menu = app.clone();
    let app_tb = app.clone();
    // 着色跟主题角色走而不是此刻的颜色：这条标题栏不随换肤重建，写死颜色的话
    // 浅色切深色后 ☰ 还是深色的
    let mut menu_icon = windui::ui::image::ImageContent::from_svg_bytes(
        crate::svg_icons::svg("menu").unwrap_or_default().as_bytes(),
        None,
    );
    menu_icon.set_tint_role(Role::Text);
    let hamburger = Element::icon_button_content(menu_icon)
        .size(32, 30)
        .corner(6.0)
        .focusable(false)
        .tooltip("菜单（单击 Alt 展开整排菜单）")
        .on_click(move |ctx| {
            let items = menubar::all_menus(&app_menu);
            let b = ctx.bounds();
            ctx.show_dropdown_menu(b, items);
        });
    let cover = Element::row()
        .width_match()
        .height(h)
        .spacing(4)
        .cross(Align::Center)
        .bg_role(Role::Bg)
        .window_drag()
        .child(hamburger)
        .child(Element::divider().width(1).height(18).margin_xy(2, 0))
        // 高度钉成按钮高：这一排里面是"叠层 + 行"，不给定高就被拉成整行高、按钮
        // 贴着顶排，比两侧的 ☰ 与窗口按钮高出一截。定高后由本行 `cross(Center)` 居中
        .child(
            chrome::toolbar_strip(app.clone())
                .weight(1.0)
                .height(chrome::TB_BUTTON_H)
                .visible_when(move || app_tb.config.borrow().show_toolbar),
        )
        .visible_when(move || !active.get());
    Element::row()
        .width_match()
        .height(h)
        .cross(Align::Stretch)
        .bg_role(Role::Bg)
        .on_context_menu(windui::event::system_menu_items)
        .child(brand)
        .child(
            Element::stack()
                .weight(1.0)
                .height(h)
                .child(bar)
                .child(cover),
        )
        .child(
            Element::window_button(WindowButtonKind::Minimize)
                .fg_role(Role::Text)
                .focusable(false),
        )
        .child(
            Element::window_button(WindowButtonKind::Maximize)
                .fg_role(Role::Text)
                .focusable(false),
        )
        .child(
            Element::window_button(WindowButtonKind::Close)
                .fg_role(Role::Text)
                .focusable(false),
        )
}

/// 不进 Tab 焦点环的小按钮。
fn tool_button(label: &str, tip: &str) -> Element {
    Element::button(label.to_string())
        .small()
        .outline_soft()
        .neutral()
        .focusable(false)
        .tooltip(tip)
}

fn pane_area(app: Rc<AppCtx>, idx: usize) -> Element {
    // 只声明高度撑满：宽度交给调用处的权重。写 `fill()` 的话 width_match 会压过 weight，
    // 这一栏占满整行，旁边的竖向快捷栏就浮在它上面（右侧还露出半条卡片边框）。
    Element::stack().height_match().child(pane_column(app, idx))
}

/// 地址栏：平时是面包屑，Ctrl+L / 点空白处就地变成输入框（不弹框）。
///
/// 输入框走 `host_signal` 整块重建而不是 `visible_when` 显隐——`autofocus` 只在节点
/// **首次**进入焦点环那一帧兑现，靠显隐切换的话第二次唤起焦点不会自动落进去。
/// 且必须用 `autofocus_take_select_all`：面板此刻正持有焦点，普通 `autofocus` 会对它
/// 让位，表现为「地址栏光标在闪，打的字却进了面板的快速搜索」。
fn address_bar(app: Rc<AppCtx>, idx: usize) -> Element {
    // 面包屑与输入框**二选一**，不叠层：叠的话上层容器即使没有子节点也照样占位、
    // 吃掉点击（面包屑就点不动了），而且两层各自的外边距会差出一两像素的溢出。
    // 恒有一个元素的 Vec，`host_signal` 据它整块重建——重建才能让 `autofocus` 兑现。
    let editing = app.edit_path[idx].map(|v| vec![v.is_empty()]);
    Element::host_signal(editing, move |show_crumb: bool| {
        if show_crumb {
            menubar::breadcrumb(app.clone(), idx)
        } else {
            path_input(app.clone(), idx)
        }
    })
    .width_match()
    // 高度钉成内容高（26 + 上下外边距各 2）：不钉的话这个容器被地址行拉成整行高，
    // 内容贴着顶，比两侧的导航按钮高出两三个像素
    .height(30)
}

fn path_input(app: Rc<AppCtx>, idx: usize) -> Element {
    let text = app.path_text[idx];
    let app_ok = app.clone();
    let app_esc = app.clone();
    let edit = app.edit_path[idx];
    Element::text_input(text, "输入路径，Enter 跳转，Esc 取消")
        .width_match()
        .height(26)
        .margin_xy(4, 2)
        .autofocus_take_select_all()
        .on_submit(move |ctx| {
            let t = text.get();
            app_ok.end_inline_edit();
            if !t.trim().is_empty() {
                commands::go_to_text(&app_ok, ctx, idx, &t);
            }
            ctx.mark_layout_dirty();
            ctx.mark_dirty_all();
        })
        .on_nav_key(move |ctx, ev| {
            if ev.key == windui::event::Key::Escape {
                app_esc.end_inline_edit();
                ctx.mark_layout_dirty();
                ctx.mark_dirty_all();
                return true;
            }
            false
        })
        // 点了别处 / Tab 离开：不跳转，直接回到面包屑。只收本栏这一个编辑态，且不把
        // 焦点抢回面板（`end_inline_edit` 会）——焦点此刻正落在用户刚点的那个控件上
        .on_blur(move |ctx| {
            if edit.with(|v| !v.is_empty()) {
                edit.set(Vec::new());
                ctx.mark_layout_dirty();
                ctx.mark_dirty_all();
            }
        })
}

/// 就地重命名：盖在光标那一行名字上的输入框。不编辑时这一层是空的，既不占位也不挡点击。
fn inline_rename_layer(app: Rc<AppCtx>, idx: usize) -> Element {
    let app_b = app.clone();
    Element::host_signal(app.inline_rename, move |st: crate::app::InlineRename| {
        if st.pane != idx {
            return Element::leaf().width(0).height(0);
        }
        let text = app_b.rename_text;
        let app_ok = app_b.clone();
        let app_esc = app_b.clone();
        let old = st.old.clone();
        let stem = windfm_core::stem_range(&st.old).map(|(_, e)| e);
        let mut input = Element::text_input(text, "")
            .width(st.w.clamp(120, 420))
            .height(crate::panel::ROW_H)
            .on_submit(move |ctx| {
                let t = text.get();
                app_ok.end_inline_edit();
                commands::do_rename(&app_ok, idx, &old, &t);
                ctx.mark_layout_dirty();
                ctx.mark_dirty_all();
            })
            .on_nav_key(move |ctx, ev| {
                if ev.key == windui::event::Key::Escape {
                    app_esc.end_inline_edit();
                    ctx.mark_layout_dirty();
                    ctx.mark_dirty_all();
                    return true;
                }
                false
            });
        // 与 F2 的老规矩一致：文件只选主名，目录与点开头的隐藏文件整名全选。
        // `_take` 而不是普通 autofocus：唤出它的面板正持有焦点，让位的话就是
        // 「输入框里有光标，字却打进了面板的快速搜索」。
        input = match stem {
            Some(e) => input.autofocus_take().select_range(0, e),
            None => input.autofocus_take_select_all(),
        };
        Element::col()
            .width_match()
            .child(
                // 顶到那一项所在的高度（面板绘制时记下的内容坐标）
                Element::leaf().width_match().height(st.y.max(0)),
            )
            .child(
                Element::row()
                    .width_match()
                    .height(crate::panel::ROW_H)
                    .child(Element::leaf().width(st.x.max(0)).height(1))
                    .child(input),
            )
    })
    .width_match()
}

fn preview_column(app: Rc<AppCtx>) -> Element {
    let app_prev = app.clone();
    Element::col()
        .fill()
        .weight(1.0)
        .bg_role(Role::Surface)
        .child(
            // host_signal 是普通列容器：`list_signal` 是滚动容器，按无限高测子元素，
            // 预览正文的 `fill` 会塌成 0 高（只剩标题一行）。
            Element::host_signal(app.preview, move |p| preview::build(&app_prev, p))
                .fill()
                .weight(1.0),
        )
}

/// 活动栏顶上那条强调色细线的高度。
const ACTIVE_RULE_H: i32 = 2;

fn pane_column(app: Rc<AppCtx>, idx: usize) -> Element {
    let status = app.status[idx];
    let address = address_bar(app.clone(), idx);

    let header = Element::leaf()
        .widget(Header::new(app.clone(), idx))
        .width_match();
    let body = Element::scroll()
        .fill()
        .weight(1.0)
        .bg_role(Role::Surface)
        .child(
            // 就地重命名的输入框与列表叠在同一个滚动容器里：编辑框的位置用内容坐标
            // 表达（第 n 行），滚动时自然跟着走，不需要每帧换算。
            Element::stack()
                .width_match()
                .child(
                    Element::leaf()
                        .widget(Body::new(app.clone(), idx))
                        .width_match()
                        .reactive(),
                )
                .child(inline_rename_layer(app.clone(), idx)),
        );

    let app_drop = app.clone();
    let app_act = app.clone();
    let app_list = app.clone();
    let app_qv = app.clone();
    let app_addr = app.clone();
    let app_status = app.clone();
    // 层级：盘符条、标签条、状态行是灰底外框；地址行、表头、列表是一整块白底内容。
    // 两栏不再是浮起的圆角卡片，贴边铺满，靠中间的分隔线分开。
    Element::col()
        .fill()
        .on_drop_files(move |ctx, paths| commands::drop_external(&app_drop, ctx, idx, paths))
        // 活动栏标识：顶上一条强调色细线。非活动栏这里是同高的空位，切栏时布局不跳
        .child(
            Element::stack().width_match().height(ACTIVE_RULE_H).child(
                Element::leaf()
                    .width_match()
                    .height(ACTIVE_RULE_H)
                    .bg_role(Role::Accent)
                    .visible_when(move || app_act.active.get() == idx),
            ),
        )
        .child(chrome::DriveBar::element(app.clone(), idx))
        // 标签条坐在灰底上；活动标签是白底，向下接上白色内容区（见 TabStrip::paint）
        .child(chrome::TabStrip::element(app.clone(), idx))
        .child(
            Element::col()
                .fill()
                .weight(1.0)
                .bg_role(Role::Surface)
                // 地址行属于标签：它说的正是"这个标签此刻在哪"，所以放在活动标签
                // 下面的白色区域里，切标签时它跟着一起换。
                .child(
                    Element::row()
                        .width_match()
                        .height(36)
                        .padding_xy(4, 0)
                        .spacing(2)
                        .cross(Align::Center)
                        .child(chrome::pane_nav_button(&app, idx, Command::Back))
                        .child(chrome::pane_nav_button(&app, idx, Command::Forward))
                        .child(chrome::pane_nav_button(&app, idx, Command::Up))
                        .child(address.weight(1.0))
                        // 右侧放历史目录而不是刷新：刷新在工具栏上已有（还有 Ctrl+R），
                        // 而"这一栏刚才去过哪"放在这里点起来最顺手
                        .child(chrome::pane_nav_button(&app, idx, Command::HistoryMenu))
                        .visible_when(move || app_addr.preview_pane() != Some(idx)),
                )
                // 预览顶替标签条以下的全部（地址行、列表、状态行）：盘符条、标签条还是
                // 这一栏自己的，照样能切盘、切标签（即关预览，见 `TabStrip`）。预览说的
                // 是另一栏光标处的东西，留着这一栏的地址行只会让人以为两者有关。
                .child(
                    Element::col()
                        .fill()
                        .weight(1.0)
                        .child(header)
                        .child(body)
                        .visible_when(move || app_list.preview_pane() != Some(idx)),
                )
                .child(
                    preview_column(app.clone())
                        .visible_when(move || app_qv.preview_pane() == Some(idx)),
                ),
        )
        .child(
            Element::label_signal(status)
                .width_match()
                .height(24)
                .padding_xy(10, 0)
                .font_size(12.0)
                .fg_role(Role::TextMuted)
                .visible_when(move || app_status.preview_pane() != Some(idx)),
        )
}

fn job_bar(app: Rc<AppCtx>) -> Element {
    let job_text = app.job.text;
    let job_progress = app.job.progress;
    let scanning = app.job.scanning;
    let visible = app.job.visible;
    let app2 = app.clone();
    Element::row()
        .width_match()
        .height(32)
        .padding_xy(8, 4)
        .spacing(8)
        .cross(Align::Center)
        .bg_role(Role::SurfaceAlt)
        .border_role(Role::Border, 1)
        .border_edges(Edges::TOP)
        .visible_signal(visible)
        .child(
            Element::row()
                .weight(1.0)
                .cross(Align::Center)
                .corner(4.0)
                .padding_xy(6, 2)
                .clickable()
                .focusable(false)
                .tooltip("打开任务队列（Ctrl+Shift+Q）")
                .on_click({
                    let app = app.clone();
                    move |ctx| open_queue(&app, ctx)
                })
                .child(
                    Element::label_signal(job_text)
                        .weight(1.0)
                        .font_size(12.0)
                        .max_lines(1),
                ),
        )
        .child(
            Element::progress(job_progress)
                .width(220)
                .visible_when(move || !scanning.get()),
        )
        .child(
            Element::progress_indeterminate()
                .width(220)
                .visible_signal(scanning),
        )
        .child({
            let app_p = app.clone();
            let app_t = app.clone();
            // 文案跟着状态走：停着的时候写"继续"，否则写"暂停"
            let label = signal("暂停".to_string());
            let label_w = label;
            tool_button_signal(label, "暂停 / 继续当前任务")
                .on_click(move |ctx| {
                    let on = app_p.toggle_pause(None);
                    label_w.set(if on { "继续" } else { "暂停" }.to_string());
                    ctx.mark_dirty_all();
                })
                .visible_when(move || app_t.job.current.get().is_some())
        })
        .child(
            tool_button("取消", "取消当前任务（会先确认）").on_click(move |ctx| {
                if let Some(id) = app2.job.current.get() {
                    confirm_cancel_job(&app2, ctx, Some(id));
                }
            }),
        )
}

/// 取消任务前先问一句：大任务跑到一半误点"取消"的代价比多点一次确认高得多。
fn confirm_cancel_job(app: &Rc<AppCtx>, ctx: &mut EventCtx, id: Option<JobId>) {
    let text = match id {
        Some(id) => {
            let title = app
                .job
                .rows
                .with(|v| v.iter().find(|r| r.id == id).map(|r| r.title.clone()))
                .unwrap_or_default();
            format!("取消这个任务？\n{title}\n\n已经完成的部分不会回退。")
        }
        None => format!(
            "取消队列里全部 {} 个未完成的任务？\n\n已经完成的部分不会回退。",
            app.active_job_count()
        ),
    };
    open_confirm(app, ctx, ConfirmKind::CancelJob(id), "取消任务", &text);
}

/// 任务队列窗口：归属主窗、**非模态**——看着进度继续用主窗才有意义。每行一个任务：
/// 标题、状态、进度条、当前项 / 错误；未完成的可单独取消（先确认），完成的可一键清掉。
pub fn open_queue(app: &Rc<AppCtx>, ctx: &mut EventCtx) {
    let app2 = app.clone();
    ctx.open_window(
        Window::new("任务队列", 620, 420)
            .icon(crate::svg_icons::window_icon())
            .owned(true)
            .centered(true)
            .min_size(420, 240)
            .single("windfm.queue")
            .content(move || queue_content(app2)),
    );
}

fn queue_content(app: Rc<AppCtx>) -> Element {
    let rows = app.job.rows;
    let app_rows = app.clone();
    let app_clear = app.clone();
    let app_cancel_all = app.clone();
    let count = rows.map(|v| {
        let active = v.iter().filter(|r| !r.state.get().is_finished()).count();
        if v.is_empty() {
            "队列是空的".to_string()
        } else if active == 0 {
            format!("{} 个任务，全部完成", v.len())
        } else {
            format!("{} 个任务，{active} 个未完成", v.len())
        }
    });
    let header = Element::row()
        .width_match()
        .spacing(8)
        .cross(Align::Center)
        .child(
            Element::label_signal(count)
                .weight(1.0)
                .fg_role(Role::TextMuted),
        )
        .child(
            tool_button("清除已完成", "把已完成 / 失败 / 取消的行从列表里去掉")
                .on_click(move |_| app_clear.clear_finished_jobs()),
        )
        .child(
            Element::button("全部取消")
                .small()
                .outline()
                .danger()
                .focusable(false)
                .enabled_when({
                    let app = app.clone();
                    move || app.active_job_count() > 0
                })
                .on_click(move |ctx| confirm_cancel_job(&app_cancel_all, ctx, None)),
        );
    let list = Element::list_signal(rows, |r| r.id.0, move |r| queue_row(&app_rows, r))
        .fill()
        .weight(1.0)
        .bg_role(Role::Surface)
        .border_role(Role::Divider, 1)
        .corner(6.0);
    Element::col()
        .fill()
        .padding(16)
        .spacing(10)
        .child(header)
        .child(list)
}

/// 队列行上的暂停 / 继续钮。`want_paused` 为真的那个是"继续"（只在已暂停时露面），
/// 为假的是"暂停"。分成两个而不是一个换图标，是因为 `icon_button_content` 的图标
/// 在构建期就定死了。
fn pause_button(
    app: &Rc<AppCtx>,
    id: JobId,
    state: Signal<crate::app::JobState>,
    want_paused: bool,
) -> Element {
    let app = app.clone();
    let tip = if want_paused {
        "继续这个任务"
    } else {
        "暂停这个任务"
    };
    let base = match crate::svg_icons::content(
        if want_paused { "play" } else { "pause" },
        windui::theme::current().palette.text,
    ) {
        Some(c) => Element::icon_button_content(c),
        // 图标表里没有就退回字形，不能让按钮整个消失
        None => Element::icon_button(if want_paused { "▶" } else { "‖" }),
    };
    base.size(24, 24)
        .focusable(false)
        .tooltip(tip)
        .visible_when(move || {
            let s = state.get();
            !s.is_finished() && matches!(s, crate::app::JobState::Paused) == want_paused
        })
        .on_click(move |ctx| {
            app.toggle_pause(Some(id));
            ctx.mark_dirty_all();
        })
}

/// 同 `tool_button`，但文字跟着信号走（任务条上的「暂停 / 继续」要换字）。
fn tool_button_signal(label: Signal<String>, tip: &str) -> Element {
    Element::button(label)
        .small()
        .outline_soft()
        .neutral()
        .focusable(false)
        .tooltip(tip)
}

fn queue_row(app: &Rc<AppCtx>, r: crate::app::JobRow) -> Element {
    let state = r.state;
    let progress = r.progress;
    let detail = r.detail;
    let id = r.id;
    let app2 = app.clone();
    let status = state.map(|s| s.label().to_string());
    Element::col()
        .width_match()
        .padding_xy(12, 8)
        .spacing(4)
        .border_edges(Edges::BOTTOM)
        .child(
            Element::row()
                .width_match()
                .spacing(8)
                .cross(Align::Center)
                .child(
                    Element::image_svg(
                        crate::svg_icons::svg(match r.kind {
                            windfm_ops::JobKind::Copy => "copy",
                            windfm_ops::JobKind::Move => "move",
                            windfm_ops::JobKind::DeleteTrash
                            | windfm_ops::JobKind::DeletePermanent => "trash",
                            windfm_ops::JobKind::CalcSize => "sigma",
                        })
                        .unwrap_or("")
                        .as_bytes(),
                        None,
                    )
                    .tint(windui::theme::current().palette.text_muted)
                    .size(16, 16),
                )
                .child(Element::label(r.title).weight(1.0).max_lines(1))
                .child(
                    Element::label_signal(status)
                        .font_size(12.0)
                        .fg_role(Role::TextMuted),
                )
                // 暂停 / 继续：两个按钮按状态互斥显示。图标内容在构建期定死，
                // 换不了，故不做成一个
                .child(pause_button(app, id, state, false))
                .child(pause_button(app, id, state, true))
                .child(
                    Element::icon_button("×")
                        .size(24, 24)
                        .focusable(false)
                        .tooltip("取消这个任务")
                        .visible_when(move || !state.get().is_finished())
                        .on_click(move |ctx| confirm_cancel_job(&app2, ctx, Some(id))),
                ),
        )
        .child(
            Element::progress(progress)
                .width_match()
                .visible_when(move || !matches!(state.get(), crate::app::JobState::Queued)),
        )
        .child(
            Element::label_signal(detail)
                .width_match()
                .font_size(12.0)
                .max_lines(1)
                .fg_role(Role::TextMuted),
        )
}

// ── 对话框：独立的模态窗口 ─────────────────────────────────────────────────
//
// 每个对话框是一个归属主窗的模态子窗（`Window::modal`）：居中在主窗上、浮在其上方、
// 可以拖到主窗之外，开着期间主窗不接输入，关掉后焦点回主窗。标题走窗口标题栏，内容
// 只有正文与按钮。Esc 关窗由 windui 兜底；Enter 由输入框的 on_submit 或自动聚焦的
// 默认按钮处理。结果经 `AppCtx::dialogs` 里的信号与 `*_kind` 传回，提示发往主窗
// （`app.toast_*`）——对话框自己的提示层随窗口一起关掉，落不到用户眼前。

pub(crate) fn dialog_window(title: &str, w: i32, h: i32, single: &str) -> Window {
    Window::new(title, w, h)
        .icon(crate::svg_icons::window_icon())
        .modal(true)
        .resizable(false)
        .centered(true)
        .single(single)
}

/// 正文 + 底部按钮行，按钮靠底。
pub(crate) fn dialog_body(body: Element, footer: Element) -> Element {
    Element::col()
        .fill()
        .padding(20)
        .spacing(12)
        .child(body)
        .child(Element::flex_spacer())
        .child(footer)
}

pub(crate) fn dialog_footer(ok_label: &str, ok: impl FnMut(&mut EventCtx) + 'static) -> Element {
    Element::row()
        .width_match()
        .spacing(8)
        .child(Element::flex_spacer())
        .child(
            Element::button("取消")
                .small()
                .outline()
                .neutral()
                .on_click(|ctx| ctx.request_close()),
        )
        .child(Element::button(ok_label.to_string()).small().on_click(ok))
}

/// 复制 / 移动对话框：一个目标路径输入框，外加几条"少打字"的通路——左栏 / 右栏开关、
/// 最近去过的目标、常用目录、系统的选目录框。
///
/// 为什么不沿用那个通用的单行输入框：搬东西时最费事的从来不是敲确认，而是把目标
/// 路径找出来。TC 在这里给了一排快捷入口，实测能省掉绝大多数手打。
///
/// 只搬一项时输入框里是「目标目录\名字」，名字（主名）预先选中：直接打字就是
/// 复制 / 移动的同时改名，省掉落地后再 F2 的那一趟。多项时只有目录。
pub fn open_transfer(
    app: &Rc<AppCtx>,
    ctx: &mut EventCtx,
    copy: bool,
    targets: Vec<PathBuf>,
    dest: &Path,
) {
    let d = &app.dialogs;
    d.transfer_copy.set(copy);
    let single_name = match targets.as_slice() {
        [one] => one.file_name().map(|n| n.to_string_lossy().into_owned()),
        _ => None,
    };
    let is_dir = targets.len() == 1 && app.is_dir(&targets[0]);
    *d.transfer_targets.borrow_mut() = targets;
    match single_name {
        Some(name) => {
            let text = dest.join(&name).to_string_lossy().into_owned();
            d.transfer_select
                .set(Some(name_selection(&text, &name, is_dir)));
            d.transfer_dest.set(text);
        }
        None => {
            d.transfer_select.set(None);
            d.transfer_dest.set(dest.to_string_lossy().into_owned());
        }
    }
    // 复制 / 移动的目标默认是另一栏
    set_dest_side(app, AppCtx::other(app.active_pane()));
    let app2 = app.clone();
    let title = if copy { "复制" } else { "移动" };
    ctx.open_window(
        dialog_window(title, 600, 300, "windfm.transfer")
            .on_shortcut(dest_side_keys(app))
            .content(move || transfer_content(app2)),
    );
}

/// 输入框里预选的那段（字符索引）：末尾那个名字的主名；目录与没有扩展名的选整个名字。
fn name_selection(text: &str, name: &str, is_dir: bool) -> (usize, usize) {
    let end = text.chars().count();
    let start = end - name.chars().count();
    let stem = if is_dir {
        None
    } else {
        windfm_core::stem_range(name)
    };
    match stem {
        Some((_, e)) => (start, start + e),
        None => (start, end),
    }
}

fn transfer_content(app: Rc<AppCtx>) -> Element {
    let d = &app.dialogs;
    let text = d.transfer_dest;
    let copy = d.transfer_copy.get();
    let n = d.transfer_targets.borrow().len();
    let what = d
        .transfer_targets
        .borrow()
        .first()
        .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let verb = if copy { "复制" } else { "移动" };
    let head = if n == 1 {
        format!("{verb} {what} 到（可直接改名）：")
    } else {
        format!("{verb} {what} 等 {n} 项到：")
    };

    // 复制 / 移动的源就是活动栏
    let pane = app.active_pane();
    let mode = if n == 1 {
        DestMode::FileIn
    } else {
        DestMode::Dir
    };
    let app_ok = app.clone();
    let submit = move |ctx: &mut EventCtx| transfer_ok(&app_ok, ctx);
    let submit2 = submit.clone();

    let input = Element::text_input(text, "目标目录")
        .width_match()
        .on_submit(move |ctx| submit(ctx));
    let input = match d.transfer_select.get() {
        Some((s, e)) => input.autofocus().select_range(s, e),
        None => input.autofocus_take_select_all(),
    };

    let body = Element::col()
        .width_match()
        .spacing(8)
        .child(Element::label(head).width_match().fg_role(Role::TextMuted))
        .child(dest_row(&app, text, mode, Some(pane), input))
        .child(dest_list(&app, text, mode));
    dialog_body(body, dialog_footer(verb, move |ctx| submit2(ctx)))
}

/// 目标栏开关的初值：`pane` 那一栏（0 左、1 右）。打开带 [`dest_row`] 的对话框前调。
pub(crate) fn set_dest_side(app: &AppCtx, pane: usize) {
    app.dialogs.dest_side.set(pane.min(1));
}

/// 对话框窗口的快捷键：Alt+← / Alt+→ 把目标切到左栏 / 右栏。
///
/// 挂在窗口上而不是输入框上：焦点在哪个控件都该能切；输入框把 Alt+方向键放行
/// （windui 的 `TextInput` 不当它是编辑键），所以打字途中也按得到。
pub(crate) fn dest_side_keys(
    app: &Rc<AppCtx>,
) -> impl FnMut(&mut windui::event::ShortcutCtx, windui::event::KeyEvent) -> bool + 'static {
    let side = app.dialogs.dest_side;
    move |_sc, ev| {
        if !ev.pressed || !ev.alt || ev.ctrl || ev.shift {
            return false;
        }
        let to = match ev.key {
            windui::event::Key::Left => 0,
            windui::event::Key::Right => 1,
            _ => return false,
        };
        side.set(to);
        windui::anim::request_repaint();
        true
    }
}

/// 目标那一行：「← 左栏 | 右栏 →」开关 + 路径输入框 + 浏览…
///
/// 开关按**屏幕上的位置**叫左栏 / 右栏，而不是「本栏 / 另一栏」：后者每次都得先想
/// 一下"本"是哪边，前者看一眼就知道。`src` 是源所在的那一栏，那一段带个「源」字，
/// 免得把东西往自己身上搬还不自知；跳转这类没有源的传 `None`。
///
/// 切换只换目录段：`FileIn`（压缩包名、复制时的新名字）末尾那个名字留着。
pub(crate) fn dest_row(
    app: &Rc<AppCtx>,
    text: Signal<String>,
    mode: DestMode,
    src: Option<usize>,
    input: Element,
) -> Element {
    let side = app.dialogs.dest_side;
    // 搜索结果栏没有自己的目录：取光标项所在目录（见 work_dir）
    let dirs = [0, 1].map(|i| app.work_dir(i));
    let seg = |i: usize, name: &str| {
        if src == Some(i) {
            format!("{name} · 源")
        } else {
            name.to_string()
        }
    };
    let app_browse = app.clone();
    Element::row()
        .width_match()
        .spacing(6)
        .cross(Align::Center)
        .child(
            Element::segmented(vec![seg(0, "← 左栏"), seg(1, "右栏 →")], side)
                .font_size(12.0)
                .focusable(false)
                .tooltip(format!(
                    "左栏：{}\n右栏：{}\nAlt+← / Alt+→ 切换",
                    dirs[0].display(),
                    dirs[1].display()
                )),
        )
        .child(input.weight(1.0))
        .child(
            Element::button("浏览…")
                .small()
                .outline_soft()
                .neutral()
                .focusable(false)
                .on_click(move |ctx| {
                    let start = crate::commands::expand_path(
                        &text.get(),
                        &app_browse.pane(app_browse.active_pane()).borrow().path,
                    );
                    // FileIn 那种路径末尾是文件名，拿它当起始目录会落空——退到父目录。
                    let start = if start.is_dir() {
                        start
                    } else {
                        start
                            .parent()
                            .filter(|d| d.is_dir())
                            .map(|d| d.to_path_buf())
                            .unwrap_or_else(std::env::temp_dir)
                    };
                    let dlg = windui::platform::PickDialog::new()
                        .title("选择目标目录")
                        .directory(start);
                    // 结果在对话框关闭、事件分发完全返回之后才回来，故这里只能写信号
                    ctx.request_pick_folder(dlg, move |picked| {
                        if let Some(p) = picked {
                            apply_dest(text, &p, mode);
                            // 这个回调在事件分发完全返回之后才跑，手里没有 ctx，
                            // 补不上 mark_dirty_all——用无 ctx 的自由函数请求重绘。
                            windui::anim::request_repaint();
                        }
                    });
                }),
        )
        .child(
            Element::leaf()
                .widget(SideSync {
                    side,
                    last: side.get(),
                    text,
                    dirs,
                    mode,
                })
                .size(0, 0)
                .reactive(),
        )
}

/// 盯着目标栏开关：一变就把那一栏的目录写进输入框。
///
/// 分段控件只改信号、不给回调；Alt+←/→ 也只改信号。两条路汇到这里，写回逻辑只有一份。
struct SideSync {
    side: Signal<usize>,
    last: usize,
    text: Signal<String>,
    /// 对话框打开时两栏的目录（模态期间不会变）。
    dirs: [PathBuf; 2],
    mode: DestMode,
}

impl windui::core::Widget for SideSync {
    fn measure(
        &self,
        _avail: windui::geometry::Size,
        _style: &windui::style::Style,
        _text: &mut dyn windui::text::TextEngine,
    ) -> windui::geometry::Size {
        windui::geometry::Size::new(0, 0)
    }

    fn on_update(&mut self, ctx: &mut EventCtx) {
        let s = self.side.get().min(1);
        if s != self.last {
            self.last = s;
            apply_dest(self.text, &self.dirs[s], self.mode);
            ctx.mark_dirty_all();
        }
    }

    fn paint(
        &self,
        _bounds: windui::geometry::Rect,
        _content: windui::geometry::Rect,
        _focused: bool,
        _enabled: bool,
        _canvas: &mut dyn windui::render::Canvas,
        _style: &windui::style::Style,
    ) {
    }
}

/// 最近去过的目标 + 常用目录：点一下即填入输入框。
///
/// 搬东西、解压缩、跳转，最费事的从来不是敲确定，而是把目标路径找出来，所以凡是
/// "要一个目标目录"的对话框都挂上它。
pub(crate) fn dest_list(app: &Rc<AppCtx>, text: Signal<String>, mode: DestMode) -> Element {
    let mut recent = Element::col().width_match().spacing(2);
    // 去重：刚去过的常用目录否则两处各占一行（一条最近、一条常用）。
    let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    let mut any = false;
    for p in app.dest_history.borrow().iter().take(6) {
        if !seen.insert(p.clone()) {
            continue;
        }
        any = true;
        recent = recent.child(dest_shortcut(text, p.clone(), "recent", mode));
    }
    // 常用目录：与菜单同一份表（含内置系统目录），只是这里没有子菜单可用，摊成
    // 带前缀的一列。上限放宽到 16——摊平后系统目录也在其中，8 条连桌面都排不到。
    for (label, path) in windfm_core::hotdirs::flatten_paths(&app.hotdirs_tree())
        .into_iter()
        .take(16)
    {
        if !seen.insert(path.clone()) {
            continue;
        }
        any = true;
        recent = recent.child(dest_shortcut_labeled(text, path, "star", mode, label));
    }
    if !any {
        recent = recent.child(
            Element::label("（还没有最近目标；常用目录见 hotdirs.toml）")
                .fg_role(Role::TextMuted)
                .font_size(12.0),
        );
    }
    Element::scroll()
        .width_match()
        .height(DEST_LIST_H)
        .bg_role(Role::Surface)
        .border_role(Role::Divider, 1)
        .corner(6.0)
        .child(recent.padding(4))
}

/// 快捷目标区里那列候选的高度。
const DEST_LIST_H: i32 = 120;

/// 把选中的目录写回输入框。`FileIn` 只换目录段，末尾的文件名保留。
fn apply_dest(text: Signal<String>, dir: &Path, mode: DestMode) {
    text.set(dest_text(&text.get(), dir, mode));
}

/// [`apply_dest`] 的纯逻辑：给定输入框现有正文与选中的目录，算出新正文。
///
/// 单拆出来是为了可测——带信号的那层要先有运行期上下文才跑得起来，而真正容易写错的
/// 是「`FileIn` 到底留不留得住文件名」这条分支。
fn dest_text(old: &str, dir: &Path, mode: DestMode) -> String {
    match mode {
        DestMode::FileIn => match Path::new(old.trim()).file_name() {
            Some(name) => dir.join(name).to_string_lossy().into_owned(),
            None => dir.to_string_lossy().into_owned(),
        },
        _ => dir.to_string_lossy().into_owned(),
    }
}

/// 目标候选的一行：图标 + 路径，点一下填进输入框。
fn dest_shortcut(text: Signal<String>, path: PathBuf, icon: &str, mode: DestMode) -> Element {
    let label = path.to_string_lossy().into_owned();
    dest_shortcut_labeled(text, path, icon, mode, label)
}

/// 同上，但显示名单独给。
///
/// 常用目录那一列显示的是"系统 / Windows"这样的名字，光有名字又看不出指向哪里
/// （用户自己也可以把某项命名成"图片"却指向别处），所以名字在左、真实路径在右侧
/// 跟一行灰字。路径长了就从**头部**截断——尾部那几段才是分得清彼此的部分。
fn dest_shortcut_labeled(
    text: Signal<String>,
    path: PathBuf,
    icon: &str,
    mode: DestMode,
    label: String,
) -> Element {
    let th = windui::theme::current();
    let full = path.to_string_lossy().into_owned();
    // 名字与路径一样时不重复显示同一串字
    let trailing = (full != label).then(|| {
        Element::label(full)
            .fg_role(Role::TextMuted)
            .max_lines(1)
            .truncate(Truncate::Start)
            .font_size(11.0)
    });
    let mut row = Element::row()
        .width_match()
        .height(24)
        .spacing(6)
        .padding_xy(6, 0)
        .cross(Align::Center)
        .corner(4.0)
        .clickable()
        .focusable(false)
        .on_click(move |ctx| {
            apply_dest(text, &path, mode);
            ctx.mark_dirty_all();
        })
        .child(
            Element::image_svg(crate::svg_icons::svg(icon).unwrap_or("").as_bytes(), None)
                .tint(th.palette.text_muted)
                .size(14, 14),
        )
        .child(
            Element::label(label)
                .weight(1.0)
                .max_lines(1)
                .font_size(12.0),
        );
    if let Some(t) = trailing {
        row = row.child(t);
    }
    row
}

/// 传输对话框的确定：关窗 + 提交任务。
fn transfer_ok(app: &Rc<AppCtx>, ctx: &mut EventCtx) {
    ctx.request_close();
    let text = app.dialogs.transfer_dest.get();
    if text.trim().is_empty() {
        return;
    }
    let copy = app.dialogs.transfer_copy.get();
    let targets = std::mem::take(&mut *app.dialogs.transfer_targets.borrow_mut());
    if targets.is_empty() {
        return;
    }
    let pane = app.active_pane();
    let base = app.pane(pane).borrow().path.clone();
    let dest = crate::commands::expand_path(&text, &base);
    if let [src] = targets.as_slice() {
        let src_name = src.file_name().unwrap_or_default().to_os_string();
        let (dir, rename) = split_transfer_dest(&dest, &text, &src_name, |p| app.is_dir(p));
        commands::submit_transfer_as(app, copy, targets, dir, rename);
        return;
    }
    commands::submit_transfer(app, ctx, copy, targets, dest);
}

/// 单项复制 / 移动时输入框里那条路径拆成「目标目录 + 新名字」。
///
/// - 末段与源同名（没改名，大小写不计）：目标目录是它的父目录，不改名——即便那里
///   已有同名目录也是"合并进去"，不能当成"放进那个目录里"套出两层。
/// - 末尾带分隔符、或末段是一个已存在的目录：放进这个目录，不改名（TC 的行为）。
/// - 否则末段就是新名字。
fn split_transfer_dest(
    dest: &Path,
    raw: &str,
    src_name: &std::ffi::OsStr,
    is_dir: impl Fn(&Path) -> bool,
) -> (PathBuf, Option<std::ffi::OsString>) {
    let raw = raw.trim();
    let into = |d: &Path| (d.to_path_buf(), None);
    if raw.ends_with(['\\', '/']) {
        return into(dest);
    }
    let (Some(name), Some(parent)) = (dest.file_name(), dest.parent()) else {
        // 盘符根之类取不出末段：就是个目录
        return into(dest);
    };
    if name.to_string_lossy().to_lowercase() == src_name.to_string_lossy().to_lowercase() {
        // 大小写不同算改名（把 readme 改成 README）
        return if name == src_name {
            into(parent)
        } else {
            (parent.to_path_buf(), Some(name.to_os_string()))
        };
    }
    if is_dir(dest) {
        return into(dest);
    }
    (parent.to_path_buf(), Some(name.to_os_string()))
}

/// 单行输入对话框（新建、重命名、复制到、跳转…）。`kind` 决定确定之后做什么。
pub fn open_input(
    app: &Rc<AppCtx>,
    ctx: &mut EventCtx,
    kind: InputKind,
    title: &str,
    hint: &str,
    text: &str,
) {
    open_input_select(app, ctx, kind, title, hint, text, None);
}

/// 同 [`open_input`]，但可指定初始选区（字符索引；`None` 全选）。重命名只选主名：
/// 资源管理器 / TC 的 F2 语义，直接覆盖打字而扩展名原样保留。
pub fn open_input_select(
    app: &Rc<AppCtx>,
    ctx: &mut EventCtx,
    kind: InputKind,
    title: &str,
    hint: &str,
    text: &str,
    select: Option<(usize, usize)>,
) {
    let d = &app.dialogs;
    let mode = kind.dest_mode();
    *d.input_kind.borrow_mut() = Some(kind);
    d.input_hint.set(hint.to_string());
    d.input_text.set(text.to_string());
    d.input_select.set(select);
    let app2 = app.clone();
    // 挂了快捷目标区就得给它腾地方：一列候选 + 间距；目标那一行还得宽一些。
    let (w, h) = if mode == DestMode::None {
        (480, 150)
    } else {
        (600, 150 + DEST_LIST_H + 30)
    };
    let mut win = dialog_window(title, w, h, "windfm.input");
    if mode != DestMode::None {
        // 跳转、拖放确认都没有"源"的说法，开关初值就是活动栏
        set_dest_side(app, app.active_pane());
        win = win.on_shortcut(dest_side_keys(app));
    }
    ctx.open_window(win.content(move || input_content(app2)));
}

fn input_content(app: Rc<AppCtx>) -> Element {
    let d = &app.dialogs;
    let hint = d.input_hint;
    let text = d.input_text;
    let app_ok = app.clone();
    let app_ok2 = app.clone();
    // 窗口一开就能打字；已有内容（目标路径、旧名字）全选，直接覆盖或改；
    // 重命名只选主名（扩展名留着）
    let input = Element::text_input(text, "")
        .width_match()
        .on_submit(move |ctx| commands::input_ok(&app_ok, ctx));
    let input = match d.input_select.get() {
        Some((s, e)) => input.autofocus().select_range(s, e),
        None => input.autofocus_select_all(),
    };
    // 要目标目录的（跳转、拖放）跟复制 / 移动用同一套快捷入口。
    let mode = d
        .input_kind
        .borrow()
        .as_ref()
        .map_or(DestMode::None, |k| k.dest_mode());
    let body = Element::col().width_match().spacing(8).child(
        Element::label_signal(hint)
            .width_match()
            .fg_role(Role::TextMuted),
    );
    let body = if mode == DestMode::None {
        body.child(input)
    } else {
        body.child(dest_row(&app, text, mode, None, input))
            .child(dest_list(&app, text, mode))
    };
    dialog_body(
        body,
        dialog_footer("确定", move |ctx| commands::input_ok(&app_ok2, ctx)),
    )
}

/// 标签设置：改名 + 锁定方式，作用于 `pane` 栏的当前标签。
///
/// 名字与锁定放在同一个框里，是因为给标签起名字的时候，多半就是打算长期留着它——
/// 那正是锁定的场景。
pub fn open_tab_settings(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize) {
    let d = &app.dialogs;
    let (name, dir_name, lock) = {
        let p = app.pane(pane).borrow();
        let dir = p.pending_path.clone().unwrap_or_else(|| p.path.clone());
        (p.tab_name.clone(), crate::app::tab_title(&dir), p.lock)
    };
    d.tab_pane.set(pane);
    d.tab_name.set(name);
    d.tab_dir_name
        .set(format!("留空 = 跟着目录名（{dir_name}）"));
    d.tab_lock.set(lock.index());
    let app2 = app.clone();
    ctx.open_window(
        dialog_window("重命名 / 锁定标签", 480, 300, "windfm.tab")
            .content(move || tab_settings_content(app2)),
    );
}

fn tab_settings_content(app: Rc<AppCtx>) -> Element {
    let d = &app.dialogs;
    let app_ok = app.clone();
    let app_ok2 = app.clone();
    let ok = move |app: &Rc<AppCtx>, ctx: &mut EventCtx| {
        let d = &app.dialogs;
        let lock = crate::app::TabLock::from_index(d.tab_lock.get());
        app.set_tab_props(d.tab_pane.get(), &d.tab_name.get(), lock);
        ctx.request_close();
    };
    let body = Element::col()
        .width_match()
        .spacing(8)
        .child(Element::label("名称").fg_role(Role::TextMuted))
        .child(
            // 占位在打开对话框时就定了，对话框开着期间目录不会变
            Element::text_input(d.tab_name, d.tab_dir_name.get())
                .width_match()
                .autofocus_select_all()
                .on_submit(move |ctx| ok(&app_ok, ctx)),
        )
        .child(Element::label("锁定").fg_role(Role::TextMuted))
        .child(Element::segmented(
            vec!["不锁定", "锁定", "锁定，可切换目录"],
            d.tab_lock,
        ))
        .child(
            Element::label(
                "锁定：进入别的目录时在旁边开新标签，本标签原地不动。\n\
                 可切换目录：在标签里照常进出目录；切到别的标签再切回来\n\
                 （以及重启后）回到锁定时的目录。两种锁定都关不掉。",
            )
            .width_match()
            .fg_role(Role::TextMuted),
        );
    dialog_body(body, dialog_footer("确定", move |ctx| ok(&app_ok2, ctx)))
}

/// 删除确认。焦点落在「删除」上：Enter 即确认、Esc 取消。
pub fn open_confirm(
    app: &Rc<AppCtx>,
    ctx: &mut EventCtx,
    kind: ConfirmKind,
    title: &str,
    text: &str,
) {
    let d = &app.dialogs;
    let (ok, cancel) = kind.labels();
    d.confirm_ok_label.set(ok.to_string());
    d.confirm_cancel_label.set(cancel.to_string());
    *d.confirm_kind.borrow_mut() = Some(kind);
    d.confirm_text.set(text.to_string());
    let app2 = app.clone();
    ctx.open_window(
        dialog_window(title, 440, 150, "windfm.confirm").content(move || confirm_content(app2)),
    );
}

fn confirm_content(app: Rc<AppCtx>) -> Element {
    let text = app.dialogs.confirm_text;
    let app_ok = app.clone();
    let destructive = app
        .dialogs
        .confirm_kind
        .borrow()
        .as_ref()
        .is_none_or(|k| k.destructive());
    let ok = Element::button(app.dialogs.confirm_ok_label)
        .small()
        .autofocus()
        .on_click(move |ctx| commands::confirm_ok(&app_ok, ctx));
    let ok = if destructive { ok.danger() } else { ok };
    dialog_body(
        Element::label_signal(text).width_match(),
        Element::row()
            .width_match()
            .spacing(8)
            .child(Element::flex_spacer())
            .child(
                Element::button(app.dialogs.confirm_cancel_label)
                    .small()
                    .outline()
                    .neutral()
                    .focusable(false)
                    .on_click(|ctx| ctx.request_close()),
            )
            .child(ok),
    )
}

/// 复制 / 移动遇到同名目标：工作线程在等答复（`dialogs.conflict_reply`）。
pub fn open_conflict(app: &Rc<AppCtx>, ctx: &mut EventCtx) {
    let app2 = app.clone();
    let app_close = app.clone();
    ctx.open_window(
        dialog_window("目标已存在", 600, 260, "windfm.conflict")
            // Esc / 标题栏 × 关掉：按钮没按，替用户回"取消"，工作线程才不会一直等
            .on_close_request(move |_| {
                app_close.conflict_abandoned();
                true
            })
            .content(move || conflict_content(app2)),
    );
}

fn conflict_content(app: Rc<AppCtx>) -> Element {
    let text = app.dialogs.conflict_text;
    let mk = |label: &str, decision: Decision, all: bool, app: &Rc<AppCtx>| {
        let app2 = app.clone();
        let mut b = Element::button(label.to_string())
            .small()
            .on_click(move |ctx| commands::conflict_reply(&app2, ctx, decision, all));
        if decision != Decision::Overwrite || all {
            b = b.outline().neutral();
        }
        b
    };
    dialog_body(
        Element::label_signal(text).width_match(),
        Element::col()
            .width_match()
            .spacing(6)
            .child(
                Element::row()
                    .width_match()
                    .spacing(6)
                    .child(mk("覆盖", Decision::Overwrite, false, &app))
                    .child(mk("跳过", Decision::Skip, false, &app))
                    .child(mk("覆盖较旧", Decision::OverwriteOlder, false, &app)),
            )
            .child(
                Element::row()
                    .width_match()
                    .spacing(6)
                    .child(mk("全部覆盖", Decision::Overwrite, true, &app))
                    .child(mk("全部跳过", Decision::Skip, true, &app))
                    .child(mk("全部覆盖较旧", Decision::OverwriteOlder, true, &app))
                    .child(Element::flex_spacer())
                    .child(mk("取消任务", Decision::Cancel, false, &app)),
            ),
    )
}

/// 后台任务里普通权限被拒（系统目录）：照 TC 的"文件访问被拒绝"问继续 / 跳过 / 取消。
pub fn open_need_admin(app: &Rc<AppCtx>, ctx: &mut EventCtx) {
    let app2 = app.clone();
    let app_close = app.clone();
    ctx.open_window(
        dialog_window("文件访问被拒绝", 560, 230, "windfm.need_admin")
            // Esc / × 关掉：替用户回"取消"，工作线程才不会一直等
            .on_close_request(move |_| {
                app_close.admin_abandoned();
                true
            })
            .content(move || need_admin_content(app2)),
    );
}

fn need_admin_content(app: Rc<AppCtx>) -> Element {
    let mk = |label: &str, decision: AdminDecision, app: &Rc<AppCtx>| {
        let app2 = app.clone();
        Element::button(label.to_string())
            .small()
            .on_click(move |ctx| commands::admin_reply(&app2, ctx, decision))
    };
    dialog_body(
        Element::col()
            .width_match()
            .spacing(10)
            .child(Element::label_signal(app.dialogs.admin_text).width_match())
            .child(Element::checkbox(
                "为所有当前项执行此操作",
                app.dialogs.admin_all,
            )),
        Element::row()
            .width_match()
            .spacing(8)
            .child(Element::flex_spacer())
            .child(mk("以管理员身份继续", AdminDecision::Continue, &app).autofocus())
            .child(mk("跳过", AdminDecision::Skip, &app).outline().neutral())
            .child(
                mk("取消任务", AdminDecision::Cancel, &app)
                    .outline()
                    .neutral(),
            ),
    )
}

pub fn open_about(app: &Rc<AppCtx>, ctx: &mut EventCtx) {
    let app2 = app.clone();
    ctx.open_window(
        dialog_window("关于 WindFM", 480, 250, "windfm.about").content(move || about_content(app2)),
    );
}

fn about_content(app: Rc<AppCtx>) -> Element {
    let body = Element::col()
        .width_match()
        .spacing(6)
        .child(Element::label(format!("WindFM {}", env!("CARGO_PKG_VERSION"))).font_size(18.0))
        .child(
            Element::label("基于 windui 的双栏文件管理器，吸收 Total Commander 的主要优点。")
                .fg_role(Role::TextMuted),
        )
        .child(
            Element::label(format!("配置目录：{}", app.config_dir.display()))
                .fg_role(Role::TextMuted),
        )
        .child(Element::label("许可见安装包内 LICENSE.txt").fg_role(Role::TextMuted));
    dialog_body(
        body,
        Element::row()
            .width_match()
            .child(Element::flex_spacer())
            .child(
                Element::button("关闭")
                    .small()
                    .autofocus()
                    .on_click(|ctx| ctx.request_close()),
            ),
    )
}

/// 快捷键一览：归属主窗但**不模态**——查着表继续用主窗才有意义，可调大小。
pub fn open_help(app: &Rc<AppCtx>, ctx: &mut EventCtx) {
    let app2 = app.clone();
    ctx.open_window(
        Window::new("快捷键", 560, 560)
            .icon(crate::svg_icons::window_icon())
            .owned(true)
            .centered(true)
            .min_size(400, 300)
            .single("windfm.help")
            .content(move || help_content(app2)),
    );
}

fn help_content(app: Rc<AppCtx>) -> Element {
    let mut lines = Vec::new();
    {
        let km = app.keymap.borrow();
        for cmd in Command::ALL {
            let chords = km.chords_of(*cmd);
            if !chords.is_empty() {
                lines.push(format!("{:<28}{}", chords.join(" / "), cmd.label()));
            }
        }
    }
    // 一行一个 label 而不是一个多行 label：多行 label 在滚动容器里量出的高度与实际
    // 绘制对不上，内容会被推到中间并裁掉末尾；逐行的高度是确定的，滚动条也才准。
    let mut list = Element::col().width_match().spacing(2);
    for l in lines {
        list = list.child(
            Element::label(l)
                .width_match()
                .font_family("Consolas")
                .font_size(12.5),
        );
    }
    let body = Element::scroll().width_match().height(470).child(list);
    Element::col()
        .fill()
        .padding(20)
        .spacing(12)
        .child(body)
        .child(Element::flex_spacer())
        .child(
            Element::row()
                .width_match()
                .child(Element::flex_spacer())
                .child(
                    Element::button("关闭")
                        .small()
                        .on_click(|ctx| ctx.request_close()),
                ),
        )
}

// 断言里全是 Windows 路径语义（反斜杠作分隔符、盘符根取不出文件名），
// 在类 Unix 上 `Path` 的解析不同，这组用例只在 Windows 上成立。
#[cfg(all(test, windows))]
mod dest_tests {
    use super::{dest_text, DestMode};
    use std::path::Path;

    #[test]
    fn 换目录时_打包保留包名_其余整条替换() {
        let d = Path::new(r"D:\out");
        assert_eq!(
            dest_text(r"D:\a\b\pkg.zip", d, DestMode::FileIn),
            r"D:\out\pkg.zip",
            "打包换目录不该冲掉刚起好的包名"
        );
        assert_eq!(
            dest_text(r"D:\a\b", d, DestMode::Dir),
            r"D:\out",
            "目标是目录时整条替换"
        );
    }

    #[test]
    fn 单项复制_路径拆成目录与新名字() {
        use super::split_transfer_dest;
        use std::ffi::OsStr;
        let none = |_: &Path| false;
        let dirs = |p: &Path| p == Path::new(r"D:\dst\sub");
        let src = OsStr::new("a.txt");
        let p = |s: &str| split_transfer_dest(Path::new(s), s, src, dirs);
        assert_eq!(p(r"D:\dst\a.txt"), (r"D:\dst".into(), None), "没改名");
        assert_eq!(
            p(r"D:\dst\b.txt"),
            (r"D:\dst".into(), Some("b.txt".into())),
            "改名"
        );
        assert_eq!(
            p(r"D:\dst\sub"),
            (r"D:\dst\sub".into(), None),
            "已有目录：放进去"
        );
        assert_eq!(
            split_transfer_dest(Path::new(r"D:\new"), r"D:\new\", src, none),
            (r"D:\new".into(), None),
            "末尾带分隔符：当目录"
        );
        assert_eq!(
            p(r"D:\dst\A.TXT"),
            (r"D:\dst".into(), Some("A.TXT".into())),
            "只改大小写也算改名"
        );
        // 源是目录、目标里已有同名目录：合并，不能套成 dst\sub\sub
        let dir_src = OsStr::new("sub");
        assert_eq!(
            split_transfer_dest(Path::new(r"D:\dst\sub"), r"D:\dst\sub", dir_src, dirs),
            (r"D:\dst".into(), None)
        );
        assert_eq!(
            split_transfer_dest(Path::new(r"D:\"), r"D:\", src, none),
            (r"D:\".into(), None),
            "盘符根"
        );
    }

    #[test]
    fn 单项复制_预选主名() {
        use super::name_selection;
        assert_eq!(
            name_selection(r"D:\x\报告.docx", "报告.docx", false),
            (5, 7)
        );
        assert_eq!(
            name_selection(r"D:\x\src", "src", true),
            (5, 8),
            "目录选整个名字"
        );
        assert_eq!(
            name_selection(r"D:\x\a.b", "a.b", true),
            (5, 8),
            "目录名里的点不是扩展名"
        );
        assert_eq!(
            name_selection(r"D:\x\.gitignore", ".gitignore", false),
            (5, 15)
        );
    }

    #[test]
    fn 打包时正文为空或只是盘符根_退回目录本身() {
        let d = Path::new(r"D:\out");
        assert_eq!(dest_text("   ", d, DestMode::FileIn), r"D:\out");
        // 末段是盘符根，取不出文件名：不该凭空拼出个怪路径
        assert_eq!(dest_text(r"C:\", d, DestMode::FileIn), r"D:\out");
    }
}
