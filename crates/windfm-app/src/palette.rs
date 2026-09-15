//! 命令面板（Ctrl+Shift+P）：像 VS Code 那样打几个字就能执行任何命令 / 外部工具 / 常用目录。
//!
//! 每条内部功能都是一个 `Command`（稳定 id + 显示名 + TC 别名），这里把它们、`[[tools]]`
//! 与常用目录放进同一张表按输入过滤。执行走 `PendingUi`：面板是独立窗口，它的 `ctx`
//! 不能用来在主窗上弹菜单 / 提示，记下要做的事、关窗，下一帧由主窗执行。

use std::rc::Rc;

use windui::core::EventCtx;
use windui::event::Key;
use windui::prelude::*;

use windfm_core::Command;

use crate::app::{AppCtx, PendingUi};

#[derive(Clone, Debug, PartialEq)]
enum Action {
    Command(Command),
    Tool(String),
    HotDir(String),
}

#[derive(Clone, Debug, PartialEq)]
struct Entry {
    label: String,
    /// 灰字：命令 id / 工具 id / 目录路径。
    hint: String,
    shortcut: String,
    action: Action,
}

/// 全部候选（打开面板时现建：工具与常用目录随配置变）。
fn all_entries(app: &AppCtx) -> Vec<Entry> {
    let km = app.keymap.borrow();
    let mut v: Vec<Entry> = Command::ALL
        .iter()
        .filter(|c| **c != Command::CommandPalette)
        .map(|&c| Entry {
            label: c.label().to_string(),
            hint: c.id().to_string(),
            shortcut: km.chords_of(c).first().cloned().unwrap_or_default(),
            action: Action::Command(c),
        })
        .collect();
    for t in &app.config.borrow().tools {
        let title = if t.title.is_empty() {
            t.id.clone()
        } else {
            t.title.clone()
        };
        v.push(Entry {
            label: format!("工具：{title}"),
            hint: t.exe.clone(),
            shortcut: km
                .chords_of_tool(&t.id)
                .first()
                .cloned()
                .unwrap_or_default(),
            action: Action::Tool(t.id.clone()),
        });
    }
    for h in app.hotdirs.borrow().iter() {
        let title = if h.title.is_empty() {
            h.path.clone()
        } else {
            h.title.clone()
        };
        v.push(Entry {
            label: format!("目录：{title}"),
            hint: h.path.clone(),
            shortcut: String::new(),
            action: Action::HotDir(h.path.clone()),
        });
    }
    v
}

/// 过滤：空查询给全部；否则按"每个空格分开的词都出现在 名字 / id 里"匹配，
/// 名字前缀命中的排前面。
fn filter(all: &[Entry], query: &str) -> Vec<Entry> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return all.to_vec();
    }
    let words: Vec<&str> = q.split_whitespace().collect();
    let mut scored: Vec<(u8, &Entry)> = all
        .iter()
        .filter_map(|e| {
            let label = e.label.to_lowercase();
            let hint = e.hint.to_lowercase();
            let all_hit = words.iter().all(|w| label.contains(w) || hint.contains(w));
            if !all_hit {
                return None;
            }
            let score = if label.starts_with(words[0]) {
                0
            } else if label.contains(words[0]) {
                1
            } else {
                2
            };
            Some((score, e))
        })
        .collect();
    scored.sort_by_key(|(s, _)| *s);
    scored.into_iter().map(|(_, e)| e.clone()).collect()
}

const MAX_ROWS: usize = 40;

pub fn open(app: &Rc<AppCtx>, ctx: &mut EventCtx) {
    let app2 = app.clone();
    ctx.open_window(
        Window::new("命令面板", 600, 460)
            .icon(crate::svg_icons::window_icon())
            .modal(true)
            .resizable(false)
            .centered(true)
            .single("windfm.palette")
            .content(move || content(app2)),
    );
}

fn run(app: &Rc<AppCtx>, ctx: &mut EventCtx, e: &Entry) {
    let pane = app.active_pane();
    match &e.action {
        Action::Command(c) => {
            app.pending_ui
                .borrow_mut()
                .push(PendingUi::Command(*c, pane));
        }
        Action::Tool(id) => {
            app.pending_ui
                .borrow_mut()
                .push(PendingUi::Tool(id.clone(), pane));
        }
        Action::HotDir(path) => {
            let p = crate::commands::expand_path(path, &app.pane(pane).borrow().path);
            app.navigate(pane, p, None, true);
        }
    }
    ctx.request_close();
}

