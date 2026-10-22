# WindFM UI 设计提案

## Source of truth
- Status: Draft；供本轮视觉方案评审，尚未作为已批准实现要求。
- Last refreshed: 2026-10-13。
- Primary product surfaces: 双栏主窗口、设置窗口。
- Evidence reviewed: 用户提供的两张截图；README.md；docs/DESIGN.md；crates/windfm-app/src/{theme,panel,settings,chrome,ui}.rs。
- 原有 docs/DESIGN.md 继续负责架构与产品边界；本文补充视觉与交互建议，不替换原文。

## Brand
- Personality: 精确、安静、紧凑的现代桌面工具。
- Trust signals: 操作对象、源与目标、标记数量、任务结果清晰可见。
- Avoid: 大面积装饰、强阴影、过大卡片、为了简洁隐藏高频操作。

## Product goals
- Goals: 双栏优先；保留键盘效率和信息密度；改善层次、字体与状态识别。
- Non-goals: 本轮不修改业务代码，不改变选择模型，不迁移 UI 框架。
- Success signals: 同窗口尺寸、同 DPI 下可见文件行数不低于现状；常用操作点击数不增加；能辨认活动栏、光标、标记及复制方向。

## Personas and jobs
- Primary personas: 频繁使用本地盘、网络共享、工程目录的熟练用户（依据截图与项目定位推断）。
- User jobs: 两目录间复制移动、多标签切换、批量标记、快速定位、压缩与预览。
- Key contexts: 长时间桌面工作、多 DPI、多文件和慢网络目录。

## Information architecture
- Primary navigation: 每栏保留独立盘符快捷条、标签、路径；默认不额外增加常驻侧边栏。
- Core routes/screens: 双栏列表、按需预览、任务队列、设置。
- Content hierarchy: 文件内容 > 当前路径与标签 > 高频命令 > 次要元数据。
- 工具栏按文件操作、视图、工具分组；原有菜单继续直接可达。
- 中缝建议仅保留复制、移动、交换、更多；完整版仍可通过配置恢复。该默认取舍待实际使用评审。

## Design principles
- Preserve density: 现代感来自对齐与层次，不以加大行距为代价。
- Separate states: 活动栏用顶边标识；光标用清晰轮廓；标记用淡底与小标识；标记且聚焦时两者叠加。
- Progressive detail: 预览、任务详情按需展开，不常驻挤压双栏。
- Tradeoffs: 默认减少文件名彩色规则的视觉干扰，但保留用户自定义规则及旧式外观选择。

## Visual language
- Color: 建议窗口 #F4F6F9，列表 #FFFFFF，分隔 #E2E7ED，正文 #202631，次要文字 #606B7A，强调 #087F8C。最终对比度需实测；强调色继续可配置。
- Typography: Windows 优先 Segoe UI 配中文无衬线回退（如 Microsoft YaHei UI）；实际字形与回退须在 windui 中验证。截图中的设置页有衬线观感，但未确认根因。
- Spacing/layout rhythm: 4px 基础节奏；主列表建议紧凑 24、标准 28、宽松 32 个逻辑像素，默认以不降低现有行数为约束。
- Shape/radius/elevation: 控件 4–6px；列表行 2–4px；主内容不使用卡片阴影。
- Motion: 简短且可关闭；不对文件行位移加装饰性动画。
- Imagery/iconography: 保留系统文件图标；工具图标统一尺寸与线宽。文件名为主要阅读对象。

## Components
- Existing components to reuse: windui segmented/text_input、现有主题 Palette、自绘 FilePanel、命令注册表、标签/盘符栏、F 键条。
- New/changed components: 工具栏分组、活动栏顶边、独立标记提示、按数值长度限定宽度的设置控件、设置搜索（新增功能提案）。
- Variants and states: normal/hover/focused/marked/marked+focused/inactive-marked/disabled；不可仅依赖颜色区分。
- Token/component ownership: theme.rs 管配色；panel.rs 管列表视觉；chrome.rs 管栏位；settings.rs 管表单布局。优先扩展既有体系。
- 文件夹未计算大小显示空白或短横，替代重复的 <DIR>；类型仍可从图标及类型列识别。
- 列宽首先保证名称与完整日期；窄栏优先收起可选扩展名列；数字右对齐，支持列宽调整。

## Accessibility
- Target standard: 以正文对比度至少 4.5:1、焦点与非文本状态至少 3:1 为验收目标，尚未完成测量。
- Keyboard/focus behavior: 保留 TC 快捷键、Tab 换栏、标记与光标独立；命令面板入口展示快捷键。
- Contrast/readability: 非活动栏不整体降透明度；选择后正文保持清晰。
- Screen-reader semantics: 自绘列表的语义暴露需单独评估，不宣称现已支持。
- Reduced motion: 无强制动画；颜色配合形状/描边/文字提示。

## Responsive behavior
- Supported devices: 桌面 Windows 优先；验证 100%、125%、150%、200% 缩放。
- Layout adaptations: 面板可拖宽；窄窗口先折叠低频工具及可选列，保持双栏；标签允许滚动。
- Touch/hover: 当前以键鼠为主；不依赖 hover 才能发现核心操作。

## Interaction states
- Loading: 慢目录显示栏内状态，旧内容需明确标记过期，禁止错认操作目标。
- Empty: 区分空目录与筛选无结果；后者给出清除筛选。
- Error: 路径栏下显示可重试错误，保留路径。
- Success: 常规操作通过任务与状态栏反馈，减少打断。
- Disabled: 禁用动作不抢眼但仍可识别原因。
- Offline/slow network: 栏内提示，可取消/重试，其他栏继续工作。

## Content voice
- Tone: 简短、具体、描述行为。
- Terminology: TC 模式中使用“光标”“标记”，避免全部称为“选中”。
- Microcopy: 单位显示在输入框旁；说明放在对应设置下。应用=写盘并留窗，保存=写盘并关窗，取消不能暗示撤销先前已应用的修改。

## Implementation constraints
- Framework: Rust + 自研 windui；保持自绘可见行与后台 I/O 架构。
- Tokens: 复用 Palette；若增语义颜色先检查 windui 支持，不引入另一套样式框架。
- Performance: 不为每个文件增加真实控件树；不在 paint 中访问磁盘/网络。
- Compatibility: 保留快捷键、可配置工具栏、独立盘符条、TC/资源管理器模式与现有应用/保存语义。
- Test/screenshot expectations: 本轮仅设计文档与概念图，无代码测试；实现时验证多标记、跨栏切换、长路径、长文件名、空/慢目录、暗色与高 DPI。像素级尺寸以实现截图为准，生成图仅表达方向。

## Open questions
- [ ] 中缝默认保留哪些命令最符合日常操作频率？设计评审后确定，不阻塞本轮提案。
- [ ] 文件名按日期/类型着色是否为重度依赖？默认视觉弱化前确认，始终保留配置。
- [ ] windui 的中文字体回退及 DPI 行为是否造成设置页字体观感？需运行时验证。

## 建议落地顺序
1. 统一字体、字号、数值输入宽度与单位；微调灰阶、分隔线、按钮权重。
2. 分离活动栏/光标/标记状态，统一工具图标；校验键盘路径与无障碍对比度。
3. 调整中缝默认命令和工具分组，加入可选密度预设。
4. 设置搜索、任务提示等新增交互独立评审，避免扩大纯视觉改造范围。
