//! 压缩 / 解压缩对话框，以及免对话框的「智能解压」。
//!
//! 写入只支持 zip（其余格式只读，见 `windfm-vfs`），所以压缩框没有格式可选，只有级别；
//! 解压缩什么格式都行。两个框的目标路径都用 [`crate::ui::dest_row`]：输入框左边一个
//! 「← 左栏 | 右栏 →」开关，Alt+←/→ 也能切——解到哪一栏是这里最常做的决定。

use std::path::{Path, PathBuf};
use std::rc::Rc;

use windui::core::EventCtx;
use windui::prelude::*;

use windfm_core::UnpackMode;
use windfm_ops::Decision;
use windfm_vfs::ZipLevel;

use crate::app::{AppCtx, DestMode};
use crate::commands::{archive_writable, expand_path, submit_transfer_as};
use crate::ui::{
    dest_list, dest_row, dest_side_keys, dialog_body, dialog_footer, dialog_window, set_dest_side,
};

/// 压缩级别段，与 [`level_of`] 一一对应。
const LEVELS: [&str; 4] = ["仅存储", "快速", "标准", "最高"];
/// 目标已存在时怎么办，与 [`conflict_of`] 一一对应。
const CONFLICTS: [&str; 4] = ["询问", "覆盖", "跳过", "较旧时覆盖"];

/// 两个对话框绑定的状态。选项在本次运行期间记住上一次的选择（解压方式除外：
/// 每次按设置里的默认值来）。
pub struct ArchiveState {
    /// 压缩：要压的东西；解压缩：要解的压缩包。对话框弹出时定下。
    pub items: std::cell::RefCell<Vec<PathBuf>>,
    pub dest: Signal<String>,
    /// [`LEVELS`] 的下标。
    pub level: Signal<usize>,
    /// 多项时每项各压成一个 zip。
    pub separate: Signal<bool>,
    /// 压完删掉源（TC 的「移动到压缩文件」）。
    pub move_src: Signal<bool>,
    /// [`UnpackMode::index`]。
    pub mode: Signal<usize>,
    /// [`CONFLICTS`] 的下标。
    pub conflict: Signal<usize>,
}

impl ArchiveState {
    pub fn new() -> Self {
        Self {
            items: std::cell::RefCell::new(Vec::new()),
            dest: signal(String::new()),
            level: signal(2),
            separate: signal(false),
            move_src: signal(false),
            mode: signal(0),
            conflict: signal(0),
        }
    }
}

fn level_of(i: usize) -> ZipLevel {
    match i {
        0 => ZipLevel::Store,
        1 => ZipLevel::Fast,
        3 => ZipLevel::Best,
        _ => ZipLevel::Normal,
    }
}

fn conflict_of(i: usize) -> Option<Decision> {
    match i {
        1 => Some(Decision::Overwrite),
        2 => Some(Decision::Skip),
        3 => Some(Decision::OverwriteOlder),
        _ => None,
    }
}

/// 一行「标题 + 控件」，标题定宽对齐。
fn option_row(title: &str, control: Element) -> Element {
    Element::row()
        .width_match()
        .spacing(10)
        .cross(Align::Center)
        .child(Element::label(title).width(64).fg_role(Role::TextMuted))
        .child(control)
}

/// 目标栏默认是另一栏；另一栏在压缩包里（往包里解、往包里套包都不合适）就退回本栏。
fn default_dest_pane(app: &AppCtx, pane: usize, other: usize) -> usize {
    if windfm_vfs::split_archive_path(&app.work_dir(other)).is_some() {
        pane
    } else {
        other
    }
}

// ---------- 压缩 ----------

