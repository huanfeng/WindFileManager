# WindFM

基于自研跨平台 GUI 库 [windui](../wind-ui-rust) 的双栏文件管理器：吸收 Total Commander 的
主要优点（双栏、键盘优先、标记与光标分离、右键标记、F 功能键），界面按现代桌面应用
重做（图标工具栏、圆角胶囊行、明暗主题与强调色），也可切成资源管理器式的单栏。
纯 Rust，无运行时，release 单文件。

<p align="center">
  <img src="docs/images/dual-pane.png" width="880" alt="双栏：图标工具栏、驱动器芯片、系统图标、列排序、标记与光标">
</p>

<p align="center">
  <img src="docs/images/dark.png" width="880" alt="深色主题 + 青色强调色">
</p>

## 当前能力（第一个可用版本）

| 类别 | 已有 |
|------|------|
| 面板 | 双栏 / 单栏切换、可拖分栏、驱动器栏（圆角芯片、当前盘高亮、按类型图标、窄窗自动收起卷标）、面包屑地址栏（活动栏描强调色）、胶囊标签条（默认始终显示；右键菜单：新建 / 复制 / 锁定 / 关闭 / 关闭其他 / 在另一栏打开；拖拽换序、中键关闭；锁定的标签进子目录时自动开新标签；标签与锁定随会话记忆）、状态行（已选 / 总数 / 容量 / 卷剩余空间） |
| 外观 | 自绘标题栏（应用图标 + 菜单栏 + 窗口按钮合成一行）、图标工具栏（内嵌 SVG，随主题着色，开关态用强调色）、双栏之间的竖向快捷栏、明暗主题（跟随系统 / 浅 / 深）、七个强调色预设或任意 `#RRGGBB`、`colors.toml` 文件着色规则（可执行 / 压缩包 / 图片 / 文档 / 今天新增…浅深两套色）、斑马纹；工具栏 / 驱动器栏 / 标签条 / 竖向栏 / 功能键栏各自可隐藏（Alt+1…5 或设置） |
| 列表 | 名称 / 扩展名 / 大小 / 修改时间四列，每格一行、放不下加省略号；大小按量级自动挑单位（`1.5 KB` / `360.7 MB`），也可固定为字节 / KB / MB；表头点击排序、拖边界改宽、右键显隐列，系统文件图标（后台线程取、到了再补上，列表不等它），自然序排序，目录优先；读目录、查卷容量、建目录监视全在后台线程，慢盘上界面不卡 |
| 选择 | TC 语义：光标与标记独立。Insert / Space / Shift+方向 / 小键盘 `+ - *` / Ctrl+A / Ctrl+点击 / Shift+点击；空白处拖橡皮筋框选（Ctrl 追加）；TC 模式右键即标记、右键拖动连续标记、按住弹菜单；可切资源管理器模式 |
| 导航 | Enter / Backspace（进目录光标落在 `..`，退回来落在刚离开的子目录上）/ Alt+← →（历史带回离开时的光标）/ Alt+F1 F2 驱动器菜单 / Ctrl+D 常用目录（可增删）/ Ctrl+L 跳转（支持 `~`、`%VAR%`、相对路径）/ Alt+↓ 历史 / 直接打字快速搜索（跳到匹配项；**Ctrl+S 或 `quick_search_filter = true` 改为过滤列表**，Esc 退出）/ **Alt+F7 / Ctrl+F 搜索文件**（Everything 在跑就问它，毫秒级、可全盘；否则遍历当前目录子树；面板上已打的字带进去直接搜） |
| 操作 | F5 复制、F6 移动、F7 新建目录、F8 / Delete 删除到回收站、Shift+F8 永久删除、F2 重命名（只选主名，扩展名留着）、Shift+F4 新建文件、Alt+F5 打包、Alt+F9 解包；复制目录保留目录自身的修改时间；全部走后台队列，底部任务条显示进度；**任务队列窗口**（Ctrl+Shift+Q）每个任务一行、可单独取消（先确认）、清除已完成；冲突询问（覆盖 / 跳过 / 覆盖较旧 / 全部…） |
| 剪贴板 | Ctrl+C / X / V 在栏间复制移动，Ctrl+Shift+C 复制完整路径 |
| 目录树 | Alt+F10 / 工具栏「树」切出左侧目录树侧栏：懒加载、跟着活动栏展开定位、点节点即导航、键盘 ↑↓←→ Enter 操作、可拖宽、随会话记忆；配合单栏模式即资源管理器布局 |
| 右键菜单 | 默认弹 **Windows 系统菜单**（打开方式、发送到、第三方扩展…），最前面附 WindFM 的打包 / 解包 / 计算容量与「WindFM 菜单…」；空白处弹目录背景菜单；`context_menu = "windfm"` 改回自绘菜单；压缩包内总是自绘菜单 |
| 拖放 | 左键拖条目到对侧栏或任一目录行上（含 `..`）= 复制，按住 Shift = 移动；落点高亮、角标提示；按住的行已标记则拖整个标记集（资源管理器模式下按在已选行上不散选区，松开没拖出去才收成单选）；压缩包文件本身按文件拖；从资源管理器等外部程序拖文件进某一栏亦可（Shift 移动）；拖出窗口即交给系统拖放，可落到资源管理器、桌面或其它程序，对方做了移动即刻刷源栏 |
| 查看 | F3 查看 / F4 编辑（可配置外部程序）、Ctrl+Q 快速预览（文本、PNG / SVG，含压缩包内文件）、Alt+Enter 属性、F9 终端、**F10 按内容比较**（本栏两个标记文件，或光标文件对另一栏光标 / 同名文件；内置逐字节报首个差异偏移，或交给 `compare_tool` 配的 WinMerge 等） |
| 压缩包 | zip / jar / apk / epub、tar 家族（tar / tar.gz / tar.bz2 / tar.xz / tar.zst 与 tgz / tbz2 / txz / tzst）、7z、rar 都能当目录进入、浏览、预览、复制出来；**只有 zip 可写**：往里复制 / 移动、包内 F7 新建目录、F2 重命名、F8 删除（整包重写），其余格式写入会明确报「该格式的压缩包只读」；Alt+F5 打包到目标栏（已存在则追加）、Alt+F9 解包到目标栏；包内文件 Enter / F3 / F4 解到临时目录再打开 |
| 外部工具 | `config.toml` 的 `[[tools]]`（TC 占位符 `%P %T %N %F %S`），出现在「工具」菜单，可放进工具栏、可绑快捷键（`"Ctrl+1" = "tool:vscode"`） |
| 容量 | Space 标记目录并后台计算容量，写回大小列；Alt+Shift+Enter 计算全部。策略链：**Everything 正在运行时直接问它的索引**（毫秒级，可在设置里关）→ 多线程并行遍历；结果缓存 45 s，复制 / 删除过的目录自动作废 |
| 命令 | 一切功能都是带稳定 id 的命令（认 TC 的 `cm_*` 别名）：菜单 / 右键 / 工具栏 / 竖向栏 / 键位 / **命令面板**（Ctrl+Shift+P，打几个字执行命令、外部工具或常用目录，显示当前快捷键）全部只引用 id；所有命令与 `tool:<id>` 都可绑键，设置「键位」页列出生效绑定 |
| 配置 | TOML 分层：`config.toml` + `tools.toml` + `config.d/*.toml` 聚合；`keymap.toml`（`hybrid` / `tc` / `explorer` 三档 + 覆盖）/ `toolbar.toml` / `hotdirs.toml`（首次运行预置桌面 / 文档 / 下载…）/ `colors.toml`；会话自动保存 |

