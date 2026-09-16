# wind-filemanager 设计方案

> 基于自研跨平台 GUI 库 [windui](../../wind-ui-rust)（`wind-ui-rust`）的现代双栏文件管理器。
> 吸收 Total Commander（下称 TC）的主要优点，同时支持资源管理器式的单窗口风格。
> 本文是第一版设计，先定架构与边界，细节随里程碑推进补充。

工作名：**WindFM**（crate 前缀 `windfm-`，可改）。

---

## 1. 目标与定位

| 维度 | 取舍 |
|------|------|
| 平台 | Windows 优先，macOS 同步（windui 目前只支持这两个平台，Linux 随 windui 后续演进） |
| 心智模型 | TC 的"两个面板 + 命令 + 键盘优先"为主干；单窗口模式是同一套面板模型只显示一个面板 |
| 性能底线 | 十万文件目录列出 < 200 ms，滚动零卡顿；空闲零 CPU（继承 windui 的 retained + 脏触发） |
| 体积 | 单 exe，release 目标 < 5 MB（不含可选的压缩格式/预览器 feature） |
| 配置 | 一切可自定义项都是 TOML 文件，设置界面只是这些文件的编辑器 |

---

## 2. 需求 → 能力映射与 windui 适配性

先把每条需求落到"由谁实现"：直接用 windui 现成控件、应用层自绘 Widget、还是需要在 windui 上游补能力。

| 需求 | 实现层 | windui 现成能力 | 需自建 | 需上游补（见 §6） |
|------|--------|-----------------|--------|-------------------|
| 双栏 / 单栏 | 应用 | `row`/`col`/`weight`、多窗口 | 面板模型、可拖分栏 | 可拖拽分栏容器（`split`） |
| 快捷键 / 外部应用 | 应用 | `App::on_shortcut`、`text_input.on_submit/on_nav_key` | 命令注册表、键位表、外部工具 | `KeyEvent` 缺 Alt/Meta；F1–F12/Insert/小键盘只有平台原始码 |
| 压缩包直接操作 | 核心层 | 无 | VFS 抽象 + 压缩包 provider | — |
| 右键选中模式 | 面板 Widget | `PointerEvent.click_count`、`MouseButton::Right`、`wants_right_click` | 选择模型 | — |
| 丰富自定义 | 应用 | TOML 主题、`theme_handle` 热切换 | 配置体系 | — |
| 复制/移动/删除队列 | 核心层 | `App::channel` 跨线程消息、`progress`、`dialog_panel` | 操作引擎 + 队列 | — |
| 列自定义 | 面板 Widget | `Canvas::draw_text/measure_text/draw_image`、`CursorShape` | 列模型、表头拖拽 | — |
| Ctrl+Q 预览 | 应用 | `image_view`、`rich`、`scroll`、子窗口 | 预览器注册表、文本/十六进制 Widget | — |
| 工具栏自定义 | 应用 | `icon_button`、`image_svg`、`on_drop_files`、`tooltip` | 工具栏模型 | — |
| 地址栏 | 应用 | `text_input` 键盘通路四件套、锚定浮层 | 解析器、补全 | — |
| 常用/最近目录 | 应用 | `MenuItem::submenu`、`show_menu` | 数据与频度排序 | — |
| 空格算容量 | 核心层 | `App::channel` | 容量服务（MFT/USN、Everything IPC、并行遍历） | — |
| 插件 | 后续 | — | trait 边界先定 | — |
| 文件图标 / Shell 右键菜单 / 拖出 | 平台层 | `Image::from_rgba`、原生托盘菜单 | 图标缓存 | 原生窗口句柄暴露、原生弹出菜单、拖出（OLE / NSDragging） |

结论：**windui 的容器、状态、主题、跨线程、多窗口、菜单浮层直接可用；文件面板本体必须自绘**。理由：

1. `table_virtual` 的表头是静态行、列宽按权重、多选靠首列复选框、每行是一棵真实节点子树，与 TC 的面板语义（光标与选中分离、右键选择、像素级列宽、按名保持选中）不兼容。
2. windui 的键盘分发不冒泡，面板必须是唯一焦点节点并自己处理所有面板级按键；这与"命令系统"天然一层。
3. 自绘 Widget 用 `Canvas::cull_rect()` 只画可见行，放在 windui `scroll` 容器里，滚动条、滚轮、触摸惯性、`scroll_into_view` 全部复用，核心层零改动。

---

## 3. 总体架构

### 3.1 Cargo workspace 划分

```
wind-filemanager/
├── Cargo.toml                 # workspace
├── crates/
│   ├── windfm-core/           # 领域模型、命令、配置、键位表、选择模型  —— 不依赖 windui，可单测
│   ├── windfm-vfs/            # VFS trait + 本地文件系统 + 压缩包 provider
│   ├── windfm-ops/            # 文件操作引擎（复制/移动/删除/打包/解包）+ 队列 + 冲突策略
│   ├── windfm-size/           # 目录容量服务：MFT/USN 索引、Everything IPC、并行遍历、缓存
│   ├── windfm-shell/          # 平台集成：文件图标、驱动器、回收站、Shell 菜单、打开方式、属性
│   ├── windfm-viewer/         # 预览器注册表与各格式实现（文本/图片/十六进制/压缩包清单）
│   └── windfm-app/            # 二进制：windui 界面、自绘 FilePanel、地址栏、工具栏、队列窗
└── docs/
```

依赖方向严格单向：`app → viewer/shell/size/ops/vfs → core`。`core`/`vfs`/`ops` 全部可在无窗口环境下用 tempdir 与内存 VFS 单测，这是把 UI 和逻辑分开的最大收益。

### 3.2 线程模型

windui 的 `Signal` 是 `!Send`，只能在 UI 线程写。全部后台工作通过 **一个** `App::channel::<UiMsg>` 回到 UI 线程：

