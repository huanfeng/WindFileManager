#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! WindFM —— 基于 windui 的双栏文件管理器。

mod app;
mod archive_dlg;
mod audio_view;
mod chrome;
mod commands;
mod default_open;
mod form;
mod history;
mod icons;
mod keys;
mod logging;
mod menubar;
#[cfg(windows)]
mod native_drag;
mod palette;
mod panel;
mod paste_file;
mod preview;
mod preview_sys;
mod search;
mod session_save;
mod settings;
mod svg_icons;
mod temp_extract;
mod theme;
mod tree;
mod ui;
mod update;
mod view;
mod watch;

use std::cell::RefCell;
use std::rc::Rc;

use windui::event::Key;
use windui::prelude::*;

use windfm_core::config::{config_dir, load_toml, save_toml, HotDirsConfig, KeymapConfig};
use windfm_core::Session;

use crate::app::{AppCtx, PendingUi, UiMsg};

/// 单实例的标识。**带上配置目录**：用同一份配置的才算"同一个实例"。
///
/// 写死一个名字的话，便携版与安装版、日常那份与开发那份会互相吞掉——后启动的那个
/// 直接退出、把前一个唤到前台，而它们本该是各管各的两份状态。
fn single_key(cfg_dir: &std::path::Path) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    cfg_dir.hash(&mut h);
    format!("windfm-{:016x}", h.finish())
}

/// 命令行里第一个存在的目录：`windfm D:\work` 直接开在那儿，也是第二个实例把
/// "要看哪儿"捎给已有窗口的方式。文件路径取它所在的目录。
fn dir_from_args(argv: &[String]) -> Option<std::path::PathBuf> {
    argv.iter().skip(1).find_map(|a| {
        let p = std::path::Path::new(a);
        if p.is_dir() {
            Some(p.to_path_buf())
        } else if p.is_file() {
            p.parent().map(|d| d.to_path_buf())
        } else {
            None
        }
    })
}

