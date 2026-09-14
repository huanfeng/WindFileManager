//! 命令分发：快捷键、菜单、工具栏、对话框确定按钮最终都到这里。

use std::path::PathBuf;
use std::rc::Rc;

use windui::core::EventCtx;
use windui::event::MenuItem;
use windui::geometry::Point;

use windfm_core::format::human_size;
use windfm_core::{Command, EntryKind, HotDir};
use windfm_ops::{Decision, JobKind, JobSpec};

use crate::app::{AppCtx, ConfirmKind, InputKind};

/// 执行命令。返回是否消费了触发它的按键（`SwitchPane` 刻意返回 false，让宿主的
/// Tab 焦点导航把焦点真正移到另一栏）。
pub fn dispatch(app: &Rc<AppCtx>, ctx: &mut EventCtx, cmd: Command, pane: usize) -> bool {
    let other = AppCtx::other(pane);
    match cmd {
        Command::Enter => activate(app, ctx, pane),
        Command::Up => go_up(app, pane),
        Command::Back => {
            let target = {
                let mut p = app.pane(pane).borrow_mut();
                let cur = p.path.clone();
                p.history.go_back(cur)
            };
            if let Some(t) = target {
                app.navigate(pane, t, None, false);
            }
        }
        Command::Forward => {
            let target = {
                let mut p = app.pane(pane).borrow_mut();
                let cur = p.path.clone();
                p.history.go_forward(cur)
            };
            if let Some(t) = target {
                app.navigate(pane, t, None, false);
            }
        }
        Command::Root => {
            let root = {
                let p = app.pane(pane).borrow();
                p.path.ancestors().last().map(|r| r.to_path_buf())
            };
            if let Some(r) = root {
                app.navigate(pane, r, None, true);
            }
        }
        Command::Refresh => app.refresh(pane),
        Command::SwapPanes => {
            let a = app.pane(0).borrow().path.clone();
            let b = app.pane(1).borrow().path.clone();
            app.navigate(0, b, None, true);
            app.navigate(1, a, None, true);
        }
        Command::TargetEqualSource => {
            let p = app.pane(pane).borrow().path.clone();
            app.navigate(other, p, None, true);
        }
        Command::OpenInOtherPane => {
            let target = {
                let p = app.pane(pane).borrow();
                match p.cursor_entry() {
                    Some(e) if e.is_parent() => p.path.parent().map(|x| x.to_path_buf()),
                    Some(e) if e.is_dir_like() => Some(p.path.join(&e.name)),
                    _ => Some(p.path.clone()),
                }
            };
            if let Some(t) = target {
                app.navigate(other, t, None, true);
            }
        }
        Command::SwitchPane => {
            app.active.set(other);
            ctx.mark_dirty_all();
            return false;
        }
        Command::DriveMenu => drive_menu(app, ctx, pane),
        Command::DriveMenuLeft => drive_menu(app, ctx, 0),
        Command::DriveMenuRight => drive_menu(app, ctx, 1),
        Command::HotDirs => hotdirs_menu(app, ctx, pane),
        Command::GoTo => {
            let cur = app.pane(pane).borrow().path.to_string_lossy().into_owned();
            app.dialogs
                .open_input(InputKind::GoTo, "跳转到路径", "输入目录路径：", &cur);
        }
        Command::HistoryMenu => history_menu(app, ctx, pane),
        Command::TogglePaneLayout => {
            let v = !app.single_layout.get();
            app.single_layout.set(v);
            ctx.mark_layout_dirty();
            ctx.mark_dirty_all();
        }
        Command::TabNew | Command::TabClose | Command::TabNext | Command::TabPrev => {
            ctx.toast("标签页将在后续版本提供");
        }
        Command::Mark => {
            let mut p = app.pane(pane).borrow_mut();
            let entries = std::mem::take(&mut p.entries);
            if let Some(e) = entries.get(p.sel.cursor) {
                p.sel.toggle(e);
            }
            p.entries = entries;
        }
        Command::MarkNext => {
            let mut p = app.pane(pane).borrow_mut();
            let entries = std::mem::take(&mut p.entries);
            if let Some(e) = entries.get(p.sel.cursor) {
                p.sel.toggle(e);
            }
            if p.sel.cursor + 1 < entries.len() {
                p.sel.cursor += 1;
                p.ensure_visible = true;
            }
            p.entries = entries;
        }
        Command::MarkAndCalcSize => {
            let dir_name = {
                let mut p = app.pane(pane).borrow_mut();
                let entries = std::mem::take(&mut p.entries);
                let mut dir = None;
                if let Some(e) = entries.get(p.sel.cursor) {
                    p.sel.toggle(e);
                    if e.kind == EntryKind::Dir {
                        dir = Some(e.name.clone());
                    }
                }
                p.entries = entries;
                dir
            };
            if let Some(n) = dir_name {
                app.calc_size(pane, &n);
            }
        }
        Command::MarkAll => {
            let mut p = app.pane(pane).borrow_mut();
            let entries = std::mem::take(&mut p.entries);
            p.sel.mark_all(&entries);
            p.entries = entries;
        }
        Command::UnmarkAll => app.pane(pane).borrow_mut().sel.clear(),
        Command::InvertMark => {
            let mut p = app.pane(pane).borrow_mut();
            let entries = std::mem::take(&mut p.entries);
            p.sel.invert(&entries);
            p.entries = entries;
        }
        Command::MarkSameExt => {
            let mut p = app.pane(pane).borrow_mut();
            let entries = std::mem::take(&mut p.entries);
            if let Some(cur) = entries.get(p.sel.cursor) {
                let ext = cur.ext().to_lowercase();
                let is_dir = cur.is_dir_like();
                for e in &entries {
                    if e.is_dir_like() == is_dir && e.ext().to_lowercase() == ext {
                        p.sel.set(e, true);
                    }
                }
            }
            p.entries = entries;
        }
        Command::CalcAllSizes => {
            let names: Vec<String> = app
                .pane(pane)
                .borrow()
                .entries
                .iter()
                .filter(|e| e.kind == EntryKind::Dir)
                .map(|e| e.name.clone())
                .collect();
            for n in names {
                app.calc_size(pane, &n);
            }
        }
        Command::Copy | Command::Move => {
            let targets = app.pane(pane).borrow().target_paths();
            if targets.is_empty() {
                ctx.toast("没有可操作的文件");
                return true;
            }
            let dest = app.pane(other).borrow().path.to_string_lossy().into_owned();
            let (kind, title) = if cmd == Command::Copy {
                (InputKind::Copy, "复制")
            } else {
                (InputKind::Move, "移动")
            };
            let hint = format!("{title} {} 项到：", targets.len());
            if app.config.borrow().confirm_copy {
                app.dialogs.open_input(kind, title, &hint, &dest);
            } else {
                submit_transfer(app, ctx, cmd == Command::Copy, targets, PathBuf::from(dest));
            }
        }
        Command::Delete | Command::DeletePermanent => {
            let targets = app.pane(pane).borrow().target_paths();
            if targets.is_empty() {
                ctx.toast("没有可操作的文件");
                return true;
            }
            let permanent = cmd == Command::DeletePermanent;
            let n = targets.len();
            let first = targets[0]
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let what = if n == 1 {
                first
            } else {
                format!("{first} 等 {n} 项")
            };
            if app.config.borrow().confirm_delete || permanent {
                let (kind, title, text) = if permanent {
                    (
                        ConfirmKind::DeletePermanent(targets),
                        "永久删除",
                        format!("永久删除 {what}？\n此操作不可恢复。"),
                    )
                } else {
                    (
                        ConfirmKind::DeleteTrash(targets),
                        "删除",
                        format!("把 {what} 移到回收站？"),
                    )
                };
                app.dialogs.open_confirm(kind, title, &text);
            } else {
                app.engine.submit(JobSpec {
                    kind: JobKind::DeleteTrash,
                    sources: targets,
                    dest_dir: None,
                });
            }
        }
        Command::Rename => {
            let Some(name) = app.cursor_name(pane) else {
                return true;
            };
            app.dialogs.open_input(
                InputKind::Rename { old: name.clone() },
                "重命名",
                "新名称：",
                &name,
            );
        }
        Command::MkDir => {
            app.dialogs
                .open_input(InputKind::MkDir, "新建目录", "目录名：", "");
        }
        Command::NewFile => {
            app.dialogs
                .open_input(InputKind::NewFile, "新建文件", "文件名：", "");
        }
        Command::ClipboardCopy | Command::ClipboardCut => {
            let targets = app.pane(pane).borrow().target_paths();
            if targets.is_empty() {
                return true;
            }
            let text = targets
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("\n");
            ctx.clipboard_set(&text);
            let n = targets.len();
            let cut = cmd == Command::ClipboardCut;
            *app.clipboard.borrow_mut() = crate::app::Clipboard {
                paths: targets,
                cut,
            };
            ctx.toast(format!(
                "已{} {n} 项到剪贴板",
                if cut { "剪切" } else { "复制" }
            ));
        }
        Command::ClipboardPaste => {
            let cb = app.clipboard.borrow().clone();
            if cb.paths.is_empty() {
                ctx.toast("剪贴板里没有文件");
                return true;
            }
            let dest = app.pane(pane).borrow().path.clone();
            submit_transfer(app, ctx, !cb.cut, cb.paths, dest);
            if cb.cut {
                app.clipboard.borrow_mut().paths.clear();
            }
        }
        Command::CopyNames | Command::CopyFullPaths => {
            let p = app.pane(pane).borrow();
            let names = p.sel.targets(&p.entries);
            let text = names
                .iter()
                .map(|n| {
                    if cmd == Command::CopyFullPaths {
                        p.path.join(n).to_string_lossy().into_owned()
                    } else {
                        n.clone()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            drop(p);
            if !text.is_empty() {
                ctx.clipboard_set(&text);
                ctx.toast(format!("已复制 {} 项", names.len()));
            }
        }
        Command::View | Command::Edit => {
            let Some(path) = app.pane(pane).borrow().cursor_path() else {
                return true;
            };
            let cfg = app.config.borrow();
            let tool = if cmd == Command::View {
                cfg.viewer.clone()
            } else {
                cfg.editor.clone()
            };
            drop(cfg);
            let r = if tool.trim().is_empty() {
                if cmd == Command::Edit {
                    open_with_default_editor(&path)
                } else {
                    windfm_shell::open_default(&path)
                }
            } else {
                let arg = format!("\"{}\"", path.display());
                windfm_shell::run_tool(&tool, &arg, path.parent().unwrap_or(&path))
            };
            if let Err(e) = r {
                ctx.toast_err(e);
            }
        }
        Command::QuickView => {
            let on = !app.quick_view.get();
            app.quick_view.set(on);
            crate::preview::refresh(app);
            ctx.mark_layout_dirty();
            ctx.mark_dirty_all();
        }
        Command::Properties => {
            let path = app
                .pane(pane)
                .borrow()
                .cursor_path()
                .unwrap_or_else(|| app.pane(pane).borrow().path.clone());
            if let Err(e) = windfm_shell::show_properties(&path) {
                ctx.toast_err(e);
            }
        }
        Command::OpenTerminal => {
            let dir = app.pane(pane).borrow().path.clone();
            let term = app.config.borrow().terminal.clone();
            if let Err(e) = windfm_shell::open_terminal(&dir, &term) {
                ctx.toast_err(e);
            }
        }
        Command::OpenWithDefault => {
            if let Some(p) = app.pane(pane).borrow().cursor_path() {
                if let Err(e) = windfm_shell::open_default(&p) {
                    ctx.toast_err(e);
                }
            }
        }
        Command::ToggleHidden => {
            let v = !app.show_hidden.get();
            app.show_hidden.set(v);
            app.refresh_both();
            ctx.toast(if v {
                "显示隐藏文件"
            } else {
                "不显示隐藏文件"
            });
        }
        Command::ContextMenu => {
            let pos = ctx.bounds();
            let row = app.pane(pane).borrow().sel.cursor as i32;
            let items = context_menu_items(app, pane);
            ctx.show_context_menu(
                Point::new(
                    pos.x + 40,
                    pos.y + row * crate::panel::ROW_H + crate::panel::ROW_H,
                ),
                items,
            );
        }
        Command::SortByName | Command::SortByExt | Command::SortBySize | Command::SortByDate => {
            let key = match cmd {
                Command::SortByName => windfm_core::SortKey::Name,
                Command::SortByExt => windfm_core::SortKey::Ext,
                Command::SortBySize => windfm_core::SortKey::Size,
                _ => windfm_core::SortKey::Modified,
            };
            app.pane(pane).borrow_mut().sort.toggle(key);
            app.resort(pane);
        }
        Command::Quit => ctx.request_close(),
        Command::Help => app.dialogs.help_show.set(true),
    }
    app.update_status(pane);
    ctx.mark_dirty_all();
    true
}

/// Enter / 双击：目录进入，`..` 上级，文件用默认程序打开。
pub fn activate(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize) {
    let (kind, target, path) = {
        let p = app.pane(pane).borrow();
        match p.cursor_entry() {
            Some(e) => (e.kind, p.path.join(&e.name), p.path.clone()),
            None => return,
        }
    };
    match kind {
        EntryKind::Parent => go_up(app, pane),
        EntryKind::Dir | EntryKind::Symlink { to_dir: true } => {
            app.navigate(pane, target, None, true);
        }
        _ => {
            if let Err(e) = windfm_shell::open_default(&target) {
                ctx.toast_err(format!("打开失败: {e}"));
            }
            let _ = path;
        }
    }
}

fn go_up(app: &Rc<AppCtx>, pane: usize) {
    let (parent, name) = {
        let p = app.pane(pane).borrow();
        let parent = p.path.parent().map(|x| x.to_path_buf());
        let name = p.path.file_name().map(|n| n.to_string_lossy().into_owned());
        (parent, name)
    };
    if let Some(parent) = parent {
        app.navigate(pane, parent, name, true);
    }
}

fn open_with_default_editor(path: &std::path::Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        windfm_shell::run_tool(
            "notepad.exe",
            &format!("\"{}\"", path.display()),
            path.parent().unwrap_or(path),
        )
    }
    #[cfg(target_os = "macos")]
    {
        windfm_shell::run_tool(
            "open",
            &format!("-t \"{}\"", path.display()),
            path.parent().unwrap_or(path),
        )
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        windfm_shell::open_default(path)
    }
}

/// 提交复制 / 移动任务。
pub fn submit_transfer(
    app: &Rc<AppCtx>,
    ctx: &mut EventCtx,
    copy: bool,
    sources: Vec<PathBuf>,
    dest: PathBuf,
) {
    if !dest.is_dir() {
        ctx.toast_err(format!("目标不是目录: {}", dest.display()));
        return;
    }
    app.engine.submit(JobSpec {
        kind: if copy { JobKind::Copy } else { JobKind::Move },
        sources,
        dest_dir: Some(dest),
    });
}

/// 输入对话框按了确定。
pub fn input_ok(app: &Rc<AppCtx>, ctx: &mut EventCtx) {
    let kind = app.dialogs.input_kind.borrow_mut().take();
    app.dialogs.input_show.set(false);
    let text = app.dialogs.input_text.get().trim().to_string();
    let pane = app.active_pane();
    let Some(kind) = kind else { return };
    match kind {
        InputKind::MkDir | InputKind::NewFile => {
            if text.is_empty() {
                return;
            }
            let dir = app.pane(pane).borrow().path.clone();
            let target = dir.join(&text);
            let r = if matches!(kind, InputKind::MkDir) {
                std::fs::create_dir_all(&target)
            } else {
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&target)
                    .map(|_| ())
            };
            match r {
                Ok(()) => {
                    // 光标落到新建项上（多级目录取第一级）
                    let first = text
                        .split(['/', '\\'])
                        .find(|s| !s.is_empty())
                        .unwrap_or(&text)
                        .to_string();
                    app.navigate(pane, dir, Some(first), false);
                }
                Err(e) => ctx.toast_err(format!("创建失败: {e}")),
            }
        }
        InputKind::Rename { old } => {
            if text.is_empty() || text == old {
                return;
            }
            let dir = app.pane(pane).borrow().path.clone();
            match std::fs::rename(dir.join(&old), dir.join(&text)) {
                Ok(()) => {
                    // 标记跟着改名
                    let mut p = app.pane(pane).borrow_mut();
                    let entries = std::mem::take(&mut p.entries);
                    if let Some(e) = entries.iter().find(|e| e.name == old) {
                        if p.sel.is_marked(&old) {
                            p.sel.set(e, false);
                            let mut renamed = e.clone();
                            renamed.name = text.clone();
                            p.sel.set(&renamed, true);
                        }
                    }
                    p.entries = entries;
                    drop(p);
                    app.navigate(pane, dir, Some(text), false);
                }
                Err(e) => ctx.toast_err(format!("重命名失败: {e}")),
            }
        }
        InputKind::GoTo => {
            if text.is_empty() {
                return;
            }
            go_to_text(app, ctx, pane, &text);
        }
        InputKind::Copy | InputKind::Move => {
            let targets = app.pane(pane).borrow().target_paths();
            let dest = expand_path(&text, &app.pane(pane).borrow().path);
            submit_transfer(app, ctx, matches!(kind, InputKind::Copy), targets, dest);
        }
    }
}

/// 地址栏 / 跳转对话框提交：路径、`~`、环境变量、相对路径都认。
pub fn go_to_text(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize, text: &str) {
    let base = app.pane(pane).borrow().path.clone();
    let target = expand_path(text, &base);
    if target.is_dir() {
        app.navigate(pane, target, None, true);
    } else if target.is_file() {
        // 输入的是文件：进它所在目录并把光标放上去
        let name = target.file_name().map(|n| n.to_string_lossy().into_owned());
        if let Some(dir) = target.parent() {
            app.navigate(pane, dir.to_path_buf(), name, true);
        }
    } else {
        ctx.toast_err(format!("路径不存在: {}", target.display()));
        app.addr[pane].set(base.to_string_lossy().into_owned());
    }
}

/// `~`、`%VAR%` / `$VAR`、相对路径展开。
pub fn expand_path(text: &str, base: &std::path::Path) -> PathBuf {
    let mut s = text.trim().trim_matches('"').to_string();
    if s == "~" || s.starts_with("~/") || s.starts_with("~\\") {
        if let Some(home) = dirs_home() {
            s = format!("{}{}", home.display(), &s[1..]);
        }
    }
    // %VAR%
    while let Some(start) = s.find('%') {
        let Some(end_rel) = s[start + 1..].find('%') else {
            break;
        };
        let end = start + 1 + end_rel;
        let var = &s[start + 1..end];
        let val = std::env::var(var).unwrap_or_default();
        s.replace_range(start..=end, &val);
    }
    let p = PathBuf::from(&s);
    if p.is_absolute() {
        p
    } else {
        base.join(p)
    }
}

fn dirs_home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

/// 确认对话框按了确定。
pub fn confirm_ok(app: &Rc<AppCtx>, _ctx: &mut EventCtx) {
    let kind = app.dialogs.confirm_kind.borrow_mut().take();
    app.dialogs.confirm_show.set(false);
    match kind {
        Some(ConfirmKind::DeleteTrash(paths)) => {
            app.engine.submit(JobSpec {
                kind: JobKind::DeleteTrash,
                sources: paths,
                dest_dir: None,
            });
        }
        Some(ConfirmKind::DeletePermanent(paths)) => {
            app.engine.submit(JobSpec {
                kind: JobKind::DeletePermanent,
                sources: paths,
                dest_dir: None,
            });
        }
        None => {}
    }
}

/// 冲突对话框的按钮。
pub fn conflict_reply(app: &Rc<AppCtx>, decision: Decision, all: bool) {
    app.dialogs.conflict_show.set(false);
    if let Some(tx) = app.dialogs.conflict_reply.borrow_mut().take() {
        let _ = tx.send((decision, all));
    }
}

fn drive_menu(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize) {
    *app.drives.borrow_mut() = windfm_shell::list_drives();
    let drives = app.drives.borrow().clone();
    let mut items = Vec::new();
    for d in drives {
        let app2 = app.clone();
        let path = d.path.clone();
        let mut label = d.display();
        if d.total > 0 {
            label.push_str(&format!("  可用 {}", human_size(d.free)));
        }
        items.push(MenuItem::run(
            label,
            move |_ctx| app2.navigate(pane, path.clone(), None, true),
            false,
        ));
    }
    let b = ctx.bounds();
    ctx.show_menu(Point::new(b.x + 8, b.y + 8), items, 220);
}

fn hotdirs_menu(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize) {
    let mut items = Vec::new();
    let cur = app.pane(pane).borrow().path.clone();
    {
        let app2 = app.clone();
        let cur2 = cur.clone();
        items.push(MenuItem::run(
            "添加当前目录",
            move |ctx| {
                let title = cur2
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| cur2.to_string_lossy().into_owned());
                app2.hotdirs.borrow_mut().push(HotDir {
                    title,
                    path: cur2.to_string_lossy().into_owned(),
                });
                app2.save_hotdirs();
                ctx.toast_ok("已加入常用目录");
            },
            false,
        ));
        let app3 = app.clone();
        let cur3 = cur.clone();
        let exists = app
            .hotdirs
            .borrow()
            .iter()
            .any(|h| crate::app::same_dir(std::path::Path::new(&h.path), &cur3));
        items.push(
            MenuItem::run(
                "移除当前目录",
                move |ctx| {
                    app3.hotdirs
                        .borrow_mut()
                        .retain(|h| !crate::app::same_dir(std::path::Path::new(&h.path), &cur3));
                    app3.save_hotdirs();
                    ctx.toast("已移除");
                },
                false,
            )
            .enabled(exists),
        );
        items.push(MenuItem::separator());
    }
    let dirs = app.hotdirs.borrow().clone();
    if dirs.is_empty() {
        items.push(MenuItem::run("（空）", |_| {}, false).enabled(false));
    }
    for h in dirs {
        let app2 = app.clone();
        let path = PathBuf::from(&h.path);
        let label = if h.title.is_empty() {
            h.path.clone()
        } else {
            h.title.clone()
        };
        items.push(MenuItem::run(
            label,
            move |ctx| {
                if path.is_dir() {
                    app2.navigate(pane, path.clone(), None, true);
                } else {
                    ctx.toast_err(format!("目录不存在: {}", path.display()));
                }
            },
            false,
        ));
    }
    let b = ctx.bounds();
    ctx.show_menu(Point::new(b.x + 8, b.y + 8), items, 240);
}

