//! 设置对话框（独立模态窗口）：把 `config.toml` 与 `keymap.toml` 里最常改的开关搬到界面上。
//!
//! 打开时从当前配置填信号，确定时写回文件再走 `reload_config`——文件仍是唯一的真相，
//! 界面只是编辑器，手改 TOML 与这里改互不打架。工具、工具栏、常用目录这些列表型
//! 配置仍走文件（菜单栏「配置」里能直接打开）。

use std::rc::Rc;

use windui::core::EventCtx;
use windui::prelude::*;

use windfm_core::config::{
    load_toml, save_toml, KeymapConfig, SelectionMode, SizeFormat, ThemeMode, TitlebarMode,
    ACCENT_PRESETS,
};
use windfm_core::keymap::Profile;

use crate::app::AppCtx;

const RENDERERS: [&str; 2] = ["auto", "software"];
const PROFILES: [Profile; 3] = [Profile::Hybrid, Profile::Tc, Profile::Explorer];

/// 对话框绑定的信号，全是 `Copy` 句柄。
pub struct SettingsUi {
    /// 左栏选中的页（`PAGES` 下标）。
    page: Signal<usize>,
    /// 左右栏占比，拖分隔条改它。
    ratio: Signal<f32>,
    sel_mode: Signal<usize>,
    ctx_menu: Signal<usize>,
    show_hidden: Signal<bool>,
    dirs_first: Signal<bool>,
    confirm_delete: Signal<bool>,
    confirm_copy: Signal<bool>,
    /// 0 = 跳到匹配项，1 = 过滤列表。
    quick_filter: Signal<usize>,
    single_instance: Signal<bool>,
    minimize_to_tray: Signal<bool>,
    qs_anywhere: Signal<bool>,
    qs_initials: Signal<bool>,
    qs_pinyin: Signal<bool>,
    qs_stop_empty: Signal<bool>,
    unpack_separate: Signal<bool>,
    default_view: Signal<usize>,
    right_delay: Signal<String>,
    right_hint: Signal<String>,
    jobs_transfer: Signal<String>,
    jobs_light: Signal<String>,
    size_threads: Signal<String>,
    date_format: Signal<String>,
    size_format: Signal<usize>,
    viewer: Signal<String>,
    editor: Signal<String>,
    terminal: Signal<String>,
    compare_tool: Signal<String>,
    renderer: Signal<usize>,
    profile: Signal<usize>,
    size_everything: Signal<bool>,
    theme_mode: Signal<usize>,
    /// 强调色预设下标（`ACCENT_PRESETS`）；等于预设数即「自定义」，此时读 `accent_custom`。
    accent: Signal<usize>,
    accent_custom: Signal<String>,
    zebra: Signal<bool>,
    /// `colors.toml` 的 `[age] enabled`。它不在 `config.toml` 里，所以读写都单走一条路。
    age_colors: Signal<bool>,
    show_toolbar: Signal<bool>,
    toolbar_labels: Signal<bool>,
    show_drive_bar: Signal<bool>,
    show_fkey_bar: Signal<bool>,
    show_vbar: Signal<bool>,
    tabs_always_show: Signal<bool>,
    tabs_show_close: Signal<bool>,
    titlebar: Signal<usize>,
}

impl SettingsUi {
    pub fn new() -> Self {
        Self {
            page: signal(0),
            ratio: signal(0.3),
            sel_mode: signal(0),
            ctx_menu: signal(0),
            show_hidden: signal(false),
            dirs_first: signal(true),
            confirm_delete: signal(true),
            confirm_copy: signal(true),
            quick_filter: signal(0),
            single_instance: signal(true),
            minimize_to_tray: signal(false),
            qs_anywhere: signal(false),
            qs_initials: signal(true),
            qs_pinyin: signal(true),
            qs_stop_empty: signal(true),
            unpack_separate: signal(true),
            default_view: signal(0),
            right_delay: signal(String::new()),
            right_hint: signal(String::new()),
            jobs_transfer: signal(String::new()),
            jobs_light: signal(String::new()),
            size_threads: signal(String::new()),
            date_format: signal(String::new()),
            size_format: signal(0),
            viewer: signal(String::new()),
            editor: signal(String::new()),
            terminal: signal(String::new()),
            compare_tool: signal(String::new()),
            renderer: signal(0),
            profile: signal(0),
            size_everything: signal(true),
            theme_mode: signal(0),
            accent: signal(0),
            accent_custom: signal(String::new()),
            zebra: signal(false),
            age_colors: signal(true),
            show_toolbar: signal(true),
            toolbar_labels: signal(true),
            show_drive_bar: signal(true),
            show_fkey_bar: signal(true),
            show_vbar: signal(true),
            tabs_always_show: signal(true),
            tabs_show_close: signal(false),
            titlebar: signal(0),
        }
    }

