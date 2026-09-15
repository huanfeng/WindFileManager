//! 搜索文件窗口（Alt+F7 / Ctrl+F）：输入词、Enter 搜，结果列出名字 / 所在目录 / 大小，
//! 选中一项 Enter 或点击 → 活动栏跳到它所在目录并把光标放到它上面。
//!
//! 搜索本身在 UI 线程同步做：Everything 毫秒级；没它时遍历当前目录子树，有条目预算
//! （见 `windfm_size::search`），到了就标"不完整"。范围默认当前目录，勾掉即全盘
//! （只有 Everything 能做，否则提示）。

use std::path::PathBuf;
use std::rc::Rc;

use windui::core::EventCtx;
use windui::event::Key;
use windui::prelude::*;

use windfm_core::format::human_size;
use windfm_size::search::{Hit, Source};

use crate::app::AppCtx;

const MAX_HITS: usize = 500;

pub fn open(app: &Rc<AppCtx>, ctx: &mut EventCtx) {
    let app2 = app.clone();
    ctx.open_window(
        Window::new("搜索文件", 720, 520)
            .icon(crate::svg_icons::window_icon())
            .modal(true)
            .resizable(true)
            .centered(true)
            .single("windfm.search")
            .content(move || content(app2)),
    );
}

#[derive(Clone, Debug, PartialEq)]
struct Row {
    idx: usize,
    hit: Hit,
    name: String,
    dir: String,
}

fn run_search(app: &AppCtx, query: &str, in_scope: bool) -> (Vec<Row>, String) {
    let q = query.trim();
    if q.is_empty() {
        return (Vec::new(), "输入文件名的一部分，Enter 搜索".into());
    }
    let pane = app.active_pane();
    let scope: Option<PathBuf> = in_scope.then(|| app.pane(pane).borrow().path.clone());
    let use_ev = app.config.borrow().size_everything;
    let t = std::time::Instant::now();
    // 在工作线程上跑再等它：Everything 那条路要建回信窗并泵消息等回信，放在 UI 线程
    // 会把主窗口的消息队列嵌套泵一遍（期间再按 Enter 就重入）；工作线程泵的是它自己的
    // 空队列。等待有上限（Everything 5 秒超时、遍历 20 万条预算）。
    let r = std::thread::scope(|s| {
        s.spawn(|| windfm_size::search::search(scope.as_deref(), q, MAX_HITS, use_ev))
            .join()
            .unwrap_or_else(|_| windfm_size::search::SearchResult {
                hits: Vec::new(),
                source: Source::Walk,
                truncated: false,
            })
    });
    let rows: Vec<Row> = r
        .hits
        .into_iter()
        .enumerate()
        .map(|(idx, h)| Row {
            idx,
            name: h
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| h.path.display().to_string()),
            dir: h
                .path
                .parent()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            hit: h,
        })
        .collect();
    let src = match r.source {
        Source::Everything => "Everything",
        Source::Walk => "遍历",
    };
    let mut status = format!("{} 项  · {src}  · {:.0?}", rows.len(), t.elapsed());
    if r.truncated {
        status.push_str("  · 结果不完整，换个更具体的词");
    }
    if scope.is_none() && r.source == Source::Walk {
        status = "全盘搜索需要 Everything 正在运行；勾上「只在当前目录」改为遍历".into();
    }
    (rows, status)
}

fn go_to(app: &Rc<AppCtx>, ctx: &mut EventCtx, row: &Row) {
    let pane = app.active_pane();
    let Some(parent) = row.hit.path.parent() else {
        return;
    };
    app.navigate(pane, parent.to_path_buf(), Some(row.name.clone()), true);
    ctx.request_close();
}

