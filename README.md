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

## 它是什么样的

- **双栏为主，单栏可选**。可拖分栏、标签页、驱动器栏、面包屑地址栏；开出左侧目录树侧栏
  再切单栏，就是资源管理器的布局。
- **光标与标记分离**（TC 语义）。光标是"当前在看哪一行"，标记是"要对哪些行动手"，两者互不
  干扰；也可以切回资源管理器那套"选中即光标"的模式。
- **键盘优先**。F 功能键完成主要操作，导航、跳转、快速搜索都有键；一切功能都是带稳定 id 的
  **命令**，菜单 / 右键 / 工具栏 / 键位 / 命令面板全部只引用 id，所以几乎都能改键、能进工具栏、
  能在命令面板里打字执行。
- **操作走后台队列**。复制 / 移动 / 删除交给引擎执行，有进度、有冲突询问、可单独取消；界面
  线程不碰磁盘，慢盘上不卡。
- **压缩包当目录进**。常见格式都能进入、浏览、预览、解出来；写入只支持 zip（其余格式明确
  报只读）。
- **可配置到骨子里**。TOML 分层配置：主配置 + 外部工具 + 片段目录 + 键位 + 工具栏 + 常用目录
  + 着色规则，会话自动保存。
- **跟系统融合**。默认弹 Windows 系统右键菜单、系统文件图标、与资源管理器互相拖放、删除进
  回收站。

具体有哪些键、哪些命令，运行时按 **F1** 看当前生效的完整列表，**Ctrl+Shift+P** 打开命令面板。
设计取舍与路线见 [`docs/DESIGN.md`](docs/DESIGN.md)。

## 安装

```pwsh
scoop bucket add huanfeng https://github.com/huanfeng/scoop-bucket
scoop install wind-filemanager
```