    /// 用当前配置填表并打开（模态窗口，归属主窗）。
    pub fn open(&self, app: &Rc<AppCtx>, ctx: &mut EventCtx) {
        let c = app.config.borrow();
        self.sel_mode
            .set(matches!(c.selection_mode, SelectionMode::Explorer) as usize);
        self.ctx_menu
            .set(c.context_menu.eq_ignore_ascii_case("windfm") as usize);
        self.show_hidden.set(c.show_hidden);
        self.quick_filter.set(c.quick_search_filter as usize);
        self.single_instance.set(c.single_instance);
        self.minimize_to_tray.set(c.minimize_to_tray);
        self.qs_anywhere.set(c.quick_search_anywhere);
        self.qs_initials.set(c.quick_search_initials);
        self.qs_pinyin.set(c.quick_search_pinyin);
        self.qs_stop_empty.set(c.quick_search_stop_empty);
        self.default_view.set(
            crate::view::ViewMode::from_id(&c.default_view)
                .unwrap_or_default()
                .index(),
        );
        self.right_hint.set(c.right_menu_hint_ms.to_string());
        self.jobs_transfer
            .set(c.jobs_transfer_per_volume.to_string());
        self.jobs_light.set(c.jobs_light_per_volume.to_string());
        self.size_threads.set(c.size_threads.to_string());
        self.dirs_first.set(c.dirs_first);
        self.confirm_delete.set(c.confirm_delete);
        self.confirm_copy.set(c.confirm_copy);
        self.unpack_separate.set(c.unpack_separate_subdirs);
        self.right_delay.set(c.right_menu_delay_ms.to_string());
        self.date_format.set(c.date_format.clone());
        self.size_format.set(
            SizeFormat::ALL
                .iter()
                .position(|f| *f == c.size_format)
                .unwrap_or(0),
        );
        self.size_everything.set(c.size_everything);
        self.viewer.set(c.viewer.clone());
        self.editor.set(c.editor.clone());
        self.terminal.set(c.terminal.clone());
        self.compare_tool.set(c.compare_tool.clone());
        self.renderer.set(
            RENDERERS
                .iter()
                .position(|r| r.eq_ignore_ascii_case(&c.renderer))
                .unwrap_or(0),
        );
        self.theme_mode.set(
            ThemeMode::ALL
                .iter()
                .position(|m| *m == c.theme)
                .unwrap_or(0),
        );
        // 强调色：命中预设就选预设、自定义框留空；否则选"自定义"并把值填进框
        let preset = ACCENT_PRESETS
            .iter()
            .position(|(_, hex)| hex.eq_ignore_ascii_case(c.accent.trim()));
        match preset {
            Some(i) => {
                self.accent.set(i);
                self.accent_custom.set(String::new());
            }
            None => {
                self.accent.set(ACCENT_PRESETS.len());
                self.accent_custom.set(c.accent.clone());
            }
        }
        self.zebra.set(c.zebra);
        self.age_colors.set(app.colors.borrow().age.enabled);
        self.show_toolbar.set(c.show_toolbar);
        self.toolbar_labels.set(c.toolbar_labels);
        self.show_drive_bar.set(c.show_drive_bar);
        self.show_fkey_bar.set(c.show_fkey_bar);
        self.show_vbar.set(c.show_vbar);
        self.tabs_always_show.set(c.tabs_always_show);
        self.tabs_show_close.set(c.tabs_show_close);
        self.titlebar
            .set((c.titlebar == TitlebarMode::System) as usize);
        drop(c);
        let kc: KeymapConfig = load_toml(&app.config_dir.join("keymap.toml")).unwrap_or_default();
        self.profile
            .set(PROFILES.iter().position(|p| *p == kc.profile).unwrap_or(0));
        let app2 = app.clone();
        ctx.open_window(
            // 可缩放：选项只会越加越多，写死尺寸迟早装不下。两栏各自能滚，
            // 窗口缩到多小都还能用
            Window::new("设置", 840, 600)
                .icon(crate::svg_icons::window_icon())
                .modal(true)
                .centered(true)
                .resizable(true)
                .single("windfm.settings")
                .content(move || settings_content(app2)),
        );
    }

