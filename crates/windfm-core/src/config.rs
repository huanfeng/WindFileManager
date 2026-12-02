//! 配置：`config.toml`（通用 + 外部工具）、`keymap.toml`、`hotdirs.toml`。
//!
//! 分层：内置默认 → 用户文件（`serde(default)` 保证缺项可用）。exe 旁存在 `portable`
//! 标记文件时配置目录就是 exe 目录（便携模式），否则用系统配置目录。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::keymap::{Keymap, Profile};

/// 出厂会当压缩包的扩展名。设置页把它原样摆出来：哪些文件会被展开，一眼可见、可改、可恢复。
pub const DEFAULT_ARCHIVE_EXTS: &[&str] = &[
    "zip", "jar", "war", "ear", "apk", "ipa", "nupkg", "epub", "xpi", "whl", "vsix", "7z", "rar",
    "tar", "tar.gz", "tgz", "tar.bz2", "tbz2", "tbz", "tar.xz", "txz", "tar.zst", "tzst",
];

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

/// 解压缩时内容落在哪（`config.toml` 的 `unpack_mode`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UnpackMode {
    /// 包根下只有一项（一个目录或一个文件）就直接解到目标；有多项就解进以包名命名的
    /// 新目录（重名时加 ` (2)`）——既不会把一堆散文件撒进目标目录，也不会套出
    /// `foo\foo\` 这样的两层同名目录。Bandizip 的「智能解压」、7-Zip 的「消除重复根目录」
    /// 都是这个意思。
    #[default]
    Smart,
    /// 包里的内容直接落进目标目录（TC 的默认行为）。
    Direct,
    /// 总是解进以包名命名的子目录（已存在就合并进去）。
    Subdir,
}

impl UnpackMode {
    pub const ALL: [UnpackMode; 3] = [UnpackMode::Smart, UnpackMode::Direct, UnpackMode::Subdir];

    pub fn label(self) -> &'static str {
        match self {
            UnpackMode::Smart => "智能",
            UnpackMode::Direct => "直接解到目标",
            UnpackMode::Subdir => "解到同名子目录",
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|m| *m == self).unwrap_or(0)
    }

    pub fn from_index(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or_default()
    }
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

