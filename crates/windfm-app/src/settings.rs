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
    tab: Signal<usize>,
    sel_mode: Signal<usize>,
    ctx_menu: Signal<usize>,
    show_hidden: Signal<bool>,
    dirs_first: Signal<bool>,
    confirm_delete: Signal<bool>,
    confirm_copy: Signal<bool>,
    quick_filter: Signal<bool>,
    unpack_separate: Signal<bool>,
    right_delay: Signal<String>,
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
    show_toolbar: Signal<bool>,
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
            tab: signal(0),
            sel_mode: signal(0),
            ctx_menu: signal(0),
            show_hidden: signal(false),
            dirs_first: signal(true),
            confirm_delete: signal(true),
            confirm_copy: signal(true),
            quick_filter: signal(false),
            unpack_separate: signal(true),
            right_delay: signal(String::new()),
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
            zebra: signal(true),
            show_toolbar: signal(true),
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
        self.quick_filter.set(c.quick_search_filter);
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
        self.show_toolbar.set(c.show_toolbar);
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
            Window::new("设置", 560, 520)
                .icon(crate::svg_icons::window_icon())
                .modal(true)
                .centered(true)
                .resizable(false)
                .single("windfm.settings")
                .content(move || settings_content(app2)),
        );
    }

    /// 确定：写回两个文件、重新加载、把运行期状态同步过去。写文件失败时对话框留着
    /// （提示在它上面），成功才关窗，结果提示发到主窗。
    pub fn apply(&self, app: &Rc<AppCtx>, ctx: &mut EventCtx) {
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
        cfg.quick_search_filter = self.quick_filter.get();
        cfg.unpack_separate_subdirs = self.unpack_separate.get();
        if let Ok(ms) = self.right_delay.get().trim().parse::<u64>() {
            cfg.right_menu_delay_ms = ms;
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
                return;
            }
            custom
        } else {
            ACCENT_PRESETS[accent_idx].1.to_string()
        };
        cfg.zebra = self.zebra.get();
        cfg.show_toolbar = self.show_toolbar.get();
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
            return;
        }
        let km_path = app.config_dir.join("keymap.toml");
        let mut kc: KeymapConfig = load_toml(&km_path).unwrap_or_default();
        let profile = PROFILES[self.profile.get().min(2)];
        if kc.profile != profile {
            kc.profile = profile;
            if let Err(e) = save_toml(&km_path, &kc) {
                ctx.toast_err(format!("保存 keymap.toml 失败: {e}"));
                return;
            }
        }
        // 运行期状态先跟上配置：reload_config 会重建工具栏，开关类按钮的开关态读的是
        // 这些信号，后同步会让"显示隐藏文件"那颗图标慢一拍
        app.show_hidden.set(cfg.show_hidden);
        for i in 0..2 {
            app.pane(i).borrow_mut().sort.dirs_first = cfg.dirs_first;
        }
        let note = app.reload_config();
        app.refresh_both();
        if !old_renderer.eq_ignore_ascii_case(&cfg.renderer) || old_titlebar != cfg.titlebar {
            app.toast("渲染后端 / 标题栏的改动下次启动生效");
        } else {
            app.toast_ok(note);
        }
        ctx.request_close();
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
        .child(
            Element::scroll()
                .width_match()
                .height(290)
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

/// 设置窗口的内容。标题在窗口标题栏上，这里只有两页选项与底部按钮。
fn settings_content(app: Rc<AppCtx>) -> Element {
    let s = &app.settings;
    let general = Element::col()
        .width_match()
        .spacing(10)
        .child(row(
            "鼠标模式",
            Element::segmented(vec!["TC（右键标记）", "资源管理器（左键选中）"], s.sel_mode),
        ))
        .child(row(
            "右键菜单",
            Element::segmented(vec!["系统菜单", "WindFM 菜单"], s.ctx_menu),
        ))
        .child(row(
            "右键按住阈值",
            Element::text_input(s.right_delay, "毫秒，TC 模式下超过它弹菜单而不是标记"),
        ))
        .child(row("键位档", {
            Element::segmented(vec!["混合", "TC", "资源管理器"], s.profile)
        }))
        .child(Element::checkbox("显示隐藏 / 系统文件", s.show_hidden))
        .child(Element::checkbox("目录始终排在文件前", s.dirs_first))
        .child(Element::checkbox("删除前确认", s.confirm_delete))
        .child(Element::checkbox("复制 / 移动前确认目标", s.confirm_copy))
        .child(Element::checkbox(
            "面板上打字即过滤列表（不勾选则跳到匹配项；Ctrl+S 随时切换）",
            s.quick_filter,
        ))
        .child(Element::checkbox(
            "一次解多个压缩包时各建子目录",
            s.unpack_separate,
        ))
        .child(row(
            "日期格式",
            Element::text_input(s.date_format, "%Y-%m-%d %H:%M"),
        ))
        .child(row(
            "大小显示",
            Element::segmented(vec!["自动单位", "字节", "KB", "MB"], s.size_format),
        ));
    let programs = Element::col()
        .width_match()
        .spacing(10)
        .child(
            Element::label("留空用系统默认程序。命令行里可带参数，路径含空格请加引号。")
                .width_match()
                .fg_role(Role::TextMuted),
        )
        .child(row("F3 查看器", Element::text_input(s.viewer, "")))
        .child(row("F4 编辑器", Element::text_input(s.editor, "")))
        .child(row("F9 终端", Element::text_input(s.terminal, "")))
        .child(row(
            "F10 比较工具",
            Element::text_input(
                s.compare_tool,
                "空 = 内置逐字节比较；填 WinMerge 等程序路径",
            ),
        ))
        .child(row(
            "渲染后端",
            Element::segmented(vec!["自动（GPU 优先）", "软件光栅"], s.renderer),
        ))
        .child(Element::checkbox(
            "计算目录容量时借用 Everything 的索引（它正在运行时）",
            s.size_everything,
        ))
        .child(
            Element::label("外部工具、工具栏、常用目录仍在 TOML 里编辑（菜单栏「配置」）。")
                .width_match()
                .fg_role(Role::TextMuted),
        );
    let mut accent_names: Vec<&str> = ACCENT_PRESETS.iter().map(|(n, _)| *n).collect();
    accent_names.push("自定义");
    let appearance = Element::col()
        .width_match()
        .spacing(10)
        .child(row(
            "明暗",
            Element::segmented(vec!["跟随系统", "浅色", "深色"], s.theme_mode),
        ))
        .child(row("强调色", Element::segmented(accent_names, s.accent)))
        .child(row(
            "自定义强调色",
            Element::text_input(s.accent_custom, "#RRGGBB，上面选「自定义」时生效"),
        ))
        .child(Element::checkbox("列表隔行淡底（斑马纹）", s.zebra))
        .child(Element::checkbox("显示顶部工具栏", s.show_toolbar))
        .child(Element::checkbox("显示驱动器栏", s.show_drive_bar))
        .child(Element::checkbox(
            "显示底部功能键栏（F2…F8）",
            s.show_fkey_bar,
        ))
        .child(Element::checkbox("双栏之间显示竖向快捷栏", s.show_vbar))
        .child(Element::checkbox(
            "始终显示标签条（关掉则只有一个标签时隐藏）",
            s.tabs_always_show,
        ))
        .child(Element::checkbox(
            "标签上显示关闭按钮（关掉后仍可中键 / 右键菜单 / Ctrl+W 关闭）",
            s.tabs_show_close,
        ))
        .child(row(
            "标题栏",
            Element::segmented(vec!["合并菜单栏（自绘）", "系统标题栏"], s.titlebar),
        ))
        .child(
            Element::label("明暗与强调色保存后立即生效；标题栏形态下次启动生效。")
                .width_match()
                .fg_role(Role::TextMuted),
        );
    let keys = keymap_page(&app);
    let body = Element::tabs(
        s.tab,
        vec![
            ("常规", general),
            ("外观", appearance),
            ("程序", programs),
            ("键位", keys),
        ],
    )
    .width_match()
    .height(400);
    let app_ok = app.clone();
    let footer = Element::row()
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
        .child(
            Element::button("保存")
                .small()
                .on_click(move |ctx| app_ok.settings.apply(&app_ok, ctx)),
        );
    Element::col()
        .fill()
        .padding(20)
        .spacing(12)
        .child(body)
        .child(Element::flex_spacer())
        .child(footer)
}