| 线程/池 | 职责 | 到 UI 的消息 |
|---------|------|-------------|
| UI 线程 | windui 事件循环、所有 Signal、paint（只读缓存，**不碰磁盘 / Shell / 网络**） | — |
| `windfm-list-N`（每栏一个常驻线程） | 读目录、排序、查卷容量；请求队列里**只读最后一次**（按住 Backspace 连跳时中间目录不读） | `Listing{pane, gen, entries, volume}` |
| `windfm-watch-N`（每栏一个） | 持有 `notify` 监视器（建监视器也在这条线程，网络盘上会卡）；事件前后沿去抖 | `DirChanged{pane}` |
| `windfm-icons` | 向 Shell 要图标（`SHGetFileInfo`，lnk / exe 按路径取要读文件、解析目标）；攒批送回 | `Icons(batch)` |
| ops 池（`windfm-ops`） | 队列里的文件操作；默认串行 | `Job(event)`，含 `Conflict{reply}` |
| size 池（`windfm-size`） | 目录容量：Everything IPC / 并行遍历 | `Job(SizeDone)` |
| index 线程（未做） | NTFS MFT 全量索引 + USN 日志增量（可选） | `IndexReady` / `IndexProgress` |

每个面板持有一个 **代际号（generation）**，后台结果带回代际号，UI 侧丢弃过期结果，解决"用户已经切走了目录，旧结果才回来"的竞争。取消用 `Arc<AtomicBool>`。

**UI 线程上的硬规则**：paint 与事件回调不做任何可能阻塞的系统调用。曾经违反过的三处
——paint 里同步 `SHGetFileInfo` 取图标（桌面 / 开始菜单满是 lnk，首屏卡一两秒）、
读完目录后在 UI 线程 `GetDiskFreeSpaceEx`、换目录时在 UI 线程建 `ReadDirectoryChangesW`
监视器（网络盘上卡数秒）——都已挪到上表对应的线程。paint 查不到图标就画通用图标，
图标到了再重绘。仍在 UI 线程同步的：启动时首屏 `load_initial`（本地路径，为的是第一帧
有内容）、目录树侧栏展开节点时 `list`、面包屑箭头的子目录列表（都是用户点一下才发生
的小目录读取）。`WINDFM_TRACE=1` 在 stderr 打印每次读目录的耗时。

冲突询问（覆盖/跳过/重命名）是"后台阻塞等待 UI 决定"：worker 发 `JobNeedsDecision` 并携带一个 `oneshot::Sender<Decision>`，UI 弹 `dialog_panel`，用户选择后回传，worker 继续。"对全部应用"记在 Job 的策略里，后续不再询问。

---

## 4. 核心领域模型（`windfm-core`）

```rust
/// 一个窗口的全部面板状态
struct Workspace {
    panes: [Pane; 2],
    layout: Layout,             // Dual { axis: Vertical | Horizontal, ratio } | Single
    active: PaneSide,           // 当前焦点面板（命令的"源"）
}

struct Pane {
    tabs: Vec<Tab>,
    current: usize,
}

struct Tab {
    location: Location,         // 当前位置（本地目录 / 压缩包内路径 / 未来的远程）
    listing: Listing,           // 已读出的条目 + 排序 + 过滤
    view: ViewId,               // 使用的列视图
    selection: Selection,       // 选中集合（按条目名）+ 光标 + 锚点
    history: History,           // 前进/后退栈
    locked: bool,               // 锁定标签（TC 的锁定标签，进入子目录开新标签）
    generation: u64,
}

/// 统一位置：provider 决定"这个路径由谁解释"
struct Location {
    provider: ProviderId,       // local | archive | (future) ftp/sftp/wfx
    root: PathBuf,              // local: 目录本身；archive: 压缩包文件路径
    inner: RelPath,             // archive 内部路径；local 为空
}

struct Entry {
    name: Name,                 // 驻留字符串，选中集合按它索引
    kind: EntryKind,            // Dir | File | Symlink | Archive(as dir) | Drive | Special
    size: Option<u64>,          // 目录未计算时 None；计算后填入并参与排序
    modified/created/accessed: Option<SystemTime>,
    attrs: Attrs,               // 平台属性位（隐藏/只读/系统/归档、unix mode）
    ext_cache: ContentCache,    // 异步列值（图标、内容列）
}

struct Selection {
    marked: HashSet<Name>,      // TC 语义：与光标独立
    cursor: usize,
    anchor: Option<usize>,      // Shift 范围选择锚
}
```

**为什么选中集合按名字而不是下标**：目录刷新、排序切换、监视器触发的增量更新都会改变下标；TC 用户习惯"刷新后选中还在"。名字在一次目录内唯一，代价可忽略。

### 4.1 命令系统

所有可触发的动作都是 `Command`，来源统一：快捷键、菜单、工具栏、地址栏 `>` 命令、右键菜单、未来插件。

```rust
enum Command {
    // 导航
    Enter, Back, Forward, Up, Root, GoTo(Location), SwapPanes, TogglePaneLayout, ...
    // 选择
    Mark, MarkAll, UnmarkAll, InvertMark, MarkByPattern, MarkSameExt, ...
    // 文件操作（进入队列）
    Copy, Move, Delete, DeletePermanent, Rename, MultiRename, MkDir, NewFile, Pack, Unpack, ...
    // 视图
    Sort(ColumnId), SetView(ViewId), QuickView, ToggleHidden, Refresh, CalcSize, CalcAllSizes, ...
    // 工具
    RunTool(ToolId), OpenTerminal, OpenWith, Properties, ...
}
```

命令有字符串 id（`copy`、`mark_all`、`view.quick`），键位表与工具栏都引用 id。另附一张 **TC `cm_` 别名表**（`cm_Copy → copy`），让 TC 用户可直接迁移键位。

### 4.2 键位表

三个内置档位，用户覆盖叠在所选档位之上：