fn content(app: Rc<AppCtx>) -> Element {
    // 面板上已经打了快速搜索的字再按 Ctrl+F：把那几个字带进来直接搜子树，
    // "当前目录里没有、那就往下找"一气呵成。
    let initial = app.pane(app.active_pane()).borrow().quick_search.clone();
    let query = signal(initial.clone());
    let in_scope = signal(true);
    let rows: Signal<Vec<Row>> = signal(Vec::new());
    let status =
        signal("输入文件名的一部分，Enter 搜索；空格分词、Everything 语法可用".to_string());
    let sel = signal(0usize);
    // 上次搜过的词 + 范围：Enter 时没变且有结果 → 打开选中项，否则重搜
    let last = signal((String::new(), true));
    if !initial.trim().is_empty() {
        let (r, st) = run_search(&app, &initial, true);
        rows.set(r);
        status.set(st);
        last.set((initial, true));
    }

    let cur_dir = app
        .pane(app.active_pane())
        .borrow()
        .path
        .display()
        .to_string();

    let app_s = app.clone();
    let do_search = move |ctx: &mut EventCtx| {
        let q = query.get();
        let scope = in_scope.get();
        let (r, st) = run_search(&app_s, &q, scope);
        sel.set(0);
        rows.set(r);
        status.set(st);
        last.set((q, scope));
        ctx.mark_layout_dirty();
        ctx.mark_dirty_all();
    };
    let search_enter = do_search.clone();
    let app_nav = app.clone();
    let input = Element::text_input(query, "文件名的一部分…")
        .width_match()
        .autofocus()
        .on_submit(move |ctx| {
            let same = last.get() == (query.get(), in_scope.get());
            if same && rows.with(|v| !v.is_empty()) {
                let r = rows.with(|v| v.get(sel.get().min(v.len() - 1)).cloned());
                if let Some(r) = r {
                    go_to(&app_nav, ctx, &r);
                }
            } else {
                search_enter(ctx);
            }
        })
        .on_nav_key(move |_ctx, ev| match ev.key {
            Key::Down => {
                let n = rows.with(|v| v.len());
                if n > 0 {
                    sel.set((sel.get() + 1).min(n - 1));
                }
                true
            }
            Key::Up => {
                sel.set(sel.get().saturating_sub(1));
                true
            }
            _ => false,
        });
    let search_btn = do_search.clone();
    let top = Element::row()
        .width_match()
        .spacing(8)
        .cross(Align::Center)
        .child(input.weight(1.0))
        .child(
            Element::button("搜索")
                .small()
                .on_click(move |ctx| search_btn(ctx)),
        );
    let scope_row = Element::row()
        .width_match()
        .spacing(8)
        .cross(Align::Center)
        .child(Element::checkbox("只在当前目录及子目录", in_scope))
        .child(
            Element::label(cur_dir)
                .weight(1.0)
                .max_lines(1)
                .font_size(12.0)
                .fg_role(Role::TextMuted),
        );
    let app_rows = app.clone();
    let list = Element::list_signal(
        rows,
        |r| r.hit.path.display().to_string(),
        move |r| row(&app_rows, sel, r),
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
        .child(top)
        .child(scope_row)
        .child(list)
        .child(
            Element::label_signal(status)
                .width_match()
                .font_size(12.0)
                .fg_role(Role::TextMuted),
        )
}

fn row(app: &Rc<AppCtx>, sel: Signal<usize>, r: Row) -> Element {
    let th = windui::theme::current();
    let accent = th.palette.accent;
    let idx = r.idx;
    let app2 = app.clone();
    let r2 = r.clone();
    let size = if r.hit.is_dir {
        "<DIR>".to_string()
    } else {
        human_size(r.hit.size)
    };
    let icon = if r.hit.is_dir { "folder" } else { "file" };
    let content = Element::row()
        .width_match()
        .height(30)
        .padding_edges(Insets::new(10, 0, 22, 0))
        .spacing(10)
        .cross(Align::Center)
        .child(
            Element::image_svg(crate::svg_icons::svg(icon).unwrap_or("").as_bytes(), None)
                .size(16, 16),
        )
        .child(Element::label(r.name.clone()).max_lines(1))
        .child(
            Element::label(r.dir.clone())
                .weight(1.0)
                .max_lines(1)
                .font_size(12.0)
                .fg_role(Role::TextSubtle),
        )
        .child(
            Element::label(size)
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
        .on_click(move |ctx| go_to(&app2, ctx, &r2))
        .child(highlight)
        .child(content)
}