    /// 「保存」：写盘生效并关窗。写文件失败时窗口留着（提示在它上面）。
    pub fn apply(&self, app: &Rc<AppCtx>, ctx: &mut EventCtx) {
        if self.save(app, ctx) {
            ctx.request_close();
        }
    }

    /// 写回两个文件、重新加载、把运行期状态同步过去；成功返回 `true`。
    ///
    /// 「应用」与「保存」共用它，差别只在关不关窗——所以这里一定不能自己 close。
    pub fn save(&self, app: &Rc<AppCtx>, ctx: &mut EventCtx) -> bool {
        let before = app.config.borrow().clone();
        let mut cfg = before.clone();
        let old_renderer = cfg.renderer.clone();
        cfg.selection_mode = if self.sel_mode.get() == 1 {
            SelectionMode::Explorer
        } else {
            SelectionMode::Tc
        };
        cfg.context_menu = if self.ctx_menu.get() == 1 {
            "windfm".into()
        } else {
            "shell".into()
        };
        cfg.show_hidden = self.show_hidden.get();
        cfg.dirs_first = self.dirs_first.get();
        cfg.confirm_delete = self.confirm_delete.get();
        cfg.confirm_copy = self.confirm_copy.get();
        cfg.quick_search_filter = self.quick_filter.get() == 1;
        cfg.single_instance = self.single_instance.get();
        cfg.minimize_to_tray = self.minimize_to_tray.get();
        cfg.quick_search_anywhere = self.qs_anywhere.get();
        cfg.quick_search_initials = self.qs_initials.get();
        cfg.quick_search_pinyin = self.qs_pinyin.get();
        cfg.quick_search_stop_empty = self.qs_stop_empty.get();
        cfg.unpack_separate_subdirs = self.unpack_separate.get();
        cfg.default_view = crate::view::ViewMode::ALL[self
            .default_view
            .get()
            .min(crate::view::ViewMode::ALL.len() - 1)]
        .id()
        .to_string();
        // 数值框：填了能解析的数就用，否则原值不动（空串、手滑打了字母都算"没改"）
        if let Ok(ms) = self.right_delay.get().trim().parse::<u64>() {
            cfg.right_menu_delay_ms = ms;
        }
        if let Ok(ms) = self.right_hint.get().trim().parse::<u64>() {
            cfg.right_menu_hint_ms = ms;
        }
        if let Ok(n) = self.jobs_transfer.get().trim().parse::<usize>() {
            cfg.jobs_transfer_per_volume = n.max(1);
        }
        if let Ok(n) = self.jobs_light.get().trim().parse::<usize>() {
            cfg.jobs_light_per_volume = n.max(1);
        }
        if let Ok(n) = self.size_threads.get().trim().parse::<usize>() {
            cfg.size_threads = n.max(1);
        }
        let fmt = self.date_format.get().trim().to_string();
        if !fmt.is_empty() {
            cfg.date_format = fmt;
        }
        cfg.size_format = SizeFormat::ALL[self.size_format.get().min(SizeFormat::ALL.len() - 1)];
        cfg.viewer = self.viewer.get().trim().to_string();
        cfg.editor = self.editor.get().trim().to_string();
        cfg.terminal = self.terminal.get().trim().to_string();
        cfg.compare_tool = self.compare_tool.get().trim().to_string();
        cfg.renderer = RENDERERS[self.renderer.get().min(1)].to_string();
        cfg.size_everything = self.size_everything.get();
        cfg.theme = ThemeMode::ALL[self.theme_mode.get().min(ThemeMode::ALL.len() - 1)];
        let custom = self.accent_custom.get().trim().to_string();
        let accent_idx = self.accent.get();
        // 分段控件说了算：选了预设就用预设；选「自定义」才读输入框（空串 = 主题默认）
        cfg.accent = if accent_idx >= ACCENT_PRESETS.len() {
            if !custom.is_empty() && crate::theme::parse_accent(&custom).is_none() {
                ctx.toast_err("强调色要写成 #RRGGBB");
                return false;
            }
            custom
        } else {
            ACCENT_PRESETS[accent_idx].1.to_string()
        };
        cfg.zebra = self.zebra.get();
        cfg.show_toolbar = self.show_toolbar.get();
        cfg.toolbar_labels = self.toolbar_labels.get();
        cfg.show_drive_bar = self.show_drive_bar.get();
        cfg.show_fkey_bar = self.show_fkey_bar.get();
        cfg.show_vbar = self.show_vbar.get();
        cfg.tabs_always_show = self.tabs_always_show.get();
        cfg.tabs_show_close = self.tabs_show_close.get();
        let old_titlebar = cfg.titlebar;
        cfg.titlebar = if self.titlebar.get() == 1 {
            TitlebarMode::System
        } else {
            TitlebarMode::Integrated
        };

        let _ = std::fs::create_dir_all(&app.config_dir);
        if let Err(e) = windfm_core::config::save_main_config(&app.config_dir, &before, &cfg) {
            ctx.toast_err(format!("保存 config.toml 失败: {e}"));
            return false;
        }
        let km_path = app.config_dir.join("keymap.toml");
        let mut kc: KeymapConfig = load_toml(&km_path).unwrap_or_default();
        let profile = PROFILES[self.profile.get().min(2)];
        if kc.profile != profile {
            kc.profile = profile;
            if let Err(e) = save_toml(&km_path, &kc) {
                ctx.toast_err(format!("保存 keymap.toml 失败: {e}"));
                return false;
            }
        }
        // 运行期状态先跟上配置：reload_config 会重建工具栏，开关类按钮的开关态读的是
        // 这些信号，后同步会让"显示隐藏文件"那颗图标慢一拍
        app.show_hidden.set(cfg.show_hidden);
        for i in 0..2 {
            app.pane(i).borrow_mut().sort.dirs_first = cfg.dirs_first;
        }
        // 着色规则在 colors.toml 里，不在 config.toml：这里只管那个总开关，
        // 档位与具体颜色由用户直接编辑那个文件（配置 → 编辑 colors.toml）。
        // 必须赶在 reload_config 之前写，否则下一句会把内存里的改动读回旧值。
        {
            let mut colors = app.colors.borrow().clone();
            if colors.age.enabled != self.age_colors.get() {
                colors.age.enabled = self.age_colors.get();
                if let Err(e) =
                    windfm_core::config::save_toml(&app.config_dir.join("colors.toml"), &colors)
                {
                    ctx.toast_err(e);
                    return false;
                }
            }
        }
        let note = app.reload_config();
        app.refresh_both();
        if !old_renderer.eq_ignore_ascii_case(&cfg.renderer) || old_titlebar != cfg.titlebar {
            app.toast("渲染后端 / 标题栏的改动下次启动生效");
        } else {
            app.toast_ok(note);
        }
        true
    }
}