pub use crate::hotdirs::HotDir;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub selection_mode: SelectionMode,
    /// 面板上直接打字：`true` 过滤列表（只留匹配的项，TC 的 QuickSearchAutoFilter），
    /// `false` 跳到第一个匹配项。Ctrl+S 可随时临时进入过滤。
    pub quick_search_filter: bool,
    /// 匹配名字的任意位置，而不是只看开头。
    ///
    /// 默认关，跟 TC 一致。开着会"多"命中：目录里有 `sub` 和 `b.txt` 时打 `b`
    /// 会先停在 `sub` 上，因为 sub 里也有个 b。
    pub quick_search_anywhere: bool,
    /// 简拼匹配：`wjgl` 命中「文件管理」。多音字的每个读音都认（`cq` 能找到「重庆」）。
    pub quick_search_initials: bool,
    /// 全拼匹配：`wenjian` 命中「文件」。只认主音——理由见 `collate` 模块头。
    pub quick_search_pinyin: bool,
    /// 过滤模式下，再多打一个字会让列表空掉时拒绝这个字（TC 的行为）。
    ///
    /// 打空了再退回去要连按 Backspace，中间那几下全是白打的；不如根本不让它空。
    pub quick_search_stop_empty: bool,
    pub show_hidden: bool,
    pub dirs_first: bool,
    pub confirm_delete: bool,
    pub confirm_copy: bool,
    /// 压缩包里的东西拖出窗口、复制给别的程序之前，得先解到临时目录。解出来超过这么多
    /// MB（或几千个文件）先问一句，免得一次误操作解出几个 G。0 = 从不问。
    pub extract_confirm_mb: u64,
    /// TC 模式下右键按住多久算"要菜单"而不是"要标记"（毫秒）。
    /// 只跑一个实例：再启动一次就把已有窗口唤到前台，新进程自己退掉；带了路径参数
    /// 就让已有窗口跳过去。
    ///
    /// 关掉它可以同时开好几个窗口，但**历史、会话、常用目录是同一份文件**，几个实例
    /// 各写各的，退出得最晚的那个说了算——先关的那个的标签页、光标位置会被覆盖掉。
    /// 这是关掉单例的代价，不是可以修的 bug：除非把状态改成按实例分文件，而那样
    /// "下次打开还是上次的样子"就没了。
    pub single_instance: bool,
    /// 最小化时收进托盘：任务栏里不再占位，点托盘图标唤回来，再点收回去。
    ///
    /// 开着才有托盘图标——没开这功能的人不该平白多一个图标。
    pub minimize_to_tray: bool,
    /// 启动时在后台查一次有没有新版（至多一天一次，只提示、不下载不替换）。
    /// 「帮助 → 检查更新」不受它影响，随时能手动查。
    pub check_update: bool,
    /// 新标签 / 首次运行用哪种视图（`details` / `list` / `icons`）。
    /// 每一栏当前用的是哪种记在会话里，不在这儿。
    pub default_view: String,
    pub right_menu_delay_ms: u64,
    /// 右键按下多久之后才画那圈长按进度环（毫秒）。
    ///
    /// TC 模式下右键**点一下**是"标记这一项"，是个高频动作——连点十项就闪十次环，
    /// 晃眼且毫无信息量。静默期内不画，只有真按住不放的人才看得到提示。
    /// 大于 [`Self::right_menu_delay_ms`] 时按后者截断，否则环永远等不到出场。
    pub right_menu_hint_ms: u64,
    /// 同一个卷上同时进行的**传输**任务数（复制 / 移动）。
    ///
    /// 默认 1：同一块盘上两个大传输并行，总耗时往往比串行还长（机械盘来回寻道、
    /// SSD 队列争用）。跨卷不受此限——各卷各算各的，D: 上的复制拦不住 E: 上的。
    pub jobs_transfer_per_volume: usize,
    /// 同一个卷上同时进行的**轻量**任务数（删除、算容量）。
    ///
    /// 与传输分开限流：它们主要动元数据、几乎不占带宽，不该被一个大复制堵住。
    pub jobs_light_per_volume: usize,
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
    /// F10 按内容比较用的外部工具（WinMerge、Beyond Compare…），收两个文件路径做参数。
    /// 空串 = 内置逐字节比较，只报"相同 / 从第几字节起不同"。
    pub compare_tool: String,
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
    /// 解压缩对话框里「解压方式」的初始选择。免对话框的「智能解压」命令不看它。
    pub unpack_mode: UnpackMode,
    /// 用于预览、解压菜单等按名称识别的扩展名（出厂值见 [`DEFAULT_ARCHIVE_EXTS`]）。
    /// 新加的扩展名按 zip 识别。多段扩展名（`tar.gz`）直接写。
    /// Enter / 双击时会主动探测文件内容。
    pub archive_exts: Vec<String>,
    /// Enter / 双击时交给系统关联程序打开、而不是展开的压缩包扩展名（如 `["apk"]`，
    /// 给要安装它的人）。仍是压缩包：解压缩、预览、复制进出不变，「进入压缩包」
    /// （Ctrl+PageDown）可随时展开。
    pub archive_open_external_exts: Vec<String>,
    /// 快速预览里播放音频用哪个后端。`system`：系统解码（Windows 上是 Media Foundation，
    /// 系统有解码器的格式都能放）。以后加了内置解码再多一个选项；写错的名字按 `system` 算。
    pub audio_backend: String,
    /// 顶部工具栏。
    pub show_toolbar: bool,
    /// 工具栏按钮显示文字（只对 `show_label` 的项起作用）。窗口窄、或只认图标的熟手
    /// 关掉它，整条栏回到纯图标。
    pub toolbar_labels: bool,
    /// 每栏顶部的驱动器栏。
    pub show_drive_bar: bool,
    /// 窗口底部的功能键栏（F2…F8）。键盘熟手可以关掉省一行。
    pub show_fkey_bar: bool,
    /// 双栏之间的竖向快捷栏（上级 / 根 / 复制 / 移动…）。单栏模式下不显示。
    pub show_vbar: bool,
    /// 标签条：`true` 始终显示（浏览器习惯，"+"随时可点）；`false` 只有一个标签时隐藏（TC 默认）。
    pub tabs_always_show: bool,
    /// 标签上显示关闭按钮。默认关：一排 × 很吵，而中键、右键菜单、Ctrl+W 都能关，
    /// 且少了这个位置标签能多显几个字。
    pub tabs_show_close: bool,
    /// 标题栏：`integrated` = 无系统标题栏，菜单栏与窗口按钮合在一行（现代桌面应用的样子）；
    /// `system` = 系统标题栏。改动下次启动生效。
    pub titlebar: TitlebarMode,
}

