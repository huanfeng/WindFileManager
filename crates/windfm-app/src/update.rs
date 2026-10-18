//! 检查更新的界面侧：后台查询、结果落地、更新对话框。
//!
//! 只提示，不下载不替换。「有新版」之后给什么动作由安装渠道决定（见
//! `windfm_update::Channel::upgrade`）：scoop 装的给一条可复制的命令，zip 绿色版给下载页。
//! 对话框只按 `Upgrade` 渲染，不认识具体渠道——将来加安装版时这里不用改。
//!
//! 两条入口：启动时的**自动检查**（受 `check_update` 开关与一天一次的节流约束，
//! 只弹轻提示，不抢焦点）与菜单里的**手动检查**（总是查，总是给明确答复）。

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use windui::core::EventCtx;
use windui::prelude::*;

use windfm_update::{Channel, Latest, UpdateState, Upgrade, Version};

use crate::app::{AppCtx, UiMsg};
use crate::ui::{dialog_body, dialog_window};

/// 挂在 `AppCtx` 上的更新状态。
pub struct UpdateCtl {
    /// 本程序是怎么装的；启动时按 exe 路径认一次。
    pub channel: Channel,
    /// 有比当前新的版本时存着它（对话框读这份，不重复联网）。
    pub latest: RefCell<Option<Latest>>,
    state: RefCell<UpdateState>,
    state_path: PathBuf,
    checking: Cell<bool>,
}

impl UpdateCtl {
    pub fn new(config_dir: &Path) -> UpdateCtl {
        let channel = std::env::current_exe()
            .map(|p| Channel::detect(&p))
            .unwrap_or(Channel::Zip);
        let state_path = config_dir.join("state").join("update.toml");
        UpdateCtl {
            channel,
            latest: RefCell::new(None),
            state: RefCell::new(UpdateState::load(&state_path)),
            state_path,
            checking: Cell::new(false),
        }
    }

    /// 记一次成功的检查（节流用）。
    fn mark_checked(&self) {
        let mut s = self.state.borrow_mut();
        s.last_check = windfm_update::now_secs();
        s.save(&self.state_path);
    }

    fn skip(&self, v: &Version) {
        let mut s = self.state.borrow_mut();
        s.skipped = v.to_string();
        s.save(&self.state_path);
    }

    fn is_skipped(&self, v: &Version) -> bool {
        self.state.borrow().skipped == v.to_string()
    }
}

/// 启动后调用一次：开关开着、且距上次成功检查满一天才真去查。
pub fn auto_check(app: &Rc<AppCtx>) {
    if !app.config.borrow().check_update {
        return;
    }
    // 离屏截图（发布冒烟、文档配图）要的是确定的画面，不该顺带联网
    if std::env::args().any(|a| a == "--screenshot") {
        return;
    }
    let due = app
        .update
        .state
        .borrow()
        .auto_due(windfm_update::now_secs());
    if due {
        start(app, false);
    }
}

/// 「检查更新」命令。已知有新版就直接开对话框，免得再联网一次。
pub fn run_command(app: &Rc<AppCtx>, ctx: &mut EventCtx) {
    if app.update.latest.borrow().is_some() {
        open_dialog(app, ctx);
        return;
    }
    if app.update.checking.get() {
        ctx.toast("正在检查更新…");
        return;
    }
    ctx.toast("正在检查更新…");
    start(app, true);
}

fn start(app: &Rc<AppCtx>, manual: bool) {
    if app.update.checking.replace(true) {
        return;
    }
    let tx = app.tx.clone();
    std::thread::spawn(move || {
        let result = windfm_update::fetch_latest();
        let _ = tx.send(UiMsg::Update { manual, result });
    });
}