| 档位 | 定位 | 要点 |
|------|------|------|
| `hybrid`（**默认**，已确认） | TC 的功能键 + Windows 标准操作键并存 | F3 查看、F4 编辑、F5 复制、F6 移动、F7 新建目录、F8 删除；**F2 重命名**（不是 TC 的刷新，刷新用 Ctrl+R）；Ctrl+C/X/V 剪贴板复制/剪切/粘贴（走系统剪贴板 `CF_HDROP` / `NSFilenamesPboardType`，与资源管理器互通）；Delete 删除到回收站；Ctrl+A 全选；Alt+Enter 属性 |
| `tc` | 原汁原味 TC | F2 刷新、Ctrl+C 只复制文件名等 TC 细节 |
| `explorer` | 资源管理器 | 无 F5–F8 操作键，一切按 Windows 惯例 |

```toml
# keymap.toml
profile = "hybrid"

[bindings]                      # 用户覆盖：只写需要改的
"F2"           = "rename"
"Ctrl+R"       = "refresh"
"F5"           = "copy"
"F6"           = "move"
"F7"           = "mkdir"
"F8"           = "delete"
"Delete"       = "delete"
"Shift+F8"     = "delete_permanent"
"Shift+Delete" = "delete_permanent"
"Ctrl+C"       = "clipboard.copy"
"Ctrl+X"       = "clipboard.cut"
"Ctrl+V"       = "clipboard.paste"
"Ctrl+Q"       = "view.quick"
"Alt+F1"       = "drive.left"
"Alt+F2"       = "drive.right"
"Space"        = "mark_and_calc_size"
"Insert"       = "mark_next"
"Ctrl+L"       = "addressbar.edit"
"Ctrl+D"       = "hotdirs.menu"
"Ctrl+P"       = "jump.palette"
"Ctrl+T"       = "tab.new"
"Ctrl+W"       = "tab.close"
```

剪贴板复制/粘贴与 F5/F6 走同一个操作引擎：`clipboard.paste` 读出剪贴板里的路径列表与 move/copy 标志，生成一个 `Job` 入队；两条通路只是"目标从哪来"不同（另一栏 vs 剪贴板）。

解析成 `Chord { key, mods }` → `Command` 的 map。分发路径：面板 Widget 的 `on_event` 先查表（面板级），未命中返回 `false` 交给 `App::on_shortcut`（窗口级）。地址栏等输入框有焦点时，只有窗口级键位生效，避免截胡打字。

### 4.3 外部工具

```toml
[[tool]]
id = "vscode"
title = "用 VS Code 打开"
exe = "code"
args = "%P"            # TC 兼容占位符：%P 源目录 %N 光标文件名 %S 选中文件列表 %T 目标目录 %L 列表文件
cwd = "%P"
wait = false
elevated = false
```

占位符沿用 TC 的字母，因为它是事实标准，用户可直接抄现有配置。

---

## 5. 各特性设计

### 5.1 双栏与单窗口模式

- 布局：`Element::row/col` 装两个 `PanePanel`，中间是可拖拽分隔条（需 windui 提供 `split` 容器，或先用固定权重 + 快捷键调整比例过渡）。
- 单窗口模式 = `Layout::Single`：只显示活动面板，左侧可选目录树侧栏（资源管理器习惯）。**已做**：`tree.rs` 自绘 `DirTree`，懒加载子目录，每帧比对活动栏路径自动 reveal（途经的隐藏目录不在列表里时按磁盘补进树），Alt+F10 切换，宽度与显隐随会话。此时 `copy/move` 没有"另一栏"，弹出目标选择对话框（带最近目录、书签、当前另一标签页）。
- Tab 切换活动面板；`Ctrl+U` 交换；`Ctrl+Shift+H/V` 切横/竖分栏；快捷键一键在双栏与单栏之间切换。
- 每个面板：标签栏 → 驱动器栏（可选） → 地址栏 → 表头 → 列表 → 状态行（`已选 3 / 128 个，12.4 MB / 3.2 GB`）。

### 5.2 文件面板控件 `FilePanel`（自绘 Widget，方案核心）

节点结构：

```
col
├── HeaderWidget      ← 自绘表头：列标题、排序箭头、列边界拖拽、右键列菜单
└── scroll
    └── BodyWidget    ← 自绘正文：measure 返回 (avail.w, rows × row_h)，paint 只画 cull_rect 内的行
```

两者共享同一个 `Signal<ColumnLayout>`（列序 + 像素宽度）和 `Signal<Rc<ListingSnapshot>>`（不可变快照，刷新时整体替换）。

**绘制**：每行 = 图标（`draw_image`，来自 `windfm-shell` 的图标缓存）+ 各列文本（`draw_text`，超宽用省略号，长文件名 hover 显示 tooltip）；选中行、光标行、hover 行三种底色都读主题；目录/压缩包/隐藏文件/符号链接按扩展名与类型着色（TC 的颜色规则，TOML 可配）。

**指针交互**（`on_event`，`wants_right_click() = true`）：

| 模式 | 左键 | 右键 | 拖拽 |
|------|------|------|------|
| `tc`（默认） | 移动光标；Ctrl+左键切换选中；Shift+左键范围；双击进入/打开 | 按下即切换选中；按住超过阈值（默认 500 ms，可配）弹出上下文菜单；右键拖动连续选中 | 左键拖出条目到另一面板 = 复制/移动（Shift 切换） |
| `explorer` | 单击选中并置光标；Ctrl/Shift 同 Windows | 右键选中并立即弹菜单 | 同上 |

框选（rubber band）在空白区按下左键拖动时启用。所有拖动都走 `ctx.capture()`。

**键盘**（面板有焦点时）：方向键/Home/End/PgUp/PgDn 移光标（Shift 扩展选中）；Insert 标记并下移；Space 标记 + 触发容量计算；小键盘 `+ - *` 按模式选择/反选；Backspace 上级；Enter 进入或打开；字母键触发 **快速搜索**（面板底部浮出输入框，Enter 跳转、Esc 关闭，可切换"过滤模式"只显示匹配项）；`Alt+Enter` 属性。

**性能**：正文每帧只 measure 一次总高、paint 可见行（几十行 × 几列的文字），与总行数无关；`ListingSnapshot` 是 `Rc`，切换/过滤时不复制条目。