fn history_menu(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize) {
    let recent = app.pane(pane).borrow().history.recent();
    if recent.is_empty() {
        ctx.toast("还没有历史目录");
        return;
    }
    let items: Vec<MenuItem> = recent
        .into_iter()
        .take(20)
        .map(|p| {
            let app2 = app.clone();
            let label = p.to_string_lossy().into_owned();
            MenuItem::run(
                label,
                move |_| app2.navigate(pane, p.clone(), None, true),
                false,
            )
        })
        .collect();
    let b = ctx.bounds();
    ctx.show_menu(Point::new(b.x + 8, b.y + 8), items, 260);
}

/// 面板右键菜单。
pub fn context_menu_items(app: &Rc<AppCtx>, pane: usize) -> Vec<MenuItem> {
    let has_target = !app.pane(pane).borrow().target_paths().is_empty();
    let cursor_is_file = app
        .pane(pane)
        .borrow()
        .cursor_entry()
        .map(|e| !e.is_dir_like())
        .unwrap_or(false);
    let km = app.keymap.borrow();
    let item = |cmd: Command, enabled: bool| {
        let app2 = app.clone();
        let mut mi = MenuItem::run(
            cmd.label(),
            move |ctx| {
                dispatch(&app2, ctx, cmd, pane);
            },
            false,
        );
        if let Some(k) = km.chords_of(cmd).first() {
            mi = mi.shortcut(k.clone());
        }
        mi.enabled(enabled)
    };
    vec![
        item(Command::Enter, true),
        item(Command::View, cursor_is_file),
        item(Command::Edit, cursor_is_file),
        MenuItem::separator(),
        item(Command::Copy, has_target),
        item(Command::Move, has_target),
        item(Command::Rename, has_target),
        item(Command::Delete, has_target),
        MenuItem::separator(),
        item(Command::ClipboardCopy, has_target),
        item(Command::ClipboardCut, has_target),
        item(
            Command::ClipboardPaste,
            !app.clipboard.borrow().paths.is_empty(),
        ),
        item(Command::CopyFullPaths, has_target),
        MenuItem::separator(),
        item(Command::MkDir, true),
        item(Command::OpenTerminal, true),
        item(Command::Properties, true),
    ]
}
