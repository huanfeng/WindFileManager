//! 快速预览里的音频：封面 + 标签 + 一条播放控件。
//!
//! 播放器不随预览一出来就建：按方向键扫过一串音乐文件时，每停一下就去开一个系统
//! 媒体引擎纯属浪费。点了播放才打开，放的是谁记在 [`AppCtx::audio`] 里；预览换成
//! 别的、或关掉预览，就停（`preview::deliver` / `preview::refresh` 里调 [`stop`]）。

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use windui::core::{EventCtx, Widget};
use windui::event::{Event, Key, MouseButton, PointerKind};
use windui::geometry::{Point, Rect, Size};
use windui::prelude::*;
use windui::render::{Canvas, Paint};
use windui::style::Style;
use windui::text::{TextEngine, TextStyle};

use windfm_preview::audio::format_duration;
use windfm_preview::ImageBytes;

use crate::app::AppCtx;

/// 正在放（或暂停着）的那一首。
pub struct AudioSession {
    /// 预览里的路径（可能是压缩包内的），用来认"还是不是同一首"。
    pub path: PathBuf,
    pub player: Box<dyn windfm_audio::Player>,
}

/// 停掉并释放播放器。
pub fn stop(app: &AppCtx) {
    app.audio.borrow_mut().take();
}

/// 正在放的是哪个文件。
pub fn playing_path(app: &AppCtx) -> Option<PathBuf> {
    app.audio.borrow().as_ref().map(|s| s.path.clone())
}

/// 音频预览的正文：上面封面与标签，下面播放控件。
pub fn build(
    app: &Rc<AppCtx>,
    path: PathBuf,
    fields: Vec<(String, String)>,
    cover: Option<ImageBytes>,
    duration: Option<Duration>,
) -> Element {
    let mut top = Element::row().width_match().spacing(14);
    if let Some(c) = cover {
        top = top.child(
            Element::image_bytes(&c.0)
                .width(132)
                .height(132)
                .corner(6.0)
                .border_role(Role::Divider, 1),
        );
    }
    // 标签做成富文本：能选中复制（歌名、专辑名常要拿去搜）
    let key = SpanStyle::new().fg(RichColor::Muted);
    let mut doc = RichDoc::new();
    for (k, v) in &fields {
        doc = doc.para(
            Para::new()
                .span(format!("{k}　"), key.clone())
                .span(v.clone(), SpanStyle::new())
                .hanging(48),
        );
    }
    if fields.is_empty() {
        doc = doc.para(Para::new().span("没有标签信息", key));
    }
    top = top.child(Element::rich(doc).weight(1.0));
    Element::col().fill().spacing(14).child(top).child(
        Element::leaf()
            .widget(AudioBar::new(app.clone(), path, duration))
            .width_match()
            .height(BAR_H)
            // 没有它 on_update 不会被调用：后台解压的结果就永远收不到
            .reactive(),
    )
}

const BAR_H: i32 = 40;
/// 播放钮的直径。
const BTN: i32 = 30;
/// 右侧时间文字留的宽度。
const TIME_W: i32 = 96;

/// 播放钮 + 进度条 + 时间。一个控件画完：时间每帧都在变，拆成按钮加几个 label 的话
/// 每帧都要改信号、重新布局。
struct AudioBar {
    app: Rc<AppCtx>,
    path: PathBuf,
    /// 预览解析出的时长；播放器还没建、或引擎还没读出时长时先用它画。
    hint: Option<Duration>,
    /// 拖进度条时指着的位置（松手才真去跳）。
    drag: Option<f32>,
    /// 打开失败的原因：留着显示，不再每帧重试。
    failed: Option<String>,
    /// 压缩包里的音频正在后台解到临时目录；解完从这里拿到磁盘路径。
    preparing: Option<mpsc::Receiver<Result<PathBuf, String>>>,
}

impl AudioBar {
    fn new(app: Rc<AppCtx>, path: PathBuf, hint: Option<Duration>) -> Self {
        Self {
            app,
            path,
            hint,
            drag: None,
            failed: None,
            preparing: None,
        }
    }