**滚动**：光标移动后调 `ctx.scroll_by/set_scroll` 保证可见；不自绘滚动条，复用 windui 的。

### 5.3 VFS 与压缩包（`windfm-vfs`）

```rust
trait VfsProvider: Send + Sync {
    fn list(&self, loc: &Location, cancel: &Cancel) -> Result<Vec<Entry>>;
    fn open_read(&self, loc: &Location, name: &Name) -> Result<Box<dyn Read + Seek>>;
    fn open_write(&self, ...) -> Result<Box<dyn Write>>;       // 只读 provider 返回 Unsupported
    fn mkdir / remove / rename / metadata / set_attrs(...);
    fn capabilities(&self) -> Caps;                              // 可写? 支持属性? 支持流式?
    fn watch(&self, loc, tx) -> Option<Watcher>;                // 本地用 notify；压缩包无
}
```

- **本地**：Windows 用 `NtQueryDirectoryFile`/`FindFirstFileExW(FIND_FIRST_EX_LARGE_FETCH)` 一次取回名字 + 大小 + 时间 + 属性，避免逐文件 `stat`；macOS 用 `getattrlistbulk`。
- **压缩包**：进入 `.zip` 就像进入目录，`Location { provider: archive, root: "C:\a.zip", inner: "src/" }`。
  - 读：zip（`zip` crate）✅；tar 家族 ✅——`tar` 那一层是同一份代码，只换外面的解压流：
    gz `flate2`（zlib-rs 后端与 zip 共用）、bz2 `bzip2`（默认后端 `libbz2-rs-sys` 是纯 Rust 重写）、
    xz `lzma-rust2`、zst `ruzstd`；7z（`sevenz-rust2`，纯 Rust，只开 bzip2 / ppmd / deflate 解码器）✅；
    rar（`unrar`，`rar` feature 默认开，仅解包）✅。
    - **选型原则**：能用纯 Rust 就不引 C。除 rar 外全部做到了；rar 只有 unrar 的 C++ 源码一条路，
      所以单独放在可选 feature 后面，关掉它 `.rar` 就退回普通文件而不是"进得去但一进就报错"。
      MSVC 下 `unrar_sys` 的构建脚本漏声明 advapi32，`crates/windfm-vfs/build.rs` 补上这条链接库。
    - **许可证**：unrar 许可证禁止用其代码反推 RAR 压缩算法，因此 rar 这条路径永远只读，
      不会长出"创建 rar"的能力。
    - 多流：gz / bz2 / xz 都用各自的 Multi* 解码器；zstd 的 `ruzstd::StreamingDecoder` 解完一帧
      就报 EOF，直接用会把 `tar | zstd` 分批写出的后半个包**静默截断**，所以 `ZstdFrames`
      在帧边界上自己续下一帧。
  - 写：zip 原生 ✅——追加条目走 `new_append` 流式续写（`Vfs::create_with` 把修改时间与大小提示带进条目头），删除 / 重命名 / 覆盖靠**整包重写**（`raw_copy_file` 搬压缩数据不解压，临时文件替换）；tar 家族只读（无索引，读一个条目要顺序扫到它）；7z 写入要重排块与重压，排后；rar 永远不写（许可证）。只读格式的 `create` / `mkdir` / `rename` / `remove_*` 一律返回 `Unsupported` 并带上格式名（「tar.xz 包只读，不支持写入」），不静默失败。其他格式通过 **外部打包器** 配置（TC 的做法：指定 7z.exe 命令行模板），保证覆盖面。
  - 打包 Alt+F5：在目标栏建空 zip（或追加进已有 zip）后提交一个普通 Copy 任务；解包 Alt+F9：包根下各项作为源提交 Copy。两者都复用队列、进度与冲突询问。
  - 包内文件的 Enter / F3 / F4：解到 `%TEMP%/windfm/<包名>/<包内路径>` 再交给外部程序，改动不写回。
  - **包文件本身对外是普通文件**（`inside_archive` 只认包内路径）：复制 / 移动 / 删除 / 读 `x.zip` 都按文件走，只有"列它"才进入包内。曾因把包根也交给压缩包 provider（其 `metadata` 报目录），拖一个 zip 过去得到一个同名目录、移动还把源包逐条掏空。
  - 中央目录懒解析并缓存；打开/预览条目解压到临时目录，修改后回写询问（TC 同款体验）。
- **跨 provider 的复制**：操作引擎只依赖 `open_read/open_write`，本地↔压缩包、压缩包↔压缩包自然成立。
- 内存 VFS provider 作为测试替身，操作引擎的所有单测跑在它上面。

### 5.4 文件操作引擎与队列（`windfm-ops`）

```rust
struct Job {
    id: JobId,
    kind: JobKind,               // Copy | Move | Delete{to_trash} | Pack | Unpack | CalcSize
    sources: Vec<(Location, Name)>,
    dest: Option<Location>,
    policy: Policy,              // 冲突: Ask | Overwrite | Skip | Rename | OverwriteOlder | OverwriteLarger …
    options: Options,            // 保留属性/时间、跟随符号链接、校验（复制后比对哈希）、只复制新文件
    state: Queued | Scanning | Running{done_bytes,total_bytes,current} | Paused | NeedsDecision | Done | Failed
}
```

- **两阶段**：先扫描（统计文件数与字节，供进度与"磁盘空间不足"预检），再执行。
- **执行路径**：同卷移动 = `rename`；本地复制优先走系统快路径（Windows `CopyFileExW` 带进度回调、保留 ADS 与属性；macOS `copyfile` / APFS `clonefile`），其他情况用 1–4 MB 分块 `Read/Write` 汇报进度。
- **队列语义**：默认所有操作进入队列串行执行（TC 的 F2 后台传输管理器，改为默认）；同一物理卷上串行、不同卷可并行（可配）。支持暂停/继续/取消/调整顺序/失败重试。
- **删除**：默认进回收站（`trash` crate），Shift+F8 永久删除；压缩包内删除 = 重写包。
- **UI**：窗口底部一条队列状态条（当前任务 + 进度 + 展开按钮）；`Ctrl+Shift+Q`/点击展开独立队列窗口（`ctx.open_window` 单例窗）。冲突询问出现在队列窗内（不弹模态遮盖主窗）。
- 操作日志：每个任务的错误列表可查看、可重试、可导出。