/// 标题栏形态（`config.toml` 的 `titlebar`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TitlebarMode {
    /// 自绘：菜单栏并进标题栏，工具栏单独一行。
    #[default]
    Integrated,
    /// 紧凑：菜单收成 ☰，工具栏并进标题栏（省掉工具栏那一整行）；单击 Alt 临时展开整排菜单。
    Compact,
    /// 系统标题栏，菜单栏与工具栏各占一行。
    System,
}

impl TitlebarMode {
    /// 设置页分段控件的顺序。
    pub const ALL: [TitlebarMode; 3] = [
        TitlebarMode::Integrated,
        TitlebarMode::Compact,
        TitlebarMode::System,
    ];

    /// 去掉系统标题栏、自己画（自绘与紧凑都是）。
    pub fn frameless(self) -> bool {
        self != TitlebarMode::System
    }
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
pub const ACCENT_PRESETS: [(&str, &str); 8] = [
    ("蓝", ""),
    ("青", "#0E9AA7"),
    ("青绿", "#087F8C"),
    ("绿", "#2E9E5B"),
    ("橙", "#E4772E"),
    ("紫", "#7C5CD6"),
    ("红", "#D6453D"),
    ("灰", "#6B7280"),
];

impl Config {
    /// 快速搜索认哪几种写法。界面上是四个独立开关，往下传就是这一个值。
    pub fn match_opts(&self) -> crate::collate::MatchOpts {
        crate::collate::MatchOpts {
            anywhere: self.quick_search_anywhere,
            initials: self.quick_search_initials,
            full: self.quick_search_pinyin,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            selection_mode: SelectionMode::Tc,
            single_instance: true,
            minimize_to_tray: false,
            check_update: true,
            quick_search_filter: false,
            quick_search_anywhere: false,
            quick_search_initials: true,
            quick_search_pinyin: true,
            quick_search_stop_empty: true,
            show_hidden: false,
            dirs_first: true,
            confirm_delete: true,
            confirm_copy: true,
            extract_confirm_mb: 200,
            default_view: "details".into(),
            right_menu_delay_ms: 500,
            right_menu_hint_ms: 120,
            jobs_transfer_per_volume: 1,
            jobs_light_per_volume: 2,
            context_menu: "shell".to_string(),
            date_format: "%Y-%m-%d %H:%M".to_string(),
            size_format: SizeFormat::Auto,
            viewer: String::new(),
            editor: String::new(),
            terminal: String::new(),
            compare_tool: String::new(),
            tools: Vec::new(),
            size_everything: true,
            size_threads: 0,
            renderer: "auto".to_string(),
            theme: ThemeMode::System,
            accent: String::new(),
            // 默认不要斑马纹：行底已有悬停 / 选中两档淡色，再隔行铺一层就花了
            zebra: false,
            unpack_mode: UnpackMode::Smart,
            archive_exts: DEFAULT_ARCHIVE_EXTS.iter().map(|s| s.to_string()).collect(),
            archive_open_external_exts: Vec::new(),
            audio_backend: "system".into(),
            show_toolbar: true,
            toolbar_labels: true,
            show_drive_bar: true,
            show_fkey_bar: true,
            show_vbar: true,
            tabs_always_show: true,
            tabs_show_close: false,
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

impl HotDirsConfig {
    /// 第一次运行的预置：**空**。
    ///
    /// 系统目录（桌面 / 文档 / Program Files…）改由 [`crate::hotdirs::system_menu`] 内置
    /// 提供，不再往用户的表里塞。此前那份预置写的是生成那一刻的绝对路径，换台机器、
    /// 或系统语言变了就全指向不存在的地方；而且用户自己加的目录和系统目录混在一张表里，
    /// 想整理自己的项得先从十条系统目录里把它认出来。
    ///
    /// 这张表现在只装用户按「添加当前目录」加进去的东西。
    pub fn defaults() -> Self {
        Self::default()
    }

    /// 菜单要显示的完整结构：用户自己的项在前，内置系统目录在后。
    ///
    /// 两段之间加分隔线，来源一眼分得清。用户表为空时不加那条线，否则菜单顶上会
    /// 挂一条没有上文的横线。
    pub fn menu_tree(&self) -> Vec<crate::hotdirs::HotNode> {
        let mut nodes = crate::hotdirs::build_tree(&self.dirs);
        let system = crate::hotdirs::system_menu();
        if !nodes.is_empty() && !system.is_empty() {
            nodes.push(crate::hotdirs::HotNode::Separator);
        }
        nodes.extend(system);
        nodes
    }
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
    /// 图标旁边也显示文字（`label`，空则用命令名）。总开关是 [`Config::toolbar_labels`]，
    /// 关掉时一律只显示图标。
    pub show_label: bool,
}

impl ToolbarItem {
    pub fn command(id: &str, label: &str) -> Self {
        Self {
            kind: "command".into(),
            id: id.into(),
            label: label.into(),
            tooltip: String::new(),
            icon: String::new(),
            show_label: false,
        }
    }
    /// 图标旁带文字（见 [`Self::show_label`]）。
    pub fn labeled(mut self) -> Self {
        self.show_label = true;
        self
    }
    /// 视图模式分段控件（详细 / 列表 / 大图标）。它是自绘的一整块，没有 `id`。
    pub fn view_switch() -> Self {
        Self {
            kind: "view_switch".into(),
            ..Default::default()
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
            ToolbarItem::command("properties", "属性"),
            ToolbarItem::separator(),
            ToolbarItem::command("swap_panes", "交换两栏"),
            ToolbarItem::command("target_eq_source", "另一栏同步到本栏"),
            ToolbarItem::separator(),
            ToolbarItem::command("pack", "压缩…"),
            ToolbarItem::command("unpack", "解压缩…"),
        ]
    }
}

impl Default for ToolbarConfig {
    fn default() -> Self {
        Self {
            // 不放后退 / 前进 / 上级：每栏地址行左侧已有这三个，而且它们作用于**那一栏**；
            // 工具栏上的只认活动栏，放两套反而让人分不清点的是哪边。刷新留在这里——
            // 地址行右侧那个位置让给了历史目录
            items: vec![
                ToolbarItem::command("refresh", "刷新"),
                ToolbarItem::separator(),
                // 对文件动手的操作带文字（设计稿的布局）：图标再直观，"剪切"和"移动"、
                // "压缩"和"归档"也要先认一下；导航与开关类是纯图标，谁都认得。
                ToolbarItem::command("mkdir", "新建").labeled(),
                ToolbarItem::separator(),
                ToolbarItem::command("clipboard.cut", "剪切").labeled(),
                ToolbarItem::command("clipboard.copy", "复制").labeled(),
                ToolbarItem::command("clipboard.paste", "粘贴").labeled(),
                ToolbarItem::command("delete", "删除").labeled(),
                ToolbarItem::command("rename", "重命名").labeled(),
                ToolbarItem::separator(),
                ToolbarItem::command("pack", "压缩").labeled(),
                ToolbarItem::command("view.quick", "预览").labeled(),
                ToolbarItem::separator(),
                // 视图切换：一组单选式分段控件（当前模式那一段点亮）。
                // 放在工具栏而不是只藏进菜单：换视图是"看一眼就想换回来"的高频动作。
                ToolbarItem::view_switch(),
                ToolbarItem::separator(),
                ToolbarItem::command("goto", "跳转到路径"),
                ToolbarItem::command("hotdirs.menu", "常用目录"),
                ToolbarItem::command("toggle_hidden", "显示隐藏文件"),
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

/// 分层读取主配置：`config.toml` → `tools.toml`（只认 `[[tools]]`，追加）→ `config.d/*.toml`
/// （按文件名字典序，后者覆盖前者；表递归合并，数组整体替换，只有 `tools` 追加）。
///
/// 为什么拆：外部工具、机器相关的路径（编辑器 / 终端）这类东西各机器不同、条数又多，
/// 塞在一个 `config.toml` 里既难同步又难 diff。主文件放"我的习惯"，`tools.toml` 放工具，
/// `config.d/` 放每台机器 / 每个场景的覆盖片段（比如 `config.d/50-work.toml` 只写 `editor`）。
/// 设置对话框只写回 `config.toml`；片段里写过的键会盖住对话框里改的值，这是刻意的——
/// 片段就是"这台机器上固定这样"。
///
/// 返回 (配置, 出错的文件说明)。任何一层解析失败都跳过它并记一条，其余层照常。
pub fn load_config_layered(dir: &Path) -> (Config, Vec<String>) {
    let mut notes = Vec::new();
    let mut merged = toml::Table::new();
    let mut layer = |path: &Path, tools_only: bool| {
        let s = match std::fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => {
                notes.push(format!("{}: {e}", path.display()));
                return;
            }
        };
        let table: toml::Table = match toml::from_str(&s) {
            Ok(t) => t,
            Err(e) => {
                notes.push(format!("{}: {e}", path.display()));
                return;
            }
        };
        if tools_only {
            if let Some(tools) = table.get("tools") {
                merge_tools(&mut merged, tools);
            }
        } else {
            merge_table(&mut merged, table);
        }
    };
    layer(&dir.join("config.toml"), false);
    layer(&dir.join("tools.toml"), true);
    let mut fragments: Vec<PathBuf> = std::fs::read_dir(dir.join("config.d"))
        .map(|rd| {
            rd.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "toml"))
                .collect()
        })
        .unwrap_or_default();
    fragments.sort();
    for f in &fragments {
        layer(f, false);
    }
    match toml::Value::Table(merged).try_into::<Config>() {
        Ok(c) => (c, notes),
        Err(e) => {
            notes.push(format!("config: {e}"));
            (Config::default(), notes)
        }
    }
}

/// 递归合并：表进表；`tools` 数组追加；其余值（含别的数组）后者整体替换。
fn merge_table(dst: &mut toml::Table, src: toml::Table) {
    for (k, v) in src {
        match (dst.get_mut(&k), v) {
            (Some(toml::Value::Table(d)), toml::Value::Table(s)) => merge_table(d, s),
            (Some(_), v) if k == "tools" => merge_tools(dst, &v),
            (_, v) => {
                dst.insert(k, v);
            }
        }
    }
}

fn merge_tools(dst: &mut toml::Table, src: &toml::Value) {
    let Some(add) = src.as_array() else { return };
    match dst.get_mut("tools") {
        Some(toml::Value::Array(arr)) => arr.extend(add.iter().cloned()),
        _ => {
            dst.insert("tools".into(), toml::Value::Array(add.clone()));
        }
    }
}

/// 写回主配置 `config.toml`。`before` / `after` 都是分层合并后的结果：只把**这次改了的键**
/// 套到 config.toml 自己那一层上，其余键（tools.toml 的工具、config.d 片段的机器相关值）
/// 原封不动留在它们的文件里——否则按一次 Alt+1 就把片段里的 `editor` 烧进主文件，
/// 日后删片段值却留下了。config.toml 不存在时以内置默认为底。
pub fn save_main_config(dir: &Path, before: &Config, after: &Config) -> Result<(), String> {
    let path = dir.join("config.toml");
    let to_table = |c: &Config| -> Result<toml::Table, String> {
        toml::Value::try_from(c)
            .map_err(|e| e.to_string())?
            .try_into()
            .map_err(|e: toml::de::Error| e.to_string())
    };
    let mut own: toml::Table = match std::fs::read_to_string(&path) {
        Ok(s) => toml::from_str(&s).map_err(|e| format!("{}: {e}", path.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => to_table(&Config::default())?,
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let b = to_table(before)?;
    let a = to_table(after)?;
    for (k, v) in a {
        if k == "tools" {
            continue;
        }
        if b.get(&k) != Some(&v) {
            own.insert(k, v);
        }
    }
    save_toml(&path, &own)
}

pub fn save_toml<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let s = toml::to_string_pretty(value).map_err(|e| e.to_string())?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(path, s).map_err(|e| format!("{}: {e}", path.display()))
}

/// 先完整写入同目录的临时文件，再替换目标。崩溃后仍能读到上一次完成的存档。
pub fn save_toml_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);
    let text = toml::to_string_pretty(value).map_err(|e| e.to_string())?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let (temp, mut file) = loop {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let temp = path.with_extension(format!("toml.{}.{seq}.tmp", std::process::id()));
        match std::fs::File::create_new(&temp) {
            Ok(file) => break (temp, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("{}: {e}", temp.display())),
        }
    };
    let result = file
        .write_all(text.as_bytes())
        .and_then(|()| file.sync_all());
    drop(file);
    let result = result.and_then(|()| std::fs::rename(&temp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result.map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 分层合并_工具追加_片段覆盖() {
        let d = std::env::temp_dir().join(format!("windfm-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("config.d")).unwrap();
        std::fs::write(
            d.join("config.toml"),
            "editor = \"notepad\"\nzebra = true\n[[tools]]\nid = \"a\"\nexe = \"a.exe\"\n",
        )
        .unwrap();
        std::fs::write(
            d.join("tools.toml"),
            "[[tools]]\nid = \"b\"\nexe = \"b.exe\"\n",
        )
        .unwrap();
        std::fs::write(
            d.join("config.d/10-first.toml"),
            "editor = \"code\"\ntheme = \"dark\"\n",
        )
        .unwrap();
        std::fs::write(
            d.join("config.d/20-second.toml"),
            "editor = \"vim\"\n[[tools]]\nid = \"c\"\n",
        )
        .unwrap();
        std::fs::write(d.join("config.d/README.txt"), "not toml").unwrap();
        let (c, notes) = load_config_layered(&d);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(c.editor, "vim", "字典序靠后的片段覆盖靠前的");
        assert_eq!(c.theme, ThemeMode::Dark);
        assert!(c.zebra, "主文件里的值没被片段动过就保留");
        let ids: Vec<&str> = c.tools.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "b", "c"], "tools 三层追加而不是替换");
        // 坏文件只记一条，其余层照常
        std::fs::write(d.join("config.d/30-bad.toml"), "editor = [unclosed").unwrap();
        let (c2, notes2) = load_config_layered(&d);
        assert_eq!(notes2.len(), 1);
        assert_eq!(c2.editor, "vim");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 写回主配置不把别层的工具写进去() {
        let d = std::env::temp_dir().join(format!("windfm-cfg-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("config.toml"),
            "[[tools]]
id = \"own\"
",
        )
        .unwrap();
        std::fs::write(
            d.join("tools.toml"),
            "[[tools]]
id = \"extra\"
",
        )
        .unwrap();
        std::fs::create_dir_all(d.join("config.d")).unwrap();
        std::fs::write(d.join("config.d/50-pc.toml"), "editor = \"code\"\n").unwrap();
        let (before, _) = load_config_layered(&d);
        assert_eq!(before.tools.len(), 2);
        assert_eq!(before.editor, "code");
        let mut c = before.clone();
        // 取与默认值相反的值，才算"本次改过的键"
        c.zebra = !Config::default().zebra;
        save_main_config(&d, &before, &c).unwrap();
        let (c2, _) = load_config_layered(&d);
        let ids: Vec<&str> = c2.tools.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["own", "extra"], "写回后再加载不重复");
        assert_eq!(c2.zebra, c.zebra);
        // 片段里的 editor 没被烧进主文件：主文件单独读还是默认
        let main_only: Config =
            toml::from_str(&std::fs::read_to_string(d.join("config.toml")).unwrap()).unwrap();
        assert_eq!(main_only.editor, "", "片段的值不进主文件");
        assert_eq!(main_only.zebra, c.zebra, "本次改的键进了主文件");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 没有任何文件时是默认配置() {
        let d = std::env::temp_dir().join(format!("windfm-cfg-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (c, notes) = load_config_layered(&d);
        assert!(notes.is_empty());
        assert_eq!(c.editor, Config::default().editor);
    }

    /// 工具栏文字：默认布局里对文件动手的操作带字、导航纯图标；老的 toolbar.toml
    /// 没有 `show_label` 这一键，读进来必须还是纯图标——升级不该让别人的工具栏变样。
    #[test]
    fn 工具栏文字_默认只给操作项_老配置保持纯图标() {
        assert!(Config::default().toolbar_labels);
        let tb = ToolbarConfig::default();
        let labeled = |id: &str| {
            tb.items
                .iter()
                .find(|it| it.id == id)
                .map(|it| it.show_label)
                .unwrap_or_else(|| panic!("默认工具栏里应有 {id}"))
        };
        assert!(labeled("clipboard.copy") && labeled("delete") && labeled("mkdir"));
        assert!(!labeled("goto") && !labeled("refresh") && !labeled("settings"));
        // 后退 / 前进 / 上级在每栏地址行里已有，顶部工具栏默认不再重复
        for id in ["back", "forward", "up"] {
            assert!(
                tb.items.iter().all(|it| it.id != id),
                "默认工具栏不该有 {id}"
            );
        }

        let old: ToolbarConfig =
            toml::from_str("[[items]]\nkind = \"command\"\nid = \"copy\"\n").unwrap();
        assert!(!old.items[0].show_label);
    }

    /// 标题栏三档按 snake_case 读写；紧凑与自绘都去掉系统标题栏。
    #[test]
    fn 标题栏样式读写() {
        let c: Config = toml::from_str("titlebar = \"compact\"").unwrap();
        assert_eq!(c.titlebar, TitlebarMode::Compact);
        assert!(c.titlebar.frameless());
        assert!(TitlebarMode::Integrated.frameless());
        assert!(!TitlebarMode::System.frameless());
        let s = toml::to_string(&c).unwrap();
        assert!(s.contains("titlebar = \"compact\""));
    }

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
        assert_eq!(c.default_view, "details");
        assert_eq!(c.right_menu_delay_ms, 500);
        assert_eq!(c.right_menu_hint_ms, 120);
    }
}
