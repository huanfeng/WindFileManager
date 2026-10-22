//! 命令：所有可触发的动作。快捷键、菜单、工具栏、地址栏 `>cmd` 全部落到这里。
//!
//! 每个命令有一个稳定的字符串 id（键位表与工具栏引用它）和一个显示名。
//! `cm_*` 是 TC 的命令名别名，让 TC 用户可以直接抄自己的键位配置。

macro_rules! commands {
    ($( $variant:ident = $id:literal, $label:literal $(, tc = $tc:literal)? ;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Command {
            $( $variant, )*
        }

        impl Command {
            pub const ALL: &'static [Command] = &[ $( Command::$variant, )* ];

            /// 稳定 id，写进配置文件的那个名字。
            pub fn id(self) -> &'static str {
                match self { $( Command::$variant => $id, )* }
            }

            /// 显示名（菜单、工具栏提示）。
            pub fn label(self) -> &'static str {
                match self { $( Command::$variant => $label, )* }
            }

            /// 由 id 或 TC 别名（`cm_Copy`，大小写不敏感）解析。
            pub fn from_id(s: &str) -> Option<Command> {
                let s = s.trim();
                $(
                    if s.eq_ignore_ascii_case($id) { return Some(Command::$variant); }
                    $( if s.eq_ignore_ascii_case($tc) { return Some(Command::$variant); } )?
                )*
                None
            }
        }
    };
}