    /// 正在放的就是这一首吗。
    fn mine(&self) -> bool {
        playing_path(&self.app).as_deref() == Some(self.path.as_path())
    }

    /// (位置, 时长, 在放)
    fn status(&self) -> (Duration, Option<Duration>, bool) {
        let a = self.app.audio.borrow();
        match a.as_ref().filter(|s| s.path == self.path) {
            Some(s) => (
                s.player.position(),
                s.player.duration().or(self.hint),
                s.player.is_playing(),
            ),
            None => (Duration::ZERO, self.hint, false),
        }
    }

    fn error(&self) -> Option<String> {
        if let Some(e) = &self.failed {
            return Some(e.clone());
        }
        let a = self.app.audio.borrow();
        a.as_ref()
            .filter(|s| s.path == self.path)
            .and_then(|s| s.player.error())
    }

    /// 播放 / 暂停。头一次按才打开播放器。
    fn toggle(&mut self) {
        if self.preparing.is_some() {
            return;
        }
        if !self.mine() {
            stop(&self.app);
            if crate::commands::needs_extract(&self.path) {
                // 压缩包里的先解到临时目录。放在后台：一首几十 MB 的无损在 7z 里
                // 现解要好几秒，在 UI 线程上做就是整个窗口冻住
                let (tx, rx) = mpsc::channel();
                let vfs = self.app.vfs.clone();
                let path = self.path.clone();
                std::thread::spawn(move || {
                    let r = crate::commands::extract_with(&*vfs, &path)
                        .map_err(|e| format!("解压失败：{e}"));
                    let _ = tx.send(r);
                });
                self.preparing = Some(rx);
                self.failed = None;
                return;
            }
            if !self.start(self.path.clone()) {
                return;
            }
        }
        let mut a = self.app.audio.borrow_mut();
        let Some(s) = a.as_mut() else { return };
        let r = if s.player.is_playing() {
            s.player.pause()
        } else {
            s.player.play()
        };
        if let Err(e) = r {
            self.failed = Some(e);
        }
    }

    /// 用磁盘上的 `real` 打开播放器并开始放。失败记进 `failed`，返回是否成了。
    fn start(&mut self, real: PathBuf) -> bool {
        match open(&self.app, &real) {
            Ok(player) => {
                *self.app.audio.borrow_mut() = Some(AudioSession {
                    path: self.path.clone(),
                    player,
                });
                // 上次失败的说明不能一直挂着：这次已经打开了
                self.failed = None;
                true
            }
            Err(e) => {
                self.failed = Some(e);
                false
            }
        }
    }

    fn seek_to(&mut self, frac: f32) {
        let (_, dur, _) = self.status();
        let Some(d) = dur else { return };
        if self.preparing.is_some() {
            return;
        }
        if !self.mine() {
            // 还没放过：先打开再跳，跳完不自动放（与拖动进度条的预期一致）
            self.toggle();
            if let Some(s) = self.app.audio.borrow_mut().as_mut() {
                let _ = s.player.pause();
            }
        }
        if let Some(s) = self.app.audio.borrow_mut().as_mut() {
            let _ = s.player.seek(d.mul_f32(frac.clamp(0.0, 1.0)));
        }
    }

    fn geometry(bounds: Rect) -> (Rect, Rect) {
        let btn = Rect::new(bounds.x + 2, bounds.y + (bounds.h - BTN) / 2, BTN, BTN);
        let x0 = btn.right() + 12;
        let track = Rect::new(
            x0,
            bounds.y,
            (bounds.right() - TIME_W - x0).max(0),
            bounds.h,
        );
        (btn, track)
    }

    fn frac_at(track: Rect, x: i32) -> f32 {
        if track.w <= 0 {
            return 0.0;
        }
        ((x - track.x) as f32 / track.w as f32).clamp(0.0, 1.0)
    }
}

/// 交给配置里选的后端打开。`real` 得是磁盘上的文件——系统播放器不认压缩包内的路径。
fn open(app: &Rc<AppCtx>, real: &Path) -> Result<Box<dyn windfm_audio::Player>, String> {
    let kind = windfm_audio::BackendKind::from_id(&app.config.borrow().audio_backend);
    windfm_audio::backend(kind).open(real)
}

