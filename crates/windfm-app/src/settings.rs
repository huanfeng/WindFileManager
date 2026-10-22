//! 设置对话框（独立模态窗口）：把 `config.toml` 与 `keymap.toml` 里最常改的开关搬到界面上。
//!
//! 打开时从当前配置填信号，确定时写回文件再走 `reload_config`——文件仍是唯一的真相，
//! 界面只是编辑器，手改 TOML 与这里改互不打架。工具、工具栏、常用目录这些列表型
//! 配置仍走文件（菜单栏「配置」里能直接打开）。

use std::rc::Rc;

use windui::core::EventCtx;
use windui::prelude::*;

use windfm_core::config::{
    load_toml, save_toml, Config, KeymapConfig, SelectionMode, SizeFormat, ThemeMode, TitlebarMode,
    ToolbarConfig, ToolbarItem, ACCENT_PRESETS,
};
use windfm_core::keymap::Profile;

use crate::app::AppCtx;
use crate::form;

const RENDERERS: [&str; 2] = ["auto", "software"];
const PROFILES: [Profile; 3] = [Profile::Hybrid, Profile::Tc, Profile::Explorer];

/// 数值项的 `(最小, 最大, 步长)`。stepper 会把越界值钳进范围，打开时得先按同一个
/// 范围钳好再记快照——否则配置里的越界值一挂载就被改掉，刚打开就显示「有未应用的更改」。
const RANGE_RIGHT_DELAY: (f64, f64, f64) = (0.0, 5000.0, 50.0);
const RANGE_RIGHT_HINT: (f64, f64, f64) = (0.0, 2000.0, 10.0);
const RANGE_JOBS: (f64, f64, f64) = (1.0, 16.0, 1.0);
/// 0 = 按 CPU 核数自动。
const RANGE_SIZE_THREADS: (f64, f64, f64) = (0.0, 64.0, 1.0);

fn clamp_to(v: impl Into<f64>, r: (f64, f64, f64)) -> f64 {
    v.into().clamp(r.0, r.1)
}

/// 范围常量直接摊成 `form::number` 的三个参数。
fn num(value: Signal<f64>, r: (f64, f64, f64), unit: &str) -> Element {
    form::number(value, r.0, r.1, r.2, unit)
}

/// 填表的来源：打开时是当前配置，「恢复本页默认」时是出厂值。
struct FormSource<'a> {
    cfg: &'a Config,
    profile: Profile,
    age: bool,
    toolbar: &'a ToolbarConfig,
}

/// 对话框绑定的信号，全是 `Copy` 句柄。
pub struct SettingsUi {
    /// 左栏选中的页（`PAGES` 下标）。
    page: Signal<usize>,
    /// 工具栏页：正在编辑哪一条（0 顶部 / 1 竖向）。
    tb_bar: Signal<usize>,
    /// 顶部工具栏 / 竖向快捷栏的项。
    tb_top: Signal<Vec<ToolbarItem>>,
    tb_vert: Signal<Vec<ToolbarItem>>,
    /// 右侧「当前项」里选中的下标（`usize::MAX` = 没选）。
    tb_sel: Signal<usize>,
    /// 左侧「可添加的项」里选中的下标。
    tb_pick: Signal<usize>,
    tb_filter: Signal<String>,
    /// 选中项的「显示文字」开关（跟着选中项同步）。
    tb_label: Signal<bool>,
    /// 打开 / 上次应用时的表单快照，和当前比对得出「有未应用的更改」。
    baseline: std::cell::RefCell<String>,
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
    check_update: Signal<bool>,
    qs_anywhere: Signal<bool>,
    qs_initials: Signal<bool>,
    qs_pinyin: Signal<bool>,
    qs_stop_empty: Signal<bool>,
    /// [`UnpackMode::index`]。
    unpack_mode: Signal<usize>,
    archive_exts: Signal<String>,
    archive_external: Signal<String>,
    default_view: Signal<usize>,
    right_delay: Signal<f64>,
    right_hint: Signal<f64>,
    jobs_transfer: Signal<f64>,
    jobs_light: Signal<f64>,
    size_threads: Signal<f64>,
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
            baseline: Default::default(),
            tb_bar: signal(0),
            tb_top: signal(Vec::new()),
            tb_vert: signal(Vec::new()),
            tb_sel: signal(usize::MAX),
            tb_pick: signal(0),
            tb_filter: signal(String::new()),
            tb_label: signal(false),
            sel_mode: signal(0),
            ctx_menu: signal(0),
            show_hidden: signal(false),
            dirs_first: signal(true),
            confirm_delete: signal(true),
            confirm_copy: signal(true),
            quick_filter: signal(0),
            single_instance: signal(true),
            minimize_to_tray: signal(false),
            check_update: signal(true),
            qs_anywhere: signal(false),
            qs_initials: signal(true),
            qs_pinyin: signal(true),
            qs_stop_empty: signal(true),
            unpack_mode: signal(0),
            archive_exts: signal(String::new()),
            archive_external: signal(String::new()),
            default_view: signal(0),
            right_delay: signal(0.0),
            right_hint: signal(0.0),
            jobs_transfer: signal(0.0),
            jobs_light: signal(0.0),
            size_threads: signal(0.0),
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

