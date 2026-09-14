//! 界面树：工具栏、两个面板（可拖分栏）、任务条、功能键栏、对话框。
//!
//! 除两个面板正文外，所有按钮与输入框都 `focusable(false)`：Tab 焦点环因此只剩
//! 左右两个面板，Tab 就是"切换活动栏"——TC 的手感。

use std::rc::Rc;

use windui::core::EventCtx;
use windui::prelude::*;
use windui::ui::split::{SplitHandle, SplitOpts};

use windfm_core::Command;
use windfm_ops::Decision;

use crate::app::AppCtx;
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
            pane_area(app.clone(), 1)
                .weight_when(move || if single.get() { 1.0 } else { 1.0 - ratio.get() })
                .visible_when(move || !single.get() || app_r.active.get() == 1),
        );
    let _ = app_h;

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
        .margin_xy(4, 0)
        .bg_role(Role::Surface)
        .border_role(Role::Border, 1)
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

    let main = Element::col()
        .fill()
        .bg_role(Role::Bg)
        .child(menubar::menu_bar(app.clone()))
        .child(toolbar(app.clone()))
        .child(workspace.weight(1.0))
        .child(job_bar(app.clone()))
        .child(fkey_bar(app.clone()));

    Element::stack()
        .fill()
        .bg_role(Role::Bg)
        .child(main)
        .child(input_dialog(app.clone()))
        .child(confirm_dialog(app.clone()))
        .child(conflict_dialog(app.clone()))
        .child(help_dialog(app.clone()))
        .child(crate::settings::settings_dialog(app.clone()))
        .child(about_dialog(app))
}

/// 不进 Tab 焦点环的小按钮。
fn tool_button(label: &str, tip: &str) -> Element {
    Element::button(label.to_string())
        .small()
        .outline()
        .neutral()
        .focusable(false)
        .tooltip(tip)
}

fn cmd_button(app: &Rc<AppCtx>, label: &str, cmd: Command) -> Element {
    let app2 = app.clone();
    let tip = {
        let km = app.keymap.borrow();
        let chords = km.chords_of(cmd);
        if chords.is_empty() {
            cmd.label().to_string()
        } else {
            format!("{}  {}", cmd.label(), chords.join(" / "))
        }
    };
    tool_button(label, &tip).on_click(move |ctx| {
        let pane = app2.active_pane();
        commands::dispatch(&app2, ctx, cmd, pane);
    })
}

/// 工具栏：内容来自 `toolbar.toml`（缺省内置一套），重新加载配置时整条重建。
fn toolbar(app: Rc<AppCtx>) -> Element {
    let items_sig = app.toolbar;
    Element::row()
        .width_match()
        .height(38)
        .padding_xy(8, 4)
        .cross(Align::Center)
        .bg_role(Role::Surface)
        .border_edges(Edges::BOTTOM)
        .child(
            Element::host_signal(
                items_sig,
                move |items: Vec<windfm_core::config::ToolbarItem>| {
                    let mut row = Element::row().width_match().spacing(4).cross(Align::Center);
                    for it in items {
                        row = row.child(toolbar_item(&app, &it));
                    }
                    row
                },
            )
            .weight(1.0),
        )
}

fn toolbar_item(app: &Rc<AppCtx>, it: &windfm_core::config::ToolbarItem) -> Element {
    match it.kind.as_str() {
        "separator" => Element::divider().width(1).height(20),
        "spacer" => Element::flex_spacer(),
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
            tool_button(&label, &tip).on_click(move |ctx| {
                commands::run_tool_by_id(&app2, ctx, &id, app2.active_pane());
            })
        }
        _ => match Command::from_id(&it.id) {
            Some(cmd) => {
                let label = if it.label.is_empty() {
                    cmd.label()
                } else {
                    it.label.as_str()
                };
                let mut b = cmd_button(app, label, cmd);
                if !it.tooltip.is_empty() {
                    b = b.tooltip(it.tooltip.clone());
                }
                b
            }
            None => tool_button(&format!("?{}", it.id), "toolbar.toml 里无法识别的命令"),
        },
    }
}

fn pane_area(app: Rc<AppCtx>, idx: usize) -> Element {
    let qv = app.quick_view;
    let app_a = app.clone();
    let app_b = app.clone();
    let panel = pane_column(app.clone(), idx)
        .visible_when(move || !(qv.get() && app_a.active.get() != idx));
    let preview = preview_column(app).visible_when(move || qv.get() && app_b.active.get() != idx);
    Element::stack().fill().child(panel).child(preview)
}

fn preview_column(app: Rc<AppCtx>) -> Element {
    Element::col()
        .fill()
        .bg_role(Role::Surface)
        .border_role(Role::Border, 1)
        .child(
            Element::list_signal(app.preview, |_p| 0usize, preview::build)
                .fill()
                .weight(1.0),
        )
}