commands! {
    // ---- 导航 ----
    Enter = "enter", "进入 / 打开", tc = "cm_Return";
    EnterArchive = "enter_archive", "进入压缩包";
    Back = "back", "后退", tc = "cm_GoBack";
    Forward = "forward", "前进", tc = "cm_GoForward";
    Up = "up", "上级目录", tc = "cm_GotoParent";
    Root = "root", "根目录", tc = "cm_GotoRoot";
    Refresh = "refresh", "刷新", tc = "cm_Rereadsource";
    SwapPanes = "swap_panes", "交换两栏", tc = "cm_Exchange";
    TargetEqualSource = "target_eq_source", "另一栏同步到本栏", tc = "cm_TargetEqSource";
    OpenInOtherPane = "open_in_other", "在另一栏打开";
    SwitchPane = "switch_pane", "切换活动栏";
    DriveMenu = "drive.menu", "选择驱动器";
    DriveMenuLeft = "drive.left", "左栏驱动器", tc = "cm_SrcDrive";
    DriveMenuRight = "drive.right", "右栏驱动器", tc = "cm_TrgDrive";
    HotDirs = "hotdirs.menu", "常用目录", tc = "cm_DirectoryHotlist";
    GoTo = "goto", "跳转到路径", tc = "cm_EditPath";
    GoToDialog = "goto.dialog", "跳转到路径（对话框）";
    HistoryMenu = "history.menu", "历史目录", tc = "cm_DirectoryHistory";
    TogglePaneLayout = "layout.toggle", "切换双栏 / 单栏";
    ToggleTree = "tree.toggle", "目录树侧栏";
    // ---- 标签 ----
    TabNew = "tab.new", "新建标签", tc = "cm_OpenNewTab";
    TabClose = "tab.close", "关闭标签", tc = "cm_CloseCurrentTab";
    TabNext = "tab.next", "下一个标签", tc = "cm_SwitchToNextTab";
    TabPrev = "tab.prev", "上一个标签", tc = "cm_SwitchToPreviousTab";
    TabDuplicate = "tab.duplicate", "复制标签";
    TabLock = "tab.lock", "锁定 / 解锁标签", tc = "cm_ToggleLockCurrentTab";
    TabSettings = "tab.settings", "重命名 / 锁定标签…";
    TabCloseOthers = "tab.close_others", "关闭其他标签", tc = "cm_CloseAllTabs";
    TabReopen = "tab.reopen", "重新打开关闭的标签";
    SplitEven = "layout.split_even", "双栏五五分", tc = "cm_50Percent";
    DrivePrev = "drive.prev", "上一个驱动器", tc = "cm_GotoPreviousDrive";
    DriveNext = "drive.next", "下一个驱动器", tc = "cm_GotoNextDrive";
    // ---- 界面元素显隐（Alt+数字，TC 的 cm_Vis* 习惯）----
    ToggleToolbar = "view.toolbar", "显示 / 隐藏工具栏", tc = "cm_VisButtonbar";
    ToggleDriveBar = "view.drive_bar", "显示 / 隐藏驱动器栏", tc = "cm_VisDriveButtons";
    ToggleTabBar = "view.tab_bar", "标签条始终显示", tc = "cm_VisTabHeader";
    ToggleVbar = "view.vbar", "显示 / 隐藏竖向快捷栏";
    ToggleFkeyBar = "view.fkey_bar", "显示 / 隐藏功能键栏", tc = "cm_VisKeyButtons";
    // ---- 任务 ----
    QueueWindow = "queue.show", "任务队列", tc = "cm_OpenTransferManager";
    HistoryLog = "history.log", "操作历史日志";
    CommandPalette = "palette", "命令面板";
    // ---- 选择 ----
    Mark = "mark", "标记 / 取消标记";
    MarkNext = "mark_next", "标记并下移";
    MarkAndCalcSize = "mark_and_calc_size", "标记并计算容量", tc = "cm_CountDirContent";
    MarkAll = "mark_all", "全部标记", tc = "cm_SelectAll";
    UnmarkAll = "unmark_all", "取消全部标记", tc = "cm_ClearAll";
    InvertMark = "invert_mark", "反选", tc = "cm_ExchangeSelection";
    MarkSameExt = "mark_same_ext", "标记同扩展名", tc = "cm_SelectCurrentExtension";
    CalcAllSizes = "calc_all_sizes", "计算全部目录容量";
    QuickFilter = "quick_filter", "快速过滤（打字筛当前列表）";
    SearchFiles = "search", "搜索文件…", tc = "cm_SearchFor";
    CompareContent = "compare", "按内容比较", tc = "cm_CompareFilesByContent";
    // ---- 文件操作 ----
    Copy = "copy", "复制", tc = "cm_Copy";
    Move = "move", "移动", tc = "cm_RenMov";
    Pack = "pack", "压缩…", tc = "cm_PackFiles";
    Unpack = "unpack", "解压缩…", tc = "cm_UnpackFiles";
    UnpackSmartHere = "unpack.smart_here", "智能解压到本栏";
    UnpackSmartOther = "unpack.smart_other", "智能解压到另一栏";
    Delete = "delete", "删除", tc = "cm_Delete";
    DeletePermanent = "delete_permanent", "永久删除";
    Rename = "rename", "重命名", tc = "cm_RenameOnly";
    RenameDialog = "rename.dialog", "重命名（对话框）";
    MkDir = "mkdir", "新建目录", tc = "cm_MkDir";
    NewFile = "new_file", "新建文件";
    ClipboardCopy = "clipboard.copy", "复制到剪贴板", tc = "cm_CopyToClipboard";
    ClipboardCut = "clipboard.cut", "剪切到剪贴板", tc = "cm_CutToClipboard";
    ClipboardPaste = "clipboard.paste", "从剪贴板粘贴", tc = "cm_PasteFromClipboard";
    CopyNames = "copy_names", "复制文件名", tc = "cm_CopyNamesToClip";
    CopyFullPaths = "copy_full_paths", "复制完整路径", tc = "cm_CopyFullNamesToClip";
    CopyDirPath = "copy_dir_path", "复制所在目录路径", tc = "cm_CopySrcPathToClip";
    // ---- 查看 / 工具 ----
    View = "view", "查看 (F3)", tc = "cm_List";
    Edit = "edit", "编辑 (F4)", tc = "cm_Edit";
    QuickView = "view.quick", "快速预览", tc = "cm_QuickView";
    Properties = "properties", "属性", tc = "cm_Properties";
    OpenTerminal = "terminal", "在此打开终端", tc = "cm_RunTerm";
    OpenWithDefault = "open_default", "用默认程序打开";
    ToggleHidden = "toggle_hidden", "显示 / 隐藏隐藏文件", tc = "cm_SwitchHidSys";
    ContextMenu = "context_menu", "上下文菜单", tc = "cm_ContextMenu";
    ViewDetails = "view.details", "详细信息视图", tc = "cm_SrcLong";
    ViewList = "view.list", "列表视图", tc = "cm_SrcShort";
    ViewIcons = "view.icons", "大图标视图", tc = "cm_SrcThumbs";
    ViewCycle = "view.cycle", "轮换视图模式";
    SortByName = "sort.name", "按名称排序", tc = "cm_SrcByName";
    SortByExt = "sort.ext", "按扩展名排序", tc = "cm_SrcByExt";
    SortBySize = "sort.size", "按大小排序", tc = "cm_SrcBySize";
    SortByDate = "sort.date", "按日期排序", tc = "cm_SrcByDateTime";
    Quit = "quit", "退出", tc = "cm_Exit";
    Help = "help", "快捷键一览";
    CheckUpdate = "update.check", "检查更新…";
    About = "about", "关于 WindFM";
    Settings = "settings", "设置…", tc = "cm_Config";
    OpenConfigDir = "config.dir", "打开配置目录";
    EditConfig = "config.edit", "编辑 config.toml";
    EditKeymap = "config.keymap", "编辑 keymap.toml";
    EditHotDirs = "config.hotdirs", "编辑 hotdirs.toml";
    EditColors = "config.colors", "编辑 colors.toml（文件着色）";
    ReloadConfig = "config.reload", "重新加载配置";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_与别名都能解析() {
        assert_eq!(Command::from_id("copy"), Some(Command::Copy));
        assert_eq!(Command::from_id("cm_copy"), Some(Command::Copy));
        assert_eq!(Command::from_id(" CM_MKDIR "), Some(Command::MkDir));
        assert_eq!(Command::from_id("nope"), None);
    }

    #[test]
    fn id_唯一() {
        let mut seen = std::collections::HashSet::new();
        for c in Command::ALL {
            assert!(seen.insert(c.id()), "重复 id: {}", c.id());
        }
    }
}