impl Widget for AudioBar {
    fn measure(&self, avail: Size, _style: &Style, _text: &mut dyn TextEngine) -> Size {
        Size::new(avail.w, BAR_H)
    }

    fn on_update(&mut self, ctx: &mut EventCtx) {
        // 后台解压的结果到了：开播放器接着放
        if let Some(rx) = &self.preparing {
            match rx.try_recv() {
                Ok(r) => {
                    self.preparing = None;
                    match r {
                        Ok(real) => {
                            if self.start(real) {
                                self.toggle();
                            }
                        }
                        Err(e) => self.failed = Some(e),
                    }
                    ctx.mark_dirty();
                }
                Err(mpsc::TryRecvError::Empty) => windui::anim::request_repaint(),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.preparing = None;
                    self.failed = Some("解压线程意外退出".into());
                    ctx.mark_dirty();
                }
            }
        }
    }

    fn paint(
        &self,
        bounds: Rect,
        _content: Rect,
        focused: bool,
        _enabled: bool,
        canvas: &mut dyn Canvas,
        _style: &Style,
    ) {
        let th = windui::theme::current();
        let pal = &th.palette;
        let (btn, track) = Self::geometry(bounds);
        let (pos, dur, playing) = self.status();
        // 在放就隔一会儿重画一次本控件：进度与时间每 200ms 走一格肉眼就够了，
        // 不必按刷新率整窗重画。停着时不续帧，不白占 CPU
        if playing {
            windui::anim::request_repaint_in_after(bounds, 200);
        }

        // 播放钮：强调色圆底，里面三角（播放）或两道竖条（暂停）
        let (cx, cy, r) = (
            btn.x as f32 + BTN as f32 / 2.0,
            btn.y as f32 + BTN as f32 / 2.0,
            BTN as f32 / 2.0,
        );
        canvas.fill_circle(cx, cy, r, &Paint::fill(pal.accent));
        if focused {
            canvas.stroke_round_rect(
                btn.x as f32 - 2.5,
                btn.y as f32 - 2.5,
                BTN as f32 + 5.0,
                BTN as f32 + 5.0,
                r + 2.5,
                1.0,
                &Paint::fill(pal.accent.scale_alpha(0.5)),
            );
        }
        let fg = Paint::fill(pal.on_accent);
        if playing {
            canvas.fill_rect(cx - 5.0, cy - 6.0, 3.5, 12.0, &fg);
            canvas.fill_rect(cx + 1.5, cy - 6.0, 3.5, 12.0, &fg);
        } else {
            // 三角形视觉重心偏左，整体右移一点才显得居中
            let tri = [(cx - 3.5, cy - 7.0), (cx - 3.5, cy + 7.0), (cx + 7.0, cy)];
            canvas.fill_polygon(&[&tri], &fg);
        }

        // 出错了：进度条的位置写原因
        let ts = TextStyle::new(12.0);
        if self.preparing.is_some() {
            let line = Rect::new(track.x, bounds.y, bounds.right() - track.x, bounds.h);
            canvas.draw_text("正在从压缩包解压…", line, pal.text_muted, Align::Start, &ts);
            return;
        }
        if let Some(e) = self.error() {
            let line = Rect::new(track.x, bounds.y, bounds.right() - track.x, bounds.h);
            canvas.draw_text(&e, line, pal.danger, Align::Start, &ts);
            return;
        }

        // 进度条：底轨 + 已播放段 + 拖柄
        let frac = match (self.drag, dur) {
            (Some(f), _) => f,
            (None, Some(d)) if !d.is_zero() => {
                (pos.as_secs_f32() / d.as_secs_f32()).clamp(0.0, 1.0)
            }
            _ => 0.0,
        };
        let ty = (track.y + track.h / 2) as f32;
        canvas.fill_round_rect(
            track.x as f32,
            ty - 2.0,
            track.w as f32,
            4.0,
            2.0,
            &Paint::fill(pal.divider),
        );
        let done = track.w as f32 * frac;
        canvas.fill_round_rect(
            track.x as f32,
            ty - 2.0,
            done,
            4.0,
            2.0,
            &Paint::fill(pal.accent),
        );
        canvas.fill_circle(track.x as f32 + done, ty, 6.0, &Paint::fill(pal.accent));

        // 时间：拖动中显示拖到的位置
        let shown = match (self.drag, dur) {
            (Some(f), Some(d)) => d.mul_f32(f),
            _ => pos,
        };
        let text = match dur {
            Some(d) => format!("{} / {}", format_duration(shown), format_duration(d)),
            None => format_duration(shown),
        };
        let tr = Rect::new(bounds.right() - TIME_W, bounds.y, TIME_W, bounds.h);
        canvas.draw_text(&text, tr, pal.text_muted, Align::End, &ts);
    }

    fn on_event(&mut self, ctx: &mut EventCtx, ev: &Event) -> bool {
        let bounds = ctx.bounds();
        let (btn, track) = Self::geometry(bounds);
        match ev {
            Event::Pointer(p) => match p.kind {
                PointerKind::Down if p.button == MouseButton::Left => {
                    ctx.request_focus();
                    if btn.contains(p.pos) {
                        self.toggle();
                    } else if hit_track(track, p.pos) {
                        self.drag = Some(Self::frac_at(track, p.pos.x));
                        ctx.capture();
                    }
                    ctx.mark_dirty();
                    true
                }
                PointerKind::Move if self.drag.is_some() => {
                    self.drag = Some(Self::frac_at(track, p.pos.x));
                    ctx.mark_dirty();
                    true
                }
                PointerKind::Up if p.button == MouseButton::Left && self.drag.is_some() => {
                    ctx.release_capture();
                    if let Some(f) = self.drag.take() {
                        self.seek_to(f);
                    }
                    ctx.mark_dirty();
                    true
                }
                _ => false,
            },
            // 焦点在控件上时：空格 / Enter 播放暂停，左右键快退快进 5 秒
            Event::Key(k) if k.pressed => match k.key {
                Key::Space | Key::Enter => {
                    self.toggle();
                    ctx.mark_dirty();
                    true
                }
                Key::Left | Key::Right if self.mine() => {
                    let step = Duration::from_secs(5);
                    if let Some(s) = self.app.audio.borrow_mut().as_mut() {
                        let p = s.player.position();
                        let to = if k.key == Key::Left {
                            p.saturating_sub(step)
                        } else {
                            p + step
                        };
                        let _ = s.player.seek(to);
                    }
                    ctx.mark_dirty();
                    true
                }
                _ => false,
            },
            _ => false,
        }
    }

    fn focusable(&self) -> bool {
        true
    }
}

