#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! WindFM —— 基于 windui 的双栏文件管理器。

mod app;
mod commands;
mod icons;
mod keys;
mod menubar;
mod panel;
mod preview;
mod settings;
mod tree;
mod ui;
mod watch;

use std::cell::RefCell;
use std::rc::Rc;

use windui::event::Key;
use windui::prelude::*;

use windfm_core::config::{config_dir, load_toml, save_toml, HotDirsConfig, KeymapConfig};
use windfm_core::{Config, Session};

use crate::app::{AppCtx, UiMsg};

fn main() {
    let cfg_dir = config_dir();
    let config: Config = load_or_warn(&cfg_dir.join("config.toml"));
    let keymap: KeymapConfig = load_or_warn(&cfg_dir.join("keymap.toml"));
    let hotdirs: HotDirsConfig = load_or_warn(&cfg_dir.join("hotdirs.toml"));
    let session_path = cfg_dir.join("state").join("session.toml");
    let session: Session = load_or_warn(&session_path);

    let dark = windui::event::system_prefers_dark();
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
    .theme(if dark {
        Theme::dark()
    } else {
        Theme::default()
    });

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
    *slot.borrow_mut() = Some(app.clone());
    for i in 0..2 {
        app.load_initial(i);
    }
    let ui = ui::build(app.clone());

    let app_close = app.clone();
    let app_key = app.clone();
    win.on_shortcut(move |_sc, ev| {
        // Escape 兜底：焦点不在面板上（地址栏、按钮）时按 Esc 不该把整个窗口关掉。
        let _ = &app_key;
        matches!(ev.key, Key::Escape)
    })
    .on_close_request(move |_ctx| {
        let s = app_close.session((0, 0));
        let mut s = s;
        // 窗口尺寸暂无读取途径，沿用上次记录的值。
        s.window_w = session.window_w;
        s.window_h = session.window_h;
        if let Err(e) = save_toml(&session_path, &s) {
            eprintln!("[windfm] 保存会话失败: {e}");
        }
        app_close.engine.cancel_all();
        true
    })
    .content(ui)
    .screenshot_from_args()
    .run();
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