### 5.5 列与视图自定义

```rust
struct ColumnDef {
    id: ColumnId,            // "name" "ext" "size" "modified" "created" "attrs" "type" "owner" | "content:<provider>.<field>"
    title: String,
    align: Left | Right,
    default_width: u16,
    sort: Option<SortFn>,
    source: Sync(fn(&Entry) -> Cell) | Async(ContentProvider),   // 异步列由 content 池填充并缓存
}

struct View {
    name: String,
    columns: Vec<(ColumnId, width_px | Fill)>,   // 名称列一般 Fill
    sort: (ColumnId, Order),
    dir_sort: DirsFirst | Mixed,
    auto_switch: Vec<Rule>,     // 按路径/文件类型占比自动切视图，TC 的"自定义列视图规则"
}
```

- 表头交互：拖边界改宽、拖标题换序、点击排序（三态）、右键弹出列开关菜单。
- 内置内容列：图片尺寸、音频时长/标签、文件哈希、行数、编码；都是 `ContentProvider` trait 实现，与未来 WDX 插件同一接口。
- 计算过的目录容量写回 `Entry.size` 并参与按大小排序（TC 行为）。

### 5.6 预览（Ctrl+Q 与 Lister）

```rust
trait Viewer {
    fn accepts(&self, probe: &Probe) -> Score;          // 按扩展名 + magic bytes 打分
    fn load(&self, src: Box<dyn Read + Seek>, cancel: &Cancel) -> Result<ViewerState>;   // content 池
    fn build(&self, state: &ViewerState) -> Element;     // UI 线程
}
```

- **宿主位置可选**：`OtherPane`（TC 的 Ctrl+Q：另一栏变成预览）、`SamePane(Below | Right)`（本栏内分割，你要求的更灵活方式）、`Window`（F3 独立 Lister 窗）、`Popup`（Space 长按快速预览，macOS 风格）。
- 跟随光标，150 ms 防抖，切换时取消上一次加载。
- 内置预览器：文本（`chardetng` 编码探测、大文件按行虚拟渲染、可选 `syntect` 语法高亮）、图片（`image` + windui SVG，缩放/适配）、十六进制、压缩包清单、目录摘要（文件数/大小/类型分布）、Markdown（windui `rich`）。PDF/音视频排后（可选 feature 或外部程序）。

### 5.7 工具栏自定义

```toml
# toolbar.toml
[[item]]
kind = "command"
cmd = "back"
icon = "arrow-left"
tooltip = "后退"

[[item]]
kind = "separator"

[[item]]
kind = "tool"
tool = "vscode"
icon = "vscode.svg"

[[item]]
kind = "menu"
title = "打包"
items = ["pack.zip", "pack.7z"]
```

- 图标来源：内置 SVG 图标集（windui `image_svg` 单色着色，跟随主题）、用户 SVG/PNG、从 exe 提取（Windows）。
- 支持把文件拖放到工具按钮上 = 用该工具打开这些文件（TC 特性，靠 `on_drop_files`，内部拖拽需 windui 拖出能力）。
- 允许多条工具栏（主工具栏 + 每面板驱动器栏）；编辑对话框排在 M2，TOML 先行。

### 5.8 地址栏与命令行

三种状态共用一个控件区域：

1. **面包屑**（默认）：可点击的路径段，点段末尾小箭头弹兄弟目录列表；点击空白进入编辑。
2. **编辑**（Ctrl+L）：`text_input` + `autofocus_select_all` + `on_submit` + `on_nav_key` 驱动补全浮层。输入语法：
   - 路径：绝对/相对、`..`、`~`、环境变量 `%APPDATA%` / `$HOME`、UNC、`C:\a.zip\src`
   - `>copy` / `>mkdir foo`：执行内部命令
   - `:name`：跳转常用目录（模糊匹配）
   - `*.rs`：设置当前面板过滤器
   - 其他文本：作为 shell 命令在当前目录执行（等价于 TC 底部命令行）
3. **底部命令行**（可选开启，TC 风格常驻）：输出流到内置终端面板或外部终端。

### 5.9 常用目录与历史

- `hotdirs.toml`：支持分组（子菜单）、目标可带另一栏路径（TC 的"同时设置右栏"）。Ctrl+D 弹菜单，首项"添加当前目录"。
- 每标签页历史栈：Alt+←/→；Alt+↓ 下拉列表。
- 全局最近目录：按 frecency（频率 × 时间衰减）排序，持久化到 `state/recent.json`。
- `Ctrl+P` 快速跳转面板：模糊匹配 常用目录 + 最近目录 + 已开标签 + 驱动器 + 已建索引的目录名（有 MFT 索引时可达 Everything 级的即时目录搜索）。

### 5.10 目录容量计算（`windfm-size`）

Everything 的技术本质是两件事：**直接读 NTFS 主文件表（MFT）建全卷索引** + **跟随 USN 变更日志增量更新**。做到这一点后，任何目录的容量都是内存里一次子树求和，毫秒级。设计为策略链，自动选最优可用者：

| 策略 | 平台 | 前提 | 速度 | 说明 |
|------|------|------|------|------|
| `MftIndex` | Windows NTFS | 以管理员运行（打开 `\\.\C:` 卷句柄） | 首次建索引约 1–3 s/百万文件，此后瞬时 | `FSCTL_ENUM_USN_DATA` 枚举 + 原始 MFT 记录解析取大小（USN 枚举不含大小）；`FSCTL_READ_USN_JOURNAL` 增量。内存约 60–100 B/文件。附带收益：Everything 级即时文件搜索 |
| `EverythingIpc` | Windows | Everything 正在运行 | 大目录几十 ms | 通过 Everything 的 IPC（`WM_COPYDATA` 查询协议，或 SDK dll）请求 `path:` 前缀下所有文件的大小求和；非管理员即可用，零成本借力 |
| `FastWalk` | 全平台 | 无 | 受磁盘限制 | Windows `NtQueryDirectoryFile` 大缓冲枚举、macOS `getattrlistbulk`，`rayon` 并行子树；结果缓存并由 `notify` 监视失效 |

