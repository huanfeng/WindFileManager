# Total Commander 定制版配置分析报告

分析对象：`D:\Software\TotalCMD\`（Total Commander 11.00 x64 + TCCEE 8.1.1 汉化包）。
参照对象：WindFM（README 显示已具备双栏、TC 语义选择、F 键操作、剪贴板、目录树、拖放、
压缩包读写、外部工具、容量计算、TOML 配置等能力）。以下聚焦"这份定制里有、WindFM 还没有
或可以做得更好"的点。

## 1. wincmd.ini 使用习惯设置

`WinCMD.ini` 实际是 **UTF-16LE + BOM** 编码（不是 GBK/ANSI），共 ~700 行、45 个节。

### [Configuration]（核心行为）

| 键=值 | 含义 | 对 WindFM 的建议 |
|---|---|---|
| `IconOverlays=1` | 显示云盘/版本控制等图标叠加角标 | 参考（云盘图标叠加，非核心） |
| `IconsInMenus=19` | 右键菜单/系统菜单里显示文件类型图标 | 忽略（WindFM 走系统右键菜单，已带图标） |
| `DrivesShowUpcase=1` | 驱动器盘符大写显示 | 采纳（小事，UI 一致性） |
| `ShowHiddenSystem=1` | 默认显示隐藏/系统文件 | 参考（建议做成可切换默认值，而非强制） |
| `ShowParentDirInRoot=1` | 根目录也显示 `..`（可返回上一个盘/网络位置） | 采纳，WindFM 目前 `..` 逻辑值得检查根目录情形 |
| `SizeStyle=9` / `SizeFooter=9` | 状态栏/文件大小按"智能单位"显示 | 已采纳（WindFM 已有 KB/MB 自动挑单位） |
| `SortUpper=3` | 排序时大小写不敏感、按自然序 | 已采纳（WindFM 已有自然序排序） |
| `SpecialCursorMovement=2` | 方向键移动时光标在标记文件间跳转的策略 | 参考，属于细节体验，可选做 |
| `QuickSearchAutoFilter=1` | 输入字符快速搜索时自动过滤列表（而非仅定位） | **建议高优先级**：WindFM 现在是"打字快速定位"，TC 这个"自动过滤"体验更现代，值得作为可选模式 |
| `IconClickSelection=1` | 点击图标本身即可勾选/取消勾选该行 | 参考：资源管理器模式下有用 |
| `UseRubberBandSelection=1` | 支持橡皮筋框选（拖拽空白处画框多选） | **建议高优先级**：WindFM 目前未见橡皮筋框选，纯鼠标用户很依赖 |
| `DirTabLimit=32` | 单栏最多标签数 | 参考，做上限保护 |
| `DirTabRevert=1` | 关闭标签后可撤销关闭（类似浏览器 Ctrl+Shift+T） | **建议中优先级**：WindFM 已有标签会话记忆，"撤销关闭标签"是低成本高频功能 |
| `DirTabFilters=1` | 标签可以带独立的文件过滤器 | 参考 |
| `DirTabGotoLastVisited=0` / `TabsListLastVisited=0` | 标签历史相关，此处关闭 | 忽略 |
| `MarkDirectories=1` | 允许对目录使用标记（复制/删除目录同文件一样标记） | 已有（WindFM 选择模型未区分文件目录） |
| `AlwaysToRoot=1` | 切换驱动器时总是回到该盘根目录 | 参考：也可做成"记住每个盘上次目录"两种模式之一 |
| `SingleClickStart=0` | 关闭"单击即打开"（用双击） | 忽略，默认值 |
| `EverythingForSize=0` / `GetDirSize=0` | **关闭**了用 Everything 算目录大小、关闭了自动算目录大小 | 参考：说明用户嫌自动算容量太重，WindFM 现有"策略链：Everything 优先→并行遍历→缓存"已经比 TC 默认更聪明，但也应该保留"完全关闭自动算容量"这个开关 |
| `CountSpace=1` / `CountMarked=1` | 状态栏统计空格/已标记项 | 已有类似状态行统计 |
| `AutoUpdateCheck=0` | 关闭自动检查更新 | 无对应需求（WindFM 无自动更新） |
| `CommentPreferredFormat=4` | 文件注释优先用 NTFS 流格式 | 忽略（TC 特性） |
| `UseEverything=1`，`Everything=...\Tools\Everything.exe -startup` | 集成 Everything 搜索引擎，随 TC 启动 | **建议高优先级**：WindFM 已经用 Everything 做容量加速，可以进一步开放"Ctrl+F 搜索优先走 Everything"，比自建全盘搜索快得多 |
| `Editor=...\Notepad4.exe`，`MultiRenameEdit=...\Notepad4.exe` | 外部查看器/编辑器/批量改名脚本编辑器都换成了 Notepad4（轻量代码编辑器，非系统记事本） | **建议高优先级**：WindFM 的"F4 编辑可配置外部程序"已支持，但要确认"批量重命名的正则/脚本编辑"也能指定外部编辑器 |
| `IgnoreListFile=...\Tcignore.ini` | 全局忽略列表（比较目录/同步时跳过） | 参考，做目录比较功能时可加 |
| `WatchDirs=11` | 用文件系统通知自动刷新目录，含子目录/网络盘策略位标记 | 已有（WindFM 用后台线程做目录监视） |
| `ToolTipDelay=300` | 悬浮提示延迟 300ms | 忽略，细节 |
| `ThumbOptions=11` / `ThumbPlgTypes=...` / `ThumbTxtTypes=...` | 缩略图视图支持的图片和文本格式很广（含 `.nfo` `.cue` `.lrc` 等文本，也生成缩略图） | 参考：WindFM 若做缩略图视图，可以把"文本类扩展名生成文字预览缩略图"这条规则借来 |

### [Layout]

全部为 1（显示）：面包屑栏、按钮栏、命令行、当前目录、目录标签、双驱动器栏（含扁平风格）、
键盘功能键提示栏、状态栏、标签头、XP 主题背景。说明这是"信息密度拉满"的经典 TC 布局。
WindFM 已有对应开关（`show_drive_bar` / `show_fkey_bar` / `show_vbar`），**建议**把"命令行"
"面包屑栏"这类也做成可独立开关项（目前 README 未提到面包屑可隐藏）。

### [Colors]

设置了 30 个"文件高亮过滤器"（按类型/新旧程度着色），例如：可执行文件、图像、音频、视频、
Office 文档、源代码、压缩包、系统文件、临时文件、0 字节文件、本周新文件、今日新文件等都有
独立颜色。光标色 `CursorColor=16744448`（橙黄）+ `InverseCursor=0`（光标不反色，靠底色区分）、
`InverseSelection=1`（标记项反色显示）、`ThemedCursor=1`。

**建议高优先级**：WindFM 目前列表似乎只有斑马纹和主题色，没有"按文件类型/新旧程度自动着色"
这套规则。这是 TC 老用户最依赖的视觉习惯之一（一眼分辨可执行文件、压缩包、今天新增的文件），
建议在 `config.toml` 里开放一组"高亮规则"（类型过滤表达式 + 前景色），并预置一份与此类似的
默认规则（可执行/压缩包/图片/今日新文件/0 字节文件 等常见几类即可，不必照抄全部 30 条）。

### [Confirmation]

只显式设置了 `MouseActions=0`（关闭"鼠标操作二次确认"，其余确认项（删除、覆盖等）均为
默认值未被关闭）。**建议**：WindFM 应保留"删除到回收站/覆盖/永久删除均需确认"的默认安全行为，
只需支持"关闭鼠标拖放确认"这一细粒度开关即可，不必额外增加复杂度。

### [Packer]

`ExpertMode=1`（打包对话框显示专家选项）、`LinuxCompatible=1`（zip 兼容 Linux 权限位）、
`OpenPartial=1`（可以直接浏览未下载完的压缩包/部分文件）、`UnZIPSeparateSubdirs=1`（解压时
子目录分开处理）、外置 `Rar.exe` 命令行工具做 rar 压缩。**建议中优先级**：WindFM 的 zip 读写
已经不错，`LinuxCompatible`（保留 unix 权限位/符号链接信息）和 `OpenPartial`（下载中的包也能
点开看）是两个低成本、体验感强的点，可以纳入路线图。

### [DirMenu] / 常用目录

见第 4 节。

## 2. 快捷键自定义

`[Shortcuts]` 一共改了 39 条（相对官方默认），`[ShortcutsWin]` 为空（未额外改 Windows 系统级
快捷键）。归纳如下（A=Alt, C=Ctrl, S=Shift，组合按前缀叠加，如 CS=Ctrl+Shift）：

| 快捷键 | cm_ 命令 | 作用 | WindFM 现状/建议 |
|---|---|---|---|
| Alt+0~7 | cm_VisButtonbar / VisDriveButtons / VisDriveCombo / VisCurDir / VisTabHeader / VisStatusbar / VisCmdLine / VisKeyButtons | 快速切换各界面元素显示/隐藏 | **建议中优先级**：WindFM 已有对应开关但都在设置对话框里，可以加一套 Alt+数字 的界面元素切换快捷键 |
| Alt+8 | cm_50Percent | 双栏各占 50% 宽度（重置分栏比例） | **建议高优先级**：WindFM 有可拖分栏，加个"恢复五五分"快捷键成本很低 |
| Alt+9 | cm_VerticalPanels | 双栏纵向/横向排列切换 | 参考：WindFM 目前是否支持上下排列双栏可以确认 |
| Alt+A | cm_SetAttrib | 修改文件属性 | 已有类似（属性对话框） |
| Alt+End / Alt+Home | cm_TrgActivateTab1 / cm_SrcActivateTab1 | 跳到目标栏/源栏的第 1 个标签 | 参考 |
| Alt+Up | cm_visDirTabs | 显示/隐藏目录标签栏 | 参考 |
| Ctrl+* | cm_ToggleLockCurrentTab | 锁定/解锁当前标签 | 已有（WindFM 标签锁定） |
| Ctrl+/ | cm_SaveSelection | 保存当前标记到文件 | 参考，低优先级 |
| Ctrl+0 | cm_MatchSrc | 让目标栏跳转到与源栏相同路径 | **建议高优先级**：双栏"同步到对面路径"是非常高频操作 |
| Ctrl+1/2/3/4 | 复制源路径/文件名/完整路径/网络路径到剪贴板 | 复制路径到剪贴板的四种粒度 | WindFM 已有 Ctrl+Shift+C 复制完整路径，**建议**补齐"仅文件名"和"仅目录路径"两档 |
| Ctrl+5/6 | cm_Split / cm_Combine | 文件分卷/合并 | 参考，低优先级冷门功能 |
| Ctrl+7/8 | cm_Encode / cm_Decode | Base64/UUE 等编码解码 | 忽略，冷门 |
| Ctrl+9 | cm_Associate | 修改文件关联 | 忽略（走系统关联即可） |
| Ctrl+E | cm_CommandBrowser | 命令浏览器（列出所有 cm_ 命令并可搜索绑定） | **建议中优先级**：WindFM 已有 F1 弹快捷键列表，可以扩展成"可搜索的命令面板"，对不熟悉快捷键的新用户很友好 |
| Ctrl+F | cm_SearchFor | 查找文件 | 已有 |
| Ctrl+G | cm_ExecuteDOS | 在当前目录打开命令行 | WindFM 已有 F9 终端，功能对应 |
| Ctrl+H | cm_SwitchHidSys | 切换显示隐藏/系统文件 | **建议高优先级**：常用操作，WindFM 若还没有独立快捷键值得补 |
| Ctrl+I | cm_CreateShortcut | 创建快捷方式 | 参考 |
| Ctrl+J | cm_OpenDesktop | 跳转到桌面 | 参考（可归入常用目录里） |
| Ctrl+K | cm_OpenDrives | 打开"我的电脑"视图 | 参考 |
| Ctrl+O | cm_ReloadSelThumbs | 重新生成选中项缩略图 | 忽略，冷门 |
| Ctrl+Y | cm_ToggleLockDcaCurrentTab | 锁定标签且路径变化后自动更新标题 | 忽略，冷门 |
| Ctrl+Shift+- | cm_ClearAllFolders | 清空所有目录标签历史 | 忽略 |
| Ctrl+Shift+9 | cm_InternalAssociate | 内部程序关联管理 | 忽略 |
| Ctrl+Shift+C | cm_EditPath | 编辑地址栏路径（可手输/粘贴） | 已有（Ctrl+L 跳转功能类似，可确认是否覆盖“直接编辑当前路径”） |
| Ctrl+Shift+F | cm_SearchStandalone | 在独立进程中查找（不阻塞主界面） | 参考 |
| Ctrl+Shift+F7 | cm_SrcNegOrder | 反转排序方向 | 参考，可用点击表头替代 |
| F10 | cm_CompareFilesByContent（默认 F10 是"显示全部文件"，被改掉） | 按内容比较文件 | 说明用户把不常用的默认 F10 换成了高频的"文件内容比较" |
| F11 | cm_FileSync（默认是"聚焦文件列表"） | 目录同步向导 | 同上，体现"同步目录"是高频需求 |
| F12 | cm_Config（默认是"聚焦用户自定义类型文件"） | 直接打开设置 | **建议高优先级**：把"设置"绑定到一个好记的功能键，而不是藏在菜单里，是常见的老手改法 |
| F2 | cm_RenameOnly（默认 F2 是"刷新源栏"） | 仅改名（不移动） | 与 WindFM 当前 F2=重命名 一致，好消息是不用改 |
| F9 | cm_FtpConnect（默认是"激活菜单"） | 连接 FTP | WindFM 的 F9=终端，用途不同，属于两种工作流的选择，无需强行对齐 |
| Shift+F11 | cm_CompareDirsWithSubdirs | 递归比较两栏目录（含子目录） | **建议中优先级**：WindFM 若已有目录比较，可加"含子目录"选项 |
| Shift+F12 | cm_ButtonConfig | 编辑按钮栏 | 参考，WindFM 工具栏是 TOML 配置，可加"图形化编辑"入口 |
| Shift+F9 | cm_FtpDisconnect | 断开 FTP | 忽略（WindFM 无 FTP） |
| Shift+Left/Right | cm_GotoPreviousDrive / cm_GotoNextDrive | 循环切换驱动器 | **建议中优先级**：低成本，鼠标少用户友好 |

**归纳**：这份定制的改键主线是——把"文件比较""目录同步""设置入口""路径互跳（Ctrl+0）"这几
个高频操作提到最顺手的键位（F10/F11/F12/Ctrl+0），牺牲了几个较少用的默认功能。这条思路本身
（"给最常用操作留最好按的键"）值得 WindFM 在设计默认键位表时借鉴，即使具体键位不必照搬。

`Hotkeys.txt`（说明文档）和 `KEYBOARD.TXT`（英文默认键位表）本身只是官方默认快捷键的参考
资料，未包含超出 `[Shortcuts]` 之外的改动信息。

## 3. 工具栏 .bar 文件

工具栏为**图标+命令**列表，`iconic=1` 表示该按钮点击后切换到另一个 `.bar`（多级工具栏）。

**DEFAULT.BAR**（主横向工具栏，42 格，含多个分隔符）：核心动作依次是——刷新源栏、切换简
略/详细/缩略图/快速预览视图、切换独立目录树、目录分支视图、扩大/缩小/全选/反选标记、前进
后退目录历史、打包/解包、连接 FTP/新建 FTP、查找、按内容比较、批量重命名、目录同步、复制
完整路径到剪贴板、打开设置；随后是三个"外部程序直达"按钮（记事本、计算器、自制哈希校验
工具 `MyHash64.exe`），再是"打开桌面""打开我的电脑"两个虚拟目录跳转，最后三个是**二级工具
栏入口**：`Sysapp.bar`（系统资源管理工具）、`Conpanel.bar`（控制面板工具）、`No.bar`（清空
工具栏，用于全屏文件区）。

**VERTICAL.BAR**（双栏中间竖排快捷栏，17 格）：`..`返回上级、查看、编辑、复制、改名或移动、
建目录、删除、属性、设置属性、打印、目录树、"标记与另一栏相同的文件"、左右栏文件互换、
目录比较、"仅显示用户自定义类型"、"显示全部文件"。**这是 F 功能键的图标化镜像**——即把常用
F 键操作做成鼠标可点的竖条，正好卡在双栏之间，方便"鼠标操作党"不必去按键盘。WindFM 的
`show_vbar` 已经参考了这个设计（README 提到"上级 / 根 / 复制 / 移动"内置默认项），**建议**
再补上"属性""目录比较""标记同名文件"这三个在此定制中出现、但 WindFM 内置默认未提及的项。

**Conpanel.bar**（32 格）：清一色 Windows 控制面板小程序（`.cpl`）和管理单元（`.msc`）的直达
按钮——程序卸载、设备管理器、磁盘管理、系统属性、显示属性、打印机、键盘鼠标、声音、电源
选项、区域语言、时间日期、文件夹选项、字体、计划任务、用户账户、网络连接、IE 属性、共享
文件夹、防火墙、安全中心等。**Sysapp.bar**（29 格）：系统自带小工具直达——资源管理器、注册
表编辑器、磁盘清理/碎片整理、写字板、画图、媒体播放器、字符映射表、放大镜、屏幕键盘、系统
配置/任务管理器/系统信息/事件查看器/性能监视器/资源监视器、DirectX 诊断、音量、远程桌面/
远程协助、创建共享向导、关于 Windows。

这两个"系统工具速查表"式工具栏是 Windows 老用户的效率习惯：**不用记这些工具在哪个菜单，
一个按钮直达**。对 WindFM 而言优先级不高（更像是 TC 兼作"系统工具箱"的怀旧用法），但可以
从中提炼一个通用能力：**"多级/可切换工具栏"机制**——WindFM 目前 `toolbar.toml` 是单一列表，
如果想让用户自建"系统工具"这类子工具栏并一键切入切出（像 `iconic` 按钮那样），需要工具栏
支持"引用另一个工具栏文件"这种嵌套/切换语义。

## 4. 常用目录 / 外部工具 / 打包 / 确认

**[DirMenu]**（重定向到 `User\User.ini`）：60 条菜单项，是一份非常完整的 Windows Shell 特殊
目录速查表，按分组用 `-` `--` 做分隔线：桌面/文档/下载 → 系统类（Windows、System32、Program
Files (x86)、ProgramData、AppData、本地 AppData、Temp）→虚拟对象（我的电脑、控制面板、回收
站、字体、网络、打印机）→系统其他（公用文件、驱动、开始菜单及其程序/启动项与公用版本）→
用户配置与数据（用户配置、Profile、近期文档、快速启动、访问历史、搜索历史、IE 缓存、发送
到、收藏夹、链接）→个人文档（图片/音乐/视频/OneDrive）→公共文档（对应的 Public 版本）→
Total Commander 自身目录。全部用 `%$xxx%` 这种"Shell 已知文件夹"变量表示，而不是写死路径。

**建议高优先级**：WindFM 的 `hotdirs.toml`（README 提到"可增删"）目前看起来是纯路径列表，
**建议引入一套"系统已知目录"变量（桌面/文档/下载/图片/音乐/视频/AppData/ProgramData/临时
目录等），预置一份类似的默认常用目录分组菜单**，而不需要用户手动找到这些路径再填。这是老
用户从 TC 迁移过来后第一眼会找的功能。

**[User]** 自定义菜单（同样在 User.ini）：锁定/注销/待机/休眠/关机/重启（借助第三方小工具
`Swoff.exe` 加参数实现，比系统默认对话框更快）、极速搜索（Everything）、图像浏览（Imagine
插件）、校验和计算（MyHash64）、版本说明/插件说明/快捷键列表/更新历史（用内置查看器打开
文本文件）。这是"自定义菜单挂外部工具+文档速查"的组合用法，与 WindFM 的 `[[tools]]` 机制
思路一致，**建议**给 WindFM 的工具菜单也加入"打开帮助/日志/配置文件"这类自引用项（比如
"打开 config.toml""查看 windfm.log"），方便排障。

**[Packer]** 见第 1 节；**[Confirmation]** 见第 1 节，只关闭了鼠标操作确认，其余保持默认更
安全的设置——这本身是一个信号：**默认应偏保守（确认删除/覆盖），只开放"关闭拖放确认"这类
低风险选项给愿意手动关闭的用户**，不建议 WindFM 出厂就精简确认框。

**[Tabstops]**（在 User.ini）设置了详细列表模式下六列的像素宽度（295/300/365/225/150/790），
`AdjustWidth=1` 表示允许自动/手动调整——即"记住用户拖动过的列宽"。WindFM 已有"拖边界改宽"，
**建议**确认这个宽度是否也像 TC 一样按会话持久化保存（README 未明确提到列宽记忆，标签/锁定
有记忆，列宽未提及）。

## 5. 插件清单

| 类别 | 插件 | 版本 | 用途 |
|---|---|---|---|
| 打包（Wcx） | DiskDir | 1.3 | 把整个目录/文件列表当"虚拟压缩包"浏览、并可从中提取内容 |
| | ISO | — | 浏览/挂载 ISO、BIN、NRG、IMG、C2D、VCD、SVCD、XCD 等光盘镜像 |
| | RAR | 6.11（含官方 WinRAR 授权） | RAR 压缩/解压 |
| | Total7Zip | 0.8.5.6 | 7z 格式压缩/解压 |
| | TotalRSZ | — | 批量修改图片尺寸（Total Resizer 2.5，报告开头提及但目录名为 TotalRSZ） |
| 内容/信息（Wdx） | CDocProp | 1.10 | 读取 Office 文档属性（作者/标题/字数/修订次数等），供自定义列使用 |
| | Exif | 2.7 | 读取照片 EXIF（尺寸/光圈/快门/ISO/相机型号等） |
| | FileDiz | 1.2.3 | 读取可执行文件版本信息（产品名/版本/公司/文件说明等） |
| | ShellDetails | 1.26 | 直接读取系统 Shell 的文件详情属性 |
| 文件系统（Wfx） | SFTP | 3.05 | 通过 SFTP 挂载远程服务器为一个"盘符" |
| 查看器（Wlx） | HtmlView | 1.2.6 | 内置查看 HTML/MHT 网页文件 |
| | Imagine | 1.1.4 | 图片/动画查看，支持数十种格式、常规查看/信息查看/格式转换 |
| | AKFont | 2.7 | 查看系统字体信息及预览效果 |
| | Fileinfo | 2.2.3 | 查看可执行文件版本信息、DLL 依赖等 |
| | ICLView | 26.3.2022 (2.7.15) | 查看并提取/替换 EXE/DLL/ICO/CPL 等文件中的图标 |
| | IniEd | 2.0 | 查看/编辑 INI、INF、REG 等配置文件，含语法高亮 |
| | Mmdedia | 2.62 | 查看 MP3 标签，播放多媒体（依赖系统播放器/需装 K-Lite 解码器包才支持更多格式） |
| | sLister | 1.1.2 | 借助 SumatraPDF 内核预览 PDF 电子书 |
| | SWFView | 1.4.1 | 查看 SWF Flash 动画 |
| | uLister | 4.0 | 更强大的通用文档查看器，可预览 Office 文档、支持内嵌压缩包内容 |

**用户偏好体现**（Plugins.txt 开头的插件安装说明里明确写了）：同类型插件里，`FileInfo` 优先
于 `ICLView`（前者优先显示 EXE 版本等信息，后者优先显示图标），说明这份定制的整体倾向是
**"文件元信息优先于纯图标展示"**。

**对 WindFM 的建议**：WindFM 是原生 Rust、无插件系统，不需要照搬插件架构，但可以从"用户实
际启用了哪些插件"反推出**高价值的内置能力清单**——EXIF 信息、Office 文档属性、可执行文件
版本信息、PDF/Office 预览、图标提取、INI 语法高亮查看——这些正是"文件属性面板/快速预览"
可以逐步覆盖的方向（详见第 6 节优先级列表）。

## 6. 建议纳入 WindFM 计划的优先级列表

**高优先级**（成本低、TC 老用户高频依赖、直接影响"顺手感"）：
1. 橡皮筋框选（拖拽空白处画框多选）——鼠标为主用户的刚需，目前 README 未提及。
2. 按文件类型/新旧程度自动着色的列表高亮规则（可执行/压缩包/图片/今日新文件等），可配置。
3. Ctrl+0"目标栏跳到与源栏相同路径"这类双栏路径互跳快捷键。
4. 常用目录菜单引入系统已知文件夹变量（桌面/文档/下载/图片/音乐/AppData 等），预置分组菜单。
5. F12 或类似好记键位直达"设置"，Ctrl+H 切换隐藏/系统文件显示。
6. Alt+8 一键恢复双栏 50/50 分栏比例。
7. 复制路径到剪贴板补齐"仅文件名"和"仅所在目录路径"两档（现只有完整路径）。
8. 集成/联动 Everything 做文件名搜索（不仅是目录容量计算）。

**中优先级**（体验提升明显，但非高频刚需）：
1. 标签关闭撤销（Undo Close Tab）。
2. "自动过滤"式快速搜索模式（区别于现有的"打字定位"）作为可选项。
3. 目录比较支持"含子目录递归比较"。
4. Alt+数字 切换各界面元素显示/隐藏的快捷键组。
5. Shift+左右方向键循环切换驱动器。
6. 可搜索的命令面板（对齐 TC 的 Command Browser），降低新手记快捷键的门槛。
7. zip 压缩保留 Unix 权限位（LinuxCompatible）、支持浏览未下载完整的压缩包（OpenPartial）。
8. 竖向快捷栏补充"属性""目录比较""标记同名文件"三项。

**低优先级/仅供参考**（TC 特有历史包袱或使用场景较窄）：
1. 多级/可切换工具栏机制（系统工具箱式二级 .bar，更多是怀旧用法）。
2. FTP 相关快捷键与菜单（WindFM 当前无 FTP 定位）。
3. 文件分卷/合并、Base64/UUE 编解码等冷门命令。
4. 缩略图视图对纯文本类扩展名生成文字预览（锦上添花）。
5. 关机/重启/待机等借助第三方小工具加速系统电源操作的自定义菜单（可作为用户自行配置外部
   工具的示例，而非内置功能）。

---
补充说明：`Default.br2` / `Vertical.br2` 实为工具栏图标的二进制缓存文件（位图数据），并非
可读配置，已确认跳过内容解析；`Plugins` 目录下各插件本体为已编译的 32/64 位 DLL，未反编译，
清单信息来自 `Plugins.txt` 说明文档与目录结构比对。

---

## 附：第二份独立分析的补充要点（同一目录，另一位分析者）

与上文一致的部分不再重复，只记增量：

- `wincmd.ini` 里 `CopyDirTimeStamp=1`（复制目录保留目录本身修改时间）、`RenameSelOnlyName=1`（F2 默认只选主文件名）、`QuickSearchAutoFilter=1`——三条低成本细节，建议采纳。
- `[ViewModes]` + `[ViewModeSwitch]`：按路径 / 扩展名规则自动切换列视图（系统目录 / 程序文件 / 图形图像 / 音频歌曲四套预设），正对应 DESIGN.md §5.5 规划的 `auto_switch` 规则，可直接当默认预设。
- `[Colors]` 实际有 25 组 ColorFilter，含"临时文件 / 0 字节 / 本周新文件 / 今日新文件"这类时间维度；`colors.toml` 预置只取了最常用的七类，时间维度可再补"本周"。
- `LogFile=Tclog.txt` + `LogOptions` + 轮转：面向用户的**操作历史日志**（谁在何时复制 / 删除了什么），与程序调试日志 `windfm.log` 不是一回事，值得单独做。
- `[Packer]`：`LinuxCompatible=1`、`UnZIPSeparateSubdirs=1`、`InternalZipRate=9`。
- `[DirMenu]` 的虚拟文件夹（我的电脑 / 控制面板 / 回收站 / 字体 / 网络 / 打印机）用 `cm_Open*` 命令而不是路径——常用目录条目应允许"执行一个命令"而不只是"跳到一个路径"。
- TCCEE 定制包改了 F2（重命名）、F9（FTP）、F10（内容比较）三个功能键；WindFM 的 F10 尚未占用。
- 插件反映的能力诉求：ISO 镜像浏览、EXIF / Office 属性 / PE 版本信息作为属性面板字段。
