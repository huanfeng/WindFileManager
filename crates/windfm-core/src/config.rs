//! 配置：`config.toml`（通用 + 外部工具）、`keymap.toml`、`hotdirs.toml`。
//!
//! 分层：内置默认 → 用户文件（`serde(default)` 保证缺项可用）。exe 旁存在 `portable`
//! 标记文件时配置目录就是 exe 目录（便携模式），否则用系统配置目录。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::keymap::{Keymap, Profile};

/// 鼠标选择模式。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SelectionMode {
    /// TC：左键移光标，右键标记，右键按住弹菜单。
    #[default]
    Tc,
    /// 资源管理器：左键选中，右键选中并立即弹菜单。
    Explorer,
}

/// 外部工具。占位符沿用 TC：`%P` 源目录、`%N` 光标文件名、`%S` 选中文件列表（加引号）、
/// `%T` 目标目录、`%F` 光标文件完整路径。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Tool {
    pub id: String,
    pub title: String,
    pub exe: String,
    pub args: String,
    pub cwd: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct HotDir {
    pub title: String,
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub selection_mode: SelectionMode,
    pub show_hidden: bool,
    pub dirs_first: bool,
    pub confirm_delete: bool,
    pub confirm_copy: bool,
    /// TC 模式下右键按住多久算"要菜单"而不是"要标记"（毫秒）。
    pub right_menu_delay_ms: u64,
    pub date_format: String,
    /// F3 查看器。空串 = 用系统默认程序打开。
    pub viewer: String,
    /// F4 编辑器。空串 = 平台默认（Windows notepad / macOS TextEdit）。
    pub editor: String,
    /// F9 终端。空串 = 平台默认。
    pub terminal: String,
    pub tools: Vec<Tool>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            selection_mode: SelectionMode::Tc,
            show_hidden: false,
            dirs_first: true,
            confirm_delete: true,
            confirm_copy: true,
            right_menu_delay_ms: 500,
            date_format: "%Y-%m-%d %H:%M".to_string(),
            viewer: String::new(),
            editor: String::new(),
            terminal: String::new(),
            tools: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct KeymapConfig {
    pub profile: Profile,
    /// 用户覆盖：`"Ctrl+K" = "mkdir"`，值为 `none` 表示解绑。
    pub bindings: BTreeMap<String, String>,
}

impl KeymapConfig {
    /// 档位默认 + 用户覆盖。返回 (键位表, 无法识别的条目)。
    pub fn build(&self) -> (Keymap, Vec<String>) {
        let mut km = Keymap::profile(self.profile);
        let bad = km.apply_overrides(self.bindings.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        (km, bad)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct HotDirsConfig {
    pub dirs: Vec<HotDir>,
}

/// 配置目录：便携标记优先，否则系统配置目录下的 `windfm/`。
pub fn config_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if dir.join("portable").exists() {
                return dir.to_path_buf();
            }
        }
    }
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("windfm")
}

/// 读取 TOML；文件不存在用默认值，解析失败返回错误文本（调用方提示后仍用默认）。
pub fn load_toml<T: Default + for<'de> Deserialize<'de>>(path: &Path) -> Result<T, String> {
    match std::fs::read_to_string(path) {
        Ok(s) => toml::from_str(&s).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

pub fn save_toml<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let s = toml::to_string_pretty(value).map_err(|e| e.to_string())?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(path, s).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 缺项回退默认且能往返() {
        let c: Config = toml::from_str("show_hidden = true").unwrap();
        assert!(c.show_hidden);
        assert!(c.confirm_delete);
        let s = toml::to_string(&c).unwrap();
        let back: Config = toml::from_str(&s).unwrap();
        assert!(back.show_hidden);
    }

    #[test]
    fn 键位配置叠加覆盖() {
        let kc: KeymapConfig =
            toml::from_str("profile = \"tc\"\n[bindings]\n\"F2\" = \"rename\"\n").unwrap();
        let (km, bad) = kc.build();
        assert!(bad.is_empty());
        assert_eq!(km.lookup("f2"), Some(crate::Command::Rename));
        assert_eq!(km.lookup("f5"), Some(crate::Command::Copy));
    }

    #[test]
    fn 不存在的文件用默认值() {
        let dir = std::env::temp_dir().join("windfm-core-test-nonexistent");
        let c: Config = load_toml(&dir.join("config.toml")).unwrap();
        assert_eq!(c.right_menu_delay_ms, 500);
    }
}