- Space 触发当前光标目录；`Alt+Shift+Enter` 计算所有子目录；结果写回列表、标记已计算。
- `MftIndex` 作为可选组件（配置开关 + 提权提示），M3 实现；`FastWalk` 是 M2 必备底座；`EverythingIpc` 成本极低，与 FastWalk 同期。
- **进展（2026-09-05）**：`windfm-size` crate 已有 `EverythingIpc`（`WM_COPYDATA` QUERY2W，只请求 SIZE 字段，1.4 / 1.5a 两个窗口类名都认）与 `FastWalk`（共享目录栈的 N 线程遍历）+ 45 s 缓存；引擎经 `SizeProvider` trait 接入，压缩包内退回 vfs 遍历。真机对比：`~/.cargo/registry` 5 万文件，Everything 0.5 s，并行遍历 2.3 s，结果一致。`MftIndex` 需管理员权限打开卷句柄，本机开发会话未提权，留待提权后实现与验证。
- **进展（2026-09-05）**：`windfm-size` crate 已有 `EverythingIpc`（`WM_COPYDATA` QUERY2W，只请求 SIZE 字段，1.4 / 1.5a 两个窗口类名都认）与 `FastWalk`（共享目录栈的 N 线程遍历）+ 45 s 缓存；引擎经 `SizeProvider` trait 接入，压缩包内退回 vfs 遍历。真机对比：`~/.cargo/registry` 5 万文件，Everything 0.5 s，并行遍历 2.3 s，结果一致。`MftIndex` 需管理员权限打开卷句柄，本机开发会话未提权，留待提权后实现与验证。
- macOS 没有 MFT 等价物，走 `FastWalk` + 缓存（APFS 的目录统计需 `getattrlist` 的 `ATTR_DIR_ALLOCSIZE`，只对开启了目录统计的卷有效，作为加速项试探）。

### 5.11 配置体系

```
<config_dir>/windfm/            # Windows: %APPDATA%\windfm；macOS: ~/Library/Application Support/windfm
├── config.toml                 # 通用选项（选择模式、显示隐藏、确认策略、队列并行度、预览位置……）
├── keymap.toml
├── toolbar.toml
├── views.toml                  # 列视图与自动切换规则
├── hotdirs.toml
├── tools.toml                  # 外部工具
├── colors.toml                 # 文件类型着色规则
├── theme.toml                  # windui 主题（部分覆盖）
└── state/                      # 非用户编辑：会话（打开的标签、面板路径、列宽）、最近目录、窗口几何
```

- 分层：内置默认 → 用户文件 → 命令行覆盖；用 `serde(default)` 保证缺项可用。
- **便携模式**：exe 旁存在 `portable` 标记文件时，配置目录就是 exe 目录（与 wind-portable 的思路一致）。
- 文件热加载：`notify` 监视配置目录，改 TOML 即生效（主题走 `theme_handle().set`）。
- 设置界面（M3）是这些文件的表单视图，不引入第二套真相。

### 5.12 平台集成（`windfm-shell`）

| 能力 | Windows | macOS |
|------|---------|-------|
| 文件图标 | `SHGetFileInfo` 按扩展名缓存；exe/lnk/ico 按文件；HICON → RGBA → `Image::from_rgba` | `NSWorkspace.icon(forFile:)` |
| 缩略图 | `IShellItemImageFactory`（content 池） | `QLThumbnailGenerator` |
| 驱动器/卷 | `GetLogicalDrives` + 卷标/容量 + 类型；`WM_DEVICECHANGE` 热插拔 | `/Volumes` + `NSWorkspace` 挂载通知 |
| 回收站 | `trash` crate（`IFileOperation`） | `trash` crate |
| Shell 右键菜单 | `IContextMenu` → 需要窗口句柄弹 `TrackPopupMenu`；作为面板自绘菜单的"更多…"子项或整体替换（可配） | Finder Services 菜单 |
| 打开方式/属性 | `ShellExecuteEx` `openas` / `properties` | `NSWorkspace` |
| 拖出到外部程序 | OLE `DoDragDrop` | `NSDraggingSession` |

后三项依赖 windui 暴露原生窗口句柄或提供对应 API（§6）。

### 5.13 插件机制（后续增强）

Rust 做动态插件确有不便，因此现在只做两件事，把成本推迟但不堵死路：

1. **先把 trait 边界定成插件形状**：`VfsProvider`（对应 TC 的 WFX 文件系统插件）、`Packer`（WCX 打包插件）、`ContentProvider`（WDX 内容列插件）、`Viewer`（WLX 查看器插件）。内置实现与未来插件走同一接口。
2. **两条落地路线，后续选一或并行**：
   - **WASM 插件**（推荐主线）：`wasmtime` + 组件模型/WIT 或 `extism`，沙箱化、跨平台、任何语言可写；适合 WDX/WCX/Viewer 这类纯数据处理。
   - **TC 插件桥**（Windows 专属加分项）：WCX/WDX/WFX 是文档化的 C ABI DLL，`libloading` 即可加载，直接复用 TC 二十年的插件生态；WLX 依赖 HWND 子窗口，需要 windui 提供子 HWND 宿主，暂不纳入。

外部工具 + 命令行 + 地址栏命令已能覆盖大多数"脚本式扩展"需求，插件的优先级因此可以放低。

---

## 6. 需要在 windui 上游补的能力

按对本项目的阻塞程度排序（M0 必需 → 后续）：

