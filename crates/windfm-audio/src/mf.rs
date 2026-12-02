//! Windows：Media Foundation 的媒体引擎（`IMFMediaEngine`，即 Edge / UWP 的
//! `<audio>` 背后那一个）。按 HTML 媒体元素的语义来：设个源、Play、Pause、读写
//! CurrentTime，解码器、音频输出、缓冲全由系统管。

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use windows::core::{implement, Result as WinResult, BSTR};
use windows::Win32::Media::MediaFoundation::{
    CLSID_MFMediaEngineClassFactory, IMFAttributes, IMFMediaEngine, IMFMediaEngineClassFactory,
    IMFMediaEngineNotify, IMFMediaEngineNotify_Impl, MFCreateAttributes, MFStartup, MFSTARTUP_LITE,
    MF_MEDIA_ENGINE_AUDIOONLY, MF_MEDIA_ENGINE_CALLBACK, MF_MEDIA_ENGINE_EVENT,
    MF_MEDIA_ENGINE_EVENT_ENDED, MF_MEDIA_ENGINE_EVENT_ERROR, MF_MEDIA_ENGINE_EVENT_PLAYING,
    MF_VERSION,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

use crate::Player;

/// 回调线程写、UI 线程读的状态。
#[derive(Default)]
struct State {
    ended: AtomicBool,
    /// `MF_MEDIA_ENGINE_ERR` 的值，0 = 没出错。
    error: AtomicI32,
}

#[implement(IMFMediaEngineNotify)]
struct Notify {
    state: Arc<State>,
}

impl IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, event: u32, param1: usize, _param2: u32) -> WinResult<()> {
        match MF_MEDIA_ENGINE_EVENT(event as i32) {
            MF_MEDIA_ENGINE_EVENT_ENDED => self.state.ended.store(true, Ordering::Release),
            MF_MEDIA_ENGINE_EVENT_PLAYING => self.state.ended.store(false, Ordering::Release),
            MF_MEDIA_ENGINE_EVENT_ERROR => {
                // param1 是 MF_MEDIA_ENGINE_ERR，param2 是具体的 HRESULT
                self.state.error.store(param1 as i32, Ordering::Release);
            }
            _ => {}
        }
        Ok(())
    }
}

/// 进程里启动一次 Media Foundation。失败（精简版系统没装媒体功能包）就一直失败。
fn startup() -> Result<(), String> {
    static STARTED: OnceLock<Result<(), String>> = OnceLock::new();
    STARTED
        .get_or_init(|| {
            // LITE：不带网络源。只放本地文件，用不着
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }
                .map_err(|e| format!("Media Foundation 不可用（系统可能缺少媒体功能包）：{e}"))
        })
        .clone()
}

pub struct MfPlayer {
    engine: IMFMediaEngine,
    state: Arc<State>,
}

impl MfPlayer {
    pub fn open(path: &Path) -> Result<Self, String> {
        startup()?;
        let state = Arc::new(State::default());
        let engine =
            unsafe { create_engine(state.clone()) }.map_err(|e| format!("创建播放器失败：{e}"))?;
        // 引擎吃的是 URL，本地路径它也认（交给系统的源解析器）
        let url = BSTR::from(path.to_string_lossy().as_ref());
        unsafe { engine.SetSource(&url) }.map_err(|e| format!("打开失败：{e}"))?;
        Ok(Self { engine, state })
    }
}

unsafe fn create_engine(state: Arc<State>) -> WinResult<IMFMediaEngine> {
    let factory: IMFMediaEngineClassFactory =
        CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
    let mut attrs: Option<IMFAttributes> = None;
    MFCreateAttributes(&mut attrs, 1)?;
    let attrs = attrs.ok_or_else(windows::core::Error::empty)?;
    let notify: IMFMediaEngineNotify = Notify { state }.into();
    attrs.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)?;
    factory.CreateInstance(MF_MEDIA_ENGINE_AUDIOONLY.0 as u32, &attrs)
}

impl Player for MfPlayer {
    fn play(&mut self) -> Result<(), String> {
        // 放完了再按播放 = 从头再来，和所有播放器一样
        if self.ended() {
            let _ = self.seek(Duration::ZERO);
        }
        self.state.ended.store(false, Ordering::Release);
        unsafe { self.engine.Play() }.map_err(|e| e.to_string())
    }

    fn pause(&mut self) -> Result<(), String> {
        unsafe { self.engine.Pause() }.map_err(|e| e.to_string())
    }