/// 「键位」页：当前生效的全部绑定（档位 + 覆盖），一行一个；改动仍在 `keymap.toml`
/// （按钮直接打开），保存对话框后会重新加载。冲突（一个键绑了两个命令）在覆盖合并时
/// 后者胜出，这里按最终结果显示，所以看到的就是实际生效的。
fn keymap_page(app: &Rc<AppCtx>) -> Element {
    use windfm_core::Command;
    let mut lines: Vec<(String, String)> = Vec::new();
    {
        let km = app.keymap.borrow();
        for cmd in Command::ALL {
            for k in km.chords_of(*cmd) {
                lines.push((k, cmd.label().to_string()));
            }
        }
        for t in &app.config.borrow().tools {
            for k in km.chords_of_tool(&t.id) {
                let title = if t.title.is_empty() { &t.id } else { &t.title };
                lines.push((k, format!("工具：{title}")));
            }
        }
    }
    lines.sort();
    let mut list = Element::col().width_match().spacing(0).padding(6);
    for (k, label) in lines {
        list = list.child(
            Element::row()
                .width_match()
                .height(24)
                .spacing(12)
                .cross(Align::Center)
                .child(
                    Element::label(k)
                        .width(160)
                        .font_family("Consolas")
                        .font_size(12.5),
                )
                .child(
                    Element::label(label)
                        .weight(1.0)
                        .max_lines(1)
                        .font_size(12.5),
                ),
        );
    }
    let app_edit = app.clone();
    Element::col()
        .width_match()
        .spacing(8)
        .child(
            Element::label(
                "所有命令与外部工具都可绑键：keymap.toml 的 [bindings] 里写 \"Ctrl+K\" = \"mkdir\" \
                 或 \"tool:vscode\"，值写 none 解绑；命令 id 见命令面板（Ctrl+Shift+P）。",
            )
            .width_match()
            .fg_role(Role::TextMuted),
        )
        .child(
            Element::row().width_match().child(Element::flex_spacer()).child(
                Element::button("编辑 keymap.toml…")
                    .small()
                    .outline_soft()
                    .neutral()
                    .on_click(move |ctx| {
                        crate::commands::dispatch(
                            &app_edit,
                            ctx,
                            Command::EditKeymap,
                            app_edit.active_pane(),
                        );
                    }),
            ),
        )
        // 不自带滚动：外面右栏已经是个滚动容器，套两层的话内层必须写死高度，
        // 窗口拉大也多显示不了一行。这里只做卡片外观，滚动交给外层
        .child(
            Element::col()
                .width_match()
                .bg_role(Role::Surface)
                .border_role(Role::Divider, 1)
                .corner(6.0)
                .child(list),
        )
}