/// 压缩对话框：目标 zip 路径（已存在则追加）、级别、每项单独压缩、压完删源。
pub fn open_pack(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize, other: usize) {
    let targets = app.pane(pane).borrow().target_paths();
    if targets.is_empty() {
        ctx.toast("没有可操作的文件");
        return;
    }
    let dest_pane = default_dest_pane(app, pane, other);
    let name = match targets.as_slice() {
        [one] => item_zip_stem(one, app.is_dir(one)),
        // 多项：以所在目录命名（搜索结果栏没有自己的目录，取光标项所在目录）
        _ => app
            .work_dir(pane)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
    };
    let name = if name.is_empty() {
        "archive".into()
    } else {
        name
    };
    let st = &app.dialogs.archive;
    st.dest.set(
        app.work_dir(dest_pane)
            .join(format!("{name}.zip"))
            .to_string_lossy()
            .into_owned(),
    );
    *st.items.borrow_mut() = targets;
    st.separate.set(false);
    st.move_src.set(false);
    set_dest_side(app, dest_pane);
    let app2 = app.clone();
    ctx.open_window(
        dialog_window("压缩", 620, 400, "windfm.pack")
            .on_shortcut(dest_side_keys(app))
            .content(move || pack_content(app2, pane)),
    );
}

/// 单项压缩时包的主名：目录用目录名，文件去掉扩展名。
fn item_zip_stem(p: &Path, is_dir: bool) -> String {
    let n = p
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    if is_dir {
        n
    } else {
        windfm_core::entry::split_ext(&n).0.to_string()
    }
}

fn pack_content(app: Rc<AppCtx>, pane: usize) -> Element {
    let st = &app.dialogs.archive;
    let n = st.items.borrow().len();
    let head = match st.items.borrow().as_slice() {
        [one] => format!(
            "把 {} 压缩到（zip，已存在则追加）：",
            one.file_name().unwrap_or_default().to_string_lossy()
        ),
        _ => format!("把这 {n} 项压缩到（zip，已存在则追加）："),
    };
    let app_ok = app.clone();
    let app_ok2 = app.clone();
    let input = Element::text_input(st.dest, "目标 zip 路径")
        .width_match()
        .on_submit(move |ctx| pack_ok(&app_ok, ctx))
        .autofocus();
    // 预选包名的主名：最常改的就是它
    let input = {
        let text = st.dest.get();
        let total = text.chars().count();
        let file = Path::new(&text)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let start = total - file.chars().count();
        let stem = windfm_core::stem_range(&file).map_or(file.chars().count(), |r| r.1);
        input.select_range(start, start + stem)
    };
    let mut body = Element::col()
        .width_match()
        .spacing(10)
        .child(Element::label(head).width_match().fg_role(Role::TextMuted))
        .child(dest_row(&app, st.dest, DestMode::FileIn, Some(pane), input))
        .child(option_row(
            "压缩级别",
            Element::segmented(LEVELS.to_vec(), st.level).font_size(12.0),
        ));
    let mut checks = Element::row()
        .width_match()
        .spacing(18)
        .child(Element::checkbox("压缩后删除源文件", st.move_src));
    if n > 1 {
        checks = checks.child(
            Element::checkbox("每项单独压缩成一个 zip", st.separate)
                .tooltip("各压成「名字.zip」，放在上面路径所在的目录；路径里的包名不用"),
        );
    }
    body = body
        .child(checks)
        .child(dest_list(&app, st.dest, DestMode::FileIn));
    dialog_body(
        body,
        dialog_footer("压缩", move |ctx| pack_ok(&app_ok2, ctx)),
    )
}

/// 目标补齐成压缩包名：没写扩展名（或写的不是压缩包）就加 `.zip`。
fn zip_path(mut dest: PathBuf) -> PathBuf {
    let is_archive = dest
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(windfm_vfs::is_archive_name);
    if !is_archive {
        let name = dest.file_name().unwrap_or_default().to_string_lossy();
        dest.set_file_name(format!("{name}.zip"));
    }
    dest
}