fn pane_column(app: Rc<AppCtx>, idx: usize) -> Element {
    let status = app.status[idx];
    let address = menubar::breadcrumb(app.clone(), idx);

    let header = Element::leaf()
        .widget(Header::new(app.clone(), idx))
        .width_match();
    let body = Element::scroll()
        .fill()
        .weight(1.0)
        .bg_role(Role::Surface)
        .child(
            Element::leaf()
                .widget(Body::new(app.clone(), idx))
                .width_match()
                .reactive(),
        );

    let app_drop = app.clone();
    Element::col()
        .fill()
        .spacing(0)
        .on_drop_files(move |ctx, paths| commands::drop_external(&app_drop, ctx, idx, paths))
        .child(drive_bar(app.clone(), idx))
        .child(address)
        .child(tab_strip(app.clone(), idx))
        .child(
            Element::col()
                .fill()
                .weight(1.0)
                .margin_xy(4, 0)
                .border_role(Role::Border, 1)
                .child(header)
                .child(body),
        )
        .child(
            Element::label_signal(status)
                .width_match()
                .height(22)
                .padding_xy(8, 0)
                .font_size(12.0)
                .fg_role(Role::TextMuted),
        )
}

/// 标签条：只有一个标签时隐藏（TC 的默认行为）。点标签切换，"+" 新开，"×" 关当前。
fn tab_strip(app: Rc<AppCtx>, idx: usize) -> Element {
    let labels = app.tab_labels[idx];
    let app_row = app.clone();
    let app_new = app.clone();
    let app_close = app.clone();
    Element::row()
        .width_match()
        .height(28)
        .padding_xy(4, 2)
        .spacing(2)
        .cross(Align::Center)
        .visible_when(move || labels.with(|v| v.first().map(|l| l.len() > 1).unwrap_or(false)))
        .child(
            Element::host_signal(labels, move |list: Vec<crate::app::TabLabel>| {
                let mut row = Element::row().spacing(2).cross(Align::Center);
                for (k, l) in list.into_iter().enumerate() {
                    let app2 = app_row.clone();
                    let mut b = Element::button(l.title)
                        .small()
                        .focusable(false)
                        .on_click(move |_ctx| app2.switch_tab(idx, k));
                    b = if l.active {
                        b.outline()
                    } else {
                        b.outline_soft().neutral()
                    };
                    row = row.child(b);
                }
                row
            })
            .weight(1.0),
        )
        .child(tool_button("+", "新建标签（Ctrl+T）").on_click(move |_| app_new.new_tab(idx, None)))
        .child(tool_button("×", "关闭标签（Ctrl+W）").on_click(move |_| app_close.close_tab(idx)))
}

