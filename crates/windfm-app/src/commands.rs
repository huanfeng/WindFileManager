//! 命令分发：快捷键、菜单、工具栏、对话框确定按钮最终都到这里。

use std::path::{Path, PathBuf};
use std::rc::Rc;

use windui::core::EventCtx;
use windui::event::MenuItem;
use windui::geometry::Point;

use windfm_core::format::human_size;
use windfm_core::{Command, EntryKind, HotDir};
use windfm_ops::{AdminDecision, Decision, JobKind, JobSpec};

use crate::app::{AppCtx, ConfirmKind, ElevatedOp, InputKind, PendingUi, UiMsg};

/// 执行命令。返回是否消费了触发它的按键（`SwitchPane` 刻意返回 false，让宿主的
/// Tab 焦点导航把焦点真正移到另一栏）。
/// 命令此刻可用吗。菜单项置灰、工具栏按钮置灰共用这一份判据——两处各写一遍必然走偏，
/// 而"看得见但按不动"正是用户判断当前能做什么的主要依据。
///
/// 只回答**此刻显然做不了**的那些；拿不准的一律 true（禁用一个其实可用的命令，
/// 比放行一个会自己提示"没有可操作的文件"的命令更糟）。
pub fn is_enabled(app: &Rc<AppCtx>, cmd: Command, pane: usize) -> bool {
    match cmd {
        Command::Copy
        | Command::Move
        | Command::Rename
        | Command::Delete
        | Command::DeletePermanent
        | Command::ClipboardCopy
        | Command::ClipboardCut
        | Command::CopyNames
        | Command::CopyFullPaths
        | Command::Pack
        | Command::Unpack
        | Command::UnpackSmartHere
        | Command::UnpackSmartOther
        | Command::CompareContent => !app.pane(pane).borrow().target_paths().is_empty(),
        Command::ClipboardPaste => clipboard_can_paste(app),
        Command::Back => app.pane(pane).borrow().history.can_back(),
        Command::Forward => app.pane(pane).borrow().history.can_forward(),
        Command::Up | Command::Root => app.pane(pane).borrow().path.parent().is_some(),
        Command::TabClose | Command::TabCloseOthers => app.tab_count(pane) > 1,
        Command::TabReopen => app.has_closed_tabs(pane),
        _ => true,
    }
}

