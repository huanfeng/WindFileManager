//! 检查更新的本地记忆：上次什么时候查的、用户跳过了哪个版本。
//!
//! 放在 `state/update.toml`，与会话、历史同属「程序自己写的」那一层，不进 `config.toml`
//! ——用户没动过它，不该被设置对话框当成配置写回去。

use std::path::Path;

use serde::{Deserialize, Serialize};

/// 自动检查的最短间隔：一天。启动一次查一次的话，一天开十次就查十次，纯属打扰服务器。
pub const AUTO_INTERVAL_SECS: u64 = 24 * 60 * 60;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateState {
    /// 上次**成功**检查的时间（Unix 秒）。失败不记，下次启动还会再试。
    pub last_check: u64,
    /// 用户点了「跳过此版本」的版本号。只压住自动提示，手动检查照常显示。
    pub skipped: String,
}

impl UpdateState {
    /// 读不到 / 解析失败都当全新状态：这只是个节流记忆，丢了的代价是多查一次。
    pub fn load(path: &Path) -> UpdateState {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| toml::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(s) = toml::to_string(self) {
            let _ = std::fs::write(path, s);
        }
    }

    /// 自动检查是否到点了。时钟被拨回去（`now < last_check`）也算到点，
    /// 否则一次错误的系统时间会让检查停摆到那个「未来」。
    pub fn auto_due(&self, now: u64) -> bool {
        self.last_check == 0 || now < self.last_check || now - self.last_check >= AUTO_INTERVAL_SECS
    }
}

/// 当前 Unix 秒。
pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 节流_一天内不查_超过或时钟回拨则查() {
        let s = UpdateState {
            last_check: 1_000_000,
            skipped: String::new(),
        };
        assert!(!s.auto_due(1_000_000 + 3600));
        assert!(s.auto_due(1_000_000 + AUTO_INTERVAL_SECS));
        assert!(s.auto_due(500));
        assert!(UpdateState::default().auto_due(1_000));
    }

    #[test]
    fn 存取往返_坏文件退成默认() {
        let dir = std::env::temp_dir().join(format!("windfm-update-{}", std::process::id()));
        let p = dir.join("state").join("update.toml");
        let s = UpdateState {
            last_check: 42,
            skipped: "0.3.0".into(),
        };
        s.save(&p);
        assert_eq!(UpdateState::load(&p), s);
        std::fs::write(&p, "{{ 坏的").unwrap();
        assert_eq!(UpdateState::load(&p), UpdateState::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