fn pack_ok(app: &Rc<AppCtx>, ctx: &mut EventCtx) {
    ctx.request_close();
    let st = &app.dialogs.archive;
    let text = st.dest.get();
    if text.trim().is_empty() {
        return;
    }
    let targets = std::mem::take(&mut *st.items.borrow_mut());
    if targets.is_empty() {
        return;
    }
    let pane = app.active_pane();
    let dest = zip_path(expand_path(&text, &app.work_dir(pane)));
    if windfm_vfs::inside_archive(&dest) {
        app.toast_err("不能把压缩包建在另一个压缩包里");
        return;
    }
    let level = level_of(st.level.get());
    let copy = !st.move_src.get();
    let jobs: Vec<(Vec<PathBuf>, PathBuf)> = if st.separate.get() && targets.len() > 1 {
        let dir = dest.parent().map(Path::to_path_buf).unwrap_or_default();
        targets
            .into_iter()
            .map(|t| {
                let zip = dir.join(format!("{}.zip", item_zip_stem(&t, app.is_dir(&t))));
                (vec![t], zip)
            })
            .collect()
    } else {
        vec![(targets, dest)]
    };
    for (sources, zip) in jobs {
        if zip.is_dir() {
            app.toast_err(format!(
                "目标是个目录，请给出 zip 文件名：{}",
                zip.display()
            ));
            continue;
        }
        if zip.exists() {
            if !archive_writable(&zip) {
                app.toast_err(format!("只能往 zip 里追加，该格式只读：{}", zip.display()));
                continue;
            }
        } else {
            if let Some(dir) = zip.parent().filter(|d| !d.exists()) {
                if let Err(e) = std::fs::create_dir_all(dir) {
                    app.toast_err(format!("创建目标目录失败: {e}"));
                    continue;
                }
            }
            if let Err(e) = windfm_vfs::create_empty_zip(&zip) {
                app.toast_err(format!("创建压缩包失败: {e}"));
                continue;
            }
        }
        windfm_vfs::set_zip_level(&zip, level);
        submit_transfer_as(app, copy, sources, zip, None);
    }
}

// ---------- 解压缩 ----------

/// 本栏光标处或标记的项里的压缩包（包中包暂不支持）。
fn archives_of(app: &AppCtx, pane: usize) -> Vec<PathBuf> {
    app.pane(pane)
        .borrow()
        .target_paths()
        .into_iter()
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(windfm_vfs::is_archive_name)
                && !windfm_vfs::inside_archive(p)
        })
        .collect()
}

/// 解压缩对话框：目标目录、解压方式、已存在文件怎么办。
pub fn open_unpack(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize, other: usize) {
    let archives = archives_of(app, pane);
    if archives.is_empty() {
        ctx.toast("光标处或标记的项里没有压缩包");
        return;
    }
    let dest_pane = default_dest_pane(app, pane, other);
    let st = &app.dialogs.archive;
    st.dest
        .set(app.work_dir(dest_pane).to_string_lossy().into_owned());
    st.mode.set(app.config.borrow().unpack_mode.index());
    *st.items.borrow_mut() = archives;
    set_dest_side(app, dest_pane);
    let app2 = app.clone();
    ctx.open_window(
        dialog_window("解压缩", 620, 400, "windfm.unpack")
            .on_shortcut(dest_side_keys(app))
            .content(move || unpack_content(app2, pane)),
    );
}