fn row(label: &str, control: Element) -> Element {
    Element::row()
        .width_match()
        .spacing(10)
        .cross(Align::Center)
        .child(Element::label(label.to_string()).width(120))
        .child(control.weight(1.0))
}

/// 一页的外壳：标题 + 可选说明 + 若干行。
fn page(title: &str, desc: &str, rows: Vec<Element>) -> Element {
    let mut col = Element::col()
        .width_match()
        .spacing(10)
        .child(Element::label(title.to_string()).font_weight(600))
        .child(Element::divider());
    if !desc.is_empty() {
        col = col.child(
            Element::label(desc.to_string())
                .width_match()
                .fg_role(Role::TextMuted),
        );
    }
    for r in rows {
        col = col.child(r);
    }
    col
}

/// 一句话的补充说明，跟在若干行之后。
fn note(text: &str) -> Element {
    Element::label(text.to_string())
        .width_match()
        .fg_role(Role::TextMuted)
}

/// 左栏目录。`(层级, 标签, 页号)`——页号为 `None` 的是纯分组标题，点不动。
///
/// 顶层按"用户要改什么"分，而不是按配置文件的字段分：同一页里的东西应该是同一次
/// 调整会一起碰的。二级只在项多的类下展开，左栏才不会一上来就铺满。
const NAV: &[(&str, Option<usize>)] = &[
    ("常规", None),
    ("操作方式", Some(PAGE_MOUSE)),
    ("快速搜索", Some(PAGE_SEARCH)),
    ("确认", Some(PAGE_CONFIRM)),
    ("窗口", Some(PAGE_WINDOW)),
    ("显示", None),
    ("列表", Some(PAGE_LIST)),
    ("格式", Some(PAGE_FORMAT)),
    ("界面元素", Some(PAGE_CHROME)),
    ("外观", Some(PAGE_THEME)),
    ("操作", None),
    ("复制 · 解压", Some(PAGE_OPS)),
    ("目录容量", Some(PAGE_SIZE)),
    ("程序", Some(PAGE_PROGRAMS)),
    ("键位", Some(PAGE_KEYS)),
    ("高级", Some(PAGE_ADVANCED)),
];

const PAGE_MOUSE: usize = 0;
const PAGE_SEARCH: usize = 1;
const PAGE_CONFIRM: usize = 2;
const PAGE_WINDOW: usize = 12;
const PAGE_LIST: usize = 3;
const PAGE_FORMAT: usize = 4;
const PAGE_CHROME: usize = 5;
const PAGE_THEME: usize = 6;
const PAGE_OPS: usize = 7;
const PAGE_SIZE: usize = 8;
const PAGE_PROGRAMS: usize = 9;
const PAGE_KEYS: usize = 10;
const PAGE_ADVANCED: usize = 11;
const PAGE_COUNT: usize = 13;

/// 目录行高。高亮层与文字行都用它——见 [`nav_item`] 里为什么不能用 `fill()`。
const NAV_ROW_H: i32 = 30;