/// 进度条的可点范围比那 4 像素的轨道宽松：整个控件高度都算。
fn hit_track(track: Rect, pos: Point) -> bool {
    pos.x >= track.x - 6 && pos.x <= track.right() + 6 && pos.y >= track.y && pos.y < track.bottom()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 进度条按横坐标换算比例且钳在两端() {
        let t = Rect::new(100, 0, 200, 40);
        assert_eq!(AudioBar::frac_at(t, 100), 0.0);
        assert_eq!(AudioBar::frac_at(t, 200), 0.5);
        assert_eq!(AudioBar::frac_at(t, 50), 0.0, "左边出界");
        assert_eq!(AudioBar::frac_at(t, 999), 1.0, "右边出界");
        assert_eq!(
            AudioBar::frac_at(Rect::new(0, 0, 0, 40), 5),
            0.0,
            "零宽不除零"
        );
    }

    #[test]
    fn 播放钮与进度条互不重叠() {
        let b = Rect::new(0, 0, 400, BAR_H);
        let (btn, track) = AudioBar::geometry(b);
        assert!(btn.right() < track.x);
        assert!(track.right() <= b.right() - TIME_W);
        assert!(
            !hit_track(track, Point::new(btn.x + 5, 20)),
            "点播放钮不该算点进度条"
        );
    }
}