pub fn dispatch(app: &Rc<AppCtx>, ctx: &mut EventCtx, cmd: Command, pane: usize) -> bool {
    // 预览列表的"另一栏"是活动栏：从预览里 F5 复制，就是复制到正在操作的那一栏
    let other = if pane == crate::app::PREVIEW_PANE {
        app.active.get()
    } else {
        AppCtx::other(pane)
    };
    // 搜索结果的虚拟目录：没有"这个目录"可往里放东西；上级 / 根改作后退（回到送来之前）
    let in_results = |i: usize| windfm_vfs::results::is_results(&app.pane(i).borrow().path);
    match cmd {
        Command::Up | Command::Root if in_results(pane) => {
            return dispatch(app, ctx, Command::Back, pane);
        }
        Command::MkDir | Command::NewFile | Command::ClipboardPaste if in_results(pane) => {
            ctx.toast("搜索结果不是目录，不能在这里新建或粘贴");
            return true;
        }
        Command::Copy | Command::Move if in_results(other) => {
            ctx.toast("目标栏是搜索结果，不能往里复制 / 移动");
            return true;
        }
        _ => {}
    }
    match cmd {
        Command::Enter => activate(app, ctx, pane),
        Command::EnterArchive => enter_archive(app, ctx, pane),
        Command::Up => go_up(app, pane),
        Command::Back | Command::Forward => {
            // 历史里每一站带着离开时的光标名，回去时放回原处
            let target = {
                let mut p = app.pane(pane).borrow_mut();
                // 正在读的目录还没换过来：以它为"当前"，光标未知
                let (cur, cursor) = match p.pending_path.clone() {
                    Some(pending) => (pending, None),
                    None => (p.path.clone(), p.cursor_entry().map(|e| e.name.clone())),
                };
                if cmd == Command::Back {
                    p.history.go_back(cur, cursor)
                } else {
                    p.history.go_forward(cur, cursor)
                }
            };
            if let Some(stop) = target {
                app.navigate(pane, stop.path, stop.cursor, false);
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
            // 自己把焦点挪过去，不再交给宿主的 Tab 遍历：遍历会顺着焦点环往下走，
            // 中途的工具栏按钮、目录树都会被轮到，而 Tab 该做的就只是换一栏
            app.active.set(other);
            app.focus_pane.set(Some(other));
            ctx.mark_dirty_all();
        }
        Command::DriveMenu => drive_menu(app, ctx, pane),
        Command::DriveMenuLeft => drive_menu(app, ctx, 0),
        Command::DriveMenuRight => drive_menu(app, ctx, 1),
        Command::ViewDetails => set_view(app, ctx, pane, crate::view::ViewMode::Details),
        Command::ViewList => set_view(app, ctx, pane, crate::view::ViewMode::List),
        Command::ViewIcons => set_view(app, ctx, pane, crate::view::ViewMode::Icons),
        Command::ViewCycle => {
            let next = app.pane(pane).borrow().view.next();
            set_view(app, ctx, pane, next)
        }
        Command::HotDirs => hotdirs_menu(app, ctx, pane),
        Command::GoTo => {
            // 地址栏就地变输入框，不弹框——路径是"改这一处"，不是"填一张表"
            let cur = app.pane(pane).borrow().path.to_string_lossy().into_owned();
            app.path_text[pane].set(cur.clone());
            app.edit_path[pane].set(vec![cur]);
            app.activate_pane(pane);
            ctx.mark_layout_dirty();
            ctx.mark_dirty_all();
            return true;
        }
        Command::GoToDialog => {
            let cur = app.pane(pane).borrow().path.to_string_lossy().into_owned();
            crate::ui::open_input(
                app,
                ctx,
                InputKind::GoTo,
                "跳转到路径",
                "输入目录路径：",
                &cur,
            );
        }
        Command::HistoryMenu => history_menu(app, ctx, pane),
        Command::TogglePaneLayout => {
            let v = !app.single_layout.get();
            app.single_layout.set(v);
            app.refresh_chrome();
            ctx.mark_layout_dirty();
            ctx.mark_dirty_all();
        }
        Command::TabNew => app.new_tab(pane, None),
        Command::TabClose => {
            if app.tab_count(pane) <= 1 {
                ctx.toast("只剩一个标签了");
            } else if app.pane(pane).borrow().lock.is_locked() {
                ctx.toast("标签已锁定，先解锁再关闭");
            } else {
                app.close_tab(pane);
            }
        }
        Command::TabNext => app.next_tab(pane, 1),
        Command::TabPrev => app.next_tab(pane, -1),
        Command::TabDuplicate => app.duplicate_tab(pane),
        Command::TabSettings => crate::ui::open_tab_settings(app, ctx, pane),
        Command::TabLock => {
            let on = app.toggle_tab_lock(pane);
            ctx.toast(if on {
                "标签已锁定：进入别的目录会开新标签"
            } else {
                "标签已解锁"
            });
        }
        Command::TabCloseOthers => {
            // 锁定的标签留下，说清楚关了几个，免得"怎么还剩几个"
            let n = app.close_other_tabs(pane);
            if n == 0 {
                ctx.toast("没有可关闭的标签（锁定的会留下）");
            } else {
                ctx.toast(format!("已关闭 {n} 个标签"));
            }
        }
        Command::TabReopen => {
            if !app.reopen_tab(pane) {
                ctx.toast("没有可重开的标签");
            }
        }
        Command::SplitEven => {
            app.ratio.set(0.5);
            ctx.mark_layout_dirty();
        }
        Command::ToggleToolbar
        | Command::ToggleDriveBar
        | Command::ToggleTabBar
        | Command::ToggleVbar
        | Command::ToggleFkeyBar => {
            let on = app.toggle_ui(cmd);
            ctx.toast(format!("{}：{}", cmd.label(), if on { "开" } else { "关" }));
            ctx.mark_layout_dirty();
            ctx.mark_dirty_all();
        }
        Command::DrivePrev => app.cycle_drive(pane, -1),
        Command::DriveNext => app.cycle_drive(pane, 1),
        Command::CopyDirPath => {
            let text = app.pane(pane).borrow().path.to_string_lossy().into_owned();
            ctx.clipboard_set(&text);
            ctx.toast("已复制所在目录路径");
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
        // 有意清全量（含被快速过滤筛掉的标记）："取消全部"就该一个不剩；
        // 全选 / 反选只作用于看得见的，与 TC 一致
        Command::UnmarkAll => app.pane(pane).borrow_mut().sel.clear(),
        Command::QuickFilter => {
            // 再按一次退出（TC 的 Ctrl+S 也是开关）
            let opts = app.config.borrow().match_opts();
            let mut p = app.pane(pane).borrow_mut();
            if p.filtering {
                p.clear_quick_search();
            } else {
                p.begin_filter(&opts);
            }
            drop(p);
            app.update_status(pane);
            ctx.mark_layout_dirty();
            ctx.mark_dirty_all();
        }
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
            let dest = app.pane(other).borrow().path.clone();
            let copy = cmd == Command::Copy;
            if app.config.borrow().confirm_copy {
                crate::ui::open_transfer(app, ctx, copy, targets, &dest);
            } else {
                submit_transfer(app, ctx, copy, targets, dest);
            }
        }
        Command::Pack => crate::archive_dlg::open_pack(app, ctx, pane, other),
        Command::Unpack => crate::archive_dlg::open_unpack(app, ctx, pane, other),
        Command::UnpackSmartHere => crate::archive_dlg::smart_unpack(app, ctx, pane, pane),
        Command::UnpackSmartOther => crate::archive_dlg::smart_unpack(app, ctx, pane, other),
        Command::Delete | Command::DeletePermanent => {
            let targets = app.pane(pane).borrow().target_paths();
            if targets.is_empty() {
                ctx.toast("没有可操作的文件");
                return true;
            }
            // 压缩包里没有回收站：一律永久删除，且只有 zip 能删。压缩包文件本身不算
            // "在包里"，删它就是删一个普通文件（进回收站）
            let in_archive =
                windfm_vfs::split_archive_path(&targets[0]).filter(|(_, rel)| !rel.is_empty());
            if let Some((archive, _)) = &in_archive {
                if !archive_writable(archive) {
                    ctx.toast_err("该格式的压缩包只读，不能删除其中的条目");
                    return true;
                }
            }
            // 目标位置到底有没有回收站：网络共享、某些可移动介质上，"删除到回收站"
            // 实际执行的就是永久删除，而界面照样写着"移到回收站"——用户以为还能捞回来。
            // 有一个目标落在没有回收站的位置，就按永久删除对待并如实说明。
            let no_recycle = targets.iter().any(|p| !windfm_shell::recycle_available(p));
            let permanent = cmd == Command::DeletePermanent || in_archive.is_some() || no_recycle;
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
                let (kind, title, text) = if in_archive.is_some() {
                    (
                        ConfirmKind::DeletePermanent(targets),
                        "从压缩包删除",
                        format!("从压缩包中删除 {what}？\n压缩包会整体重写，此操作不可恢复。"),
                    )
                } else if permanent {
                    // 说清楚"为什么是永久的"：用户按的是普通删除，弹出来却是永久删除，
                    // 不给理由会以为点错了键。
                    let why = if cmd == Command::DeletePermanent {
                        String::new()
                    } else {
                        "\n该位置不支持回收站（网络共享 / 可移动介质）。".into()
                    };
                    (
                        ConfirmKind::DeletePermanent(targets),
                        "永久删除",
                        format!("永久删除 {what}？\n此操作不可恢复。{why}"),
                    )
                } else {
                    (
                        ConfirmKind::DeleteTrash(targets),
                        "删除",
                        format!("把 {what} 移到回收站？"),
                    )
                };
                crate::ui::open_confirm(app, ctx, kind, title, &text);
            } else {
                // 走到这儿说明既没开确认、目标也都支持回收站（不支持时 permanent
                // 为真，上面那条分支一定会弹确认）。
                let title = format!("删除到回收站 {} 项", targets.len());
                app.submit_job(
                    JobSpec {
                        kind: JobKind::DeleteTrash,
                        sources: targets,
                        dest_dir: None,
                        rename: None,
                    },
                    title,
                );
            }
        }
        Command::Rename => {
            let Some(name) = app.cursor_name(pane) else {
                return true;
            };
            // 就地改：输入框直接盖在那一行的名字上，不弹框。压缩包内的条目改名也一样
            // 走这条路（提交时由 vfs 分流）。
            let (x, y, w) = app.name_cell[pane].get();
            // 搜索结果里条目名是完整路径：只编辑文件名那一段（do_rename 认得出来）
            app.rename_text
                .set(windfm_core::last_segment(&name).to_string());
            app.inline_rename.set(vec![crate::app::InlineRename {
                pane,
                old: name,
                x,
                y,
                w,
            }]);
            ctx.mark_layout_dirty();
            ctx.mark_dirty_all();
            return true;
        }
        Command::RenameDialog => {
            let Some(name) = app.cursor_name(pane) else {
                return true;
            };
            // 文件只选主名（`a.tar.gz` 选到最后一个点之前，与资源管理器一致）；
            // 目录与点开头的隐藏文件（`.gitignore`）整个选
            let is_dir = app
                .pane(pane)
                .borrow()
                .cursor_entry()
                .map(|e| e.is_dir_like())
                .unwrap_or(false);
            let shown = windfm_core::last_segment(&name).to_string();
            let select = if is_dir {
                None
            } else {
                windfm_core::stem_range(&shown)
            };
            crate::ui::open_input_select(
                app,
                ctx,
                InputKind::Rename { old: name.clone() },
                "重命名",
                "新名称：",
                &shown,
                select,
            );
        }
        Command::MkDir => {
            // 预填光标处那一项的名字（全选着）：新目录多半是照着旁边那个起名，
            // 前缀、日期、编号往往只差几个字符。不想要就直接打字覆盖，一个键不多按。
            let seed = app
                .pane(pane)
                .borrow()
                .cursor_entry()
                .filter(|e| !e.is_parent())
                .map(|e| e.name.clone())
                .unwrap_or_default();
            crate::ui::open_input(app, ctx, InputKind::MkDir, "新建目录", "目录名：", &seed);
        }
        Command::NewFile => {
            crate::ui::open_input(app, ctx, InputKind::NewFile, "新建文件", "文件名：", "");
        }
        Command::ClipboardCopy | Command::ClipboardCut => {
            let targets = app.pane(pane).borrow().target_paths();
            if targets.is_empty() {
                return true;
            }
            let n = targets.len();
            let cut = cmd == Command::ClipboardCut;
            let verb = if cut { "剪切" } else { "复制" };
            // 包文件本身（x.zip）对外就是个普通文件，照样放系统剪贴板；只有包**内**的条目不行
            let in_archive = targets.iter().any(|p| windfm_vfs::inside_archive(p));
            if !in_archive && windfm_shell::set_clipboard_files(&targets, cut) {
                // 系统剪贴板就是唯一的来源，内部那份清掉，免得两份打架
                *app.clipboard.borrow_mut() = crate::app::Clipboard::default();
                ctx.toast(format!("已{verb} {n} 项到剪贴板"));
                return true;
            }
            // 先记在内部，WindFM 里马上就能粘贴（从包里直接复制 / 移出，不必经临时目录）；
            // 系统剪贴板先放路径文本，别处至少看得到是什么
            let text = targets
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("\n");
            ctx.clipboard_set(&text);
            *app.clipboard.borrow_mut() = crate::app::Clipboard {
                paths: targets.clone(),
                cut,
                seq: windfm_shell::clipboard_sequence(),
            };
            if !in_archive {
                ctx.toast(format!(
                    "已{verb} {n} 项（系统剪贴板被占用，只能在 WindFM 里粘贴）"
                ));
            } else if cut {
                // 别的程序"移动"走的只会是临时副本，包里的东西还在——语义不对，不给
                ctx.toast(format!(
                    "已剪切 {n} 项（压缩包内的条目剪切后只能在 WindFM 里粘贴；要给别的程序请用复制）"
                ));
            } else {
                export_archive_items(app, ctx, targets);
            }
        }
        Command::ClipboardPaste => {
            let Some(cb) = clipboard_files(app) else {
                // 没有文件就看有没有文本 / 图像，有就弹框存成文件
                if !crate::paste_file::open(app, ctx, pane) {
                    ctx.toast("剪贴板里没有可粘贴的内容");
                }
                return true;
            };
            let dest = app.pane(pane).borrow().path.clone();
            submit_transfer(app, ctx, !cb.cut, cb.paths, dest);
            if cb.cut {
                // 与资源管理器一致：剪切的东西粘一次就没了，不能再粘第二次（源已不在）
                if cb.from_system {
                    windfm_shell::clear_clipboard();
                }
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
            view_or_edit(app, ctx, &path, cmd == Command::Edit);
        }
        Command::QuickView => {
            let on = !app.quick_view.get();
            app.quick_view.set(on);
            crate::preview::refresh(app);
            app.refresh_chrome();
            ctx.mark_layout_dirty();
            ctx.mark_dirty_all();
        }
        Command::Properties => {
            let path = app
                .pane(pane)
                .borrow()
                .cursor_path()
                .unwrap_or_else(|| app.work_dir(pane));
            if let Err(e) = windfm_shell::show_properties(&path) {
                ctx.toast_err(e);
            }
        }
        Command::OpenTerminal => {
            let dir = app.work_dir(pane);
            let term = app.config.borrow().terminal.clone();
            if let Err(e) = windfm_shell::open_terminal(&dir, &term) {
                ctx.toast_err(e);
            }
        }
        Command::OpenWithDefault => {
            let target = app.pane(pane).borrow().cursor_path();
            if let Some(target) = target {
                open_item(app, ctx, target, None);
            }
        }
        Command::ToggleHidden => {
            let v = !app.show_hidden.get();
            app.show_hidden.set(v);
            app.refresh_both();
            crate::preview::refresh(app);
            app.refresh_chrome();
            ctx.toast(if v {
                "显示隐藏文件"
            } else {
                "不显示隐藏文件"
            });
        }
        Command::ContextMenu => {
            let pos = ctx.bounds();
            let row = app.pane(pane).borrow().sel.cursor as i32;
            let at = Point::new(
                pos.x + 40,
                pos.y + row * crate::panel::ROW_H + crate::panel::ROW_H,
            );
            open_context_menu(app, ctx, pane, at, false);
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
        Command::Help => crate::ui::open_help(app, ctx),
        Command::About => crate::ui::open_about(app, ctx),
        Command::CheckUpdate => crate::update::run_command(app, ctx),
        Command::ToggleTree => {
            let v = !app.show_tree.get();
            app.show_tree.set(v);
            app.refresh_chrome();
            ctx.mark_layout_dirty();
        }
        Command::Settings => app.settings.open(app, ctx),
        Command::QueueWindow => crate::ui::open_queue(app, ctx),
        Command::CommandPalette => crate::palette::open(app, ctx),
        Command::SearchFiles => crate::search::open(app, ctx),
        Command::CompareContent => compare_content(app, ctx, pane),
        Command::HistoryLog => {
            let path = crate::history::path(&app.config_dir);
            if !path.exists() {
                ctx.toast("还没有任何操作记录");
                return true;
            }
            if let Err(e) = windfm_shell::open_default(&path) {
                ctx.toast_err(e);
            }
        }
        Command::OpenConfigDir => {
            let _ = std::fs::create_dir_all(&app.config_dir);
            if let Err(e) = windfm_shell::open_default(&app.config_dir) {
                ctx.toast_err(e);
            }
        }
        Command::EditConfig | Command::EditKeymap | Command::EditHotDirs | Command::EditColors => {
            let name = match cmd {
                Command::EditConfig => "config.toml",
                Command::EditKeymap => "keymap.toml",
                Command::EditColors => "colors.toml",
                _ => "hotdirs.toml",
            };
            let path = app.config_dir.join(name);
            // 文件还不存在就先写出当前生效的默认值，用户打开就能看到全部字段。
            if !path.exists() {
                let r = match cmd {
                    Command::EditConfig => {
                        windfm_core::config::save_toml(&path, &*app.config.borrow())
                    }
                    Command::EditKeymap => windfm_core::config::save_toml(
                        &path,
                        &windfm_core::config::KeymapConfig::default(),
                    ),
                    Command::EditColors => {
                        windfm_core::config::save_toml(&path, &*app.colors.borrow())
                    }
                    _ => windfm_core::config::save_toml(
                        &path,
                        &windfm_core::config::HotDirsConfig {
                            dirs: app.hotdirs.borrow().clone(),
                        },
                    ),
                };
                if let Err(e) = r {
                    ctx.toast_err(e);
                    return true;
                }
            }
            if let Err(e) = open_with_default_editor(&path) {
                ctx.toast_err(e);
            }
        }
        Command::ReloadConfig => {
            let msg = app.reload_config();
            ctx.toast(msg);
            app.refresh_both();
        }
    }
    app.update_status(pane);
    ctx.mark_dirty_all();
    true
}

/// 「进入压缩包」：光标处是压缩包就当目录进，即便它平时交给系统打开（如 apk）。
fn enter_archive(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize) {
    let (target, gen) = {
        let p = app.pane(pane).borrow();
        let target = p
            .cursor_entry()
            .filter(|entry| !entry.is_dir_like())
            .and_then(|_| p.cursor_path());
        (target, p.gen)
    };
    if let Some(target) = target {
        open_item(app, ctx, target, Some((pane, gen, true)));
    } else {
        ctx.toast("光标处不是压缩包");
    }
}

/// Enter / 双击：目录进入，`..` 上级，文件用默认程序打开。
/// 配置了 `archive_open_external_exts` 的压缩包（如 apk）交给系统，要看内容用「进入压缩包」。
pub fn activate(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize) {
    let (kind, target, gen) = {
        let p = app.pane(pane).borrow();
        match p.cursor_entry() {
            Some(e) => (e.kind, p.path.join(&e.name), p.gen),
            None => return,
        }
    };
    match kind {
        EntryKind::Parent => go_up(app, pane),
        EntryKind::Dir | EntryKind::Symlink { to_dir: true } => {
            app.navigate(pane, target, None, true);
        }
        _ => {
            let external = target.file_name().is_some_and(|name| {
                windfm_core::entry::name_has_ext_in(
                    &app.config.borrow().archive_open_external_exts,
                    &name.to_string_lossy(),
                )
            });
            open_item(app, ctx, target, (!external).then_some((pane, gen, false)));
        }
    }
}

/// 探测和打开都可能等待网络盘。包内文件用独立的临时目录，连续打开时互不覆盖。
fn open_item(
    app: &AppCtx,
    ctx: &mut EventCtx,
    target: PathBuf,
    archive: Option<(usize, u64, bool)>,
) {
    use windui::event::ToastKind;

    let vfs = app.vfs.clone();
    let tx = app.tx.clone();
    let worker = std::thread::Builder::new()
        .name("windfm-open".into())
        .spawn(move || {
            let toast = |text: String, kind| {
                let _ = tx.send(UiMsg::Toast { text, kind });
            };
            let inside = target
                .parent()
                .is_some_and(|parent| windfm_vfs::split_archive_path(parent).is_some());
            if let Some((pane, gen, archive_only)) = archive {
                if !inside && !windfm_vfs::results::is_results(&target) {
                    match windfm_vfs::probe_archive(&target) {
                        Ok(Some(_)) => {
                            let _ = tx.send(UiMsg::EnterDetectedArchive { pane, gen, target });
                            return;
                        }
                        Err(e) if archive_only => {
                            toast(format!("无法探测压缩包: {e}"), ToastKind::Error);
                            return;
                        }
                        _ => {}
                    }
                }
                if archive_only {
                    let text = if inside {
                        "包中包暂不支持进入"
                    } else {
                        "光标处不是压缩包"
                    };
                    toast(text.into(), ToastKind::Info);
                    return;
                }
            }
            let target = if inside {
                let result = crate::temp_extract::fresh_dir().and_then(|dir| {
                    crate::temp_extract::extract_sync(
                        &*vfs,
                        std::slice::from_ref(&target),
                        &dir,
                        &std::sync::atomic::AtomicBool::new(false),
                        &std::sync::atomic::AtomicU64::new(0),
                    )
                });
                match result {
                    Ok(mut paths) if !paths.is_empty() => {
                        toast(
                            "已解压到临时目录打开；改动不会写回压缩包".into(),
                            ToastKind::Info,
                        );
                        paths.remove(0)
                    }
                    Ok(_) => return,
                    Err(e) => {
                        toast(format!("解压失败: {e}"), ToastKind::Error);
                        return;
                    }
                }
            } else {
                target
            };
            if let Err(e) = crate::default_open::open(&target) {
                toast(format!("打开失败: {e}"), ToastKind::Error);
            }
        });
    if let Err(e) = worker {
        ctx.toast_err(format!("无法启动打开任务: {e}"));
    }
}

fn go_up(app: &Rc<AppCtx>, pane: usize) {
    let (parent, name) = {
        let p = app.pane(pane).borrow();
        // 正在读的目录还没换过来时按 Backspace（Enter 后紧接着退回），应从**要去的**
        // 那个目录往上退，否则会从旧目录再上一级
        let cur = p.pending_path.clone().unwrap_or_else(|| p.path.clone());
        let parent = cur.parent().map(|x| x.to_path_buf());
        let name = cur.file_name().map(|n| n.to_string_lossy().into_owned());
        (parent, name)
    };
    if let Some(parent) = parent {
        app.navigate(pane, parent, name, true);
    }
}

/// F3 / F4：用配置的查看器 / 编辑器打开（没配就交给系统）。压缩包里的先解到临时目录。
pub fn view_or_edit(app: &Rc<AppCtx>, ctx: &mut EventCtx, path: &Path, edit: bool) {
    let Some(path) = materialize(app, ctx, path) else {
        return;
    };
    if let Err(e) = view_or_edit_disk(app, &path, edit) {
        ctx.toast_err(e);
    }
}

/// [`view_or_edit`] 去掉解压那一步：`path` 必须是磁盘上的真实文件（搜索结果就是）。
pub fn view_or_edit_disk(app: &AppCtx, path: &Path, edit: bool) -> Result<(), String> {
    let cfg = app.config.borrow();
    let tool = if edit {
        cfg.editor.clone()
    } else {
        cfg.viewer.clone()
    };
    drop(cfg);
    if tool.trim().is_empty() {
        if edit {
            open_with_default_editor(path)
        } else {
            windfm_shell::open_default(path)
        }
    } else {
        let arg = format!("\"{}\"", path.display());
        windfm_shell::run_tool(&tool, &arg, path.parent().unwrap_or(path))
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

/// 压缩包文件能否写入。
pub fn archive_writable(archive: &Path) -> bool {
    windfm_vfs::known_archive_format(archive).is_some_and(|f| f.writable())
}

/// 要交给外部程序打开的路径：本地文件原样返回；压缩包内的文件先解到
/// `%TEMP%/windfm/<包名>/<包内路径>`。失败时已提示，返回 `None`。
fn materialize(app: &Rc<AppCtx>, ctx: &mut EventCtx, path: &Path) -> Option<PathBuf> {
    let in_archive = temp_extract_target(path).is_some();
    match extract_for_open(app, path) {
        Ok(out) => {
            if in_archive {
                ctx.toast("已解压到临时目录打开；改动不会写回压缩包");
            }
            Some(out)
        }
        Err(e) => {
            ctx.toast_err(format!("解压失败: {e}"));
            None
        }
    }
}

/// 给要真实文件的地方（外部程序、系统播放器）一个磁盘路径：压缩包里的先解到临时目录，
/// 其余原样返回。不弹提示，由调用方决定怎么告诉用户。
pub(crate) fn extract_for_open(app: &Rc<AppCtx>, path: &Path) -> std::io::Result<PathBuf> {
    extract_with(&*app.vfs, path)
}

/// 这个路径要不要先解压（在压缩包**内**）。
pub(crate) fn needs_extract(path: &Path) -> bool {
    temp_extract_target(path).is_some()
}

/// [`extract_for_open`] 的本体，只要 vfs：可以搬到后台线程上跑。
pub(crate) fn extract_with(vfs: &dyn windfm_vfs::Vfs, path: &Path) -> std::io::Result<PathBuf> {
    // 不在压缩包里的就是磁盘上的普通文件，原样交出去。（此前这里对 split_archive_path
    // 用 `?`，普通文件反而被当成失败——所有 Enter / 双击 / F3 / F4 打开都断在这。）
    let Some(out) = temp_extract_target(path) else {
        return Ok(path.to_path_buf());
    };
    if let Some(p) = out.parent() {
        std::fs::create_dir_all(p)?;
    }
    let mut r = vfs.open_read(path)?;
    let mut w = std::fs::File::create(&out)?;
    std::io::copy(&mut r, &mut w)?;
    Ok(out)
}

/// 压缩包内的文件要解到临时目录的哪里：`%TEMP%/windfm/<包名>/<包内路径>`。
/// 不在压缩包里的路径返回 `None`——它本来就在磁盘上，无需解压。
fn temp_extract_target(path: &Path) -> Option<PathBuf> {
    let (archive, rel) = windfm_vfs::split_archive_path(path)?;
    // 包文件本身（rel 为空）是磁盘上的普通文件，不需要解压
    if rel.is_empty() {
        return None;
    }
    let pkg = archive.file_name()?;
    Some(
        std::env::temp_dir()
            .join("windfm")
            .join(pkg)
            .join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)),
    )
}

/// 把压缩包内的条目交给别的程序：后台解到临时目录，解完放上系统剪贴板。量大先问
/// （`extract_confirm_mb`）。拖出窗口走另一条路（松手时才解，见 panel 的
/// `drag_out_of_archive`）。
fn export_archive_items(app: &Rc<AppCtx>, ctx: &mut EventCtx, sources: Vec<PathBuf>) {
    let est = match crate::temp_extract::estimate(&*app.vfs, &sources) {
        Ok(e) => e,
        Err(e) => {
            ctx.toast_err(format!("读取压缩包失败: {e}"));
            return;
        }
    };
    let limit = app.config.borrow().extract_confirm_mb;
    if est.needs_confirm(limit) {
        let text = format!(
            "要粘贴到其他程序，得先把它们解压到临时目录：共 {}。\n\
             只在 WindFM 里粘贴的话不必解压，直接 Ctrl+V 即可。",
            est.describe()
        );
        crate::ui::open_confirm(
            app,
            ctx,
            ConfirmKind::ExtractToClipboard(sources),
            "解压到临时目录",
            &text,
        );
        return;
    }
    let n = sources.len();
    if start_clip_extract(app, sources) {
        ctx.toast(format!(
            "已复制 {n} 项；正在解压到临时目录，完成后可粘贴到其他程序（WindFM 里现在就能粘贴）"
        ));
    }
}

/// 提交"解到临时目录"的后台任务，完成时（[`AppCtx`] 的 Finished 处理）放上剪贴板。
fn start_clip_extract(app: &Rc<AppCtx>, sources: Vec<PathBuf>) -> bool {
    let dir = match crate::temp_extract::fresh_dir() {
        Ok(d) => d,
        Err(e) => {
            app.toast_err(format!("建临时目录失败: {e}"));
            return false;
        }
    };
    let outputs = crate::temp_extract::outputs(&sources, &dir);
    let title = format!("解压 {} 项到临时目录（供粘贴到其他程序）", sources.len());
    let id = app.submit_job(
        JobSpec {
            kind: JobKind::Copy,
            sources,
            dest_dir: Some(dir),
            rename: None,
        },
        title,
    );
    *app.job.clip_extract.borrow_mut() = Some(crate::app::ClipExtract {
        id,
        outputs,
        seq: windfm_shell::clipboard_sequence(),
    });
    true
}

/// 系统菜单里附加的 WindFM 项的 id。
const X_PACK: u32 = 1;
const X_UNPACK: u32 = 2;
const X_UNPACK_HERE: u32 = 5;
const X_UNPACK_OTHER: u32 = 6;
const X_CALC: u32 = 3;
const X_NEW_FILE: u32 = 4;
const X_WINDFM_MENU: u32 = 9;

/// 右键 / 菜单键：按配置弹系统原生菜单或 WindFM 自己的菜单；**按住 Ctrl 换成另一种**。
/// `background` = 点在空白处（目录级菜单）。
///
/// 两种菜单各有所长，只让选一种的话总有一边的东西够不着：系统菜单有"打开方式"、
/// "发送到"和第三方扩展，WindFM 菜单有自己的命令与快捷键提示。所以两边都能到：
/// 配置决定默认弹哪种，Ctrl+右键弹另一种，各自的菜单里也都有一项通往对方。
/// 选 Ctrl 而不是 Shift：Shift+右键是资源管理器的"扩展菜单"（在此处打开 PowerShell、
/// 复制为路径…），系统菜单那边要原样留着它。
pub fn open_context_menu(
    app: &Rc<AppCtx>,
    ctx: &mut EventCtx,
    pane: usize,
    pos: Point,
    background: bool,
) {
    // 点在 `..` 上又没标记任何项：没有操作对象，给目录级菜单，而不是一整列灰掉的项
    let background = background || app.pane(pane).borrow().target_paths().is_empty();
    if prefers_shell_menu(app) != windfm_shell::ctrl_held() && shell_menu_available(app, pane) {
        shell_menu(app, ctx, pane, pos, background);
    } else {
        windfm_menu(app, ctx, pane, pos, background);
    }
}

/// 配置里默认弹的是不是系统菜单。
fn prefers_shell_menu(app: &Rc<AppCtx>) -> bool {
    app.config
        .borrow()
        .context_menu
        .eq_ignore_ascii_case("shell")
}

/// 这一栏此刻弹得出系统菜单吗：压缩包里的条目 Shell 不认识，非 Windows 平台没有。
fn shell_menu_available(app: &Rc<AppCtx>, pane: usize) -> bool {
    cfg!(windows)
        && windui::platform::native_window_handle().is_some()
        && windfm_vfs::split_archive_path(&app.pane(pane).borrow().path).is_none()
}

/// 右键菜单里"换另一种菜单"那一项的快捷提示：只有当它确实是 Ctrl+右键的那一种时才标。
fn other_menu_hint(app: &Rc<AppCtx>, other_is_shell: bool) -> &'static str {
    if prefers_shell_menu(app) != other_is_shell {
        "Ctrl+右键"
    } else {
        "右键"
    }
}

/// 系统原生菜单。弹不出来时退回 WindFM 菜单。
fn shell_menu(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize, pos: Point, background: bool) {
    let dir = app.pane(pane).borrow().path.clone();
    let Some(hwnd) = windui::platform::native_window_handle() else {
        windfm_menu(app, ctx, pane, pos, background);
        return;
    };
    let targets = if background {
        Vec::new()
    } else {
        app.pane(pane).borrow().target_paths()
    };
    // 搜索结果：Shell 菜单按第一项的父目录去解释其余各项，跨目录时会把别的项错认成
    // 那个目录里的同名文件（删错、改错属性）。只有全在同一目录时才用系统菜单，
    // 父目录取那个真实目录；空白处（虚拟目录本身）也没有系统菜单可言。
    let dir = if windfm_vfs::results::is_results(&dir) {
        let parent = targets
            .first()
            .and_then(|p| p.parent())
            .map(Path::to_path_buf);
        match parent {
            Some(par) if targets.iter().all(|t| t.parent() == Some(par.as_path())) => par,
            _ => {
                windfm_menu(app, ctx, pane, pos, background);
                return;
            }
        }
    } else {
        dir
    };
    let mut extra: Vec<(u32, String)> = Vec::new();
    if background {
        extra.push((X_NEW_FILE, "新建文件\tShift+F4".into()));
    } else {
        extra.push((X_PACK, "压缩…\tAlt+F5".into()));
        let has_archive = targets
            .iter()
            .any(|p| windfm_vfs::known_archive_format(p).is_some());
        if has_archive {
            extra.push((X_UNPACK, "解压缩…\tAlt+F9".into()));
            extra.push((X_UNPACK_HERE, "智能解压到本栏".into()));
            extra.push((X_UNPACK_OTHER, "智能解压到另一栏".into()));
        }
        if targets.iter().any(|p| p.is_dir()) {
            extra.push((X_CALC, "计算容量\tSpace".into()));
        }
    }
    extra.push((
        X_WINDFM_MENU,
        format!("WindFM 菜单…\t{}", other_menu_hint(app, false)),
    ));
    let app2 = app.clone();
    // 弹菜单自带消息泵、阻塞到关闭，必须排到本次事件分发返回之后
    ctx.defer_blocking(move || {
        let r = windfm_shell::show_shell_menu(hwnd, &dir, &targets, (pos.x, pos.y), &extra);
        let pending = match r {
            Ok(windfm_shell::MenuChoice::Custom(id)) => match id {
                X_PACK => Some(PendingUi::Command(Command::Pack, pane)),
                X_UNPACK => Some(PendingUi::Command(Command::Unpack, pane)),
                X_UNPACK_HERE => Some(PendingUi::Command(Command::UnpackSmartHere, pane)),
                X_UNPACK_OTHER => Some(PendingUi::Command(Command::UnpackSmartOther, pane)),
                X_CALC => Some(PendingUi::Command(Command::MarkAndCalcSize, pane)),
                X_NEW_FILE => Some(PendingUi::Command(Command::NewFile, pane)),
                _ => Some(PendingUi::Menu {
                    pane,
                    pos,
                    background,
                }),
            },
            Ok(_) => None,
            Err(e) => {
                eprintln!("[windfm] 系统菜单: {e}");
                Some(PendingUi::Menu {
                    pane,
                    pos,
                    background,
                })
            }
        };
        if let Some(p) = pending {
            app2.pending_ui.borrow_mut().push(p);
        }
    });
}

/// WindFM 自己的菜单，末尾挂一项通往系统菜单（弹得出来时）。
fn windfm_menu(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize, pos: Point, background: bool) {
    let mut items = if background {
        background_menu_items(app, pane)
    } else {
        context_menu_items(app, pane)
    };
    if shell_menu_available(app, pane) {
        let app2 = app.clone();
        items.push(MenuItem::separator());
        items.push(
            MenuItem::run(
                "系统菜单…",
                move |ctx| {
                    // 这里还在 WindFM 菜单的回调里；系统菜单自带消息泵，排到下一帧再弹
                    app2.pending_ui.borrow_mut().push(PendingUi::ShellMenu {
                        pane,
                        pos,
                        background,
                    });
                    ctx.mark_dirty_all();
                },
                false,
            )
            .shortcut(other_menu_hint(app, true).to_string()),
        );
    }
    ctx.show_context_menu(pos, items);
}

/// 系统菜单关掉之后的待办：由面板正文每帧调一次。
pub fn run_pending(app: &Rc<AppCtx>, ctx: &mut EventCtx) {
    // 一次取空：交换两栏这类一条命令记两件事（两栏都锁定时各开一个新标签）也要都做完
    let pending: Vec<PendingUi> = std::mem::take(&mut *app.pending_ui.borrow_mut());
    for p in pending {
        match p {
            PendingUi::Command(cmd, pane) => {
                dispatch(app, ctx, cmd, pane);
            }
            PendingUi::Refresh(dirs) => {
                app.refresh_showing(&dirs);
                ctx.mark_dirty_all();
            }
            PendingUi::Tool(id, pane) => {
                run_tool_by_id(app, ctx, &id, pane);
            }
            PendingUi::Type(c, pane) => {
                type_into_panel(app, ctx, c, pane);
            }
            PendingUi::OpenTab(pane, path) => {
                app.new_tab(pane, Some(path));
                ctx.mark_layout_dirty();
                ctx.mark_dirty_all();
            }
            PendingUi::Menu {
                pane,
                pos,
                background,
            } => windfm_menu(app, ctx, pane, pos, background),
            PendingUi::ShellMenu {
                pane,
                pos,
                background,
            } => shell_menu(app, ctx, pane, pos, background),
        }
    }
}

/// 把一个字符喂给面板的快速搜索，效果同直接在列表上打字。
///
/// 走这条路的是"焦点不在面板上"的那些字符——点过工具栏之后接着打字，用户的意思
/// 显然还是搜文件，而不是让这一下掉进空气里。输入框不受影响：它自己会消费字符键，
/// 根本轮不到这里（见 `main.rs` 的 `on_shortcut`）。
fn type_into_panel(app: &Rc<AppCtx>, ctx: &mut EventCtx, c: char, pane: usize) {
    let (opts, auto_filter, stop_empty) = {
        let cfg = app.config.borrow();
        (
            cfg.match_opts(),
            cfg.quick_search_filter,
            cfg.quick_search_stop_empty,
        )
    };
    {
        let mut p = app.pane(pane).borrow_mut();
        if auto_filter {
            p.begin_filter(&opts);
        }
        if !p.push_search(c, &opts, stop_empty) {
            return;
        }
        if p.filtering {
            p.rebuild_visible(&opts);
        } else {
            let n = p.entries.len();
            let start = p.sel.cursor;
            let hit = (0..n).map(|k| (start + k) % n).find(|&i| {
                windfm_core::name_matches(p.entries[i].display_name(), &p.quick_search, &opts)
            });
            if let Some(i) = hit {
                p.sel.cursor = i;
                p.ensure_visible = true;
            }
        }
    }
    // 焦点顺势收回面板：接着还要再打几个字
    app.focus_pane.set(Some(pane));
    app.update_status(pane);
    ctx.mark_layout_dirty();
    ctx.mark_dirty_all();
}

/// F10 按内容比较。取哪两个文件（TC 的规则）：本栏正好标记了两个文件 → 比它们；
/// 否则本栏光标文件 vs 另一栏的光标文件（它是文件时），再不然 vs 另一栏同名文件。
/// 配了 compare_tool 就交给它，否则内置逐字节比较，结果用提示条报。
fn compare_content(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize) {
    let pair: Result<(PathBuf, PathBuf), String> = (|| {
        let p = app.pane(pane).borrow();
        let marked: Vec<PathBuf> = p
            .entries
            .iter()
            .filter(|e| p.sel.is_marked(&e.name) && !e.is_dir_like())
            .map(|e| p.path.join(&e.name))
            .collect();
        if marked.len() == 2 {
            return Ok((marked[0].clone(), marked[1].clone()));
        }
        let a = p
            .cursor_entry()
            .filter(|e| !e.is_parent() && !e.is_dir_like())
            .map(|e| p.path.join(&e.name))
            .ok_or("光标要停在一个文件上（或正好标记两个文件）")?;
        let name = a.file_name().map(|n| n.to_os_string()).unwrap_or_default();
        drop(p);
        let o = app.pane(AppCtx::other(pane)).borrow();
        let b = match o
            .cursor_entry()
            .filter(|e| !e.is_parent() && !e.is_dir_like())
        {
            Some(e) => o.path.join(&e.name),
            None => o.path.join(&name),
        };
        if !b.is_file() {
            return Err(format!(
                "另一栏没有可比较的文件（也没有同名的 {}）",
                name.to_string_lossy()
            ));
        }
        if a == b {
            return Err("两边是同一个文件".into());
        }
        Ok((a, b))
    })();
    let (a, b) = match pair {
        Ok(x) => x,
        Err(e) => {
            ctx.toast_err(e);
            return;
        }
    };
    let tool = app.config.borrow().compare_tool.trim().to_string();
    if !tool.is_empty() {
        let args = format!("\"{}\" \"{}\"", a.display(), b.display());
        let cwd = a.parent().map(Path::to_path_buf).unwrap_or_default();
        if let Err(e) = windfm_shell::run_tool(&tool, &args, &cwd) {
            ctx.toast_err(e);
        }
        return;
    }
    // 大文件逐字节比要一会儿，别卡住界面：后台线程比完用提示条回报
    let tx = app.tx.clone();
    let (na, nb) = (
        a.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        b.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
    );
    ctx.toast(format!("正在比较 {na} 与 {nb}…"));
    std::thread::spawn(move || {
        use windfm_ops::compare::{compare_files, Outcome};
        use windui::event::ToastKind;
        let (text, kind) = match compare_files(&a, &b) {
            Ok(Outcome::Same { bytes }) => (
                format!(
                    "{na} 与 {nb} 内容相同（{}）",
                    windfm_core::format::human_size(bytes)
                ),
                ToastKind::Success,
            ),
            Ok(Outcome::Differ {
                offset,
                len_a,
                len_b,
            }) => (
                format!(
                    "{na} 与 {nb} 不同：从第 {} 字节起（大小 {} / {}）",
                    windfm_core::format::grouped(offset),
                    windfm_core::format::human_size(len_a),
                    windfm_core::format::human_size(len_b)
                ),
                ToastKind::Info,
            ),
            Err(e) => (format!("比较失败: {e}"), ToastKind::Error),
        };
        let _ = tx.send(crate::app::UiMsg::Toast { text, kind });
    });
}

/// 由松手坐标确定面板内的目标目录。
pub fn internal_drop_destination(
    app: &AppCtx,
    viewports: crate::app::DragViewports,
    pos: Point,
) -> Option<PathBuf> {
    // 落在标签上：放进那个标签的目录（不必先切过去）
    if let Some((pane, k)) = app.drag_tab_at(pos) {
        return app.tab_paths(pane).get(k).cloned();
    }
    let (pane, row, _) = app.drag_target_at(viewports, pos)?;
    let ps = app.pane(pane).borrow();
    match row.and_then(|r| ps.entries.get(r)) {
        Some(e) if e.is_parent() => ps.path.parent().map(Path::to_path_buf),
        Some(e) if e.is_dir_like() => Some(ps.path.join(&e.name)),
        _ => Some(ps.path.clone()),
    }
}

/// 外部程序把文件拖进某一栏：落进该栏当前目录，按着 Shift 是移动。
pub fn drop_external(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize, paths: &[PathBuf]) {
    // 这一栏正被预览盖着：落点看着是预览，放进被盖住的目录用户根本看不见
    if app.preview_pane() == Some(pane) {
        ctx.toast("预览里不能放入文件；先关掉预览（Ctrl+Q）或拖到另一栏");
        return;
    }
    let dest = app.pane(pane).borrow().path.clone();
    if std::env::var_os("WINDFM_TRACE").is_some() {
        eprintln!(
            "[windfm] 外部拖入 pane{pane} → {}: {} 项 {:?}",
            dest.display(),
            paths.len(),
            paths
        );
    }
    app.active.set(pane);
    // 从压缩包拖出又落回自己：换回包内路径，直接从包里复制（见 AppCtx::archive_drag）
    let paths = match &*app.archive_drag.borrow() {
        Some((placeholders, sources)) if paths.iter().all(|p| placeholders.contains(p)) => paths
            .iter()
            .filter_map(|p| {
                let i = placeholders.iter().position(|x| x == p)?;
                sources.get(i).cloned()
            })
            .collect(),
        _ => paths.to_vec(),
    };
    start_drop(app, ctx, paths, dest, !windfm_shell::shift_held());
}

pub fn start_drop(
    app: &Rc<AppCtx>,
    ctx: &mut EventCtx,
    sources: Vec<PathBuf>,
    dest: PathBuf,
    copy: bool,
) {
    // 全部源都已经在目标目录里：什么都不做
    let all_same = sources
        .iter()
        .all(|s| s.parent().is_some_and(|p| crate::app::same_dir(p, &dest)));
    if sources.is_empty() || all_same {
        return;
    }
    if sources.iter().any(|s| crate::app::same_dir(s, &dest)) {
        ctx.toast("不能把目录拖到它自己里面");
        return;
    }
    if app.config.borrow().confirm_copy {
        let title = if copy { "复制" } else { "移动" };
        let hint = format!("{title} {} 项到：", sources.len());
        crate::ui::open_input(
            app,
            ctx,
            InputKind::Drop { sources, copy },
            title,
            &hint,
            &dest.to_string_lossy(),
        );
    } else {
        submit_transfer(app, ctx, copy, sources, dest);
    }
}

/// Ctrl+V 要粘的文件。
struct PasteSource {
    paths: Vec<PathBuf>,
    cut: bool,
    /// 来自系统剪贴板（资源管理器、别的文件管理器或我们自己放的），而非内部剪贴板。
    from_system: bool,
}

/// 系统剪贴板上的文件优先：资源管理器复制来的、我们自己放上去的都在那儿。其次才是
/// 仍然有效的内部剪贴板（压缩包里的路径）。
fn clipboard_files(app: &Rc<AppCtx>) -> Option<PasteSource> {
    if let Some(f) = windfm_shell::get_clipboard_files() {
        return Some(PasteSource {
            paths: f.paths,
            cut: f.cut,
            from_system: true,
        });
    }
    let cb = app.clipboard.borrow();
    cb.valid().then(|| PasteSource {
        paths: cb.paths.clone(),
        cut: cb.cut,
        from_system: false,
    })
}

/// 粘贴可不可用（文件，或能存成文件的文本 / 图像）：只问格式不取数据，菜单与工具栏
/// 每次刷新都会问。
fn clipboard_can_paste(app: &Rc<AppCtx>) -> bool {
    windfm_shell::clipboard_has_pasteable() || app.clipboard.borrow().valid()
}

/// 提交复制 / 移动任务。
pub fn submit_transfer(
    app: &Rc<AppCtx>,
    _ctx: &mut EventCtx,
    copy: bool,
    sources: Vec<PathBuf>,
    dest: PathBuf,
) {
    submit_transfer_as(app, copy, sources, dest, None);
}

/// 同 [`submit_transfer`]，可让唯一的源在目标里改名（`rename`）。提交成了返回任务 id。
pub fn submit_transfer_as(
    app: &Rc<AppCtx>,
    copy: bool,
    sources: Vec<PathBuf>,
    dest: PathBuf,
    rename: Option<std::ffi::OsString>,
) -> Option<windfm_ops::JobId> {
    if windfm_vfs::results::is_results(&dest) {
        app.toast_err("搜索结果不是目录，不能往里复制 / 移动");
        return None;
    }
    app.remember_dest(&dest);
    // 提示发往主窗（`app.toast_*`）：从对话框里调到这儿时对话框正要关，它自己的提示会丢
    // 压缩包文件本身对外是普通文件（metadata 不报目录），但作为复制目标它就是"包根目录"：
    // 压缩（目标是 zip）走的正是这条路，不能被"不是目录"挡住
    let dest_is_archive = windfm_vfs::known_archive_format(&dest).is_some() && dest.is_file();
    if !dest_is_archive && !app.is_dir(&dest) {
        app.toast_err(format!("目标不是目录: {}", dest.display()));
        return None;
    }
    if let Some((archive, _)) = windfm_vfs::split_archive_path(&dest) {
        if !archive_writable(&archive) {
            app.toast_err("该格式的压缩包只读，不能往里写");
            return None;
        }
    }
    if !copy {
        // 只看包**内**的源：移动一个 .7z 文件本身是普通的文件移动，与包可不可写无关
        let read_only_src = sources
            .iter()
            .filter_map(|s| windfm_vfs::split_archive_path(s))
            .any(|(a, rel)| !rel.is_empty() && !archive_writable(&a));
        if read_only_src {
            app.toast_err("该格式的压缩包只读，不能从中移出，请改用复制");
            return None;
        }
    }
    let verb = if copy { "复制" } else { "移动" };
    let title = match &rename {
        Some(n) if sources.len() == 1 => format!(
            "{verb} {} → {}",
            sources[0].file_name().unwrap_or_default().to_string_lossy(),
            dest.join(n).display()
        ),
        _ => format!("{verb} {} 项 → {}", sources.len(), dest.display()),
    };
    Some(app.submit_job(
        JobSpec {
            kind: if copy { JobKind::Copy } else { JobKind::Move },
            sources,
            dest_dir: Some(dest),
            rename,
        },
        title,
    ))
}

/// 新建目录（`mkdir`）或空文件。
fn create_entry(app: &Rc<AppCtx>, pane: usize, dir: PathBuf, mkdir: bool, text: &str) {
    let target = dir.join(text);
    let in_archive = windfm_vfs::split_archive_path(&dir).is_some();
    // `create_dir_all` 对已存在的目录是**幂等成功**：不报错、不提示，只把
    // 光标挪过去。自从新建框预填光标处那一项的名字之后，F7 + Enter 这个肌肉
    // 记忆正好会落在一个已存在的目录上，用户会以为新建成功了。先探一下，
    // 事后出声说明什么都没建。
    let existed = mkdir && !in_archive && target.is_dir();
    let r = if in_archive {
        if mkdir {
            app.vfs.mkdir(&target)
        } else if app.vfs.exists(&target) {
            Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "已存在",
            ))
        } else {
            app.vfs.create(&target).and_then(|mut w| w.flush())
        }
    } else if mkdir {
        std::fs::create_dir_all(&target)
    } else {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map(|_| ())
    };
    match r {
        Ok(()) => created(app, pane, dir, text, existed),
        Err(e) if app.can_elevate(&e, &target) => {
            let what = if mkdir {
                "新建此文件夹"
            } else {
                "新建此文件"
            };
            app.ask_elevate(
                format!("你需要提供管理员权限才能{what}：\n{}", target.display()),
                ElevatedOp::Create {
                    pane,
                    dir,
                    mkdir,
                    text: text.to_string(),
                },
            );
        }
        Err(e) => app.toast_err(format!("创建失败: {e}")),
    }
}