| 优先级 | 能力 | 现状 | 建议 |
|--------|------|------|------|
| M0 | `KeyEvent` 缺 `alt`/`meta` | 只有 `shift`/`ctrl`；热键的 `Mods` 已有四个修饰 | `KeyEvent` 改为携带 `mods: Mods`，与热键统一 |
| M0 | F1–F12 / Insert / 小键盘 `+ - *` / Apps 键 | 落进 `Key::Other(vk)`，是平台原始码，两平台不一致 | `Key` 增加 `F(u8)`、`Insert`、`NumpadAdd/Subtract/Multiply/Divide`、`ContextMenu`，两平台映射表 + 互逆测试 |
| M0 | 可拖拽分栏容器 | 无；`weight` 在构建期固定 | `Element::split(a, b, ratio: Signal<f32>)` 带拖拽把手，或允许 `weight_signal` |
| M1 | 原生窗口句柄暴露 | `EventCtx` 无 | `ctx.native_handle()`（HWND / NSView），供 Shell 菜单、缩略图、拖出使用 |
| M2 | 拖出（本应用 → 外部 / 面板 → 面板） | 只有 `on_drop_files` 接收 | `ctx.begin_drag(paths, effect)`；内部拖拽先用 capture + 顶层浮层实现。**面板 → 面板已做**：正文按下捕获指针，落点用 `Tree::abs_bounds` 读两栏滚动容器的窗口矩形；外部 → 面板用 `on_drop_files`；**拖出已做**：指针出窗即 `ctx.defer_blocking(platform::drag_files)`（windui 上游新增，OLE `DoDragDrop` + CF_HDROP）。待上游：`on_drop_files` 带落点坐标（好落到目录行上）；macOS 拖出 |
| M2 | 原生弹出菜单（HMENU / NSMenu） | 托盘已有原生右键菜单 | **已绕开**：windui 只新增 `platform::native_window_handle()`，`windfm-shell::show_shell_menu` 自己建 HMENU + `IContextMenu` + `TrackPopupMenuEx`（`defer_blocking` 里弹，子类化窗口转发 `WM_INITMENUPOPUP` 等给 `IContextMenu3` 以填"发送到"子菜单）；选中的自定义项记进 `pending_ui`，下一帧 `on_update` 拿 ctx 执行 |
| M3 | 子 HWND/NSView 宿主 | 无 | 仅 WLX 桥与嵌入式终端需要，可长期不做 |

以上都是缝合层的小改动，控件层与核心层不动；可作为 windui 0.16 的一组 issue 一起提。

---

## 7. 实施路线

| 里程碑 | 内容 | 验收 |
|--------|------|------|
| **M0 骨架** | workspace 与配置体系；windui 上游三项 M0 能力；`FilePanel` 自绘（列、排序、光标、两种选择模式、快速搜索、图标）；双栏 + 标签页；地址栏（面包屑/编辑/路径语法）；键位表与 hybrid/tc/explorer 三档；驱动器切换 | 十万文件目录流畅滚动；`--screenshot --key/--click` 回归截图 |
| **M1 操作** | 操作引擎 + 队列 + 进度 + 冲突策略；删除到回收站；重命名/新建；F3/F4 外部工具；常用目录/历史/跳转面板；文件系统监视自动刷新 | 内存 VFS 上的引擎单测全绿；跨卷复制 10 GB 进度准确、可暂停取消 |
| **M2 增强** | 压缩包 VFS（zip/tar/7z 读，zip 写，外部打包器）；列视图自定义与内容列；工具栏 TOML；预览（文本/图片/十六进制/清单，四种宿主位置）；容量计算 `FastWalk` + `EverythingIpc`；单窗口模式 + 树侧栏；拖拽 | 进入 zip 内复制文件到本地；Ctrl+Q 与本栏内预览切换 |
| **M3 打磨** | Shell 集成（右键菜单、缩略图、打开方式、属性）；`MftIndex` 与即时搜索；多重重命名；设置界面；主题与着色规则；会话恢复 | 管理员模式下 Space 算容量瞬时完成 |

**进展（2026-09-15，v0.2 外壳现代化）**：2026-09-14 硬盘损坏丢失了工作区，源码从会话记录
回放恢复（见 README「恢复」小节），自此仓库托管在 GitHub 私有仓库并每阶段推送。恢复后按
"功能不变、观感现代、路径高效"重做外壳：

- 工具栏：内嵌 SVG 线性图标（`windfm-app/src/svg_icons.rs`，Lucide 命名，模板着色随主题），
  `toolbar.toml` 的 `icon` 字段可指定 / 关闭；隐藏文件、预览、单栏、目录树四个开关开着时
  图标与淡底用强调色（工具栏是 `host_signal` 整条建的，`AppCtx::refresh_chrome` 重设一次
  配置信号即重建）。
- 驱动器栏、标签条改为自绘（`chrome.rs`）：圆角芯片、当前项高亮、按卷类型的图标、窄窗自动
  收起卷标；标签中键关闭。功能键栏是 `clickable()` 容器 + 键名徽标。
- 面板：表头透明 + 悬停淡底 + 画出来的排序箭头；行高亮是缩进 3 px 的圆角胶囊，斑马纹可关；
  面板本体是圆角表面卡片（Divider 边），活动栏的地址栏描强调色边。
- 主题：`config.toml` 新增 `theme`（system / light / dark）、`accent`（#RRGGBB）、`zebra`、
  `show_drive_bar`、`show_fkey_bar`；`theme.rs` 从配置派生 windui 主题（只改强调色三槽与
  `on_accent`），`AppCtx::theme` 持宿主 `ThemeHandle`，设置保存即热切换。
- 效率：`natural_cmp` 改为字节下标切片、零分配（十万条目目录排序少掉上百万次 String 分配）；
  release 档 `opt-level = 3` + fat LTO（原 `z`）；预览正文改逐行 label 并把宿主换成
  `host_signal`（`list_signal` 是滚动容器，正文 `fill` 塌成 0 高的老坑）。
