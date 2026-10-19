//! 音频播放，做成可换后端的"内部插件"。
//!
//! # 为什么要能换
//!
//! 第一个后端用系统解码（Windows 的 Media Foundation）：零额外依赖、不增体积，系统
//! 装了什么解码器就能放什么——mp3 / aac / m4a / flac / wav / wma 在 Win10 以后都是自带的。
//! 代价是能力随系统走：精简版系统、冷门格式（ape、wavpack）就放不了。将来补一个内置
//! 解码的后端（纯 Rust 解码 + 系统音频输出）时，只要实现同一组 trait，配置里换个名字
//! 就切过去，界面一行不改。
//!
//! # 线程
//!
//! [`Player`] 在 UI 线程上创建和操作（Media Foundation 的引擎对象就是在调用线程的
//! COM 套间里建的）。它的方法都是"发个指令就返回"，不阻塞——解码与出声在系统的
//! 线程上跑，状态（放完了、出错了）由回调写进原子量，UI 每帧来问。

use std::path::Path;
use std::time::Duration;

#[cfg(windows)]
mod mf;

/// 一个已打开的音频。drop 即停止并释放。
pub trait Player {
    fn play(&mut self) -> Result<(), String>;
    fn pause(&mut self) -> Result<(), String>;
    /// 正在出声（不是暂停、没放完）。
    fn is_playing(&self) -> bool;
    /// 当前位置。
    fn position(&self) -> Duration;
    /// 总时长；还没解析出来（刚打开）或是流时为 `None`。
    fn duration(&self) -> Option<Duration>;
    fn seek(&mut self, to: Duration) -> Result<(), String>;
    /// 0.0 ~ 1.0。
    fn set_volume(&mut self, v: f32);
    /// 放到头了。
    fn ended(&self) -> bool;
    /// 打开或解码失败的原因（比如系统没有这种格式的解码器）。
    fn error(&self) -> Option<String>;
}

/// 一种播放实现。
pub trait Backend {
    /// 配置里写的名字。
    fn id(&self) -> &'static str;
    fn open(&self, path: &Path) -> Result<Box<dyn Player>, String>;
}

/// 配置里能选的后端。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BackendKind {
    /// 系统解码（Windows：Media Foundation）。
    #[default]
    System,
}

impl BackendKind {
    /// 按配置里的名字取；不认识的名字落到默认，并记一条日志——写错一个字不该让
    /// 预览整个放不了声。
    pub fn from_id(id: &str) -> Self {
        match id.trim().to_ascii_lowercase().as_str() {
            "" | "system" => BackendKind::System,
            other => {
                log::warn!("未知的音频后端 {other:?}，改用 system");
                BackendKind::System
            }
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            BackendKind::System => "system",
        }
    }
}

/// 取一个后端。
pub fn backend(kind: BackendKind) -> Box<dyn Backend> {
    match kind {
        BackendKind::System => Box::new(SystemBackend),
    }
}

struct SystemBackend;

impl Backend for SystemBackend {
    fn id(&self) -> &'static str {
        BackendKind::System.id()
    }

    #[cfg(windows)]
    fn open(&self, path: &Path) -> Result<Box<dyn Player>, String> {
        Ok(Box::new(mf::MfPlayer::open(path)?))
    }

    #[cfg(not(windows))]
    fn open(&self, _path: &Path) -> Result<Box<dyn Player>, String> {
        Err("这个平台还没有音频播放后端".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 后端名字不认识时落到系统() {
        assert_eq!(BackendKind::from_id("system"), BackendKind::System);
        assert_eq!(BackendKind::from_id(" System "), BackendKind::System);
        assert_eq!(BackendKind::from_id(""), BackendKind::System);
        assert_eq!(BackendKind::from_id("no-such"), BackendKind::System);
        assert_eq!(backend(BackendKind::System).id(), "system");
    }
}