/// 分组标题：只是块路标，不可点也不选中。比可点项更淡、且不缩进，一眼能分开。
fn nav_title(label: &str) -> Element {
    Element::row()
        .width_match()
        .padding_xy(10, 7)
        .child(Element::label(label.to_string()).fg_role(Role::TextSubtle))
}

/// 可点的目录项。
///
/// 选中高亮是叠在底下的一层色板，用 `visible_when` 显隐——没有 `bg_role_signal`
/// 这种东西，而显隐只影响 paint 的一个分支，比每帧重解析画刷省。
///
/// 高亮层的高度写死成 [`NAV_ROW_H`] 而不是 `fill()`：叠层容器的高度是由最高的那个
/// 子节点定的，而 `fill()` 的子节点要等父节点定了高才知道自己多高——互相等，测出来
/// 就是 0，高亮整条看不见。
fn nav_item(label: &str, id: usize, page: Signal<usize>) -> Element {
    Element::stack()
        .width_match()
        .child(
            Element::col()
                .width_match()
                .height(NAV_ROW_H)
                .bg_role_alpha(Role::Accent, 0.16)
                .corner(6.0)
                .visible_when(move || page.get() == id),
        )
        .child(
            Element::row()
                .width_match()
                .height(NAV_ROW_H)
                .padding_xy(22, 0)
                .cross(Align::Center)
                .child(Element::label(label.to_string())),
        )
        .clickable()
        .on_click(move |ctx| {
            page.set(id);
            ctx.mark_dirty();
        })
}

