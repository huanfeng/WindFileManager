# WindFileManager（WindFM）

WindFM 是一款使用 Rust 和 [WindUI](https://github.com/huanfeng/wind-ui-rust) 开发的双栏文件管理器。它采用 Total Commander 风格的键盘操作和文件标记，也支持切换为资源管理器式的单栏布局。

[下载安装](#下载安装) · [快速上手](#快速上手) · [从源码构建](#从源码构建) · [版本与发布](#版本与发布) · [参与贡献](#参与贡献)

<p align="center">
  <img src="docs/images/dual-pane.png" width="880" alt="WindFM 双栏界面，显示驱动器、目录标签页和文件列表">
</p>

<details>
<summary>查看深色主题截图</summary>

<p align="center">
  <img src="docs/images/dark.png" width="880" alt="WindFM 深色主题，使用青色强调色">
</p>

</details>

## 下载安装

官方安装包提供 **Windows x64** 版本。macOS 有部分平台实现，尚未完成真机验证。Linux 暂无发行版。

### Scoop

```powershell
scoop bucket add huanfeng https://github.com/huanfeng/scoop-bucket
scoop install wind-filemanager
```

已安装时，运行 `scoop update wind-filemanager` 更新。

### 便携 ZIP

从 [正式版本下载页](https://github.com/huanfeng/scoop-bucket/releases?q=wind-filemanager) 下载 `wind-filemanager-<版本>-x64.zip`，解压后运行 `windfm.exe`。默认配置目录是 `%APPDATA%\windfm`。如需让配置跟随程序目录，在 `windfm.exe` 旁创建一个名为 `portable` 的空文件。

Scoop 和手动下载使用同一个 ZIP。发布页同时提供 `.zip.sha256` 校验文件。使用 PowerShell 计算 ZIP 的摘要，再与同版本的校验文件对照。

```powershell
Get-FileHash .\wind-filemanager-0.1.0-x64.zip -Algorithm SHA256
```

WindFM 启动时会在后台检查更新，每天最多一次，也可通过「帮助 → 检查更新」手动检查。「配置 → 设置 → 窗口」里可关闭自动检查。更新对话框会显示版本说明和对应安装渠道的更新方式。

## 快速上手

- **双栏与标签页**。左右栏可独立浏览和切换目录。工具栏、地址栏、驱动器栏和目录树可按习惯调整。
- **光标与文件标记**。光标决定当前预览或打开的文件，标记决定批量操作对象。可在设置中切换为资源管理器式选择。
- **后台文件操作**。复制、移动和删除进入任务队列，可查看进度、处理冲突和单独取消任务。
- **压缩包与预览**。回车会按内容探测压缩包，已支持的格式即使缺少扩展名也能进入。常见格式支持浏览和解压，写入支持 ZIP。快速预览支持文本、Markdown、图片、音频、目录及压缩包等内容。
- **Windows 集成**。支持系统右键菜单、关联程序、回收站以及与资源管理器互相拖放。

默认使用 `hybrid` 键位。按 **F1** 查看当前生效的键位，按 **Ctrl+Shift+P** 按名称搜索命令。

| 默认按键 | 操作 |
| --- | --- |
| `Insert` | 标记或取消标记光标项，并移动到下一行 |
| `Enter` | 进入目录或压缩包，或打开文件 |
| `Ctrl+PageDown` | 进入压缩包 |
| `Ctrl+Q` | 开关快速预览 |
| `F2` | 重命名 |
| `F5` / `F6` | 复制 / 移动 |
| `F7` / `F8` | 新建目录 / 删除 |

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

`config.d/` 中的片段覆盖设置对话框写入的同名选项。面板路径、列宽等会话状态会在运行时自动保存到 `state/session.toml`，下次启动恢复最近一次成功保存的状态。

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
# 可选覆盖示例。省略此项可使用完整的内置列表，自定义扩展名按 ZIP 处理。
archive_exts = ["zip", "jar", "apk", "epub", "7z", "rar", "tar.gz", "tgz"]
# 示例：回车和双击时将 APK 交给系统关联程序。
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

## 从源码构建

准备 Git、Rust 的 Windows MSVC 工具链和 Visual Studio C++ Build Tools。WindUI 是独立的本地路径依赖，两个仓库需放在同一个父目录下。

```powershell
git clone https://github.com/huanfeng/WindFileManager.git
git clone https://github.com/huanfeng/wind-ui-rust.git
Set-Location WindFileManager

$winduiRef = (Get-Content .\windui.ref |
    Where-Object { $_ -notmatch '^\s*(#|$)' } |
    Select-Object -First 1).Trim()
git -C ..\wind-ui-rust checkout --detach $winduiRef

cargo run --locked --release -p windfm-app
```

如果要构建指定版本，在读取 `windui.ref` 之前运行 `git switch --detach v0.1.0`。每个源码版本都有自己的 WindUI 引用。

```powershell
$packages = (cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json).packages.name
$fmtArgs = @($packages | ForEach-Object { "-p"; $_ })
cargo fmt @fmtArgs --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

格式检查按工作区成员执行，避免检查到独立的 WindUI 仓库。RAR 解压默认启用，使用上游 UnRAR 的 C++ 源码。可用 `cargo test --locked -p windfm-vfs --no-default-features` 验证未启用 RAR 后端的构建。

### 本地打包

在干净的工作副本中运行 `.\scripts\release.ps1`。WindUI 检出的提交需与 `windui.ref` 中的 40 位提交号一致。脚本构建 Windows x64 可执行文件，用独立的临时配置目录执行启动冒烟，并把 ZIP、校验文件和截图写入 `artifacts\release\`。

## 版本与发布

| 入口 | 内容 |
| --- | --- |
| [源码 Tags](https://github.com/huanfeng/WindFileManager/tags) | `v主版本.次版本.修订号`，例如 `v0.1.0`。标签固定源码提交，标签内的 `Cargo.toml` 与 `windui.ref` 固定应用版本和 WindUI 提交 |
| [Actions 的 release 工作流](https://github.com/huanfeng/WindFileManager/actions/workflows/release.yml) | 推送版本标签会触发检查、打包和启动冒烟。也可从 Actions 手动试打包。`windfm-package` 产物保留 5 天 |
| [正式版本下载页](https://github.com/huanfeng/scoop-bucket/releases?q=wind-filemanager) | Scoop bucket 的 Release 使用 `wind-filemanager-v0.1.0` 这样的标签，提供 ZIP、SHA-256 和更新说明。Scoop 清单指向同一份 ZIP |

Windows 首版对应[源码标签 v0.1.0](https://github.com/huanfeng/WindFileManager/tree/v0.1.0)和[二进制发行版 v0.1.0](https://github.com/huanfeng/scoop-bucket/releases/tag/wind-filemanager-v0.1.0)。首版二进制在源码历史迁移前构建，因此包内记录的提交号与公开标签的提交号不同。

### 维护者发版

1. 同步 `origin/main`，确认工作树干净，准备远端可获取的 WindUI 提交。运行 `.\scripts\bump.ps1 patch`，生成发版提交和带注释的 Git tag。也可指定 `minor`、`major` 或明确版本号。脚本会同步 `Cargo.toml`、`Cargo.lock` 和标签中的 WindUI 引用。
2. 查看标签并预览更新说明。以下以当前版本 `0.1.0` 递增一个修订号为例。说明从相邻标签之间的 `feat`、`fix` 和 `perf` 提交生成。

   ```powershell
   git show v0.1.1
   .\scripts\release-notes.ps1 -To v0.1.1
   ```

3. 确认后运行 `git push --atomic origin main v0.1.1`。也可在第 1 步使用 `.\scripts\bump.ps1 patch -Push` 一次生成并推送。
4. 正式发布要求发版仓库的 Actions 变量 `PUBLISH_TO_SCOOP=true`，以及对 `huanfeng/scoop-bucket` 有内容写权限的 `SCOOP_TOKEN`。发布任务上传 ZIP 和校验文件，从公开地址重新下载校验后更新 Scoop 清单。手动试打包只生成 Actions 产物。当前公开仓库尚未配置这两项，推送标签会完成检查和打包。
5. 发布流程失败时可重跑同一个标签的工作流，已发布的 ZIP 会被复用。若需要修改源码，请发布新版本并使用新标签。

## 参与贡献

欢迎通过 [GitHub Issues](https://github.com/huanfeng/WindFileManager/issues) 报告问题或建议功能。提交 PR 前请阅读 [贡献指南](CONTRIBUTING.md)。首次贡献需要按提示签署 [CLA](CLA.md)。WindUI 自身的问题和变更请提交到它的[独立仓库](https://github.com/huanfeng/wind-ui-rust)。

## 日志与排障

- `state/windfm.log` 记录运行日志，`state/panic.log` 保存崩溃现场。
- `state/history.log` 记录复制、移动和删除任务结果，可从「文件 → 操作历史日志」查看。
- 可用 `WINDFM_LOG=info` 或 `WINDFM_LOG=debug` 调整日志级别。`WINDFM_TRACE=1` 会记录更详细的输入事件。

提交问题时请附 WindFM 版本、Windows 版本、安装渠道和重现步骤。分享日志或截图前，请遮盖个人目录、网络共享地址和文件名。

## 项目结构

| 位置 | 职责 |
| --- | --- |
| `crates/windfm-app` | 界面、命令和会话管理 |
| `crates/windfm-core` | 文件条目、排序、选择、配置与键位 |
| `crates/windfm-vfs` / `crates/windfm-ops` | 文件系统与压缩包、后台文件操作 |
| `crates/windfm-preview` / `crates/windfm-md` / `crates/windfm-audio` | 内容预览、Markdown 渲染和音频播放 |
| `crates/windfm-shell` / `crates/windfm-elevate` | Windows Shell 集成和提权 |
| `crates/windfm-size` / `crates/windfm-update` | 目录容量、搜索和版本检查 |

设计与路线见 [设计文档](docs/DESIGN.md)。

## 许可证

WindFM 源码采用 [Mozilla Public License 2.0（MPL-2.0）](LICENSE)。官方 ZIP 按[二进制使用许可](LICENSE-BINARY.txt)发布，可免费用于个人和商业用途。第三方依赖的许可证和声明随包提供。WindUI 适用其自身的许可证。