    /// 把某一页的表单项按 `c` / `profile` / `age` 填好。
    ///
    /// 打开窗口时对每页各调一次（填当前配置），「恢复本页默认」时只对当前页调一次
    /// （填 `Config::default()`）——两条路共用这一处，新增设置项只需在这里挂到所属页，
    /// 不会出现"打开时填了、恢复默认却漏了"。
    fn fill_page(&self, page: usize, src: &FormSource) {
        let (c, profile, age) = (src.cfg, src.profile, src.age);
        match page {
            PAGE_MOUSE => {
                self.sel_mode
                    .set(matches!(c.selection_mode, SelectionMode::Explorer) as usize);
                self.ctx_menu
                    .set(c.context_menu.eq_ignore_ascii_case("windfm") as usize);
                self.right_delay
                    .set(clamp_to(c.right_menu_delay_ms as f64, RANGE_RIGHT_DELAY));
                self.right_hint
                    .set(clamp_to(c.right_menu_hint_ms as f64, RANGE_RIGHT_HINT));
            }
            PAGE_SEARCH => {
                self.quick_filter.set(c.quick_search_filter as usize);
                self.qs_anywhere.set(c.quick_search_anywhere);
                self.qs_initials.set(c.quick_search_initials);
                self.qs_pinyin.set(c.quick_search_pinyin);
                self.qs_stop_empty.set(c.quick_search_stop_empty);
            }
            PAGE_CONFIRM => {
                self.confirm_delete.set(c.confirm_delete);
                self.confirm_copy.set(c.confirm_copy);
            }
            PAGE_WINDOW => {
                self.single_instance.set(c.single_instance);
                self.minimize_to_tray.set(c.minimize_to_tray);
                self.check_update.set(c.check_update);
            }
            PAGE_LIST => {
                self.default_view.set(
                    crate::view::ViewMode::from_id(&c.default_view)
                        .unwrap_or_default()
                        .index(),
                );
                self.dirs_first.set(c.dirs_first);
                self.show_hidden.set(c.show_hidden);
                self.zebra.set(c.zebra);
                self.age_colors.set(age);
            }
            PAGE_FORMAT => {
                self.date_format.set(c.date_format.clone());
                self.size_format.set(
                    SizeFormat::ALL
                        .iter()
                        .position(|f| *f == c.size_format)
                        .unwrap_or(0),
                );
            }
            PAGE_CHROME => {
                self.show_toolbar.set(c.show_toolbar);
                self.toolbar_labels.set(c.toolbar_labels);
                self.show_drive_bar.set(c.show_drive_bar);
                self.show_fkey_bar.set(c.show_fkey_bar);
                self.show_vbar.set(c.show_vbar);
                self.tabs_always_show.set(c.tabs_always_show);
                self.tabs_show_close.set(c.tabs_show_close);
                self.titlebar.set(
                    TitlebarMode::ALL
                        .iter()
                        .position(|m| *m == c.titlebar)
                        .unwrap_or(0),
                );
            }
            PAGE_THEME => {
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
            }
            PAGE_OPS => {
                self.unpack_mode.set(c.unpack_mode.index());
                self.archive_exts.set(c.archive_exts.join(", "));
                self.archive_external
                    .set(c.archive_open_external_exts.join(", "));
                self.jobs_transfer
                    .set(clamp_to(c.jobs_transfer_per_volume as f64, RANGE_JOBS));
                self.jobs_light
                    .set(clamp_to(c.jobs_light_per_volume as f64, RANGE_JOBS));
            }
            PAGE_SIZE => {
                self.size_everything.set(c.size_everything);
                self.size_threads
                    .set(clamp_to(c.size_threads as f64, RANGE_SIZE_THREADS));
            }
            PAGE_PROGRAMS => {
                self.viewer.set(c.viewer.clone());
                self.editor.set(c.editor.clone());
                self.terminal.set(c.terminal.clone());
                self.compare_tool.set(c.compare_tool.clone());
            }
            PAGE_KEYS => {
                self.profile
                    .set(PROFILES.iter().position(|p| *p == profile).unwrap_or(0));
            }
            PAGE_TOOLBAR => {
                self.tb_top.set(src.toolbar.items.clone());
                self.tb_vert.set(src.toolbar.vertical.clone());
                self.tb_sel.set(usize::MAX);
                self.tb_label.set(false);
            }
            PAGE_ADVANCED => {
                self.renderer.set(
                    RENDERERS
                        .iter()
                        .position(|r| r.eq_ignore_ascii_case(&c.renderer))
                        .unwrap_or(0),
                );
            }
            _ => {}
        }
    }

    /// 「恢复本页默认」：把当前页的表单项填回出厂值。只改表单、不写盘——和手动
    /// 改一样亮起「未应用的更改」，点应用 / 保存才生效，点取消就当没发生。
    pub fn reset_page(&self, page: usize) {
        self.fill_page(
            page,
            &FormSource {
                cfg: &Config::default(),
                profile: Profile::default(),
                age: windfm_core::colors::AgeColors::default().enabled,
                toolbar: &ToolbarConfig::default(),
            },
        );
    }

    /// 用当前配置填表并打开（模态窗口，归属主窗）。
    pub fn open(&self, app: &Rc<AppCtx>, ctx: &mut EventCtx) {
        let kc: KeymapConfig = load_toml(&app.config_dir.join("keymap.toml")).unwrap_or_default();
        let age = app.colors.borrow().age.enabled;
        // 工具栏取此刻生效的那份（已经过「空表回退默认」），而不是重读文件
        let toolbar = ToolbarConfig {
            items: app.toolbar.get().into_iter().next().unwrap_or_default(),
            vertical: app.vbar.get().into_iter().next().unwrap_or_default(),
        };
        let integrated = {
            let c = app.config.borrow();
            let src = FormSource {
                cfg: &c,
                profile: kc.profile,
                age,
                toolbar: &toolbar,
            };
            for page in 0..PAGE_COUNT {
                self.fill_page(page, &src);
            }
            c.titlebar.frameless()
        };
        self.mark_clean();
        let app2 = app.clone();
        ctx.open_window(
            // 可缩放：选项只会越加越多，写死尺寸迟早装不下。两栏各自能滚，
            // 窗口缩到多小都还能用
            // 与主窗一致：配置为「自绘」标题栏时去掉系统标题栏，自己画一行
            Window::new("设置", 920, 660)
                .icon(crate::svg_icons::window_icon())
                .modal(true)
                .centered(true)
                .resizable(true)
                .frameless(integrated)
                .single("windfm.settings")
                .content(move || settings_content(app2, integrated)),
        );
    }

    /// 表单当前值的指纹。只用来和快照比是否相等，格式无所谓，但每个信号都得在里面——
    /// 漏一个，改那一项时「未应用的更改」就不亮。
    fn fingerprint(&self) -> String {
        let usizes = [
            self.sel_mode.get(),
            self.ctx_menu.get(),
            self.quick_filter.get(),
            self.default_view.get(),
            self.size_format.get(),
            self.renderer.get(),
            self.profile.get(),
            self.theme_mode.get(),
            self.accent.get(),
            self.titlebar.get(),
            self.unpack_mode.get(),
        ];
        let bools = [
            self.show_hidden.get(),
            self.dirs_first.get(),
            self.confirm_delete.get(),
            self.confirm_copy.get(),
            self.single_instance.get(),
            self.minimize_to_tray.get(),
            self.check_update.get(),
            self.qs_anywhere.get(),
            self.qs_initials.get(),
            self.qs_pinyin.get(),
            self.qs_stop_empty.get(),
            self.size_everything.get(),
            self.zebra.get(),
            self.age_colors.get(),
            self.show_toolbar.get(),
            self.toolbar_labels.get(),
            self.show_drive_bar.get(),
            self.show_fkey_bar.get(),
            self.show_vbar.get(),
            self.tabs_always_show.get(),
            self.tabs_show_close.get(),
        ];
        let nums = [
            self.right_delay.get(),
            self.right_hint.get(),
            self.jobs_transfer.get(),
            self.jobs_light.get(),
            self.size_threads.get(),
        ];
        let texts = [
            self.date_format.get(),
            self.viewer.get(),
            self.editor.get(),
            self.terminal.get(),
            self.compare_tool.get(),
            self.accent_custom.get(),
            self.archive_exts.get(),
            self.archive_external.get(),
        ];
        let bars = (self.tb_top.get(), self.tb_vert.get());
        format!("{usizes:?}{bools:?}{nums:?}{texts:?}{bars:?}")
    }