/// 某一页的正文。
fn page_body(app: &Rc<AppCtx>, id: usize) -> Element {
    let s = &app.settings;
    let mut accent_names: Vec<&str> = ACCENT_PRESETS.iter().map(|(n, _)| *n).collect();
    accent_names.push("自定义");
    match id {
        PAGE_MOUSE => page(
            "操作方式",
            "",
            vec![
                row(
                    "鼠标模式",
                    Element::segmented(
                        vec!["TC（右键标记）", "资源管理器（左键选中）"],
                        s.sel_mode,
                    ),
                ),
                row(
                    "右键菜单",
                    Element::segmented(vec!["系统菜单", "WindFM 菜单"], s.ctx_menu),
                ),
                note("这里选的是默认弹哪种；按住 Ctrl 再右键弹另一种，两种菜单里也都有一项通往对方。"),
                row(
                    "右键按住阈值",
                    Element::text_input(s.right_delay, "毫秒，TC 模式下超过它弹菜单而不是标记"),
                ),
                row(
                    "长按提示静默期",
                    Element::text_input(s.right_hint, "毫秒，这段时间内不画进度环"),
                ),
                note("静默期是为了点选标记：连点十项本来会闪十次环，等过了这个时间才画。"),
            ],
        ),
        PAGE_SEARCH => page(
            "快速搜索",
            "在面板上直接打字触发。Ctrl+S 随时在两种行为间切换。",
            vec![
                row(
                    "打字时",
                    Element::segmented(vec!["跳到匹配项", "过滤列表"], s.quick_filter),
                ),
                Element::checkbox("匹配名字的任意位置（不勾选则只看开头）", s.qs_anywhere),
                Element::checkbox("简拼匹配：wjgl 找到「文件管理」，多音字都认", s.qs_initials),
                Element::checkbox("全拼匹配：wenjian 找到「文件」", s.qs_pinyin),
                Element::checkbox(
                    "过滤时，会把列表筛空的那个字不收",
                    s.qs_stop_empty,
                ),
                note(
                    "任意位置会「多」命中：目录里有 sub 和 b.txt 时打 b 会先停在 sub 上。\
                     全拼只认主音，cq 能找到「重庆」但 chongqing 不能。",
                ),
            ],
        ),
        PAGE_CONFIRM => page(
            "确认",
            "",
            vec![
                Element::checkbox("删除前确认", s.confirm_delete),
                Element::checkbox("复制 / 移动前确认目标", s.confirm_copy),
            ],
        ),
        PAGE_LIST => page(
            "列表",
            "",
            vec![
                row(
                    "新标签默认视图",
                    Element::segmented(
                        crate::view::ViewMode::ALL.iter().map(|v| v.label()).collect(),
                        s.default_view,
                    ),
                ),
                Element::checkbox("目录始终排在文件前", s.dirs_first),
                Element::checkbox("显示隐藏 / 系统文件", s.show_hidden),
                Element::checkbox("列表隔行淡底（斑马纹）", s.zebra),
                Element::checkbox("按修改时间给文件名上色（越新越暖）", s.age_colors),
                note(
                    "视图按标签记，切回某个标签还是它原来的样子；工具栏上有三段切换。\n\
                     文件名分两段上色：主名说它有多新，后缀说它是什么类型。档位天数与\n\
                     每一档的颜色在 colors.toml 里改（配置 → 编辑 colors.toml）。",
                ),
            ],
        ),
        PAGE_FORMAT => page(
            "格式",
            "",
            vec![
                row(
                    "日期格式",
                    Element::text_input(s.date_format, "%Y-%m-%d %H:%M"),
                ),
                row(
                    "大小显示",
                    Element::segmented(vec!["自动单位", "字节", "KB", "MB"], s.size_format),
                ),
            ],
        ),
        PAGE_CHROME => page(
            "界面元素",
            "",
            vec![
                Element::checkbox("显示顶部工具栏", s.show_toolbar),
                Element::checkbox("工具栏按钮显示文字（新建、复制、删除…）", s.toolbar_labels),
                Element::checkbox("显示驱动器栏", s.show_drive_bar),
                Element::checkbox("显示底部功能键栏（F2…F8）", s.show_fkey_bar),
                Element::checkbox("双栏之间显示竖向快捷栏", s.show_vbar),
                Element::checkbox(
                    "始终显示标签条（关掉则只有一个标签时隐藏）",
                    s.tabs_always_show,
                ),
                Element::checkbox(
                    "标签上显示关闭按钮（关掉后仍可中键 / 右键菜单 / Ctrl+W 关闭）",
                    s.tabs_show_close,
                ),
                row(
                    "标题栏",
                    Element::segmented(vec!["自绘", "系统"], s.titlebar),
                ),
                note("「自绘」把菜单栏并进标题栏，省一行高度。改这项下次启动生效。"),
            ],
        ),
        PAGE_THEME => page(
            "外观",
            "",
            vec![
                row(
                    "明暗",
                    Element::segmented(vec!["跟随系统", "浅色", "深色"], s.theme_mode),
                ),
                row("强调色", Element::segmented(accent_names, s.accent)),
                row(
                    "自定义强调色",
                    Element::text_input(s.accent_custom, "#RRGGBB，上面选「自定义」时生效"),
                ),
                note("明暗与强调色保存后立即生效。"),
            ],
        ),
        PAGE_OPS => page(
            "复制 · 解压",
            "",
            vec![
                Element::checkbox("一次解多个压缩包时各建子目录", s.unpack_separate),
                row(
                    "同卷传输并发",
                    Element::text_input(s.jobs_transfer, "同一个卷上同时跑几个复制 / 移动"),
                ),
                row(
                    "同卷轻任务并发",
                    Element::text_input(s.jobs_light, "删除、算容量这类"),
                ),
                note("并发开太大会让机械盘来回寻道，反而更慢；SSD 上可以调高。"),
            ],
        ),
        PAGE_SIZE => page(
            "目录容量",
            "",
            vec![
                Element::checkbox(
                    "借用 Everything 的索引（它正在运行时）",
                    s.size_everything,
                ),
                row(
                    "扫描线程数",
                    Element::text_input(s.size_threads, "同时几个线程遍历目录"),
                ),
            ],
        ),
        PAGE_PROGRAMS => page(
            "程序",
            "留空用系统默认程序。命令行里可带参数，路径含空格请加引号。",
            vec![
                row("F3 查看器", Element::text_input(s.viewer, "")),
                row("F4 编辑器", Element::text_input(s.editor, "")),
                row("F9 终端", Element::text_input(s.terminal, "")),
                row(
                    "F10 比较工具",
                    Element::text_input(
                        s.compare_tool,
                        "空 = 内置逐字节比较；填 WinMerge 等程序路径",
                    ),
                ),
                note("外部工具、工具栏、常用目录仍在 TOML 里编辑（菜单栏「配置」）。"),
            ],
        ),
        PAGE_WINDOW => page(
            "窗口",
            "",
            vec![
                Element::checkbox(
                    "只跑一个实例：再启动一次就唤回这个窗口",
                    s.single_instance,
                ),
                Element::checkbox("最小化时收进托盘（点托盘图标唤回）", s.minimize_to_tray),
                note(
                    "关掉单例可以同时开好几个窗口，但历史、会话、常用目录是同一份文件，                     几个实例各写各的，退出得最晚的那个说了算——先关的那个的标签页和光标                     位置会被覆盖。两项都要重启才生效。",
                ),
            ],
        ),
        PAGE_KEYS => keymap_page(app),
        PAGE_ADVANCED => page(
            "高级",
            "",
            vec![
                row(
                    "渲染后端",
                    Element::segmented(vec!["自动（GPU 优先）", "软件光栅"], s.renderer),
                ),
                note("渲染后端下次启动生效。"),
            ],
        ),
        _ => Element::col(),
    }
}