    fn is_playing(&self) -> bool {
        // 出错后引擎仍报"没暂停、没放完"（HTML 媒体元素的语义），得自己排除，
        // 不然界面以为还在放，按钮一直是暂停样、进度条每帧重画
        self.error().is_none()
            && unsafe { !self.engine.IsPaused().as_bool() && !self.engine.IsEnded().as_bool() }
    }

    fn position(&self) -> Duration {
        secs(unsafe { self.engine.GetCurrentTime() }).unwrap_or_default()
    }

    fn duration(&self) -> Option<Duration> {
        secs(unsafe { self.engine.GetDuration() })
    }

    fn seek(&mut self, to: Duration) -> Result<(), String> {
        unsafe { self.engine.SetCurrentTime(to.as_secs_f64()) }.map_err(|e| e.to_string())
    }

    fn set_volume(&mut self, v: f32) {
        let _ = unsafe { self.engine.SetVolume(v.clamp(0.0, 1.0) as f64) };
    }

    fn ended(&self) -> bool {
        self.state.ended.load(Ordering::Acquire) || unsafe { self.engine.IsEnded().as_bool() }
    }

    fn error(&self) -> Option<String> {
        let code = self.state.error.load(Ordering::Acquire);
        (code != 0).then(|| error_text(code).to_string())
    }
}

impl Drop for MfPlayer {
    fn drop(&mut self) {
        // 不 Shutdown 的话引擎的工作线程会多活一阵，声音也可能还没停
        unsafe {
            let _ = self.engine.Pause();
            let _ = self.engine.Shutdown();
        }
    }
}

/// 引擎报的秒数：还不知道时是 NaN，流媒体是正无穷。
fn secs(v: f64) -> Option<Duration> {
    (v.is_finite() && v >= 0.0).then(|| Duration::from_secs_f64(v))
}

fn error_text(code: i32) -> &'static str {
    match code {
        1 => "播放被中止",
        2 => "读取文件出错",
        3 => "解码出错：文件可能已损坏",
        4 => "系统没有这种格式的解码器",
        5 => "文件受保护，无法播放",
        _ => "播放出错",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 真放一段：要声卡、会出声（1 秒静音），默认不跑。
    /// `cargo test -p windfm-audio -- --ignored` 手动验证系统后端是否可用。
    #[test]
    #[ignore]
    fn 真机播放_时长与进度() {
        // 与 UI 线程一致：windui 的 UI 线程是 STA（OLE 拖放、TSF 要求的）
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let rate = 8000u32;
        let data_len = rate * 2 * 2;
        let mut v = Vec::new();
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&(36 + data_len).to_le_bytes());
        v.extend_from_slice(b"WAVEfmt ");
        v.extend_from_slice(&16u32.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&rate.to_le_bytes());
        v.extend_from_slice(&(rate * 2).to_le_bytes());
        v.extend_from_slice(&2u16.to_le_bytes());
        v.extend_from_slice(&16u16.to_le_bytes());
        v.extend_from_slice(b"data");
        v.extend_from_slice(&data_len.to_le_bytes());
        v.resize(v.len() + data_len as usize, 0);
        // 名字里带 `#`、`%`、空格：引擎吃的是 URL，这几个字符最容易被当成片段 / 转义
        let path =
            std::env::temp_dir().join(format!("windfm audio #1 50% {}.wav", std::process::id()));
        std::fs::write(&path, v).unwrap();

        let mut p = MfPlayer::open(&path).expect("打开");
        let wait = |p: &MfPlayer, f: &dyn Fn(&MfPlayer) -> bool| {
            for _ in 0..100 {
                if f(p) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(30));
            }
            false
        };
        assert!(
            wait(&p, &|p| p.duration().is_some()),
            "读不出时长：{:?}",
            p.error()
        );
        let d = p.duration().unwrap();
        assert!((d.as_secs_f64() - 2.0).abs() < 0.1, "{d:?}");
        p.play().unwrap();
        assert!(
            wait(&p, &|p| p.position() > Duration::from_millis(200)),
            "进度不走"
        );
        assert!(p.is_playing());
        p.pause().unwrap();
        assert!(wait(&p, &|p| !p.is_playing()));
        p.seek(Duration::from_millis(1900)).unwrap();
        p.play().unwrap();
        assert!(wait(&p, &|p| p.ended()), "放到头要报 ended");
        drop(p);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn 引擎的秒数换算() {
        assert_eq!(secs(f64::NAN), None, "还没解析出时长");
        assert_eq!(secs(f64::INFINITY), None, "流没有时长");
        assert_eq!(secs(1.5), Some(Duration::from_millis(1500)));
        assert_eq!(error_text(4), "系统没有这种格式的解码器");
    }
}