/// 新建成功之后：光标落到新建项上（多级目录取第一级）。
fn created(app: &Rc<AppCtx>, pane: usize, dir: PathBuf, text: &str, existed: bool) {
    let first = text
        .split(['/', '\\'])
        .find(|s| !s.is_empty())
        .unwrap_or(text)
        .to_string();
    if existed {
        app.toast(format!("目录已存在，未新建：{first}"));
    }
    app.navigate(pane, dir, Some(first), false);
}

/// 确认框上点了"以管理员身份继续"：把刚才被拒的那一步交给辅助进程重做。
///
/// 放到后台线程：拉起辅助进程要等 UAC 和进程启动，界面线程不能跟着冻住；而且后台
/// 任务可能正占着辅助进程的连接，界面线程在那把锁上干等也不行。做完经通道回主窗收尾。
fn run_elevated(app: &Rc<AppCtx>, op: ElevatedOp) {
    let Some(admin) = app.admin.clone() else {
        return;
    };
    let tx = app.tx.clone();
    std::thread::spawn(move || {
        let r = admin.start().and_then(|_| match &op {
            ElevatedOp::Create {
                dir, mkdir, text, ..
            } => {
                let target = dir.join(text);
                if *mkdir {
                    admin.mkdir_all(&target)
                } else {
                    admin.create_new(&target)
                }
            }
            ElevatedOp::Rename { from, to, .. } => admin.rename(from, to),
        });
        let _ = tx.send(UiMsg::ElevatedDone {
            op,
            result: r.map_err(|e| e.to_string()),
        });
    });
}

