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
    /// 明暗：`system`（跟随系统）/ `light` / `dark`。
    pub theme: ThemeMode,
    /// 强调色，`#RRGGBB`；空串用主题默认（蓝）。选中行、光标、活动栏指示都由它派生。
    pub accent: String,
    /// 列表斑马纹（隔行淡底）。
    pub zebra: bool,
    /// 每栏顶部的驱动器栏。
    pub show_drive_bar: bool,
    /// 窗口底部的功能键栏（F2…F8）。键盘熟手可以关掉省一行。
    pub show_fkey_bar: bool,
    /// 双栏之间的竖向快捷栏（上级 / 根 / 复制 / 移动…）。单栏模式下不显示。
    pub show_vbar: bool,
    /// 标签条：`true` 始终显示（浏览器习惯，"+"随时可点）；`false` 只有一个标签时隐藏（TC 默认）。
    pub tabs_always_show: bool,
    /// 标题栏：`integrated` = 无系统标题栏，菜单栏与窗口按钮合在一行（现代桌面应用的样子）；
    /// `system` = 系统标题栏。改动下次启动生效。
    pub titlebar: TitlebarMode,
}

/// 标题栏形态（`config.toml` 的 `titlebar`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TitlebarMode {
    #[default]
    Integrated,
    System,
}

/// 明暗模式（`config.toml` 的 `theme`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub const ALL: [ThemeMode; 3] = [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark];
}

/// 内置强调色预设：(名字, 十六进制)。第一个是主题默认蓝。
pub const ACCENT_PRESETS: [(&str, &str); 7] = [
    ("蓝", ""),
    ("青", "#0E9AA7"),
    ("绿", "#2E9E5B"),
    ("橙", "#E4772E"),
    ("紫", "#7C5CD6"),
    ("红", "#D6453D"),
    ("灰", "#6B7280"),
];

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
            theme: ThemeMode::System,
            accent: String::new(),
            zebra: true,
            show_drive_bar: true,
            show_fkey_bar: true,
            show_vbar: true,
            tabs_always_show: true,
            titlebar: TitlebarMode::Integrated,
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
    /// 按钮文字；空则用命令 / 工具的名字。有图标时文字只进提示。
    pub label: String,
    pub tooltip: String,
    /// 内置图标名（Lucide 命名，如 `arrow-left`）。空串：命令按默认表取；`none` 强制文字按钮。
    pub icon: String,
}

impl ToolbarItem {
    pub fn command(id: &str, label: &str) -> Self {
        Self {
            kind: "command".into(),
            id: id.into(),
            label: label.into(),
            tooltip: String::new(),
            icon: String::new(),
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
    /// 顶部工具栏。
    pub items: Vec<ToolbarItem>,
    /// 双栏之间的竖向快捷栏（TC 的 VERTICAL.BAR）：上级、根、复制、移动…这些
    /// "两栏之间"的动作放在两栏之间，鼠标不用跑到顶上去。空表 = 用内置默认。
    pub vertical: Vec<ToolbarItem>,
}

impl ToolbarConfig {
    /// 内置的竖向快捷栏。
    pub fn default_vertical() -> Vec<ToolbarItem> {
        vec![
            ToolbarItem::command("up", "上级目录"),
            ToolbarItem::command("root", "根目录"),
            ToolbarItem::command("back", "后退"),
            ToolbarItem::command("forward", "前进"),
            ToolbarItem::separator(),
            ToolbarItem::command("copy", "复制到另一栏"),
            ToolbarItem::command("move", "移动到另一栏"),
            ToolbarItem::command("mkdir", "新建目录"),
            ToolbarItem::command("delete", "删除"),
            ToolbarItem::separator(),
            ToolbarItem::command("swap_panes", "交换两栏"),
            ToolbarItem::command("target_eq_source", "另一栏同步到本栏"),
            ToolbarItem::separator(),
            ToolbarItem::command("pack", "打包到 zip"),
            ToolbarItem::command("unpack", "解包到另一栏"),
        ]
    }
}

impl Default for ToolbarConfig {
    fn default() -> Self {
        Self {
            items: vec![
                ToolbarItem::command("back", "后退"),
                ToolbarItem::command("forward", "前进"),
                ToolbarItem::command("up", "上级目录"),
                ToolbarItem::command("refresh", "刷新"),
                ToolbarItem::separator(),
                ToolbarItem::command("goto", "跳转到路径"),
                ToolbarItem::command("hotdirs.menu", "常用目录"),
                ToolbarItem::command("toggle_hidden", "显示隐藏文件"),
                ToolbarItem::command("view.quick", "快速预览"),
                ToolbarItem::command("layout.toggle", "单栏 / 双栏"),
                ToolbarItem::command("tree.toggle", "目录树"),
                ToolbarItem::command("terminal", "在此打开终端"),
                ToolbarItem::spacer(),
                ToolbarItem::command("settings", "设置"),
                ToolbarItem::command("help", "快捷键一览"),
            ],
            vertical: Self::default_vertical(),
        }
    }
}

/// 配置目录：`WINDFM_CONFIG_DIR` 环境变量 > exe 旁的 `portable` 标记 > 系统配置目录下的 `windfm/`。
/// 环境变量主要给离屏截图与测试用——不碰用户的真实配置与会话。
pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("WINDFM_CONFIG_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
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