F1 弹出当前全部快捷键；Ctrl+Shift+P 命令面板。从 TC 借来的顺手键：Ctrl+0 另一栏同步到本栏、Alt+8 双栏五五分、Shift+← / → 循环驱动器、F12 设置、Ctrl+Shift+T 重开关闭的标签、Ctrl+Shift+D 复制所在目录路径。

## 安装

```pwsh
scoop bucket add huanfeng https://github.com/huanfeng/scoop-bucket
scoop install wind-filemanager
```

或从 [Releases](https://github.com/huanfeng/scoop-bucket/releases?q=wind-filemanager) 下 zip
解压即用——绿色应用，配置存在 `%APPDATA%\windfm\`。想让配置跟着程序走（便携），
在 `windfm.exe` 旁边建一个名为 `portable` 的空文件。

> 源码仓库暂未公开，所以安装包挂在 bucket 仓库的 Releases 下而不是本仓库：私有仓库的
> Release 资产下载要带认证，scoop 只发普通 HTTP 请求，拿到的会是 404。

### 发布

改 `Cargo.toml` 的版本 → 提交 → `git tag v0.2.0 && git push origin v0.2.0`。
其余交给 `.github/workflows/release.yml`：跑检查 → 打包 → 冒烟 → 传到 bucket 的 Releases
→ 通知 bucket 更新 manifest（它自己拉下来算 sha256）。

本地打一份一模一样的包用 `.\scripts\release.ps1`（CI 跑的就是这个脚本，不是另一份）。
发版前先把 `windui.ref` 从跟随分支改成 40 位提交号，否则脚本会拒绝打包。

首次发布还需要：在本仓库配一个 secret `SCOOP_TOKEN`，值是对 `huanfeng/scoop-bucket`
有 `contents:write` 权限的 PAT。secret 是仓库级的，别的项目配过的那份不会带过来。

一条经验：`cargo fmt --all` 的 `--all` 是「所有包**及其本地 path 依赖**」，会连 windui
一起格式化、顺手改乱隔壁的工作区。要么按 CI 里那样逐个 `-p`（成员列表从 cargo metadata
现取），要么只在 windui 仓库里格它自己的代码。

## 构建与运行

```bash
cargo run -p windfm-app --release
cargo test --workspace
cargo clippy --workspace --all-targets

# 离屏截图（与 windui 同一套参数：--click / --rclick / --drag / --type / --key）
WINDFM_CONFIG_DIR=/tmp/cfg cargo run -p windfm-app -- --screenshot out.png --key Down --key Insert
```

### 压缩包格式与可选依赖

解压后端优先选纯 Rust 实现，免得 MSVC 与交叉编译各自踩 C 工具链的坑：
7z 用 `sevenz-rust2`，xz 用 `lzma-rust2`，zstd 用 `ruzstd`，bzip2 用 `bzip2`
（其默认后端 `libbz2-rs-sys` 已是纯 Rust 重写）。

例外是 **rar**：它只能走上游 unrar 的 C++ 源码，因此单独放在 `windfm-vfs`
的 `rar` feature 后面（默认开启）。没有 C++ 工具链或要精简体积时关掉即可，
关掉后 `.rar` 在面板里就是普通文件，不再当目录进入：

```bash
cargo test -p windfm-vfs --no-default-features    # 不带 rar 的构建与测试
```

**许可证提醒**：unrar 的许可证明确禁止用其代码反推 RAR 压缩算法，所以 WindFM
对 rar **永远只解不压**，不会提供创建或写入 rar 压缩包的功能。

配置目录：`WINDFM_CONFIG_DIR` 环境变量 > exe 旁的 `portable` 标记文件 > 系统配置目录
（Windows `%APPDATA%\windfm`，macOS `~/Library/Application Support/windfm`）。

配置分层（都是可选文件，缺省内置默认）：

```
config.toml        # 主配置：习惯类开关（设置对话框写回的就是它）
tools.toml         # [[tools]] 外部工具，追加到 config.toml 的 tools 之后
config.d/*.toml    # 片段，按文件名字典序覆盖前面各层（表递归合并，数组整体替换，tools 追加）
                   # 例：config.d/50-this-pc.toml 只写 editor / terminal 这类机器相关的值
keymap.toml        # 键位档 + 覆盖
toolbar.toml       # 顶部工具栏 [[items]] 与竖向快捷栏 [[vertical]]
hotdirs.toml       # 常用目录
state/             # 程序自己写的：session.toml、windfm.log、panic.log
```

片段里写过的键会盖住设置对话框里改的值——片段的语义就是"这台机器上固定这样"。

## 日志与排障

所有层（windui 平台层与宿主、WindFM 各 crate）经 `log` 门面写到同一个文件
`<配置目录>/state/windfm.log`，每行带时间、级别、模块路径；崩溃现场另写 `state/panic.log`
（同时以 error 写进主日志）。级别由 `WINDFM_LOG=trace|debug|info|warn|error` 控制，缺省
`debug`；`WINDFM_TRACE=1` 即 `trace`（逐条记录按键与指针，量大）。超过 4 MB 启动时挪成
`windfm.log.1`。报问题时把相关时间段的日志贴出来即可。另有面向用户的 **操作历史**
`state/history.log`（菜单「文件 → 操作历史日志」）：每个复制 / 移动 / 删除任务结束记一行——
时间、操作、项数、目标、结果、前 3 个源——回答"昨天我把哪个目录挪到哪儿去了"：

```
2026-09-07 10:52:01.204 INFO  windfm_app::app: navigate pane0 → D:\Develop (gen 7)
2026-09-07 10:52:01.212 DEBUG windfm_app::app: list pane0 D:\Develop → 41 项，读取 1.8ms，卷信息 90µs
2026-09-07 10:52:05.913 DEBUG windui::platform::win32: WM_DROPFILES：2 项，落点 (412, 260)
2026-09-07 10:52:05.913 INFO  windfm_app::commands: 外部拖入 pane0 → D:\Develop: 2 项 [...]
```

## 键位

默认 `hybrid` 档：TC 功能键（F3–F8）+ F2 重命名 + Ctrl+C/X/V 标准剪贴板。`keymap.toml`：

```toml
profile = "hybrid"        # hybrid | tc | explorer

[bindings]                # 覆盖：值写 none 表示解绑
"Ctrl+K" = "mkdir"
"F5" = "cm_Copy"          # TC 命令名也认
```

## 外部工具与工具栏

```toml
# config.toml
[[tools]]
id = "vscode"
title = "用 VS Code 打开"
exe = "code"
args = "%P"          # %P 源目录 %T 目标目录 %N 光标文件名 %F 光标完整路径 %S 选中文件（加引号）

# toolbar.toml —— kind: command | tool | separator | spacer
[[items]]
kind = "command"
id = "back"            # 图标按命令默认表取（back → arrow-left）
label = "后退"         # 有图标时文字只进提示

[[items]]
kind = "tool"
id = "vscode"
icon = "terminal"      # 内置图标名（Lucide 命名）；写 none 强制文字按钮

# 双栏之间的竖向快捷栏（TC 的 VERTICAL.BAR），项定义同上；不写用内置默认
[[vertical]]
kind = "command"
id = "up"
```

## 外观

```toml
# config.toml
theme = "system"       # system | light | dark
accent = ""            # 空 = 主题默认蓝；或 "#0E9AA7" 这样的 #RRGGBB
zebra = true           # 列表隔行淡底
show_drive_bar = true
show_fkey_bar = true   # 底部 F2…F8 功能键栏
show_vbar = true       # 双栏之间的竖向快捷栏（上级 / 根 / 复制 / 移动…）
titlebar = "integrated"  # integrated：无系统标题栏，菜单栏 + 窗口按钮合成一行；system：系统标题栏（下次启动生效）
```

设置对话框（配置 → 设置… → 外观）有同样的开关，保存即热切换主题。

## 结构

```
crates/
├── windfm-core    领域模型：条目、排序、选择、命令、键位表、配置（不依赖 GUI，可单测）
├── windfm-vfs     Vfs trait + 本地文件系统 + 目录遍历
├── windfm-ops     操作引擎：后台队列、进度、冲突询问、取消
├── windfm-size    目录容量：Everything IPC 借力、并行遍历、缓存
├── windfm-shell   平台集成：驱动器、外部打开、系统图标、系统右键菜单
└── windfm-app     windui 界面：自绘面板、命令分发、对话框（独立模态窗口）、预览
```

设计与路线见 [`docs/DESIGN.md`](docs/DESIGN.md)。

## 平台

Windows 已验证。macOS 代码路径已写但未在真机验证（系统图标尚未实现，显示通用图标）。
Linux 随 windui 后续支持。

release 单文件约 4.4 MB（`opt-level = 3` + fat LTO；改回 `"z"` 可压到 2.3 MB 左右，代价是
排序与自绘列表这类纯 CPU 路径慢一截）。

## 恢复

2026-09-14 硬盘损坏丢失了整个工作区与 git 历史。现在的源码是按 Claude Code 会话记录里的
写入 / 编辑 / 补丁调用顺序回放重建的，回放缺的几处按记录中的补丁原文手工补齐，全部测试
与离屏截图核过后才继续开发。自此仓库托管在 GitHub 私有仓库，每完成一个阶段就推送。

## 许可证

MPL-2.0。