fn unpack_content(app: Rc<AppCtx>, pane: usize) -> Element {
    let st = &app.dialogs.archive;
    let head = match st.items.borrow().as_slice() {
        [one] => format!(
            "把 {} 解压缩到：",
            one.file_name().unwrap_or_default().to_string_lossy()
        ),
        many => format!("把这 {} 个压缩包解压缩到：", many.len()),
    };
    let app_ok = app.clone();
    let app_ok2 = app.clone();
    let input = Element::text_input(st.dest, "目标目录")
        .width_match()
        .on_submit(move |ctx| unpack_ok(&app_ok, ctx))
        .autofocus_take_select_all();
    // 选中哪种方式，下面就跟一行说明它到底会怎么落地
    let mode = st.mode;
    let mut hints = Element::stack().width_match();
    for m in UnpackMode::ALL {
        let text = match m {
            UnpackMode::Smart => {
                "包里只有一个文件夹或文件就直接解出它；有多项就解到以包名命名的新文件夹"
            }
            UnpackMode::Direct => "包里的内容直接落进目标目录",
            UnpackMode::Subdir => "总是解到以包名命名的子文件夹，已存在就合并进去",
        };
        hints = hints.child(
            Element::label(text)
                .width_match()
                .font_size(12.0)
                .fg_role(Role::TextMuted)
                .visible_when(move || UnpackMode::from_index(mode.get()) == m),
        );
    }
    let body = Element::col()
        .width_match()
        .spacing(10)
        .child(Element::label(head).width_match().fg_role(Role::TextMuted))
        .child(dest_row(&app, st.dest, DestMode::Dir, Some(pane), input))
        .child(option_row(
            "解压方式",
            Element::segmented(UnpackMode::ALL.iter().map(|m| m.label()).collect(), st.mode)
                .font_size(12.0),
        ))
        .child(hints.padding_xy(74, 0))
        .child(option_row(
            "已存在的",
            Element::segmented(CONFLICTS.to_vec(), st.conflict).font_size(12.0),
        ))
        .child(dest_list(&app, st.dest, DestMode::Dir));
    dialog_body(
        body,
        dialog_footer("解压缩", move |ctx| unpack_ok(&app_ok2, ctx)),
    )
}

fn unpack_ok(app: &Rc<AppCtx>, ctx: &mut EventCtx) {
    ctx.request_close();
    let st = &app.dialogs.archive;
    let text = st.dest.get();
    if text.trim().is_empty() {
        return;
    }
    let archives = std::mem::take(&mut *st.items.borrow_mut());
    let dest = expand_path(&text, &app.work_dir(app.active_pane()));
    let mode = UnpackMode::from_index(st.mode.get());
    unpack(app, &archives, &dest, mode, conflict_of(st.conflict.get()));
}

/// 免对话框的智能解压：本栏光标处 / 标记的压缩包，解到 `dest_pane` 那一栏。
pub fn smart_unpack(app: &Rc<AppCtx>, ctx: &mut EventCtx, pane: usize, dest_pane: usize) {
    let archives = archives_of(app, pane);
    if archives.is_empty() {
        ctx.toast("光标处或标记的项里没有压缩包");
        return;
    }
    let dest = app.work_dir(dest_pane);
    if windfm_vfs::split_archive_path(&dest).is_some() {
        ctx.toast("目标栏在压缩包里，不能往里解压缩");
        return;
    }
    unpack(app, &archives, &dest, UnpackMode::Smart, None);
}

/// 解压缩的落地：每个包定好落到哪个目录，再把包根下各项作为源交给复制引擎。
fn unpack(
    app: &Rc<AppCtx>,
    archives: &[PathBuf],
    dest: &Path,
    mode: UnpackMode,
    preset: Option<Decision>,
) {
    if windfm_vfs::split_archive_path(dest).is_some() {
        app.toast_err("不能解压缩到压缩包里");
        return;
    }
    let mut empty = 0;
    // 同一批里两个包都要新建 `foo (2)` 时别撞名：记下本批已占用的目录
    let mut taken: Vec<PathBuf> = Vec::new();
    for a in archives {
        let entries = match app.vfs.list(a, true) {
            Ok(v) => v,
            Err(e) => {
                app.toast_err(format!("{}: {e}", a.display()));
                continue;
            }
        };
        if entries.is_empty() {
            empty += 1;
            continue;
        }
        let stem = archive_stem(&a.file_name().unwrap_or_default().to_string_lossy());
        let target = unpack_dir(mode, &stem, entries.len(), dest, |p| {
            p.exists() || taken.iter().any(|t| t == p)
        });
        taken.push(target.clone());
        if !target.is_dir() {
            if let Err(e) = std::fs::create_dir_all(&target) {
                app.toast_err(format!("创建目标目录失败: {e}"));
                continue;
            }
        }
        let sources: Vec<PathBuf> = entries.iter().map(|e| a.join(&e.name)).collect();
        if let (Some(id), Some(d)) = (submit_transfer_as(app, true, sources, target, None), preset)
        {
            app.conflict_presets.borrow_mut().insert(id, d);
        }
    }
    if empty > 0 {
        app.toast(if archives.len() == 1 {
            "压缩包是空的".to_string()
        } else {
            format!("{empty} 个压缩包是空的，已跳过")
        });
    }
}