/// 后台结果回到 UI 线程（`AppCtx::on_msg` 调）。
pub fn on_result(
    app: &Rc<AppCtx>,
    ctx: &mut EventCtx,
    manual: bool,
    result: Result<Option<Latest>, String>,
) {
    let u = &app.update;
    u.checking.set(false);
    let latest = match result {
        Err(e) => {
            log::warn!("检查更新失败: {e}");
            if manual {
                ctx.toast_err(format!("检查更新失败：{e}"));
            }
            return;
        }
        Ok(l) => l,
    };
    u.mark_checked();
    let current = Version::current();
    let Some(latest) = latest else {
        // bucket 上还没有本应用的 manifest：还没发布过任何版本
        if manual {
            ctx.toast("没有查到已发布的版本信息");
        }
        return;
    };
    if !latest.is_newer_than(&current) {
        if manual {
            ctx.toast_ok(format!("已是最新版本（{current}）"));
        }
        return;
    }
    log::info!("发现新版本 {}（当前 {current}）", latest.version);
    let version = latest.version.clone();
    *u.latest.borrow_mut() = Some(latest);
    if manual {
        open_dialog(app, ctx);
    } else if !u.is_skipped(&version) {
        ctx.toast(format!(
            "WindFM {version} 已发布，在「帮助 → 检查更新」查看详情"
        ));
    }
}

fn open_dialog(app: &Rc<AppCtx>, ctx: &mut EventCtx) {
    let app2 = app.clone();
    ctx.open_window(
        dialog_window("检查更新", 540, 440, "windfm.update").content(move || content(app2.clone())),
    );
}

fn content(app: Rc<AppCtx>) -> Element {
    let Some(latest) = app.update.latest.borrow().clone() else {
        return dialog_body(
            Element::label("没有可用的更新信息。"),
            Element::row()
                .width_match()
                .child(Element::flex_spacer())
                .child(
                    Element::button("关闭")
                        .small()
                        .on_click(|ctx| ctx.request_close()),
                ),
        );
    };
    let channel = app.update.channel;

    let notes = if latest.notes.is_empty() {
        "（这个版本没有附更新说明，详见发布页。）".to_owned()
    } else {
        latest.notes.clone()
    };
    // 一行一个 label：多行 label 在滚动容器里量不准高度（同快捷键窗的处理）
    let mut lines = Element::col().width_match().spacing(2);
    for l in notes.lines() {
        lines = lines.child(Element::label(l.to_owned()).width_match());
    }

    let mut body = Element::col()
        .width_match()
        .spacing(8)
        .child(Element::label(format!("发现新版本 {}", latest.version)).font_size(18.0))
        .child(
            Element::label(format!(
                "当前 {} · 安装方式：{}",
                Version::current(),
                channel.label()
            ))
            .fg_role(Role::TextMuted),
        )
        .child(
            Element::scroll()
                .width_match()
                .height(170)
                .bg_role(Role::Surface)
                .child(lines),
        );

    match channel.upgrade() {
        Upgrade::Command(cmd) => {
            let cmd2 = cmd.clone();
            body = body
                .child(Element::label("在终端里执行下面这条命令升级：").fg_role(Role::TextMuted))
                .child(
                    Element::row()
                        .width_match()
                        .spacing(8)
                        .child(Element::label(cmd).font_family("Consolas").weight(1.0))
                        .child(Element::button("复制命令").small().on_click(move |ctx| {
                            ctx.clipboard_set(&cmd2);
                            ctx.toast_ok("已复制");
                        })),
                );
        }
        Upgrade::Download => {
            body = body.child(
                Element::label("下载新版 zip，解压覆盖到现在的目录即可（配置不受影响）。")
                    .fg_role(Role::TextMuted),
            );
        }
    }

    let version = latest.version.clone();
    let app_skip = app.clone();
    let page = latest.page.clone();
    let mut footer = Element::row().width_match().spacing(8);
    footer = footer
        .child(
            Element::button("跳过此版本")
                .small()
                .outline()
                .neutral()
                .on_click(move |ctx| {
                    app_skip.update.skip(&version);
                    ctx.request_close();
                }),
        )
        .child(Element::flex_spacer())
        .child(
            Element::button("发布页")
                .small()
                .outline()
                .neutral()
                .on_click(move |ctx| open_url(ctx, &page)),
        );
    if matches!(channel.upgrade(), Upgrade::Download) && !latest.url.is_empty() {
        let url = latest.url.clone();
        footer = footer.child(
            Element::button("下载 zip")
                .small()
                .on_click(move |ctx| open_url(ctx, &url)),
        );
    }
    footer = footer.child(
        Element::button("关闭")
            .small()
            .autofocus()
            .on_click(|ctx| ctx.request_close()),
    );
    dialog_body(body, footer)
}

fn open_url(ctx: &mut EventCtx, url: &str) {
    if let Err(e) = windfm_shell::open_default(Path::new(url)) {
        ctx.toast_err(format!("打不开 {url}: {e}"));
    }
}