/// 设置窗口的内容：左栏目录 + 右栏正文，底下一排按钮。
///
/// 两栏各自套滚动容器，正文用 `weight(1.0)` 吃掉竖向剩余空间——早先是把内容写死
/// `height(400)` 再跟一个 `flex_spacer`，窗口一放大内容不跟着长，多出来的全成了空白，
/// 而选项一多又直接被底部按钮压住。
fn settings_content(app: Rc<AppCtx>) -> Element {
    let s = &app.settings;
    let page_sig = s.page;

    let mut nav = Element::col().width_match().spacing(1).padding(6);
    for &(label, id) in NAV {
        nav = nav.child(match id {
            Some(i) => nav_item(label, i, page_sig),
            None => nav_title(label),
        });
    }
    let left = Element::scroll()
        .fill()
        .bg_role(Role::SurfaceAlt)
        .child(nav);

    let mut pages = Element::col().width_match().spacing(10).padding(16);
    for i in 0..PAGE_COUNT {
        // 全部页一次建好，靠 visible_when 只显示一页：收起的页不占布局、不参与命中，
        // 换页就不必重建子树，输入框里没保存的内容也不会因为切走一趟而丢
        pages = pages.child(page_body(&app, i).visible_when(move || page_sig.get() == i));
    }
    let right = Element::scroll().fill().child(pages);

    let body = Element::split(Axis::Horizontal, left, right, s.ratio).weight(1.0);

    let app_apply = app.clone();
    let app_ok = app.clone();
    let footer = Element::row()
        .width_match()
        .spacing(8)
        .cross(Align::Center)
        .child(Element::flex_spacer())
        .child(
            Element::button("取消")
                .small()
                .outline()
                .neutral()
                .on_click(|ctx| ctx.request_close()),
        )
        .child(
            Element::button("应用")
                .small()
                .outline()
                .on_click(move |ctx| {
                    app_apply.settings.save(&app_apply, ctx);
                }),
        )
        .child(
            Element::button("保存")
                .small()
                .on_click(move |ctx| app_ok.settings.apply(&app_ok, ctx)),
        );

    Element::col()
        .fill()
        .padding(12)
        .spacing(10)
        .child(body)
        .child(Element::divider())
        .child(footer)
}

#[cfg(test)]
mod nav_tests {
    use super::*;

    #[test]
    fn 每一页在左栏恰好有一个入口() {
        let mut seen = [0usize; PAGE_COUNT];
        for &(label, id) in NAV {
            let Some(i) = id else { continue };
            assert!(i < PAGE_COUNT, "「{label}」的页号 {i} 超出 PAGE_COUNT");
            seen[i] += 1;
        }
        for (i, n) in seen.iter().enumerate() {
            // 0 = 加了页却忘了挂进左栏（用户永远点不到），>1 = 两个入口指同一页
            assert_eq!(*n, 1, "第 {i} 页在左栏出现了 {n} 次");
        }
    }

    /// 每页都建得出来，不 panic。
    ///
    /// 挡的是构建期就能炸的那些（信号类型对不上、`clickable` 用在叶子控件上之类）。
    /// 判不出"这一页是不是掉进了兜底分支返回空 col"——那要能测量整棵树，得有窗口。
    /// 页面漏挂由上面那条用例守着。
    #[test]
    fn 每一页都建得出内容() {
        let (_root, _dir, app) = crate::app::test_fixture::app_in_temp("settings-pages");
        for i in 0..PAGE_COUNT {
            let _ = page_body(&app, i);
        }
    }
}