或从 [Releases](https://github.com/huanfeng/scoop-bucket/releases?q=wind-filemanager) 下 zip
解压即用——绿色应用，配置存在 `%APPDATA%\windfm\`。想让配置跟着程序走（便携），
在 `windfm.exe` 旁边建一个名为 `portable` 的空文件。

Scoop 与便携 ZIP 使用同一个 Windows x64 安装包。官方二进制可免费用于个人和商业用途，
许可及第三方声明随包提供。

## 构建与运行

在 Windows 上安装 Rust MSVC 工具链及 Visual Studio C++ Build Tools。将源码和独立的
[WindUI](https://github.com/huanfeng/wind-ui-rust) 仓库放在同一父目录下，并检出
`windui.ref` 固定的版本。

```pwsh
git clone https://github.com/huanfeng/windfm.git
git clone https://github.com/huanfeng/wind-ui-rust.git
Set-Location windfm
$winduiRef = Get-Content windui.ref | Where-Object { $_ -match '^[0-9a-f]{40}$' } | Select-Object -First 1
git -C ../wind-ui-rust checkout --detach $winduiRef
```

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

### 发布

```pwsh
.\scripts\bump.ps1 0.1.0 -Push   # 首次发布现有版本
.\scripts\bump.ps1 patch -Push   # 后续发布，也可以指定更高的版本号
```

`bump.ps1` 要求 `main` 干净并与远端同步，检查 WindUI 提交、更新版本并创建标签。
省略 `-Push` 可在本地先检查标签与更新说明。

推送版本标签会触发检查和启动冒烟。启用了 `PUBLISH_TO_SCOOP` 的仓库在检查通过后会向公开的
[Scoop bucket](https://github.com/huanfeng/scoop-bucket) 发布 ZIP 和 SHA-256 校验文件，
从公开下载地址重新校验，再更新 Scoop 清单。直接下载 ZIP 和 Scoop 安装使用同一份文件。
手动运行 Release 工作流可试打包，ZIP 产物在 Actions 中保留 5 天。
正式发布失败时可重新运行原标签的工作流，已公开的 ZIP 会保留。

本地打包使用 `.\scripts\release.ps1`。WindUI 的实际检出提交须匹配 `windui.ref`。

### 用户侧的更新

程序启动后台查一次新版（至多一天一次，可在设置 → 窗口里关），也可手动点
「帮助 → 检查更新」。**只提示，不下载不替换**：有新版时对话框显示更新说明，并按安装
方式给动作——scoop 装的给一条可复制的 `scoop update wind-filemanager`，zip 绿色版给下载
链接。版本信息读 bucket 里的 scoop manifest（静态文件，不受 GitHub API 限流），安装
方式由 exe 路径是否在 scoop 的 `apps\wind-filemanager\` 下判断。将来出安装版时，在
`windfm-update` 的 `Channel` 里加一种渠道即可，对话框不用改。

只有负责正式发版的仓库需要将 Actions 变量 `PUBLISH_TO_SCOOP` 设为 `true`，并配置对
`huanfeng/scoop-bucket` 有 `contents:write` 权限的 `SCOOP_TOKEN`。

一条经验：`cargo fmt --all` 的 `--all` 是「所有包**及其本地 path 依赖**」，会连 windui
一起格式化、顺手改乱隔壁的工作区。要么按 CI 里那样逐个 `-p`（成员列表从 cargo metadata
现取），要么只在 windui 仓库里格它自己的代码。

## 配置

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
colors.toml        # 按扩展名 / 属性着色的规则
state/             # 程序自己写的：session.toml、windfm.log、panic.log、history.log
```

片段里写过的键会盖住设置对话框里改的值——片段的语义就是"这台机器上固定这样"。

### 键位

默认 `hybrid` 档：TC 功能键（F3–F8）+ F2 重命名 + Ctrl+C/X/V 标准剪贴板。

```toml
# keymap.toml
profile = "hybrid"        # hybrid | tc | explorer

[bindings]                # 覆盖：值写 none 表示解绑
"Ctrl+K" = "mkdir"
"F5" = "cm_Copy"          # TC 命令名也认
"Ctrl+1" = "tool:vscode"  # 外部工具也能绑
```

### 压缩包格式

预览和解压菜单会按设置页（复制与解压 → 压缩包格式）里的扩展名表识别压缩包，可以删、
可以加，「恢复本页默认」回到出厂列表；对应 `config.toml`：

```toml
# 出厂列表。新加的扩展名按 zip 识别。
archive_exts = ["zip", "jar", "apk", "epub", "7z", "rar", "tar.gz", "tgz", "..."]
# Enter / 双击时交给系统关联程序打开，而不是展开（仍是压缩包，解包与预览不变）
archive_open_external_exts = ["apk"]
```

Enter / 双击时会在后台探测文件内容，无扩展名或扩展名不符的压缩包也能直接进入。
配置为用系统程序打开的扩展名仍可用 Ctrl+PageDown 或右键「进入压缩包」展开。

### 快速预览

Ctrl+Q 把另一栏地址栏以下的部分换成光标项的预览（在那一栏切标签即关闭）。目录与压缩包
是完整的文件列表（可进二级、排序、拖出、F5 复制到活动栏）；文本可选中复制；Markdown
显示排版效果（可切源码）；音频显示时长、码率、标签与封面并可播放；PDF 显示前几页；
视频、Office 文档、字体、程序等显示系统缩略图与资源管理器"详细信息"里的属性；照片附拍摄信息。

```toml
# 音频播放用哪个后端。system = 系统解码（Windows 上是 Media Foundation，系统有解码器
# 的格式都能放：mp3 / aac / m4a / flac / wav / wma…）。以后加内置解码再多一个选项。
audio_backend = "system"
```

### 外部工具与工具栏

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

### 外观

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

## 日志与排障

所有层（windui 平台层与宿主、WindFM 各 crate）经 `log` 门面写到同一个文件
`<配置目录>/state/windfm.log`，每行带时间、级别、模块路径；崩溃现场另写 `state/panic.log`
（同时以 error 写进主日志）。级别由 `WINDFM_LOG=trace|debug|info|warn|error` 控制，缺省
`debug`；`WINDFM_TRACE=1` 即 `trace`（逐条记录按键与指针，量大）。日志过大时启动时挪成
`windfm.log.1`。报问题时把相关时间段的日志贴出来即可：

```
2026-09-07 10:52:01.204 INFO  windfm_app::app: navigate pane0 → D:\Develop (gen 7)
2026-09-07 10:52:01.212 DEBUG windfm_app::app: list pane0 D:\Develop → 41 项，读取 1.8ms，卷信息 90µs
2026-09-07 10:52:05.913 DEBUG windui::platform::win32: WM_DROPFILES：2 项，落点 (412, 260)
2026-09-07 10:52:05.913 INFO  windfm_app::commands: 外部拖入 pane0 → D:\Develop: 2 项 [...]
```

另有面向用户的 **操作历史** `state/history.log`（菜单「文件 → 操作历史日志」）：每个复制 /
移动 / 删除任务结束记一行——时间、操作、项数、目标、结果、前几个源——回答"昨天我把哪个
目录挪到哪儿去了"。

## 结构

```
crates/
├── windfm-core     领域模型：条目、排序、选择、命令、键位表、配置（不依赖 GUI，可单测）
├── windfm-vfs      Vfs trait + 本地文件系统 + 压缩包 + 目录遍历
├── windfm-ops      操作引擎：后台队列、进度、冲突询问、取消
├── windfm-preview  预览内容解析：文本、Markdown、音频信息、图片、十六进制、目录 / 压缩包清单
├── windfm-md       轻量 Markdown 渲染：Markdown → windui 富文本块（只依赖 windui）
├── windfm-audio    音频播放：可换后端（目前是系统解码 Media Foundation），不依赖 GUI
├── windfm-size     目录容量：Everything IPC 借力、并行遍历、缓存
├── windfm-shell    平台集成：驱动器、外部打开、系统图标、系统右键菜单
├── windfm-update   检查更新：版本比较、安装渠道识别、读 bucket 上的最新版（不依赖 GUI）
└── windfm-app      windui 界面：自绘面板、命令分发、对话框（独立模态窗口）、预览
```

分层原则：`windfm-app` 之外的 crate 都不依赖 GUI，因此都能脱开窗口单测；界面线程只读缓存，
不碰磁盘 / Shell / 网络。设计与路线见 [`docs/DESIGN.md`](docs/DESIGN.md)。

## 平台

Windows 已验证。macOS 代码路径已写但未在真机验证（系统图标尚未实现，显示通用图标）。
Linux 随 windui 后续支持。

## 许可证

WindFM 采用 [Mozilla Public License 2.0（MPL-2.0）](LICENSE)。
当前仓库保持私有。官方 Windows 安装包按[二进制使用许可](LICENSE-BINARY.txt)发布。
WindUI 是独立项目，适用其自身的许可证。

欢迎提交贡献。首次提交 Pull Request 时，请按[贡献指南](CONTRIBUTING.md)签署 [CLA](CLA.md)。