/// [`run_elevated`] 的结果回到了主窗。
pub fn elevated_done(app: &Rc<AppCtx>, op: ElevatedOp, result: Result<(), String>) {
    match (op, result) {
        (
            ElevatedOp::Create {
                pane, dir, text, ..
            },
            Ok(()),
        ) => created(app, pane, dir, &text, false),
        (
            ElevatedOp::Rename {
                pane,
                dir,
                old,
                new_name,
                from,
                to,
            },
            Ok(()),
        ) => renamed(app, pane, dir, &old, new_name, &from, &to),
        (ElevatedOp::Create { .. }, Err(e)) => app.toast_err(format!("创建失败: {e}")),
        (ElevatedOp::Rename { .. }, Err(e)) => app.toast_err(format!("重命名失败: {e}")),
    }
}

/// 输入对话框按了确定。
pub fn input_ok(app: &Rc<AppCtx>, ctx: &mut EventCtx) {
    let kind = app.dialogs.input_kind.borrow_mut().take();
    // 对话框是独立窗口：这里的 ctx 是它的，关掉它；结果提示要发到主窗（`app.toast_*`）
    ctx.request_close();
    let text = app.dialogs.input_text.get().trim().to_string();
    let pane = app.active_pane();
    let Some(kind) = kind else { return };
    match kind {
        InputKind::MkDir | InputKind::NewFile => {
            if text.is_empty() {
                return;
            }
            let dir = app.pane(pane).borrow().path.clone();
            let mkdir = matches!(kind, InputKind::MkDir);
            create_entry(app, pane, dir, mkdir, &text);
        }
        InputKind::Rename { old } => do_rename(app, pane, &old, &text),
        InputKind::GoTo => {
            if text.is_empty() {
                return;
            }
            go_to_text(app, ctx, pane, &text);
        }
        InputKind::Drop { sources, copy } => {
            if text.is_empty() {
                return;
            }
            let dest = expand_path(&text, &app.pane(pane).borrow().path);
            submit_transfer(app, ctx, copy, sources, dest);
        }
    }
}