- 回放丢掉的 `config_dir()` 环境变量分支已补回：截图与测试不再碰用户真实配置目录。
- 自绘标题栏（`titlebar = "integrated"`，默认）：`App::frameless()` + `ui::title_bar`——应用图标、
  菜单栏、拖动区、最小化 / 最大化 / 关闭合成一行 34 px。`window_drag()` 只挂在图标与中间空白上，
  **不挂整行**：拖动裁决取父链上最近的声明，菜单栏控件不可聚焦，整行挂上会把点菜单标题判成拖窗。
  行布局里菜单栏的 Match 宽降级为 Wrap，右侧才留得出拖动区。任务栏图标由 `svg_icons::BRAND_SVG`
  按尺寸现光栅（`IconSource::sized`）。`titlebar = "system"` 回到系统标题栏 + 独立菜单栏行。
| **M4 插件** | WASM 插件宿主；Windows 上 WCX/WDX 桥 | 加载一个第三方 WDX 显示内容列 |

---

## 7.1 v0.3 路线（2026-09-15 起，按用户反馈与 TC 定制版分析定）

用户 2026-09-15 的反馈原文要点：右键菜单不该在有空间时滚动；对话框图标是空的；标签栏要完善；
功能 / 右键菜单 / 工具栏要用"指令"描述、全面可定制、可做命令面板、快捷键几乎全可自定义；
配置文件按规则拆分聚合；打包时目标被判"不是目录"；TC 双栏中间的功能快捷栏；大任务要有队列
面板、取消要确认；分栏提示条太粗。另附 `docs/research/tc-config-analysis.md`（用户当前 TC
定制版的配置分析），从中择优。

| 状态 | 项 | 说明 |
|------|----|------|
| ✅ | 右键 / 下拉菜单只在放不下时滚动 | windui 上游：`build_level` 的 max_h 改为窗口高度 |
| ✅ | 分隔条激活态 2 px | windui 上游 `split.rs` |
| ✅ | 对话框 / 设置 / 队列 / 面板窗口都带应用图标 | `Window::icon(svg_icons::window_icon())` |
| ✅ | 打包目标被判"不是目录" | `submit_transfer` 放行存在的压缩包文件 |
| ✅ | 任务队列窗口 + 取消确认 | `JobRow` / `submit_job` / `ui::open_queue`；确认框按钮文字随类型 |
| ✅ | 双栏之间竖向快捷栏 | `toolbar.toml [[vertical]]`，`show_vbar` |
| ✅ | 标签条完善 | 始终显示、右键菜单、锁定（TC 语义）、拖拽换序、复制 / 关闭其他、中键关闭 |
| ✅ | 命令面板 Ctrl+Shift+P | `palette.rs`：命令 + 工具 + 常用目录，显示快捷键 |
| ✅ | 配置拆分与聚合 | `config.toml` + `tools.toml`（`[[tools]]` 追加）+ `config.d/*.toml`（字典序覆盖，表递归合并）；`hotdirs.toml` / `toolbar.toml` / `keymap.toml` / `colors.toml` 各自独立 |
| ⏳ | 快捷键全可定制 | 键位表已覆盖全部 `Command` 与 `tool:<id>`，命令面板显示当前绑定；待补：设置里的键位页、冲突提示 |
| ✅ | TC 分析高优先级（已做） | 橡皮筋框选；`colors.toml` 着色规则；Ctrl+0 同步另一栏、F12 设置、Alt+8 五五分；Ctrl+Shift+D 复制目录路径（文件名 / 完整路径原有）；常用目录预置系统已知文件夹；Shift+←→ 循环驱动器；Ctrl+Shift+T 重开标签；竖向栏补"属性" |
| ✅ | TC 分析第二批（2026-09-15） | 搜索文件 Alt+F7 / Ctrl+F（`search.rs`，Everything IPC 带路径的 LIST2 → 遍历回退）；快速搜索"自动过滤"（Ctrl+S / `quick_search_filter`，`PaneState::all_entries`）；Alt+数字切界面元素；复制目录保留目录修改时间（`copy_tree` 尾部自底向上补，`LocalVfs::set_modified` 目录句柄带 BACKUP_SEMANTICS）；解包多包各建子目录；F10 内容比较（`windfm_ops::compare` + `compare_tool`）；F2 只选主名（windui `select_range`）；操作历史 `state/history.log` |
| ⏳ | TC 分析待做 | 按目录自动切换列视图（TC [ViewModes]）；ISO 只读 VFS；zip 保留 unix 权限位；设置里的键位编辑器与冲突提示 |
| 💤 | 多级工具栏、FTP、分卷 / 编解码 | 低优先级，仅记录 |

**指令化原则**（用户 2026-09-15 定）：一切可触发的功能都是带稳定 id 的 `Command`（`command.rs`
的 `commands!` 宏，含 TC `cm_*` 别名）；菜单栏、右键菜单、工具栏、竖向栏、功能键栏、键位表、
命令面板全部只引用 id，不各自实现动作。外部工具是 `tool:<id>`，与命令同等地位可绑键 / 进工具栏 /
进面板。后续加功能先加 `Command`，再决定它出现在哪。

## 8. 决策记录

已确认（2026-09-05）：

1. **默认键位档为 `hybrid`**：TC 功能键（F3–F8）+ F2 重命名 + Ctrl+C/X/V 标准剪贴板操作并存；`tc`、`explorer` 两档可切换。
2. **队列默认串行、所有操作默认入队**，而不是 TC 那样默认前台执行、按 F2 才入队。
3. **`MftIndex` 作为可选开关**：默认用 `FastWalk` + `EverythingIpc`，用户在设置里开启后提示提权。
4. **项目命名 `WindFM` / `windfm-*`**。

仍为默认假设（未单独确认，有异议随时改）：

5. 平台范围：Windows + macOS，Linux 随 windui。
6. 删除默认进回收站。
7. 压缩包写入 M2 只做 zip 原生，其余靠外部打包器；rar 只读且作为可选 feature。
8. 插件路线优先 WASM，TC 插件桥作为 Windows 加分项。