/// 压缩包名去掉压缩包扩展名：`a.tar.gz` → `a`，`a.zip` → `a`。用作解出来的目录名。
fn archive_stem(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    for ext in [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst"] {
        if lower.ends_with(ext) && lower.len() > ext.len() {
            return name[..name.len() - ext.len()].to_string();
        }
    }
    let stem = windfm_core::entry::split_ext(name).0;
    if stem.is_empty() {
        name.to_string()
    } else {
        stem.to_string()
    }
}

/// 一个包里的东西落到哪个目录。`roots` 是包根下的项数，`taken` 判断一个路径是否已被占。
fn unpack_dir(
    mode: UnpackMode,
    stem: &str,
    roots: usize,
    dest: &Path,
    taken: impl Fn(&Path) -> bool,
) -> PathBuf {
    match mode {
        UnpackMode::Direct => dest.to_path_buf(),
        UnpackMode::Subdir => dest.join(stem),
        UnpackMode::Smart if roots <= 1 => dest.to_path_buf(),
        // 新建的目录不和已有的混：已有就 `名字 (2)`、`名字 (3)`…
        UnpackMode::Smart => (1..)
            .map(|i| {
                if i == 1 {
                    dest.join(stem)
                } else {
                    dest.join(format!("{stem} ({i})"))
                }
            })
            .find(|p| !taken(p))
            .unwrap_or_else(|| dest.join(stem)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 包名去扩展名() {
        assert_eq!(archive_stem("a.zip"), "a");
        assert_eq!(archive_stem("src-1.2.tar.gz"), "src-1.2");
        assert_eq!(archive_stem("X.TAR.XZ"), "X");
        assert_eq!(archive_stem("noext"), "noext");
        assert_eq!(archive_stem(".zip"), ".zip", "只有扩展名时别弄成空名");
    }

    #[test]
    fn 智能解压_单项直接解_多项进包名目录且避开重名() {
        let d = Path::new("/out");
        let none = |_: &Path| false;
        assert_eq!(unpack_dir(UnpackMode::Smart, "a", 1, d, none), d);
        assert_eq!(unpack_dir(UnpackMode::Smart, "a", 3, d, none), d.join("a"));
        let has_a = |p: &Path| p == d.join("a") || p == d.join("a (2)");
        assert_eq!(
            unpack_dir(UnpackMode::Smart, "a", 3, d, has_a),
            d.join("a (3)")
        );
        // 另外两种不看包里有几项
        assert_eq!(unpack_dir(UnpackMode::Direct, "a", 3, d, has_a), d);
        assert_eq!(
            unpack_dir(UnpackMode::Subdir, "a", 1, d, has_a),
            d.join("a"),
            "同名子目录已存在就合并进去"
        );
    }

    #[test]
    fn 压缩目标补齐zip扩展名() {
        assert_eq!(zip_path(PathBuf::from("/x/a")), PathBuf::from("/x/a.zip"));
        assert_eq!(
            zip_path(PathBuf::from("/x/a.zip")),
            PathBuf::from("/x/a.zip")
        );
        assert_eq!(
            zip_path(PathBuf::from("/x/a.b")),
            PathBuf::from("/x/a.b.zip")
        );
    }
}