/// 地址栏 / 跳转对话框提交：路径、`~`、环境变量、相对路径都认。
pub fn go_to_text(app: &Rc<AppCtx>, _ctx: &mut EventCtx, pane: usize, text: &str) {
    let base = app.pane(pane).borrow().path.clone();
    let target = expand_path(text, &base);
    let meta = app.vfs.metadata(&target).ok();
    if meta.as_ref().is_some_and(|m| m.is_dir) {
        app.navigate(pane, target, None, true);
    } else if meta.is_some() {
        // 输入的是文件：进它所在目录并把光标放上去
        let name = target.file_name().map(|n| n.to_string_lossy().into_owned());
        if let Some(dir) = target.parent() {
            app.navigate(pane, dir.to_path_buf(), name, true);
        }
    } else {
        app.toast_err(format!("路径不存在: {}", target.display()));
        app.addr[pane].set(base.to_string_lossy().into_owned());
    }
}

/// 改名并把光标 / 标记跟过去。就地编辑与对话框两条路都走这里。
pub fn do_rename(app: &Rc<AppCtx>, pane: usize, old: &str, text: &str) {
    let text = text.trim();
    // `old` 是条目名：普通目录里是文件名；搜索结果里是完整路径，用户只改了最后一段
    let old_base = windfm_core::last_segment(old);
    if text.is_empty() || text == old_base {
        return;
    }
    if text.contains(['/', '\\']) {
        app.toast_err("文件名里不能有路径分隔符");
        return;
    }
    let dir = app.pane(pane).borrow().path.clone();
    let from = dir.join(old);
    let to = from
        .parent()
        .map_or_else(|| dir.join(text), |p| p.join(text));
    // 改名后的条目名：与 `old` 同一种写法（文件名 / 完整路径）
    let new_name = if old_base.len() == old.len() {
        text.to_string()
    } else {
        to.to_string_lossy().into_owned()
    };
    match app.vfs.rename(&from, &to) {
        Ok(()) => renamed(app, pane, dir, old, new_name, &from, &to),
        Err(e) if app.can_elevate(&e, &from) => app.ask_elevate(
            format!("你需要提供管理员权限才能重命名：\n{}", from.display()),
            ElevatedOp::Rename {
                pane,
                dir,
                old: old.to_string(),
                new_name,
                from,
                to,
            },
        ),
        Err(e) => app.toast_err(format!("重命名失败: {e}")),
    }
}