    /// 把当前表单记为「已应用」。
    fn mark_clean(&self) {
        *self.baseline.borrow_mut() = self.fingerprint();
    }

    /// 表单和上次打开 / 应用时不一样了。
    pub fn is_dirty(&self) -> bool {
        *self.baseline.borrow() != self.fingerprint()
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
        cfg.check_update = self.check_update.get();
        cfg.quick_search_anywhere = self.qs_anywhere.get();
        cfg.quick_search_initials = self.qs_initials.get();
        cfg.quick_search_pinyin = self.qs_pinyin.get();
        cfg.quick_search_stop_empty = self.qs_stop_empty.get();
        cfg.unpack_mode = windfm_core::UnpackMode::from_index(self.unpack_mode.get());
        cfg.archive_exts = windfm_core::entry::parse_ext_list(&self.archive_exts.get());
        cfg.archive_open_external_exts =
            windfm_core::entry::parse_ext_list(&self.archive_external.get());
        cfg.default_view = crate::view::ViewMode::ALL[self
            .default_view
            .get()
            .min(crate::view::ViewMode::ALL.len() - 1)]
        .id()
        .to_string();
        // 数值框由 stepper 钳在范围内，这里只取整
        cfg.right_menu_delay_ms = self.right_delay.get().round() as u64;
        cfg.right_menu_hint_ms = self.right_hint.get().round() as u64;
        cfg.jobs_transfer_per_volume = (self.jobs_transfer.get().round() as usize).max(1);
        cfg.jobs_light_per_volume = (self.jobs_light.get().round() as usize).max(1);
        // 0 是「自动」，不能 max(1)——旧版这么做过，保存一次就把自动改成了单线程
        cfg.size_threads = self.size_threads.get().round() as usize;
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
        cfg.titlebar = TitlebarMode::ALL[self.titlebar.get().min(TitlebarMode::ALL.len() - 1)];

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
        // 工具栏：空表在载入时会被当成"没写"而回退默认，存进去等于没存——直接拦下
        let tb = ToolbarConfig {
            items: self.tb_top.get(),
            vertical: self.tb_vert.get(),
        };
        if tb.items.is_empty() || tb.vertical.is_empty() {
            ctx.toast_err("工具栏至少要保留一项；不想显示可以在「界面元素」里关掉");
            return false;
        }
        let live = ToolbarConfig {
            items: app.toolbar.get().into_iter().next().unwrap_or_default(),
            vertical: app.vbar.get().into_iter().next().unwrap_or_default(),
        };
        if tb != live {
            if let Err(e) = save_toml(&app.config_dir.join("toolbar.toml"), &tb) {
                ctx.toast_err(format!("保存 toolbar.toml 失败: {e}"));
                return false;
            }
        }
        // 运行期状态先跟上配置：reload_config 会重建工具栏，开关类按钮的开关态读的是
        // 这些信号，后同步会让"显示隐藏文件"那颗图标慢一拍
        app.show_hidden.set(cfg.show_hidden);
        // 含预览列表那一槽：它也按这个排
        for i in 0..=crate::app::PREVIEW_PANE {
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
        self.mark_clean();
        let note = app.reload_config();
        app.refresh_both();
        crate::preview::refresh(app);
        if !old_renderer.eq_ignore_ascii_case(&cfg.renderer) || old_titlebar != cfg.titlebar {
            app.toast("渲染后端 / 标题栏的改动下次启动生效");
        } else {
            app.toast_ok(note);
        }
        true
    }
}

/// 左栏目录：`(标签, 图标, 页号)`；页号为 `None` 的是分组标题，点不动。
///
/// 顶层按"用户要改什么"分，而不是按配置文件的字段分：同一页里的东西应该是同一次
/// 调整会一起碰的。
const NAV: &[(&str, &str, Option<usize>)] = &[
    ("常规", "", None),
    ("操作方式", "mouse-pointer", Some(PAGE_MOUSE)),
    ("快速搜索", "search", Some(PAGE_SEARCH)),
    ("确认", "square-check", Some(PAGE_CONFIRM)),
    ("窗口", "app-window", Some(PAGE_WINDOW)),
    ("显示", "", None),
    ("列表", "list", Some(PAGE_LIST)),
    ("格式", "file-text", Some(PAGE_FORMAT)),
    ("界面元素", "panel-top", Some(PAGE_CHROME)),
    ("工具栏", "wrench", Some(PAGE_TOOLBAR)),
    ("外观", "palette", Some(PAGE_THEME)),
    ("操作", "", None),
    ("复制与解压", "copy", Some(PAGE_OPS)),
    ("目录容量", "pie-chart", Some(PAGE_SIZE)),
    ("程序", "terminal", Some(PAGE_PROGRAMS)),
    ("键位", "keyboard", Some(PAGE_KEYS)),
    ("高级", "sliders-horizontal", Some(PAGE_ADVANCED)),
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
const PAGE_TOOLBAR: usize = 13;
const PAGE_COUNT: usize = 14;

/// 左栏宽度。
const NAV_W: i32 = 220;

/// 「键位」页：方案切换 + 当前生效的全部绑定（档位 + 覆盖），一行一个。
///
/// 冲突（一个键绑了两个命令）在覆盖合并时后者胜出，这里按最终结果显示，看到的就是
/// 实际生效的。逐键改动仍在 `keymap.toml` 里（按钮直接打开），保存对话框后重新加载。
fn keymap_page(app: &Rc<AppCtx>) -> Element {
    use windfm_core::Command;
    let s = &app.settings;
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
    let mut list = Element::col().width_match().spacing(0).padding_xy(12, 6);
    for (k, label) in lines {
        list = list.child(
            Element::row()
                .width_match()
                .height(26)
                .spacing(12)
                .cross(Align::Center)
                .child(
                    Element::label(k)
                        .width(140)
                        .font_family("Consolas")
                        .font_size(12.5)
                        .fg_role(Role::TextMuted),
                )
                .child(Element::label(label).weight(1.0).max_lines(1)),
        );
    }
    let app_edit = app.clone();
    form::page_with_action(
        "键位",
        "当前生效的全部快捷键；逐键修改在 keymap.toml 中进行。",
        reset_button(app, PAGE_KEYS),
        vec![
            form::section(
                "方案",
                vec![form::item(
                    "键位方案",
                    "混合：TC 功能键 + F2 重命名 + Ctrl+C/X/V 标准剪贴板。",
                    form::choice(vec!["混合", "TC", "资源管理器"], s.profile),
                )],
            ),
            // 表格跟「绑定」小节是一组，挨着放；但不能当小节的一项——小节给第二项起的
            // 每一项加上边框当分隔线，会把这张表自己的四边框盖成只剩一条。
            // 表本身不带滚动：外面右栏已经是滚动容器
            Element::col()
                .width_match()
                .spacing(8)
                .child(form::section(
                    "绑定",
                    vec![form::item(
                        "自定义绑定",
                        "在 [bindings] 里写 \"Ctrl+K\" = \"mkdir\" 或 \"tool:vscode\"，值写 none \
                         解绑；命令 id 见命令面板（Ctrl+Shift+P）。",
                        Element::button("编辑 keymap.toml…")
                            .small()
                            .outline()
                            .neutral()
                            .on_click(move |ctx| {
                                crate::commands::dispatch(
                                    &app_edit,
                                    ctx,
                                    Command::EditKeymap,
                                    app_edit.active_pane(),
                                );
                            }),
                    )],
                ))
                .child(
                    Element::col()
                        .width_match()
                        .bg_role(Role::Surface)
                        .border_role(Role::Divider, 1)
                        .corner(6.0)
                        .child(list),
                ),
        ],
    )
}

/// 「外观」页的强调色：一排色块，最后一个空心的是「自定义」。
///
/// 色块比一排「蓝 / 青 / 绿…」的分段文字直观得多，也不会随预设变多把行撑爆。
fn accent_swatches(sel: Signal<usize>, dark: bool) -> Element {
    let default_accent = if dark {
        crate::theme::dark_palette().accent
    } else {
        crate::theme::light_palette().accent
    };
    let mut row = Element::row().spacing(6).cross(Align::Center);
    // 预设色 + 末尾一个「自定义」（无色，画成空心圆）
    let swatches = ACCENT_PRESETS
        .iter()
        .map(|&(n, hex)| {
            (
                n,
                Some(crate::theme::parse_accent(hex).unwrap_or(default_accent)),
            )
        })
        .chain(std::iter::once(("自定义", None)));
    for (i, (name, color)) in swatches.enumerate() {
        let dot = Element::leaf()
            .size(18, 18)
            .corner(9.0)
            .align(Align::Center);
        let dot = match color {
            Some(c) => dot.bg(c),
            None => dot.border_role(Role::TextSubtle, 1),
        };
        row = row.child(
            Element::stack()
                .size(28, 28)
                .child(
                    Element::leaf()
                        .size(28, 28)
                        .corner(14.0)
                        .border_role(Role::Text, 2)
                        .visible_when(move || sel.get() == i),
                )
                .child(dot)
                .clickable()
                .tooltip(name.to_string())
                .on_click(move |ctx| {
                    sel.set(i);
                    ctx.mark_dirty();
                }),
        );
    }
    row
}

/// 工具栏编辑区两个列表的高度。
const TB_LIST_H: i32 = 300;
/// 工具栏列表行高。
const TB_ROW_H: i32 = 28;

/// 正在编辑的那一条栏（顶部 / 竖向）的项列表。
fn tb_list(s: &SettingsUi) -> Signal<Vec<ToolbarItem>> {
    if s.tb_bar.get() == 1 {
        s.tb_vert
    } else {
        s.tb_top
    }
}

/// 一项在列表里显示的图标名。
fn tb_icon(it: &ToolbarItem) -> String {
    match it.kind.as_str() {
        "separator" => "minus".into(),
        "spacer" => "move-horizontal".into(),
        "view_switch" => "table".into(),
        "tool" if it.icon.is_empty() => "terminal".into(),
        _ if !it.icon.is_empty() && crate::svg_icons::svg(&it.icon).is_some() => it.icon.clone(),
        _ => crate::svg_icons::default_icon_for(&it.id)
            .unwrap_or("circle-help")
            .into(),
    }
}

/// 一项在列表里显示的名字。
fn tb_name(app: &AppCtx, it: &ToolbarItem) -> String {
    match it.kind.as_str() {
        "tool" => format!("工具：{}", crate::chrome::tool_title(app, it)),
        _ => crate::chrome::item_label(it),
    }
}

/// 列表里的一行：图标 + 名字（+ 右侧淡色附注）；选中时淡强调色底。点一下选中。
fn tb_row(
    icon: &str,
    name: String,
    note: String,
    i: usize,
    sel: Signal<usize>,
    on_pick: impl Fn(usize) + 'static,
) -> Element {
    Element::stack()
        .width_match()
        .child(
            Element::row()
                .width_match()
                .height(TB_ROW_H)
                .bg_role_alpha(Role::Accent, 0.14)
                .corner(4.0)
                .visible_when(move || sel.get() == i),
        )
        .child(
            Element::row()
                .width_match()
                .height(TB_ROW_H)
                .padding_xy(8, 0)
                .spacing(8)
                .cross(Align::Center)
                .child(form::icon(icon, 16, Role::TextMuted))
                .child(Element::label(name).weight(1.0).max_lines(1))
                .child(
                    Element::label(note)
                        .font_size(form::HELPER)
                        .fg_role(Role::TextSubtle)
                        .max_lines(1),
                ),
        )
        .clickable()
        .on_click(move |ctx| {
            sel.set(i);
            on_pick(i);
            ctx.mark_dirty();
        })
}

/// 列表外框的标题行高：两侧标题行同高，下面的两个列表框上沿才对得齐。
const TB_HEAD_H: i32 = 32;

/// 列表外框：标题行（右侧可挂搜索框等）+ 白底细边圆角、固定高度、内部可滚的列表。
fn tb_box(title: &str, extra: Option<Element>, list: Element) -> Element {
    let mut head = Element::row()
        .width_match()
        .height(TB_HEAD_H)
        .spacing(8)
        .cross(Align::Center)
        .child(Element::label(title.to_string()).font_size(form::CONTROL_FONT));
    if let Some(e) = extra {
        head = head.child(e.weight(1.0));
    }
    Element::col().weight(1.0).spacing(6).child(head).child(
        Element::scroll()
            .width_match()
            .height(TB_LIST_H)
            .bg_role(Role::Surface)
            .border_role(Role::Divider, 1)
            .corner(6.0)
            .child(list.padding(4)),
    )
}

/// 可添加的项：分隔线、弹性空白、视图切换，加全部命令与外部工具，按搜索词过滤。
fn tb_candidates(app: &AppCtx, filter: &str) -> Vec<ToolbarItem> {
    let f = filter.trim().to_lowercase();
    let hit = |label: &str, id: &str| {
        f.is_empty() || label.to_lowercase().contains(&f) || id.to_lowercase().contains(&f)
    };
    let mut out = Vec::new();
    for it in [
        ToolbarItem::separator(),
        ToolbarItem::spacer(),
        ToolbarItem::view_switch(),
    ] {
        if hit(&crate::chrome::item_label(&it), &it.kind) {
            out.push(it);
        }
    }
    for cmd in windfm_core::Command::ALL {
        if hit(cmd.label(), cmd.id()) {
            out.push(ToolbarItem::command(cmd.id(), ""));
        }
    }
    for t in &app.config.borrow().tools {
        let title = if t.title.is_empty() { &t.id } else { &t.title };
        if hit(title, &t.id) {
            out.push(ToolbarItem {
                kind: "tool".into(),
                id: t.id.clone(),
                ..Default::default()
            });
        }
    }
    out
}

/// 「工具栏」页：左边可添加的项（可搜），中间一列操作按钮，右边当前栏的项。
fn toolbar_page(app: &Rc<AppCtx>) -> Element {
    use form::{item, section};
    let s = &app.settings;
    let (bar, sel, pick, filter, label) = (s.tb_bar, s.tb_sel, s.tb_pick, s.tb_filter, s.tb_label);

    // 左：候选。随搜索词重建；选中位置在重建后归零，免得指向别的项
    let app_c = app.clone();
    let cands = filter.map(move |f| {
        tb_candidates(&app_c, f)
            .into_iter()
            .enumerate()
            .collect::<Vec<_>>()
    });
    let app_l = app.clone();
    let left_list = Element::host_signal(cands, move |(i, it): (usize, ToolbarItem)| {
        let note = match it.kind.as_str() {
            "command" => it.id.clone(),
            _ => String::new(),
        };
        tb_row(&tb_icon(&it), tb_name(&app_l, &it), note, i, pick, |_| {})
    })
    .width_match();

    // 右：当前栏。两条栏各一个列表，按切换显隐；行里点选时同步「显示文字」开关
    let right_list = |list: Signal<Vec<ToolbarItem>>, which: usize| {
        let rows = list.map(|v| v.iter().cloned().enumerate().collect::<Vec<_>>());
        let app_r = app.clone();
        Element::host_signal(rows, move |(i, it): (usize, ToolbarItem)| {
            let note = if it.show_label && which == 0 {
                "带文字".to_string()
            } else {
                String::new()
            };
            tb_row(
                &tb_icon(&it),
                tb_name(&app_r, &it),
                note,
                i,
                sel,
                move |i| {
                    let on = list.get().get(i).map(|it| it.show_label).unwrap_or(false);
                    label.set(on);
                },
            )
        })
        .width_match()
        .visible_when(move || bar.get() == which)
    };
    let right = Element::col()
        .width_match()
        .child(right_list(s.tb_top, 0))
        .child(right_list(s.tb_vert, 1));

    // 中间的操作
    let app_add = app.clone();
    let add = move |ctx: &mut EventCtx| {
        let s = &app_add.settings;
        let cands = tb_candidates(&app_add, &s.tb_filter.get());
        let Some(it) = cands.get(s.tb_pick.get()).cloned() else {
            return;
        };
        let list = tb_list(s);
        let mut v = list.get();
        // 插在当前选中项后面；没选中就放末尾
        let at = (s.tb_sel.get().saturating_add(1)).min(v.len());
        v.insert(at, it);
        list.set(v);
        s.tb_sel.set(at);
        s.tb_label.set(false);
        ctx.mark_dirty();
    };
    let app_rm = app.clone();
    let remove = move |ctx: &mut EventCtx| {
        let s = &app_rm.settings;
        let list = tb_list(s);
        let mut v = list.get();
        let i = s.tb_sel.get();
        if i < v.len() {
            v.remove(i);
            list.set(v.clone());
            let next = i.min(v.len().saturating_sub(1));
            s.tb_sel.set(if v.is_empty() { usize::MAX } else { next });
            s.tb_label
                .set(v.get(next).map(|it| it.show_label).unwrap_or(false));
            ctx.mark_dirty();
        }
    };
    let mover = |app: &Rc<AppCtx>, down: bool| {
        let app = app.clone();
        move |ctx: &mut EventCtx| {
            let s = &app.settings;
            let list = tb_list(s);
            let mut v = list.get();
            let i = s.tb_sel.get();
            let j = if down {
                i.wrapping_add(1)
            } else {
                i.wrapping_sub(1)
            };
            if i < v.len() && j < v.len() {
                v.swap(i, j);
                list.set(v);
                s.tb_sel.set(j);
                ctx.mark_dirty();
            }
        }
    };
    let ops = Element::col()
        .spacing(8)
        .padding_edges(Insets {
            left: 0,
            top: TB_HEAD_H + 6 + 40,
            right: 0,
            bottom: 0,
        })
        .child(Element::button("添加 →").small().width(84).on_click(add))
        .child(
            Element::button("← 移除")
                .small()
                .outline()
                .neutral()
                .width(84)
                .on_click(remove),
        )
        .child(
            Element::button("上移")
                .small()
                .outline()
                .neutral()
                .width(84)
                .on_click(mover(app, false)),
        )
        .child(
            Element::button("下移")
                .small()
                .outline()
                .neutral()
                .width(84)
                .on_click(mover(app, true)),
        );

    let editor = Element::row()
        .width_match()
        .spacing(12)
        .child(tb_box(
            "可添加的项",
            Some(Element::text_input(filter, "搜索命令…")),
            left_list,
        ))
        .child(ops)
        .child(tb_box("当前项", None, right));

    // 选中项「显示文字」：只对顶部栏、且是带图标的命令有意义
    let app_lbl = app.clone();
    let label_ok = move || {
        let s = &app_lbl.settings;
        if s.tb_bar.get() != 0 {
            return false;
        }
        s.tb_top
            .get()
            .get(s.tb_sel.get())
            .is_some_and(|it| it.kind == "command")
    };
    let app_sw = app.clone();
    let label_switch = Element::switch(label)
        .small()
        .on_switch_change(move |ctx, on| {
            let s = &app_sw.settings;
            let mut v = s.tb_top.get();
            if let Some(it) = v.get_mut(s.tb_sel.get()) {
                it.show_label = on;
                s.tb_top.set(v);
                ctx.mark_dirty();
            }
        })
        .enabled_when(label_ok);

    form::page_with_action(
        "工具栏",
        "自定义顶部工具栏与双栏之间的竖向快捷栏。宽度不够时会先收起文字，再把末尾的按钮收进「…」。",
        reset_button(app, PAGE_TOOLBAR),
        vec![
            section(
                "",
                vec![
                    item(
                        "编辑",
                        "",
                        form::choice(vec!["顶部工具栏", "竖向快捷栏"], bar),
                    ),
                    form::switch_item(
                        "工具栏按钮显示文字",
                        "总开关；关闭后所有按钮都只显示图标。",
                        s.toolbar_labels,
                    ),
                ],
            ),
            Element::col()
                .width_match()
                .spacing(12)
                .child(editor)
                .child(item(
                    "选中项显示文字",
                    "只对顶部工具栏里的命令生效；文字取命令名。",
                    label_switch,
                )),
        ],
    )
}

/// 页头右侧的「恢复本页默认」。
fn reset_button(app: &Rc<AppCtx>, id: usize) -> Option<Element> {
    let app = app.clone();
    Some(
        Element::button("恢复本页默认")
            .small()
            .outline_soft()
            .neutral()
            .tooltip("把本页各项改回出厂值；点应用或保存后才生效".to_string())
            .on_click(move |ctx| {
                app.settings.reset_page(id);
                ctx.mark_dirty();
            }),
    )
}

/// 某一页的正文。
fn page_body(app: &Rc<AppCtx>, id: usize) -> Element {
    use form::{item, section, switch_item, wide_item};
    let s = &app.settings;
    let page = |title: &str, subtitle: &str, blocks: Vec<Element>| {
        form::page_with_action(title, subtitle, reset_button(app, id), blocks)
    };
    match id {
        PAGE_MOUSE => page(
            "操作方式",
            "自定义选择、标记与右键菜单。",
            vec![
                section(
                    "选择与标记",
                    vec![item(
                        "鼠标模式",
                        "TC：右键标记文件，光标与标记独立。资源管理器：左键点选。",
                        form::choice(vec!["TC 模式", "资源管理器"], s.sel_mode),
                    )],
                ),
                section(
                    "右键菜单",
                    vec![item(
                        "默认菜单",
                        "按住 Ctrl 右键，可临时打开另一种菜单；两种菜单里也都有一项通往对方。",
                        form::choice(vec!["系统菜单", "WindFM 菜单"], s.ctx_menu),
                    )],
                ),
                section(
                    "按住与提示",
                    vec![
                        item(
                            "右键按住阈值",
                            "TC 模式下按住达到此时长后打开菜单，而不是标记。",
                            num(s.right_delay, RANGE_RIGHT_DELAY, "ms"),
                        ),
                        item(
                            "长按提示静默期",
                            "连续点选标记时延后显示长按进度环，减少闪烁。",
                            num(s.right_hint, RANGE_RIGHT_HINT, "ms"),
                        ),
                    ],
                ),
            ],
        ),
        PAGE_SEARCH => page(
            "快速搜索",
            "在文件列表上直接打字触发；Ctrl+S 随时在两种行为间切换。",
            vec![
                section(
                    "行为",
                    vec![
                        item(
                            "打字时",
                            "",
                            form::choice(vec!["跳到匹配项", "过滤列表"], s.quick_filter),
                        ),
                        switch_item(
                            "不收会把列表筛空的字",
                            "过滤模式下，多打的那个字若让列表一项不剩，就不接收它。",
                            s.qs_stop_empty,
                        ),
                    ],
                ),
                section(
                    "匹配方式",
                    vec![
                        switch_item(
                            "匹配名字的任意位置",
                            "关闭时只看开头。打开会多命中：有 sub 和 b.txt 时打 b 先停在 sub。",
                            s.qs_anywhere,
                        ),
                        switch_item(
                            "简拼匹配",
                            "wjgl 找到「文件管理」，多音字都认。",
                            s.qs_initials,
                        ),
                        switch_item(
                            "全拼匹配",
                            "wenjian 找到「文件」。只认主音：cq 能找到「重庆」，chongqing 不能。",
                            s.qs_pinyin,
                        ),
                    ],
                ),
            ],
        ),
        PAGE_CONFIRM => page(
            "确认",
            "执行容易误操作的命令前先问一句。",
            vec![section(
                "",
                vec![
                    switch_item("删除前确认", "", s.confirm_delete),
                    switch_item(
                        "复制 / 移动前确认目标",
                        "先弹出目标路径框，可改目标后再开始。",
                        s.confirm_copy,
                    ),
                ],
            )],
        ),
        PAGE_WINDOW => page(
            "窗口",
            "启动与最小化的行为。两项都在重启后生效。",
            vec![section(
                "",
                vec![
                    switch_item(
                        "只运行一个实例",
                        "再次启动时唤回已有窗口。关闭后可同时开多个窗口，但历史、会话、常用目录\
                         共用同一份文件，最后退出的那个会覆盖其他窗口的标签页与光标位置。",
                        s.single_instance,
                    ),
                    switch_item("最小化到托盘", "点托盘图标唤回。", s.minimize_to_tray),
                    switch_item(
                        "启动时检查更新",
                        "至多一天查一次，发现新版只提示，不会自动下载或替换程序。                         随时可以在「帮助 → 检查更新」手动查。",
                        s.check_update,
                    ),
                ],
            )],
        ),
        PAGE_LIST => page(
            "列表",
            "文件列表的视图、排序与配色。",
            vec![
                section(
                    "视图",
                    vec![item(
                        "新标签默认视图",
                        "视图按标签记忆，工具栏上可随时切换。",
                        form::choice(
                            crate::view::ViewMode::ALL
                                .iter()
                                .map(|v| v.label())
                                .collect(),
                            s.default_view,
                        ),
                    )],
                ),
                section(
                    "排序与显示",
                    vec![
                        switch_item("目录始终排在文件前", "", s.dirs_first),
                        switch_item("显示隐藏 / 系统文件", "", s.show_hidden),
                    ],
                ),
                section(
                    "配色",
                    vec![
                        switch_item("斑马纹", "列表隔行加一层淡底。", s.zebra),
                        switch_item(
                            "按修改时间给文件名上色",
                            "主名颜色表示有多新（越新越暖），后缀颜色表示类型。档位天数与颜色在 \
                             colors.toml 里改（配置 → 编辑 colors.toml）。",
                            s.age_colors,
                        ),
                    ],
                ),
            ],
        ),
        PAGE_FORMAT => page(
            "格式",
            "列表里日期与大小的写法。",
            vec![section(
                "",
                vec![
                    item(
                        "日期格式",
                        "strftime 写法，如 %Y-%m-%d %H:%M。",
                        Element::text_input(s.date_format, "%Y-%m-%d %H:%M").width(200),
                    ),
                    item(
                        "大小显示",
                        "",
                        form::choice(vec!["自动单位", "字节", "KB", "MB"], s.size_format),
                    ),
                ],
            )],
        ),
        PAGE_CHROME => page(
            "界面元素",
            "主窗口里显示哪些栏位。",
            vec![
                section(
                    "工具栏与栏位",
                    vec![
                        switch_item("显示顶部工具栏", "", s.show_toolbar),
                        switch_item(
                            "工具栏按钮显示文字",
                            "新建、复制、删除……关闭后只显示图标。",
                            s.toolbar_labels,
                        ),
                        switch_item("显示驱动器栏", "", s.show_drive_bar),
                        switch_item("显示底部功能键栏", "F2…F8 的快捷按钮。", s.show_fkey_bar),
                        switch_item("显示双栏之间的竖向快捷栏", "", s.show_vbar),
                    ],
                ),
                section(
                    "标签",
                    vec![
                        switch_item(
                            "始终显示标签条",
                            "关闭后只有一个标签时隐藏。",
                            s.tabs_always_show,
                        ),
                        switch_item(
                            "标签上显示关闭按钮",
                            "关闭后仍可用中键、右键菜单或 Ctrl+W 关闭。",
                            s.tabs_show_close,
                        ),
                    ],
                ),
                section(
                    "标题栏",
                    vec![item(
                        "标题栏样式",
                        "自绘：菜单栏并进标题栏。紧凑：菜单收成 ☰、工具栏也并进标题栏，再省一行；\
                         单击 Alt 临时展开整排菜单。下次启动生效。",
                        form::choice(vec!["自绘", "紧凑", "系统"], s.titlebar),
                    )],
                ),
            ],
        ),
        PAGE_THEME => {
            let accent = s.accent;
            let dark = crate::theme::is_dark(app.config.borrow().theme);
            page(
                "外观",
                "明暗与强调色，保存后立即生效。",
                vec![section(
                    "",
                    vec![
                        item(
                            "明暗",
                            "",
                            form::choice(vec!["跟随系统", "浅色", "深色"], s.theme_mode),
                        ),
                        item(
                            "强调色",
                            "用于选中项、按钮与高亮；空心圆为自定义。",
                            accent_swatches(accent, dark),
                        ),
                        item(
                            "自定义颜色",
                            "写成 #RRGGBB。",
                            Element::text_input(s.accent_custom, "#RRGGBB").width(160),
                        )
                        .visible_when(move || accent.get() == ACCENT_PRESETS.len()),
                    ],
                )],
            )
        }
        PAGE_OPS => page(
            "复制与解压",
            "后台任务的并发数与解压方式。",
            vec![
                section(
                    "压缩包格式",
                    vec![
                        wide_item(
                            "Enter 交给系统打开的扩展名",
                            "这些压缩包按 Enter / 双击时用关联程序打开而不是展开，例如 apk, ipa。\
                             仍可用 Ctrl+PageDown 或右键「进入压缩包」展开。逗号分隔。",
                            Element::text_input(s.archive_external, "留空 = 都展开"),
                        ),
                        wide_item(
                            "当作压缩包的扩展名",
                            "表里的文件可以进入、解压缩、预览；删掉某项它就只是普通文件。\
                             新加的扩展名按 zip 读（tar / 7z / rar 只认内置的名字）。\
                             点页头「恢复本页默认」回到出厂列表。",
                            Element::text_input(s.archive_exts, "")
                                .multiline()
                                .wrap(true)
                                .height(76),
                        ),
                    ],
                ),
                section(
                    "解压缩",
                    vec![item(
                        "默认解压方式",
                        "解压缩对话框打开时选中哪一种。智能：包里只有一个文件夹或文件就直接解出，\
                         有多项就解到以包名命名的新文件夹。",
                        form::choice(
                            windfm_core::UnpackMode::ALL.iter().map(|m| m.label()).collect(),
                            s.unpack_mode,
                        ),
                    )],
                ),
                section(
                    "并发",
                    vec![
                        item(
                            "同卷传输并发",
                            "同一个卷上同时进行几个复制 / 移动。机械盘上开太大会来回寻道，\
                             反而更慢；SSD 上可以调高。",
                            num(s.jobs_transfer, RANGE_JOBS, ""),
                        ),
                        item(
                            "同卷轻任务并发",
                            "删除、计算容量这类任务。",
                            num(s.jobs_light, RANGE_JOBS, ""),
                        ),
                    ],
                ),
            ],
        ),
        PAGE_SIZE => page(
            "目录容量",
            "计算文件夹大小的方式。",
            vec![section(
                "",
                vec![
                    switch_item(
                        "借用 Everything 的索引",
                        "Everything 正在运行时直接读它的索引，几乎立即出结果。",
                        s.size_everything,
                    ),
                    item(
                        "扫描线程数",
                        "自己遍历目录时同时使用的线程数，0 表示按 CPU 核数自动。",
                        num(s.size_threads, RANGE_SIZE_THREADS, ""),
                    ),
                ],
            )],
        ),
        PAGE_PROGRAMS => page(
            "程序",
            "留空使用系统默认程序。命令行可带参数，路径含空格请加引号。",
            vec![
                section(
                    "",
                    vec![
                        wide_item("F3 查看器", "", Element::text_input(s.viewer, "系统默认")),
                        wide_item("F4 编辑器", "", Element::text_input(s.editor, "系统默认")),
                        wide_item("F9 终端", "", Element::text_input(s.terminal, "系统默认")),
                        wide_item(
                            "F10 比较工具",
                            "留空使用内置的逐字节比较；可填 WinMerge 等程序路径。",
                            Element::text_input(s.compare_tool, "内置比较"),
                        ),
                    ],
                ),
                form::helper("外部工具、工具栏、常用目录仍在 TOML 中编辑（菜单栏「配置」）。"),
            ],
        ),
        PAGE_KEYS => keymap_page(app),
        PAGE_TOOLBAR => toolbar_page(app),
        PAGE_ADVANCED => page(
            "高级",
            "一般不需要改动的选项。",
            vec![section(
                "",
                vec![item(
                    "渲染后端",
                    "下次启动生效。显卡驱动有问题、界面花屏时改用软件光栅。",
                    form::choice(vec!["自动（GPU 优先）", "软件光栅"], s.renderer),
                )],
            )],
        ),
        _ => Element::col(),
    }
}

/// 设置窗口：左栏目录、右栏正文，底栏固定在最下面。
///
/// 两栏各自套滚动容器，正文用 `weight(1.0)` 吃掉竖向剩余空间——窗口放大时内容跟着
/// 长，选项再多也不会被底栏压住。
fn settings_content(app: Rc<AppCtx>, integrated: bool) -> Element {
    let s = &app.settings;
    let page_sig = s.page;

    let mut nav = Element::col().width_match().spacing(1).padding_xy(10, 4);
    for &(label, icon, id) in NAV {
        nav = nav.child(match id {
            Some(i) => form::nav_item(label, icon, i, page_sig),
            None => form::nav_group(label),
        });
    }
    // 左栏用 SurfaceAlt 而不是 Bg：Bg 正是标题栏的颜色，两者同色时左栏和标题栏连成
    // 一整块，标题栏"压不住"下面的内容
    let left = Element::scroll()
        .width(NAV_W)
        .height_match()
        .bg_role(Role::SurfaceAlt)
        .child(nav);

    let mut pages = Element::col().width_match().padding_xy(32, 20);
    for i in 0..PAGE_COUNT {
        // 全部页一次建好，靠 visible_when 只显示一页：收起的页不占布局、不参与命中，
        // 换页就不必重建子树，输入框里没保存的内容也不会因为切走一趟而丢
        pages = pages.child(page_body(&app, i).visible_when(move || page_sig.get() == i));
    }
    let right = Element::scroll()
        .weight(1.0)
        .height_match()
        .bg_role(Role::Surface)
        .child(pages);

    let body = Element::row()
        .width_match()
        .weight(1.0)
        .child(left)
        .child(
            Element::leaf()
                .width(1)
                .height_match()
                .bg_role(Role::Divider),
        )
        .child(right);

    let app_dirty = app.clone();
    let app_apply = app.clone();
    let app_ok = app.clone();
    let footer = form::footer(
        move || app_dirty.settings.is_dirty(),
        move |ctx| {
            app_apply.settings.save(&app_apply, ctx);
        },
        move |ctx| app_ok.settings.apply(&app_ok, ctx),
    );

    let mut root = Element::col().fill().bg_role(Role::Surface);
    if integrated {
        root = root.child(form::dialog_title_bar("WindFM  设置"));
    }
    root
        // 标题栏与正文之间一道线：标题栏是窗口外壳，不该和左栏的底色融在一起
        .child(Element::divider())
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
        for &(label, _, id) in NAV {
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

    /// 「未应用的更改」：刚记快照时为假，改任一项为真，改回去又为假。
    #[test]
    fn 快照能察觉改动() {
        let ui = SettingsUi::new();
        ui.mark_clean();
        assert!(!ui.is_dirty());
        ui.size_threads.set(4.0);
        assert!(ui.is_dirty());
        ui.size_threads.set(0.0);
        assert!(!ui.is_dirty());
        ui.viewer.set("notepad".into());
        assert!(ui.is_dirty());
        ui.mark_clean();
        assert!(!ui.is_dirty());
    }

    #[test]
    fn 数值按范围钳() {
        assert_eq!(clamp_to(0.0, RANGE_SIZE_THREADS), 0.0);
        assert_eq!(clamp_to(0.0, RANGE_JOBS), 1.0);
        assert_eq!(clamp_to(99_999.0, RANGE_RIGHT_DELAY), 5000.0);
    }

    /// 「恢复本页默认」只动本页：本页回到出厂值，别的页原样不动。
    #[test]
    fn 恢复默认只动本页() {
        let ui = SettingsUi::new();
        ui.size_threads.set(8.0);
        ui.size_everything.set(false);
        ui.viewer.set("notepad".into());
        ui.reset_page(PAGE_SIZE);
        let d = Config::default();
        assert_eq!(ui.size_threads.get(), d.size_threads as f64);
        assert_eq!(ui.size_everything.get(), d.size_everything);
        assert_eq!(ui.viewer.get(), "notepad", "程序页不该被动到");
    }

    #[test]
    fn 工具栏页恢复默认与快照() {
        let ui = SettingsUi::new();
        ui.mark_clean();
        ui.tb_top.set(vec![ToolbarItem::command("settings", "")]);
        assert!(ui.is_dirty(), "改了工具栏要亮「未应用的更改」");
        ui.reset_page(PAGE_TOOLBAR);
        assert_eq!(ui.tb_top.get(), ToolbarConfig::default().items);
        assert_eq!(ui.tb_vert.get(), ToolbarConfig::default_vertical());
    }

    #[test]
    fn 工具栏候选按名字或_id_过滤() {
        let (_root, _dir, app) = crate::app::test_fixture::app_in_temp("tb-cands");
        let all = tb_candidates(&app, "");
        assert!(
            all.len() > windfm_core::Command::ALL.len(),
            "还应有分隔线等特殊项"
        );
        let hits = tb_candidates(&app, "刷新");
        assert!(hits.iter().any(|it| it.id == "refresh"));
        let hits = tb_candidates(&app, "REFRESH");
        assert!(
            hits.iter().any(|it| it.id == "refresh"),
            "id 匹配不分大小写"
        );
        assert!(tb_candidates(&app, "完全不存在的东西").is_empty());
    }
}