fn main() {
    #[cfg(windows)]
    default_open::run_helper_if_requested();

    // 以管理员身份拉起的辅助进程（见 windfm-elevate）：不建窗口、不碰配置和日志——
    // 管理员身份建出来的日志文件，普通权限的主程序之后就写不动了。
    if std::env::args().nth(1).as_deref() == Some(windfm_elevate::HELPER_ARG) {
        let args: Vec<String> = std::env::args().skip(2).collect();
        std::process::exit(windfm_elevate::run_helper(&args));
    }
    let cfg_dir = config_dir();
    let log_path = logging::init(cfg_dir.join("state").join("windfm.log"));
    log::info!(
        "windfm {} 启动，配置目录 {}",
        env!("CARGO_PKG_VERSION"),
        cfg_dir.display()
    );
    log::debug!("日志文件 {}", log_path.display());
    install_panic_log(cfg_dir.join("state").join("panic.log"));
    let (config, cfg_notes) = windfm_core::config::load_config_layered(&cfg_dir);
    windfm_vfs::set_archive_extensions(config.archive_exts.clone());
    for n in &cfg_notes {
        eprintln!("[windfm] {n}，该层已跳过");
    }
    let keymap: KeymapConfig = load_or_warn(&cfg_dir.join("keymap.toml"));
    let hotdirs_path = cfg_dir.join("hotdirs.toml");
    let hotdirs: HotDirsConfig = if hotdirs_path.exists() {
        load_or_warn(&hotdirs_path)
    } else {
        // 第一次运行：预置系统已知目录并写成文件，用户看得见、改得动
        let h = HotDirsConfig::defaults();
        if let Err(e) = save_toml(&hotdirs_path, &h) {
            eprintln!("[windfm] 写 hotdirs.toml 失败: {e}");
        }
        h
    };
    let session_path = cfg_dir.join("state").join("session.toml");
    let mut session: Session = load_or_warn(&session_path);
    let argv: Vec<String> = std::env::args().collect();
    if let Some(dir) = dir_from_args(&argv) {
        session.panes[session.active.min(1)].path = dir;
    }

    // 默认 GPU（Windows 走 Direct2D），建不起来自动回退软件光栅：软件光栅在这个窗口
    // 尺寸下每次重绘要几毫秒，拖列、悬停、滚动都会发涩。
    let renderer = if config.renderer.eq_ignore_ascii_case("software") {
        Renderer::Software
    } else {
        Renderer::Auto
    };
    let mut win = App::new(
        "WindFM",
        session.window_w.max(640),
        session.window_h.max(400),
    )
    .min_size(640, 400)
    .renderer(renderer)
    .icon(svg_icons::window_icon())
    .theme(theme::build(&config));
    // 自绘标题栏：去掉系统标题栏，菜单栏与窗口按钮合成一行（ui::title_bar）。
    if config.titlebar.frameless() {
        win = win.frameless();
    }
    let theme_handle = win.theme_handle();
    preview::register_image_decoders();

    // 通道回调要用 AppCtx，AppCtx 又要通道的 Sender：先开通道，回调从槽里取。
    let slot: Rc<RefCell<Option<Rc<AppCtx>>>> = Rc::new(RefCell::new(None));
    let slot_rx = slot.clone();
    let tx = win.channel::<UiMsg>(move |ctx, msg| {
        let app = slot_rx.borrow().clone();
        if let Some(app) = app {
            app.on_msg(ctx, msg);
        }
    });

    let app = AppCtx::new(cfg_dir.clone(), config, keymap, hotdirs, &session, tx);
    *app.theme.borrow_mut() = Some(theme_handle);
    *slot.borrow_mut() = Some(app.clone());

    let (want_single, want_tray) = {
        let c = app.config.borrow();
        (c.single_instance, c.minimize_to_tray)
    };
    if want_single {
        // 第二个实例的命令行捎回来：窗口由框架唤到前台，这里只管"去哪儿"。
        // 回调不在 UI 线程的事件分发里，拿不到 ctx，所以走通道绕一圈（见通道文档）。
        let tx_argv = win.channel::<Vec<String>>({
            let slot = slot.clone();
            move |ctx, argv| {
                let Some(app) = slot.borrow().clone() else {
                    return;
                };
                if let Some(dir) = dir_from_args(&argv) {
                    let pane = app.active_pane();
                    app.navigate(pane, dir, None, true);
                    ctx.mark_dirty_all();
                }
            }
        });
        win = win.single_instance(single_key(&cfg_dir), move |argv| {
            let _ = tx_argv.send(argv);
        });
    }
    let state_writer = Rc::new(RefCell::new(
        session_save::StateWriter::start(&cfg_dir.join("state"))
            .inspect_err(|e| log::error!("无法启动会话保存线程: {e}"))
            .ok(),
    ));
    let window = (session.window_w, session.window_h);
    let save_final_state = {
        let app = app.clone();
        let state_writer = state_writer.clone();
        move || {
            let session = app.session_snapshot(window);
            let recent = app.recent_dirs.borrow().clone();
            if let Some(writer) = state_writer.borrow_mut().take() {
                writer.finish(session, recent);
            } else {
                session_save::save_state(&app.config_dir.join("state"), session, recent);
            }
        }
    };
    if want_tray {
        let save_on_quit = save_final_state.clone();
        let mut tray = windui::platform::Tray::new().tooltip("WindFM");
        if let Some((w, h, rgba)) = svg_icons::tray_icon_rgba(32) {
            tray = tray.icon_rgba(w, h, &rgba);
        }
        // 左键在显示与收起之间切：收进托盘之后这个图标就是唯一的开关，只会显示不会
        // 收起的话就成了单程票。切换交给框架按真实可见性判——窗口会从我们不经手的地方
        // 隐去（最小化到托盘、点任务栏、Win+D），自己记一个 bool 迟早跟实际岔开
        tray = tray.on_left_click(|ctx| ctx.toggle_window()).menu(vec![
            windui::platform::TrayMenuItem::item("显示 / 隐藏", |ctx| ctx.toggle_window()),
            windui::platform::TrayMenuItem::separator(),
            windui::platform::TrayMenuItem::item("退出", move |ctx| {
                save_on_quit();
                ctx.quit();
            }),
        ]);
        win = win.tray(tray);
        // 最小化收进托盘交给框架：它在最小化**发生之后**隐藏窗口，所以系统标题栏、
        // 任务栏点击、Win+Down 这些路径也一并算数。给按钮挂 on_click 是没用的——
        // 窗口按钮自己在 Up 里就 activate 并消费了事件，回调根本轮不到。
        win = win.hide_on_minimize();
    }
    for i in 0..2 {
        app.load_initial(i);
    }
    update::auto_check(&app);
    let ui = ui::build(app.clone());

    let save_app = app.clone();
    let app_close = app.clone();
    let app_key = app.clone();
    win.on_shortcut(move |_sc, ev| {
        // Escape 兜底：焦点不在面板上（地址栏、按钮）时按 Esc 不该把整个窗口关掉。
        if matches!(ev.key, Key::Escape) {
            return true;
        }
        // 全局加速键。此前键位表只在**面板控件**的 on_key 里查，于是焦点一落到
        // 工具栏、盘符栏、菜单上，Alt+1 这类就完全失效了。
        //
        // 这条兜底只在焦点控件**没消费**这个键时才被调用，因此与面板不会抢：列表
        // 有焦点时它自己先处理完，根本轮不到这里。
        // 裸字符键：焦点不在面板上（点过工具栏之类）时照样喂给快速搜索。放在查键位表
        // 之前——键位表里没有裸字母，查了也是白查。输入框会自己消费字符键，走不到这儿。
        if let Key::Char(c) = ev.key {
            if ev.pressed && !ev.ctrl && !ev.alt && !ev.meta && !c.is_control() {
                app_key
                    .pending_ui
                    .borrow_mut()
                    .push(PendingUi::Type(c, app_key.active_pane()));
                return true;
            }
        }
        let Some(chord) = keys::chord_of(&ev) else {
            return false;
        };
        if !keys::is_global_chord(&chord) {
            return false;
        }
        let pane = app_key.active_pane();
        // 这里拿不到 EventCtx（快捷键回调在事件分发的收尾之前），而命令要开窗、
        // 弹提示都得有它。排进待办，由面板正文下一帧的 on_update 执行——系统菜单
        // 那条路一直是这么做的，复用同一套。
        let cmd = app_key.keymap.borrow().lookup(&chord);
        if let Some(cmd) = cmd {
            app_key
                .pending_ui
                .borrow_mut()
                .push(PendingUi::Command(cmd, pane));
            return true;
        }
        let tool = app_key
            .keymap
            .borrow()
            .lookup_tool(&chord)
            .map(String::from);
        if let Some(id) = tool {
            app_key
                .pending_ui
                .borrow_mut()
                .push(PendingUi::Tool(id, pane));
            return true;
        }
        false
    })
    .on_interval(std::time::Duration::from_secs(2), move |_ctx| {
        if let Some(writer) = state_writer.borrow().as_ref() {
            writer.checkpoint(
                save_app.session_snapshot(window),
                save_app.recent_dirs.borrow().clone(),
            );
        }
    })
    .on_close_request(move |ctx| {
        // 还有任务在跑就先拦一下：直接关窗会 cancel_all，半途的复制 / 移动就这么没了，
        // 而用户往往只是想关掉界面、并不知道后台还在搬东西。确认框由主窗弹，
        // 用户点"仍然退出"再走真正的关闭（见 ConfirmKind::QuitWithJobs）。
        let n = app_close.unfinished_jobs();
        if n > 0 && !app_close.quit_confirmed.get() {
            crate::ui::open_confirm(
                &app_close,
                ctx,
                crate::app::ConfirmKind::QuitWithJobs,
                "还有任务在进行",
                &format!("还有 {n} 个任务没做完，现在退出会把它们全部取消。"),
            );
            return false;
        }
        save_final_state();
        app_close.engine.cancel_all();
        true
    })
    .content(ui)
    .screenshot_from_args()
    .run();
}

/// 崩溃现场落盘：release 构建是 GUI 子系统、没有控制台，panic 信息打到 stderr 等于没打，
/// 用户只看到窗口消失。钩子把消息与回溯追加到配置目录的 `state/panic.log`，报告问题时
/// 把它贴过来就够定位。
fn install_panic_log(path: std::path::PathBuf) {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let bt = std::backtrace::Backtrace::force_capture();
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let thread = std::thread::current().name().unwrap_or("?").to_string();
        let text = format!(
            "==== windfm {} panic @{secs} thread={thread} ====\n{info}\n{bt}\n",
            env!("CARGO_PKG_VERSION")
        );
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            use std::io::Write;
            let _ = f.write_all(text.as_bytes());
        }
        default_hook(info);
    }));
}

fn load_or_warn<T: Default + for<'de> serde::Deserialize<'de>>(path: &std::path::Path) -> T {
    match load_toml(path) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[windfm] {e}，使用默认值");
            T::default()
        }
    }
}