/// 改名成功之后：标记与光标跟过去。
fn renamed(
    app: &Rc<AppCtx>,
    pane: usize,
    dir: PathBuf,
    old: &str,
    new_name: String,
    from: &Path,
    to: &Path,
) {
    // 标记跟着改名
    let mut p = app.pane(pane).borrow_mut();
    let entries = std::mem::take(&mut p.entries);
    if let Some(e) = entries.iter().find(|e| e.name == old) {
        if p.sel.is_marked(old) {
            p.sel.set(e, false);
            let mut renamed = e.clone();
            renamed.name = new_name.clone();
            p.sel.set(&renamed, true);
        }
    }
    p.entries = entries;
    drop(p);
    // 搜索结果登记的是旧路径：改名后要换成新路径，否则重列时这一项就消失了
    if windfm_vfs::results::is_results(&dir) {
        windfm_vfs::results::rename(&dir, from, to);
    }
    app.navigate(pane, dir, Some(new_name), false);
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
        // `%$Desktop%` 这类已知文件夹与 `%TEMP%` 这类环境变量同样支持，写法与
        // 常用目录配置、与 TC 都一致——地址栏里能敲的和配置里能写的不该是两套。
        let val = match var.strip_prefix('$') {
            Some(known) => windfm_core::hotdirs::known_folder(known)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            None => std::env::var(var).unwrap_or_default(),
        };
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
pub fn confirm_ok(app: &Rc<AppCtx>, ctx: &mut EventCtx) {
    let kind = app.dialogs.confirm_kind.borrow_mut().take();
    ctx.request_close();
    match kind {
        Some(ConfirmKind::DeleteTrash(paths)) => {
            let title = format!("删除到回收站 {} 项", paths.len());
            app.submit_job(
                JobSpec {
                    kind: JobKind::DeleteTrash,
                    sources: paths,
                    dest_dir: None,
                    rename: None,
                },
                title,
            );
        }
        Some(ConfirmKind::DeletePermanent(paths)) => {
            let title = format!("永久删除 {} 项", paths.len());
            app.submit_job(
                JobSpec {
                    kind: JobKind::DeletePermanent,
                    sources: paths,
                    dest_dir: None,
                    rename: None,
                },
                title,
            );
        }
        Some(ConfirmKind::CancelJob(id)) => app.cancel_jobs(id),
        Some(ConfirmKind::ExtractToClipboard(paths)) => {
            if start_clip_extract(app, paths) {
                ctx.toast("正在后台解压到临时目录，完成后可粘贴到其他程序");
            }
        }
        Some(ConfirmKind::QuitWithJobs) => {
            // 记下"问过了"，再请求一次关窗——这一次 on_close_request 会直接放行。
            // 那条路上会 cancel_all，未完成的任务就此作废，用户刚刚点的正是这个。
            app.quit_confirmed.set(true);
            ctx.request_close();
        }
        Some(ConfirmKind::Elevate(op)) => run_elevated(app, op),
        None => {}
    }
}

/// 冲突对话框的按钮。
pub fn conflict_reply(app: &Rc<AppCtx>, ctx: &mut EventCtx, decision: Decision, all: bool) {
    ctx.request_close();
    if let Some(tx) = app.dialogs.conflict_reply.borrow_mut().take() {
        let _ = tx.send((decision, all));
    }
}

/// "需要管理员权限"对话框的按钮。
pub fn admin_reply(app: &Rc<AppCtx>, ctx: &mut EventCtx, decision: AdminDecision) {
    ctx.request_close();
    app.answer_admin(decision);
}

/// 某个**去处**的右键菜单：盘符栏上的盘符、面包屑上的某一段，共用这一套。
///
/// 和文件列表的右键菜单不是一回事：那里的对象是"选中的文件"，给的是复制 / 删除；
/// 这里的对象是"一个目录"，用户想的是"到那儿去"——所以是三种打开方式加上路径与属性。
/// 此前这两处根本没接右键，点了毫无反应。
/// 按住 Shift 时这个命令该换成哪一个。
///
/// 工具栏按钮与菜单项都没法从点击事件里拿到修饰键（`on_click` 只给 ctx），所以在
/// 执行的那一刻问一次系统。Shift+删除 = 永久删除是 Windows 通行的约定，工具栏上
/// 的删除按钮此前不认这个修饰，按住 Shift 点它照样进回收站。
pub fn shift_variant(cmd: Command) -> Option<Command> {
    match cmd {
        Command::Delete => Some(Command::DeletePermanent),
        _ => None,
    }
}

/// 同 [`dispatch`]，但先套用 Shift 变体。工具栏与快捷方式类入口走它。
pub fn dispatch_with_mods(app: &Rc<AppCtx>, ctx: &mut EventCtx, cmd: Command, pane: usize) -> bool {
    let cmd = if windfm_shell::shift_held() {
        shift_variant(cmd).unwrap_or(cmd)
    } else {
        cmd
    };
    dispatch(app, ctx, cmd, pane)
}

pub fn location_menu(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize, path: PathBuf, at: Point) {
    let other = AppCtx::other(pane);
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let mut items = Vec::new();

    let (a, p) = (app.clone(), path.clone());
    items.push(MenuItem::run(
        "在本栏打开",
        move |_| a.navigate(pane, p.clone(), None, true),
        false,
    ));
    let (a, p) = (app.clone(), path.clone());
    items.push(MenuItem::run(
        "在另一栏打开",
        move |_| {
            a.active.set(other);
            a.navigate(other, p.clone(), None, true);
        },
        false,
    ));
    let (a, p) = (app.clone(), path.clone());
    items.push(MenuItem::run(
        "在新标签打开",
        move |_| a.new_tab(pane, Some(p.clone())),
        false,
    ));

    items.push(MenuItem::separator());
    let text = path.to_string_lossy().into_owned();
    items.push(MenuItem::run(
        "复制路径",
        move |ctx| ctx.clipboard_set(&text),
        false,
    ));
    let p = path.clone();
    items.push(MenuItem::run(
        format!("{name} 的属性…"),
        move |_| {
            if let Err(e) = windfm_shell::show_properties(&p) {
                eprintln!("[windfm] 属性: {e}");
            }
        },
        false,
    ));
    ctx.show_menu(at, items, 200);
}

fn drive_menu(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize) {
    // 键盘唤起：没有按钮可依，锚在盘符栏左上角。
    let b = ctx.bounds();
    drive_menu_items(app, pane, |items| {
        ctx.show_menu(Point::new(b.x + 8, b.y + 8), items, 220)
    });
}

/// 同 [`drive_menu`]，但锚在指定位置（盘符栏右侧那个下拉钮的正下方）。
///
/// `drive_menu` 用的是 `ctx.bounds()`——**整条盘符栏**的矩形，于是菜单一律贴在
/// 它的左沿，离按钮十万八千里。键盘唤起时没有按钮可依，仍走那条。
pub fn drive_menu_at(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize, at: Point) {
    drive_menu_items(app, pane, |items| ctx.show_menu(at, items, 220));
}

/// 构造驱动器列表的菜单项，交给 `f` 去弹。两个入口共用。
fn drive_menu_items(app: &Rc<AppCtx>, pane: usize, f: impl FnOnce(Vec<MenuItem>)) {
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
    f(items);
}

/// 把常用目录树翻成菜单项。子菜单原样嵌套，分隔线原样保留。
///
/// 递归而不是摊平：分组的价值就在于"平时收着"，摊开三十条系统目录等于没分组。
fn hot_items(app: &Rc<AppCtx>, pane: usize, nodes: Vec<windfm_core::HotNode>) -> Vec<MenuItem> {
    use windfm_core::HotNode;
    nodes
        .into_iter()
        .map(|n| match n {
            HotNode::Separator => MenuItem::separator(),
            HotNode::Dir {
                title,
                path,
                mnemonic,
            } => {
                let app2 = app.clone();
                let mi = MenuItem::run(
                    title,
                    move |ctx| {
                        // 存在性在这一刻才查：U 盘拔了、网络盘断了都是常事，
                        // 建菜单时查过不代表点下去还在。
                        if path.is_dir() {
                            app2.navigate(pane, path.clone(), None, true);
                        } else {
                            ctx.toast_err(format!("目录不存在: {}", path.display()));
                        }
                    },
                    false,
                );
                match mnemonic {
                    Some(m) => mi.mnemonic(m),
                    None => mi,
                }
            }
            HotNode::Submenu {
                title,
                mnemonic,
                items,
            } => {
                let mi = MenuItem::submenu(title, hot_items(app, pane, items));
                match mnemonic {
                    Some(m) => mi.mnemonic(m),
                    None => mi,
                }
            }
        })
        .collect()
}

/// 视图模式 → 切到它的命令。**全应用只此一张表**：菜单的单选勾、右键的视图子菜单、
/// 工具栏的分段控件都从这里取，加一种视图时不会漏改其中一处。
///
/// 反向（命令 → 模式）由 [`view_of_command`] 按 `ViewMode::ALL` 反查，不另立表。
pub fn view_command(v: crate::view::ViewMode) -> Command {
    match v {
        crate::view::ViewMode::Details => Command::ViewDetails,
        crate::view::ViewMode::List => Command::ViewList,
        crate::view::ViewMode::Icons => Command::ViewIcons,
    }
}

/// [`view_command`] 的反向查找；不是视图命令就返回 None。
pub fn view_of_command(cmd: Command) -> Option<crate::view::ViewMode> {
    crate::view::ViewMode::ALL
        .into_iter()
        .find(|v| view_command(*v) == cmd)
}

fn set_view(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize, mode: crate::view::ViewMode) {
    app.set_view(pane, mode);
    // 内容高度变了，滚动条量程跟着变——只 mark_dirty 的话列表会用旧量程画一帧
    ctx.mark_layout_dirty();
    ctx.mark_dirty_all();
}

fn hotdirs_menu(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize) {
    let mut items = Vec::new();
    let cur = app.pane(pane).borrow().path.clone();
    // 搜索结果不是一个能记下来的目录（重启就失效）
    let can_add = !windfm_vfs::results::is_results(&cur);
    {
        let app2 = app.clone();
        let cur2 = cur.clone();
        items.push(
            MenuItem::run(
                "添加当前目录",
                move |ctx| {
                    let title = cur2
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| cur2.to_string_lossy().into_owned());
                    app2.hotdirs
                        .borrow_mut()
                        .push(HotDir::dir(&title, &cur2.to_string_lossy()));
                    app2.save_hotdirs();
                    ctx.toast_ok("已加入常用目录");
                },
                false,
            )
            .enabled(can_add),
        );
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
    let tree = app.hotdirs_tree();
    if tree.is_empty() {
        items.push(MenuItem::run("（空）", |_| {}, false).enabled(false));
    }
    items.extend(hot_items(app, pane, tree));
    let b = ctx.bounds();
    ctx.show_menu(Point::new(b.x + 8, b.y + 8), items, 240);
}

fn history_menu(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize) {
    let Some(items) = history_menu_items(app, ctx, pane) else {
        return;
    };
    let b = ctx.bounds();
    ctx.show_menu(Point::new(b.x + 8, b.y + 8), items, 260);
}

/// 地址行右侧的「历史目录」按钮：菜单作为下拉出现在按钮正下方。
///
/// 与键盘唤起（[`history_menu`]）分开：键盘唤起时 `ctx.bounds()` 是整个面板，
/// 贴着它下沿弹会落到窗口底部；按钮点开时它就是按钮本身，下拉才对得上。
pub fn history_dropdown(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize) {
    let Some(items) = history_menu_items(app, ctx, pane) else {
        return;
    };
    let b = ctx.bounds();
    ctx.show_dropdown_menu(b, items);
}

/// 历史菜单直接列出的条数；更早的收进「更早的目录」子菜单。
const HISTORY_MENU_TOP: usize = 25;

/// 全局最近去过的目录（两栏、所有标签共用），跳过本栏此刻所在的目录；最近的
/// [`HISTORY_MENU_TOP`] 个直接列出，其余收进子菜单。一个都没有时提示并返回 `None`。
fn history_menu_items(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize) -> Option<Vec<MenuItem>> {
    let here = app.pane(pane).borrow().path.clone();
    let recent: Vec<PathBuf> = app
        .recent_dirs
        .borrow()
        .dirs
        .iter()
        .filter(|p| !crate::app::same_dir(p, &here))
        .cloned()
        .collect();
    if recent.is_empty() {
        ctx.toast("还没有历史目录");
        return None;
    }
    let item = |p: PathBuf| {
        let app2 = app.clone();
        MenuItem::run(
            p.to_string_lossy().into_owned(),
            move |_| app2.navigate(pane, p.clone(), None, true),
            false,
        )
    };
    let mut items: Vec<MenuItem> = Vec::new();
    let mut older: Vec<MenuItem> = Vec::new();
    for (i, p) in recent.into_iter().enumerate() {
        if i < HISTORY_MENU_TOP {
            items.push(item(p));
        } else {
            older.push(item(p));
        }
    }
    if !older.is_empty() {
        items.push(MenuItem::separator());
        items.push(MenuItem::submenu(
            format!("更早的目录（{}）", older.len()),
            older,
        ));
    }
    Some(items)
}

/// 面板空白区右键：针对当前目录的菜单。
pub fn background_menu_items(app: &Rc<AppCtx>, pane: usize) -> Vec<MenuItem> {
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
    // 压缩包里的目录 Shell 不认识：终端开不到那里，属性也读不到
    let in_archive = windfm_vfs::split_archive_path(&app.pane(pane).borrow().path).is_some();
    let mut items = vec![
        item(Command::MkDir, true),
        item(Command::NewFile, true),
        item(Command::ClipboardPaste, clipboard_can_paste(app)),
        MenuItem::separator(),
        view_submenu(app, pane),
        item(Command::MarkAll, true),
        item(Command::Refresh, true),
    ];
    if !in_archive {
        items.push(item(Command::OpenTerminal, true));
        items.push(item(Command::Properties, true));
    }
    items
}

/// 「视图」子菜单，当前模式打勾。
///
/// 快捷键（Ctrl+F1/F2）之外还给一条鼠标路径：视图是个一眼能看出对错的设置，
/// 试一下比查快捷键表快，而"现在是哪种"只有勾选标记说得清。
fn view_submenu(app: &Rc<AppCtx>, pane: usize) -> MenuItem {
    use crate::view::ViewMode;
    let cur = app.pane(pane).borrow().view;
    let km = app.keymap.borrow();
    let items: Vec<MenuItem> = ViewMode::ALL
        .into_iter()
        .map(|mode| {
            let cmd = view_command(mode);
            let app2 = app.clone();
            // run 的第三个参数就是勾选态（当前模式打勾）
            let mut mi = MenuItem::run(
                mode.label(),
                move |ctx| {
                    dispatch(&app2, ctx, cmd, pane);
                },
                mode == cur,
            );
            if let Some(k) = km.chords_of(cmd).first() {
                mi = mi.shortcut(k.clone());
            }
            mi
        })
        .collect();
    MenuItem::submenu("视图", items)
}

/// 右键对象的特征，决定 [`item_menu_plan`] 给出哪些项。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MenuTarget {
    /// 操作对象不止一项（标记了多项）。
    pub multi: bool,
    /// 光标项是目录（含指向目录的链接）。
    pub cursor_dir: bool,
    /// 光标项是压缩包。
    pub cursor_archive: bool,
    /// 光标处的压缩包 Enter 时交给系统打开（`archive_open_external_exts`）。
    pub archive_external: bool,
    /// 操作对象里有压缩包（解压缩只认它们）。
    pub any_archive: bool,
    /// 本栏在压缩包里：Shell 认不得这些路径，终端、属性、包中包都无从谈起。
    pub in_archive: bool,
}