fn drive_bar(app: Rc<AppCtx>, idx: usize) -> Element {
    let mut row = Element::row()
        .width_match()
        .height(30)
        .padding_xy(4, 3)
        .spacing(3)
        .cross(Align::Center);
    let drives = app.drives.borrow().clone();
    for d in drives {
        let app2 = app.clone();
        let path = d.path.clone();
        let tip = if d.total > 0 {
            format!(
                "{}  可用 {} / {}",
                d.display(),
                windfm_core::format::human_size(d.free),
                windfm_core::format::human_size(d.total)
            )
        } else {
            d.display()
        };
        row = row.child(tool_button(&d.short, &tip).on_click(move |_ctx| {
            app2.navigate(idx, path.clone(), None, true);
        }));
    }
    let app3 = app.clone();
    row = row
        .child(Element::flex_spacer())
        .child(tool_button("▾", "选择驱动器").on_click(move |ctx| {
            commands::dispatch(&app3, ctx, Command::DriveMenu, idx);
        }));
    row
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
        .border_edges(Edges::TOP)
        .visible_signal(visible)
        .child(
            Element::label_signal(job_text)
                .weight(1.0)
                .font_size(12.0)
                .max_lines(1),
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
        .child(tool_button("取消", "取消当前任务").on_click(move |_ctx| {
            if let Some(id) = app2.job.current.get() {
                app2.engine.cancel(id);
            }
        }))
}

fn fkey_bar(app: Rc<AppCtx>) -> Element {
    let items = [
        ("F2 重命名", Command::Rename),
        ("F3 查看", Command::View),
        ("F4 编辑", Command::Edit),
        ("F5 复制", Command::Copy),
        ("F6 移动", Command::Move),
        ("F7 新建目录", Command::MkDir),
        ("F8 删除", Command::Delete),
        ("Alt+F4 退出", Command::Quit),
    ];
    let mut row = Element::row()
        .width_match()
        .height(34)
        .padding_xy(6, 4)
        .spacing(4)
        .cross(Align::Center)
        .bg_role(Role::Surface)
        .border_edges(Edges::TOP);
    for (label, cmd) in items {
        let app2 = app.clone();
        row = row.child(
            Element::button(label)
                .small()
                .outline()
                .neutral()
                .focusable(false)
                .weight(1.0)
                .on_click(move |ctx| {
                    let pane = app2.active_pane();
                    commands::dispatch(&app2, ctx, cmd, pane);
                }),
        );
    }
    row
}

/// 对话框面板：自建而不用 `dialog_panel`，因为后者的标题栏 × 是模态里第一个可聚焦
/// 节点，模态打开时焦点会落到它上面而不是输入框。这里没有 ×，Esc 与遮罩外点击照常关闭。
fn dialog_box(
    show: Signal<bool>,
    width: i32,
    title: &str,
    body: Element,
    footer: Element,
) -> Element {
    let mut col = Element::col()
        .width(width)
        .padding(20)
        .spacing(12)
        .bg_role(Role::Surface)
        .border_role(Role::Border, 1)
        .corner(10.0);
    if !title.is_empty() {
        col = col.child(
            Element::label(title.to_string())
                .font_size(15.0)
                .width_match(),
        );
    }
    Element::dialog(show, col.child(body).child(footer))
}

fn dialog_footer(
    cancel: impl FnMut(&mut EventCtx) + 'static,
    ok_label: &str,
    ok: impl FnMut(&mut EventCtx) + 'static,
) -> Element {
    Element::row()
        .width_match()
        .spacing(8)
        .child(Element::flex_spacer())
        .child(
            Element::button("取消")
                .small()
                .outline()
                .neutral()
                .on_click(cancel),
        )
        .child(Element::button(ok_label.to_string()).small().on_click(ok))
}

fn input_dialog(app: Rc<AppCtx>) -> Element {
    let d = &app.dialogs;
    let show = d.input_show;
    let title = d.input_title;
    let hint = d.input_hint;
    let text = d.input_text;
    let app_ok = app.clone();
    let app_ok2 = app.clone();
    let body = Element::col()
        .width_match()
        .spacing(8)
        .child(
            Element::label_signal(hint)
                .width_match()
                .fg_role(Role::TextMuted),
        )
        .child(
            Element::text_input(text, "")
                .width_match()
                .on_submit(move |ctx| commands::input_ok(&app_ok, ctx)),
        );
    dialog_box(
        show,
        440,
        "",
        Element::col()
            .width_match()
            .spacing(6)
            .child(Element::label_signal(title).font_size(15.0).width_match())
            .child(body),
        dialog_footer(
            move |_| show.set(false),
            "确定",
            move |ctx| commands::input_ok(&app_ok2, ctx),
        ),
    )
}

fn confirm_dialog(app: Rc<AppCtx>) -> Element {
    let d = &app.dialogs;
    let show = d.confirm_show;
    let title = d.confirm_title;
    let text = d.confirm_text;
    let app_ok = app.clone();
    dialog_box(
        show,
        420,
        "",
        Element::col()
            .width_match()
            .spacing(8)
            .child(Element::label_signal(title).font_size(15.0).width_match())
            .child(Element::label_signal(text).width_match()),
        Element::row()
            .width_match()
            .spacing(8)
            .child(Element::flex_spacer())
            .child(
                Element::button("取消")
                    .small()
                    .outline()
                    .neutral()
                    // 退出焦点环：模态打开时焦点落到"删除"上，Enter 即确认、Esc 取消。
                    .focusable(false)
                    .on_click(move |_| show.set(false)),
            )
            .child(
                Element::button("删除")
                    .small()
                    .danger()
                    .on_click(move |ctx| commands::confirm_ok(&app_ok, ctx)),
            ),
    )
}

fn conflict_dialog(app: Rc<AppCtx>) -> Element {
    let d = &app.dialogs;
    let show = d.conflict_show;
    let text = d.conflict_text;
    let mk = |label: &str, decision: Decision, all: bool, app: &Rc<AppCtx>| {
        let app2 = app.clone();
        let mut b = Element::button(label.to_string())
            .small()
            .on_click(move |_| commands::conflict_reply(&app2, decision, all));
        if decision != Decision::Overwrite || all {
            b = b.outline().neutral();
        }
        b
    };
    dialog_box(
        show,
        520,
        "目标已存在",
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

fn about_dialog(app: Rc<AppCtx>) -> Element {
    let show = app.dialogs.about_show;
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
        .child(Element::label("MPL-2.0").fg_role(Role::TextMuted));
    dialog_box(
        show,
        460,
        "关于",
        body,
        Element::row()
            .width_match()
            .child(Element::flex_spacer())
            .child(
                Element::button("关闭")
                    .small()
                    .on_click(move |_| show.set(false)),
            ),
    )
}

fn help_dialog(app: Rc<AppCtx>) -> Element {
    let show = app.dialogs.help_show;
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
    let body = Element::scroll().width_match().height(420).child(
        Element::label(lines.join("\n"))
            .width_match()
            .font_family("Consolas")
            .font_size(12.5),
    );
    dialog_box(
        show,
        560,
        "快捷键",
        body,
        Element::row()
            .width_match()
            .child(Element::flex_spacer())
            .child(
                Element::button("关闭")
                    .small()
                    .on_click(move |_| show.set(false)),
            ),
    )
}