fn content(app: Rc<AppCtx>) -> Element {
    let all = Rc::new(all_entries(&app));
    let query = signal(String::new());
    let sel = signal(0usize);
    let all_f = all.clone();
    let rows: Signal<Vec<Entry>> = query.map(move |q| {
        let mut v = filter(&all_f, q);
        v.truncate(MAX_ROWS);
        v
    });
    let count = rows.map(|v| {
        if v.is_empty() {
            "没有匹配的命令".to_string()
        } else {
            format!("{} 项  ↑↓ 选择，Enter 执行，Esc 关闭", v.len())
        }
    });

    let app_nav = app.clone();
    let rows_nav = rows;
    let input = Element::text_input(query, "输入命令名、id 或工具 / 目录名…")
        .width_match()
        .autofocus()
        .on_nav_key(move |ctx, ev| match ev.key {
            Key::Down => {
                let n = rows_nav.with(|v| v.len());
                if n > 0 {
                    sel.set((sel.get() + 1).min(n - 1));
                }
                true
            }
            Key::Up => {
                sel.set(sel.get().saturating_sub(1));
                true
            }
            Key::Enter => {
                // 查询变短后 sel 可能越界：钳到末尾再取，别静默无反应
                let e = rows_nav.with(|v| {
                    let i = sel.get().min(v.len().saturating_sub(1));
                    sel.set(i);
                    v.get(i).cloned()
                });
                if let Some(e) = e {
                    run(&app_nav, ctx, &e);
                }
                true
            }
            _ => false,
        });
    // 查询变了选中回到第一项：用派生信号的副作用不合适，改为每次重建列表时读 sel 并钳制
    let app_rows = app.clone();
    let list = Element::list_signal(
        rows,
        |e| e.label.clone(),
        move |e| row(&app_rows, sel, rows, e),
    )
    .fill()
    .weight(1.0)
    .bg_role(Role::Surface)
    .border_role(Role::Divider, 1)
    .corner(6.0);
    Element::col()
        .fill()
        .padding(14)
        .spacing(8)
        .child(input)
        .child(list)
        .child(
            Element::label_signal(count)
                .width_match()
                .font_size(12.0)
                .fg_role(Role::TextMuted),
        )
}

fn row(app: &Rc<AppCtx>, sel: Signal<usize>, rows: Signal<Vec<Entry>>, e: Entry) -> Element {
    let th = windui::theme::current();
    let accent = th.palette.accent;
    let label = e.label.clone();
    let (idx, n) = rows.with(|v| (v.iter().position(|x| *x == e).unwrap_or(0), v.len()));
    // 列表重建时顺手把越界的选中拉回来（高亮不至于消失）
    if idx == 0 && sel.get() >= n {
        sel.set(0);
    }
    let app2 = app.clone();
    let e2 = e.clone();
    // 右侧多留一点：滚动条压在列表右缘上，快捷键文字别顶到它下面
    let content = Element::row()
        .width_match()
        .height(30)
        .padding_edges(Insets::new(10, 0, 22, 0))
        .spacing(10)
        .cross(Align::Center)
        .child(Element::label(label).max_lines(1))
        .child(
            Element::label(e.hint.clone())
                .weight(1.0)
                .max_lines(1)
                .font_size(12.0)
                .fg_role(Role::TextSubtle),
        )
        .child(
            Element::label(e.shortcut.clone())
                .font_size(12.0)
                .fg_role(Role::TextMuted),
        );
    let highlight = Element::row()
        .width_match()
        .height(30)
        .bg(accent.scale_alpha(0.16))
        .corner(4.0)
        .visible_when(move || sel.get() == idx);
    Element::stack()
        .width_match()
        .height(30)
        .margin_xy(4, 0)
        .clickable()
        .focusable(false)
        .on_click(move |ctx| run(&app2, ctx, &e2))
        .child(highlight)
        .child(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(label: &str, hint: &str) -> Entry {
        Entry {
            label: label.into(),
            hint: hint.into(),
            shortcut: String::new(),
            action: Action::Command(Command::Copy),
        }
    }

    #[test]
    fn 过滤_空查询全给_多词与_不分大小写_前缀优先() {
        let all = vec![
            e("复制", "copy"),
            e("复制文件名", "copy_names"),
            e("工具：Copy Tool", "C:/tools/CopyTool.exe"),
            e("移动", "move"),
        ];
        assert_eq!(filter(&all, "  ").len(), 4);
        let r = filter(&all, "COPY");
        let labels: Vec<&str> = r.iter().map(|x| x.label.as_str()).collect();
        assert_eq!(labels.len(), 3, "标签或提示里含 copy 的都算");
        assert_eq!(
            labels,
            vec!["工具：Copy Tool", "复制", "复制文件名"],
            "标签里命中的排在只在提示（id / 路径）里命中的前面，其余保持原序"
        );
        let r = filter(&all, "copy names");
        assert_eq!(r.len(), 1, "每个词都得出现");
        assert_eq!(r[0].label, "复制文件名");
        assert!(filter(&all, "zzz").is_empty());
        let r = filter(&all, "复制");
        assert_eq!(r[0].label, "复制", "名字前缀命中排在前");
    }
}