/// 菜单里的一格：命令（标签为空就用命令自己的显示名）、分隔线或子菜单。
#[derive(Debug, PartialEq)]
pub(crate) enum Slot {
    Cmd(Command, &'static str),
    Sep,
    Sub(&'static str, Vec<Slot>),
}

/// 条目右键菜单的骨架。
///
/// 取舍：**这类对象用不上的项隐藏**（目录没有查看 / 编辑，多选时没有只对光标项起作用的
/// 打开 / 重命名），**用得上但此刻不可用的项禁用**（剪贴板空时的粘贴，在渲染时判）——
/// 同类对象的菜单结构稳定，不同类对象各自都短。所有项平铺时菜单高过常见窗口，
/// 末尾的项会被挤出可视区，这也是要分类收短的直接原因。
pub(crate) fn item_menu_plan(t: &MenuTarget) -> Vec<Slot> {
    use Slot::{Cmd, Sep, Sub};
    let mut v = Vec::new();
    if !t.multi {
        if t.cursor_dir {
            v.push(Cmd(Command::Enter, "进入"));
        } else if t.cursor_archive && !t.in_archive {
            // Enter 是哪个动作取决于配置，另一个动作单列一项，两者不重复
            if t.archive_external {
                v.push(Cmd(Command::Enter, "打开"));
                v.push(Cmd(Command::EnterArchive, ""));
            } else {
                v.push(Cmd(Command::Enter, "进入压缩包"));
                v.push(Cmd(Command::OpenWithDefault, ""));
            }
        } else {
            // 普通文件 Enter 就是用默认程序打开，不再另列「用默认程序打开」
            v.push(Cmd(Command::Enter, "打开"));
            v.push(Cmd(Command::View, ""));
            v.push(Cmd(Command::Edit, ""));
        }
        v.push(Sep);
    }
    v.push(Cmd(Command::Copy, ""));
    v.push(Cmd(Command::Move, ""));
    if !t.multi {
        v.push(Cmd(Command::Rename, ""));
    }
    v.push(Cmd(Command::Delete, ""));
    v.push(Sep);
    v.push(Cmd(Command::Pack, ""));
    // 包中包暂不支持解压
    if t.any_archive && !t.in_archive {
        v.push(Cmd(Command::Unpack, ""));
        v.push(Sub(
            "智能解压",
            vec![
                Cmd(Command::UnpackSmartHere, "到本栏"),
                Cmd(Command::UnpackSmartOther, "到另一栏"),
            ],
        ));
    }
    v.push(Sep);
    v.push(Cmd(Command::ClipboardCopy, ""));
    v.push(Cmd(Command::ClipboardCut, ""));
    v.push(Cmd(Command::ClipboardPaste, ""));
    v.push(Sub(
        "复制路径",
        vec![
            Cmd(Command::CopyFullPaths, ""),
            Cmd(Command::CopyNames, ""),
            Cmd(Command::CopyDirPath, ""),
        ],
    ));
    v.push(Sep);
    // 目录级操作：TC 式的满屏列表常常没有空白处可点，所以这里留个入口，收进子菜单
    let mut dir_ops = vec![Cmd(Command::MkDir, ""), Cmd(Command::NewFile, "")];
    if !t.in_archive {
        dir_ops.push(Cmd(Command::OpenTerminal, ""));
    }
    dir_ops.push(Cmd(Command::Refresh, ""));
    v.push(Sub("当前目录", dir_ops));
    if !t.in_archive {
        v.push(Cmd(Command::Properties, ""));
    }
    v
}

/// 把 [`item_menu_plan`] 的骨架变成菜单项：挂快捷键提示、判此刻是否可用。
fn render_slots(app: &Rc<AppCtx>, pane: usize, slots: Vec<Slot>) -> Vec<MenuItem> {
    slots
        .into_iter()
        .map(|s| match s {
            Slot::Sep => MenuItem::separator(),
            Slot::Sub(title, sub) => MenuItem::submenu(title, render_slots(app, pane, sub)),
            Slot::Cmd(cmd, label) => {
                let app2 = app.clone();
                let label = if label.is_empty() { cmd.label() } else { label };
                let mut mi = MenuItem::run(
                    label,
                    move |ctx| {
                        dispatch(&app2, ctx, cmd, pane);
                    },
                    false,
                );
                if let Some(k) = app.keymap.borrow().chords_of(cmd).first() {
                    mi = mi.shortcut(k.clone());
                }
                let enabled = cmd != Command::ClipboardPaste || clipboard_can_paste(app);
                mi.enabled(enabled)
            }
        })
        .collect()
}

/// 面板右键菜单（点在条目上）。
pub fn context_menu_items(app: &Rc<AppCtx>, pane: usize) -> Vec<MenuItem> {
    let target = {
        let p = app.pane(pane).borrow();
        let targets = p.target_paths();
        let cursor = p.cursor_entry();
        let cursor_archive = cursor.is_some_and(|e| {
            !e.is_dir_like() && windfm_vfs::known_archive_format(&p.path.join(&e.name)).is_some()
        });
        MenuTarget {
            multi: targets.len() > 1,
            cursor_dir: cursor.is_some_and(|e| e.is_dir_like()),
            cursor_archive,
            archive_external: cursor_archive
                && cursor.is_some_and(|e| {
                    windfm_core::entry::name_has_ext_in(
                        &app.config.borrow().archive_open_external_exts,
                        &e.name,
                    )
                }),
            any_archive: targets
                .iter()
                .any(|p| windfm_vfs::known_archive_format(p).is_some()),
            in_archive: windfm_vfs::split_archive_path(&p.path).is_some(),
        }
    };
    render_slots(app, pane, item_menu_plan(&target))
}

/// 表头右键：列显隐菜单。
pub fn columns_menu_items(app: &Rc<AppCtx>, pane: usize) -> Vec<MenuItem> {
    let visible: Vec<crate::panel::ColumnId> = app
        .pane(pane)
        .borrow()
        .columns
        .iter()
        .map(|c| c.id)
        .collect();
    crate::panel::ColumnId::ALL
        .iter()
        .map(|&id| {
            let app2 = app.clone();
            let on = visible.contains(&id);
            MenuItem::run(
                id.title(),
                move |ctx| {
                    app2.toggle_column(pane, id);
                    ctx.mark_layout_dirty();
                    ctx.mark_dirty_all();
                },
                on,
            )
            .enabled(id != crate::panel::ColumnId::Name)
        })
        .collect()
}

/// 展开外部工具的参数模板（TC 占位符）：
/// `%P` 源目录、`%T` 目标目录（另一栏）、`%N` 光标文件名、`%F` 光标完整路径、
/// `%S` 选中文件的完整路径（各自加引号、空格分隔）、`%%` 字面百分号。
pub fn expand_placeholders(app: &Rc<AppCtx>, pane: usize, tpl: &str) -> String {
    let other = AppCtx::other(pane);
    let ph = {
        let p = app.pane(pane).borrow();
        let name = p
            .cursor_entry()
            .filter(|e| !e.is_parent())
            .map(|e| e.name.clone())
            .unwrap_or_default();
        let full = if name.is_empty() {
            String::new()
        } else {
            p.path.join(&name).to_string_lossy().into_owned()
        };
        // 搜索结果里条目名是完整路径：%N 只要文件名
        let name = windfm_core::last_segment(&name).to_string();
        let selected = p
            .target_paths()
            .iter()
            .map(|x| format!("\"{}\"", x.display()))
            .collect::<Vec<_>>()
            .join(" ");
        Placeholders {
            src: app.work_dir(pane).to_string_lossy().into_owned(),
            target: app.work_dir(other).to_string_lossy().into_owned(),
            name,
            full,
            selected,
        }
    };
    expand_template(tpl, &ph)
}

/// 外部工具模板里可用的量（TC 同名占位符）：`%P` 本栏目录、`%T` 另一栏目录、
/// `%N` 光标文件名、`%F` 光标文件完整路径、`%S` 全部操作对象（各自带引号、空格分隔）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Placeholders {
    pub src: String,
    pub target: String,
    pub name: String,
    pub full: String,
    pub selected: String,
}

/// 纯替换：`%%` 是字面 `%`，不认识的 `%X` 原样保留（模板里可能就是想写 `%APPDATA%`
/// 这种给 shell 的东西），结尾孤立的 `%` 也保留。
pub fn expand_template(tpl: &str, ph: &Placeholders) -> String {
    let mut out = String::new();
    let mut chars = tpl.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('P') => out.push_str(&ph.src),
            Some('T') => out.push_str(&ph.target),
            Some('N') => out.push_str(&ph.name),
            Some('F') => out.push_str(&ph.full),
            Some('S') => out.push_str(&ph.selected),
            Some('%') => out.push('%'),
            Some(o) => {
                out.push('%');
                out.push(o);
            }
            None => out.push('%'),
        }
    }
    out
}

