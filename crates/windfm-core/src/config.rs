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

/// 列表大小列的显示方式（`config.toml` 的 `size_format`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SizeFormat {
    /// 按量级自动挑单位：`1023 B` / `1.5 KB` / `360.7 MB` / `3.2 GB`。
    #[default]
    Auto,
    /// 千分位字节数：`378,252,435`。
    Bytes,
    /// 固定 KB，向上取整：`369,388 KB`。
    Kb,
    /// 固定 MB，一位小数：`360.7 MB`。
    Mb,
}

impl SizeFormat {
    pub const ALL: [SizeFormat; 4] = [
        SizeFormat::Auto,
        SizeFormat::Bytes,
        SizeFormat::Kb,
        SizeFormat::Mb,
    ];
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
    /// 右键菜单：`shell` = 系统原生菜单（打开方式、发送到、第三方扩展…，最前面附几项
    /// WindFM 的）；`windfm` = 只用 WindFM 自己的菜单。压缩包内与不支持的平台总是后者。
    pub context_menu: String,
    pub date_format: String,
    /// 大小列怎么显示：自动单位 / 字节 / KB / MB。
    pub size_format: SizeFormat,
    /// F3 查看器。空串 = 用系统默认程序打开。
    pub viewer: String,
    /// F4 编辑器。空串 = 平台默认（Windows notepad / macOS TextEdit）。
    pub editor: String,
    /// F9 终端。空串 = 平台默认。
    pub terminal: String,
    pub tools: Vec<Tool>,
    /// 目录容量：Everything 正在运行时借它的索引（毫秒级），关掉则总是自己遍历。
    pub size_everything: bool,
    /// 自己遍历时的线程数，0 = 按 CPU 数自动。
    pub size_threads: usize,
    /// 渲染后端：`auto`（GPU 优先，建不起来自动回退软件光栅）或 `software`。
    /// 软件光栅在 1100×700 的窗口上每次悬停重绘都要几毫秒，拖列、滚动会明显发涩。
    pub renderer: String,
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
            context_menu: "shell".to_string(),
            date_format: "%Y-%m-%d %H:%M".to_string(),
            size_format: SizeFormat::Auto,
            viewer: String::new(),
            editor: String::new(),
            terminal: String::new(),
            tools: Vec::new(),
            size_everything: true,
            size_threads: 0,
            renderer: "auto".to_string(),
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

/// 工具栏的一项。`kind` 取 `command` / `tool` / `separator` / `spacer`。
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct ToolbarItem {
    pub kind: String,
    /// `command`：命令 id；`tool`：工具 id。
    pub id: String,
    /// 按钮文字；空则用命令 / 工具的名字。
    pub label: String,
    pub tooltip: String,
}

impl ToolbarItem {
    pub fn command(id: &str, label: &str) -> Self {
        Self {
            kind: "command".into(),
            id: id.into(),
            label: label.into(),
            tooltip: String::new(),
        }
    }
    pub fn separator() -> Self {
        Self {
            kind: "separator".into(),
            ..Default::default()
        }
    }
    pub fn spacer() -> Self {
        Self {
            kind: "spacer".into(),
            ..Default::default()
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ToolbarConfig {
    pub items: Vec<ToolbarItem>,
}

impl Default for ToolbarConfig {
    fn default() -> Self {
        Self {
            items: vec![
                ToolbarItem::command("back", "←"),
                ToolbarItem::command("forward", "→"),
                ToolbarItem::command("up", "↑"),
                ToolbarItem::command("refresh", "⟳"),
                ToolbarItem::separator(),
                ToolbarItem::command("goto", "跳转"),
                ToolbarItem::command("hotdirs.menu", "常用"),
                ToolbarItem::command("toggle_hidden", "隐藏文件"),
                ToolbarItem::command("view.quick", "预览"),
                ToolbarItem::command("layout.toggle", "单栏"),
                ToolbarItem::command("tree.toggle", "树"),
                ToolbarItem::command("terminal", "终端"),
                ToolbarItem::spacer(),
                ToolbarItem::command("help", "F1 帮助"),
            ],
        }
    }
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
