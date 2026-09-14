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

    let main = Element::col()
        .fill()
        .bg_role(Role::Bg)
        .child(toolbar(app.clone()))
        .child(panes.weight(1.0))
        .child(job_bar(app.clone()))
        .child(fkey_bar(app.clone()));

    Element::stack()
        .fill()
        .bg_role(Role::Bg)
        .child(main)
        .child(input_dialog(app.clone()))
        .child(confirm_dialog(app.clone()))
        .child(conflict_dialog(app.clone()))
        .child(help_dialog(app))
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

fn toolbar(app: Rc<AppCtx>) -> Element {
    Element::row()
        .width_match()
        .height(38)
        .padding_xy(8, 4)
        .spacing(4)
        .cross(Align::Center)
        .bg_role(Role::Surface)
        .border_edges(Edges::BOTTOM)
        .child(cmd_button(&app, "←", Command::Back))
        .child(cmd_button(&app, "→", Command::Forward))
        .child(cmd_button(&app, "↑", Command::Up))
        .child(cmd_button(&app, "⟳", Command::Refresh))
        .child(Element::divider().width(1).height(20))
        .child(cmd_button(&app, "跳转", Command::GoTo))
        .child(cmd_button(&app, "常用", Command::HotDirs))
        .child(cmd_button(&app, "隐藏文件", Command::ToggleHidden))
        .child(cmd_button(&app, "预览", Command::QuickView))
        .child(cmd_button(&app, "单栏", Command::TogglePaneLayout))
        .child(cmd_button(&app, "终端", Command::OpenTerminal))
        .child(Element::flex_spacer())
        .child(cmd_button(&app, "?", Command::Help))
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
    let addr = app.addr[idx];
    let status = app.status[idx];
    let app_go = app.clone();
    let address = Element::text_input(addr, "路径")
        .width_match()
        .focusable(false)
        .on_submit(move |ctx| {
            let text = addr.get();
            commands::go_to_text(&app_go, ctx, idx, &text);
        });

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

    Element::col()
        .fill()
        .spacing(0)
        .child(drive_bar(app.clone(), idx))
        .child(address.margin_xy(4, 2))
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
        .child(Element::progress(job_progress).width(220))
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