/// 运行 `config.toml` 里 id 为 `tool_id` 的外部工具。
pub fn run_tool_by_id(app: &Rc<AppCtx>, ctx: &mut EventCtx, tool_id: &str, pane: usize) {
    let tool = app
        .config
        .borrow()
        .tools
        .iter()
        .find(|t| t.id == tool_id)
        .cloned();
    let Some(tool) = tool else {
        ctx.toast_err(format!(
            "没有名为 {tool_id} 的工具（见 config.toml 的 [[tools]]）"
        ));
        return;
    };
    let args = expand_placeholders(app, pane, &tool.args);
    let cwd_text = expand_placeholders(app, pane, &tool.cwd);
    let cwd = if cwd_text.trim().is_empty() {
        app.pane(pane).borrow().path.clone()
    } else {
        PathBuf::from(cwd_text)
    };
    let exe = expand_placeholders(app, pane, &tool.exe);
    if let Err(e) = windfm_shell::run_tool(&exe, &args, &cwd) {
        ctx.toast_err(e);
    }
}

#[cfg(test)]
mod tests {
    use super::{expand_template, temp_extract_target, Placeholders};
    use std::path::Path;

    fn ph() -> Placeholders {
        Placeholders {
            src: r"D:\\work\\my proj".into(),
            target: r"E:\\backup".into(),
            name: "a b.txt".into(),
            full: r"D:\\work\\my proj\\a b.txt".into(),
            selected: r#""D:\\work\\my proj\\a b.txt" "D:\\work\\my proj\\c.txt""#.into(),
        }
    }

    /// 外部工具是对真实路径执行任意命令的地方：每个占位符都得落到该落的值，
    /// 不认识的序列不能吞字符（`%APPDATA%` 这种是给 shell 的）。
    #[test]
    fn 占位符_全部替换_转义_未知保留() {
        let p = ph();
        assert_eq!(expand_template("%P", &p), p.src);
        assert_eq!(expand_template("%T", &p), p.target);
        assert_eq!(expand_template("%N", &p), p.name);
        assert_eq!(expand_template("%F", &p), p.full);
        assert_eq!(expand_template("%S", &p), p.selected);
        assert_eq!(
            expand_template(r#"code "%P" --goto "%F""#, &p),
            format!(r#"code "{}" --goto "{}""#, p.src, p.full)
        );
        assert_eq!(expand_template("100%% done", &p), "100% done");
        assert_eq!(expand_template("%APPDATA%\\x", &p), "%APPDATA%\\x");
        assert_eq!(
            expand_template("%X %p", &p),
            "%X %p",
            "大小写敏感，小写不是占位符"
        );
        assert_eq!(expand_template("trailing %", &p), "trailing %");
        assert_eq!(expand_template("", &p), "");
        assert_eq!(expand_template("no placeholders", &p), "no placeholders");
    }

    /// 光标在 `..` 或空目录：文件类占位符是空串，目录类照常——工具不能拿到 ".." 去操作。
    #[test]
    fn 占位符_无光标文件时为空() {
        let p = Placeholders {
            src: r"D:\\x".into(),
            target: r"E:\\y".into(),
            ..Default::default()
        };
        assert_eq!(
            expand_template("[%N][%F][%S] %P>%T", &p),
            r"[][][] D:\\x>E:\\y"
        );
    }

    /// 回归：普通本地文件不需要解压，必须返回 None（曾因 `?` 短路让所有打开动作失效）。
    #[test]
    fn local_file_needs_no_extraction() {
        let dir = std::env::temp_dir().join(format!("windfm-mat-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("Setup-6.1.0.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        assert_eq!(temp_extract_target(&exe), None);
        assert_eq!(
            temp_extract_target(Path::new(
                r"D:
osuchile.txt"
            )),
            None
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 包内文件解到 %TEMP%/windfm/<包名>/<包内路径>。
    #[test]
    fn archive_member_goes_to_temp() {
        let dir = std::env::temp_dir().join(format!("windfm-mat2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let zip = dir.join("pkg.zip");
        std::fs::write(&zip, b"PK").unwrap();
        let out = temp_extract_target(&zip.join("a").join("b.txt")).unwrap();
        let expect = std::env::temp_dir()
            .join("windfm")
            .join("pkg.zip")
            .join("a")
            .join("b.txt");
        assert_eq!(out, expect);
        std::fs::remove_dir_all(&dir).ok();
    }

    mod item_menu {
        use super::super::{item_menu_plan, MenuTarget, Slot};
        use windfm_core::Command;

        /// 骨架里出现的全部命令（含子菜单里的）。
        fn cmds(t: MenuTarget) -> Vec<Command> {
            fn walk(slots: &[Slot], out: &mut Vec<Command>) {
                for s in slots {
                    match s {
                        Slot::Cmd(c, _) => out.push(*c),
                        Slot::Sub(_, sub) => walk(sub, out),
                        Slot::Sep => {}
                    }
                }
            }
            let mut out = Vec::new();
            walk(&item_menu_plan(&t), &mut out);
            out
        }

        /// 顶层行数（子菜单算一行，分隔线不算）：菜单高度主要由它决定。
        fn rows(t: MenuTarget) -> usize {
            item_menu_plan(&t)
                .iter()
                .filter(|s| !matches!(s, Slot::Sep))
                .count()
        }

        #[test]
        fn 目录没有打开查看编辑与解压() {
            let c = cmds(MenuTarget {
                cursor_dir: true,
                ..Default::default()
            });
            assert!(c.contains(&Command::Enter));
            for x in [
                Command::View,
                Command::Edit,
                Command::OpenWithDefault,
                Command::EnterArchive,
                Command::Unpack,
                Command::UnpackSmartHere,
            ] {
                assert!(!c.contains(&x), "目录菜单不该有 {x:?}");
            }
        }

        #[test]
        fn 普通文件不重复列出默认程序打开() {
            let c = cmds(MenuTarget::default());
            assert!(c.contains(&Command::Enter) && c.contains(&Command::View));
            assert!(!c.contains(&Command::OpenWithDefault));
        }

        #[test]
        fn 压缩包按_enter_的动作补另一种() {
            let inner = cmds(MenuTarget {
                cursor_archive: true,
                any_archive: true,
                ..Default::default()
            });
            assert!(inner.contains(&Command::OpenWithDefault));
            assert!(!inner.contains(&Command::EnterArchive));
            assert!(inner.contains(&Command::UnpackSmartOther));
            let ext = cmds(MenuTarget {
                cursor_archive: true,
                archive_external: true,
                any_archive: true,
                ..Default::default()
            });
            assert!(ext.contains(&Command::EnterArchive));
            assert!(!ext.contains(&Command::OpenWithDefault));
        }

        #[test]
        fn 多选时隐藏只对光标项起作用的命令() {
            let c = cmds(MenuTarget {
                multi: true,
                ..Default::default()
            });
            for x in [
                Command::Enter,
                Command::View,
                Command::Edit,
                Command::Rename,
            ] {
                assert!(!c.contains(&x), "多选菜单不该有 {x:?}");
            }
            assert!(c.contains(&Command::Copy) && c.contains(&Command::Delete));
        }

        #[test]
        fn 压缩包内没有终端属性与包中包解压() {
            let c = cmds(MenuTarget {
                cursor_archive: true,
                any_archive: true,
                in_archive: true,
                ..Default::default()
            });
            for x in [Command::OpenTerminal, Command::Properties, Command::Unpack] {
                assert!(!c.contains(&x), "压缩包内不该有 {x:?}");
            }
        }

        #[test]
        fn 顶层行数控制在窗口放得下的范围() {
            // 行高 30 逻辑像素：16 行约 500，矮窗口也放得下（原先 22 行约 717）
            for t in [
                MenuTarget::default(),
                MenuTarget {
                    cursor_dir: true,
                    ..Default::default()
                },
                MenuTarget {
                    cursor_archive: true,
                    any_archive: true,
                    ..Default::default()
                },
            ] {
                assert!(rows(t) <= 16, "{t:?} 顶层 {} 行", rows(t));
            }
        }
    }
}
