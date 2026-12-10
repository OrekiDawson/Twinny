# Twinny 开发规范

本文件是 Twinny 所有开发入口的**核心约束与专题导航**。工作开始先读取本文件及 [当前任务书](docs/tasks/2026-12-04-twinny-native-delivery.md)，再按改动范围读取对应专题。**专题规则具有约束力，不因未自动加载而失效**；不要求每次无差别读取所有专题，相关事项必须按需加载。

## 不可削弱的核心约束

- **架构与产品参考**：编程工作台优先参考本机正式版 Codex Desktop，个人助理优先考察 WorkBuddy，Rust 后端和运行时管理参考 CodexMonitor，共享 Web 前端及宿主生命周期参考 DeepSeek Harness。官方 Codex 源码和 App Server 协议定义执行及会话语义。各入口复用 `twinny-core`，以 MD3 和平台原生交互统一 Twinny 产品语言。按 [参考基线](docs/architecture/twinny.md#前后端参考基线) 核查上游版本、许可及适用实现。
- **聊天消息翻译**：在常规消息操作中提供按需内置翻译。界面语言为默认目标，可修改。复用授权模型及实际可用的 Google 免费翻译路径。原文及会话记录保持原样，译文与模型上下文隔离，共享 Rust 核心负责流式、去重、错误及权限。详见 [消息翻译](docs/acceptance/platform-matrix.md#聊天消息翻译)。

- **生产架构**：Rust/Tokio 是唯一目标生产业务核心，官方 Codex CLI/App Server/协议为唯一执行语义基准。采用原子迁移和同 PR 删除退役 TS/Node 业务；不得重新实现官方 Agent/Goal/审批核心，或恢复已退役后端。前端与必要 CI 基础设施允许 TypeScript/Node/Python，Android 原生客户端使用 Kotlin。
- **范围与阶段**：宿主 Windows、Linux、macOS；入口 CLI、TUI、GUI、Web、飞书、微信、Android。Windows 日常可用 Alpha 是 P0；后续全平台目标不削减、不伪造完成。不得借文档调整修改 AD MOD 业务或抢占其会话。
- **Desktop 故障归因与证据**：区分历史报告、脱敏原始证据、可复现事实和推断。对照官方 Codex Desktop 直连及 Twinny 桥接入口，核查 Desktop/App Server、Provider、网络及 Twinny 的责任；证据不足时保持待归因。仅将证实的官方缺陷报告 OpenAI；修复已证实的 Twinny 协议调用、状态同步或事件处理缺陷，并在交付前通过相应的回归测试。Twinny 的兼容性回归按任务书验收，不随历史故障的归因变化。禁止修改官方内部状态、伪造 Turn、维护私有 Codex 补丁、替代官方调度器或盲目重试未知副作用。
- **AI 开发与独立审查工作台**：Windows Alpha P0 提供三栏工作台：左侧项目、会话及执行流，中间消息输入、轮次结果核验、目标、进度、测试、Diff 与交付，右侧 Kody 独立审查。面向非程序员以自然语言说明风险、影响和修复进度，保留原始证据、文件行号、PR 与 HEAD SHA。Kody 状态只能来自真实审查事件，执行 Agent 不得自行标记审查通过；新提交使旧 HEAD 的结论过期；核对新 HEAD 的独立审查状态，按 CI 与发行规则在确需常规审查且没有有效结果或自动审查等待时补审。自动修复须使用原生受控执行与授权，失败/阻塞如实呈现，严禁自动合并绕过 CI、Kody、Socket 与分支保护。P0 先完成最小真实闭环，后续入口与平台路线不削减。 小狗素材、首次对外分发前的许可核验、默认关闭的品牌和动画开关及真实事件驱动的状态呈现见 [Kody 审查面板视觉](docs/acceptance/platform-matrix.md#kody-审查面板视觉)。
- **GUI 原型与真实可用性分界**：桌面三栏可视原型、版本号、测试会话或演示数据不等于已打通 Codex、Kody 或发布链路；必须分别标注“界面可见/真实接口已接通/测试已通过/Windows 普通用户已验收”。会话与 Turn 终态未知时先查询并核验结果，查询仍无法确认时阻止受影响会话手动或自动发送新的执行请求，保留只读核验和安全中断；确认原轮次终态后按实际状态恢复发送；状态未知、Kody 数据不可用、发布未评估均应明确呈现，且不得变成“通过”或“可发布”。真实会话、审批、恢复、审查和交付链路与产品化重构并行推进，分别保留真实可追溯证据。
- **P0 GUI 产品质量**：Windows Alpha 交付的核心路径同时通过真实功能和 [产品界面验收](docs/acceptance/platform-matrix.md#p0-产品界面验收)。产品级 GUI 重构与真实执行链路同为 P0。首页以自然语言输入为主，项目配置按需展开。统一侧栏、聊天、个人助理、设置和 Kody 的信息架构，按实际能力整合工具及成果。实地考察 Codex Desktop、WorkBuddy、DeepSeek Harness 及成熟国产 AI Agent 工作台。以品牌种子 `#0078D4` 派生深浅主题，复用 MD3 令牌及 Material Symbols Rounded。先验收深色，再验收浅色和系统主题。实际启动、截图、复核并修正，确认工作台、设置、执行和审查的完整状态。构建或组件存在只提供辅助证据。按 [GUI 独立审查](docs/acceptance/platform-matrix.md#gui-独立审查) 使用 Twinny 仓库已启用的「Twinny UI/UX 产品质量审查」规则，以 main 为基线，使用 GitHub PR 的 Kody 自动审查及 Balanced 独立复审，审查结果在 PR 可见。
- **统一设置中心**：现有及新增设置页面遵循统一 MD3 交互，所有可修改项提供独立恢复默认入口，组合设置另提供整组入口，继承型设置可清除当前作用域的显式覆盖。Windows 首版验收已交付的可修改项。GUI、CLI、TUI、Web 等入口共享 Rust 配置核心；分组、恢复、数据保护与三平台要求见 [统一设置中心](docs/acceptance/platform-matrix.md#统一设置中心)。
- **跨平台 GUI 设计**：所有自有 GUI 必须按实际平台及输入方式设计操作文案、布局和交互。Windows 桌面菜单可用「…」标明后续操作，Linux、macOS 使用完整语义名称，Android 采用简洁明确、触控优先的 MD3 移动端设计，Web 按实际布局适配。全部现有及新增界面使用专业、自然的产品文案，控件已表达的状态不在文案重复；统一设置按可读单位和合理精度显示。共享核心、配置、设计令牌及本地化资源，分平台验收已支持功能。完整要求见 [跨平台 GUI 设计](docs/acceptance/platform-matrix.md#跨平台-gui-设计)。
- **设置窗口与主题**：桌面设置使用 Tauri 独立单实例非模态窗口，Android 使用独立全屏页，Web 使用独立设置路由。所有窗口共享持久化主题及设置，默认跟随系统，无法判断时使用深色。启动先应用主题再显示窗口。详见 [设置窗口与主题](docs/acceptance/platform-matrix.md#设置容器与主题同步)。
- **初版语言与排版**：只交付简体中文及英语界面，默认跟随系统，其他界面语言用英语。语言偏好可即时切换并持久化。自有 GUI 共用 MiSans Variable、地区字形与 MD3 Typography 令牌，MiSans L3 覆盖生僻汉字，Noto Sans CJK 兜底，JetBrains Mono 用于代码与终端。原生系统控件沿用原生字体。详见 [语言与字体](docs/acceptance/platform-matrix.md#语言与字体) 及 [字体资源规范](docs/policies/gui-fonts.md)。
- **通用功能图标**：现有及新增 GUI 优先复用 Google 官方 Material Symbols Rounded，按需裁剪并随产品本地分发。通过共享语义组件统一大小、颜色、字重及选中状态。保留产品、供应商、Kody 品牌和系统原生图标。详见 [图标体系](docs/acceptance/platform-matrix.md#图标体系)。
- **统一品牌**：Twinny 产品标识、双语 README 和各端发行资源以 `configs/logo.png` 的已确认蓝色星光方块为唯一母版。默认品牌种子为 `#0078D4`，用官方 Material Color Utilities 生成共享 HCT 色调及深浅语义色。图标从同一来源可重复生成并本地分发，保留原设计、比例及品牌归属。详见 [品牌及发行图标](docs/acceptance/platform-matrix.md#品牌及发行图标)。
- **设置中心信息架构**：使用面向用户的一级名称。模型选择、推理强度、模型供应商、API 与翻译模型归入「模型」（Models）。供应商预设用于添加供应商，重试归入「高级」（Advanced）。常用操作优先，高级连接参数和协议选项按需展开，按真实能力呈现。
- **P0 用户级单实例**：每个操作系统用户仅运行一个 Twinny 主应用及一套后台宿主。安装版、便携版、不同版本与不同配置域共享实例身份。重复启动经当前用户授权范围内的本地 IPC 转交参数并恢复主窗口。独立设置、多项目、多会话、多任务及各接入端继续可用。详见 [实例与后台服务](docs/architecture/twinny.md#用户级单实例与后台服务)。
- **P0 系统托盘与应用生命周期**：桌面随启动提供原生托盘。关闭界面不停止共享后台和任务。托盘提供恢复、聊天、个人助理、设置、运行任务和显式退出。Linux 无托盘环境须有等效恢复与退出入口。按 [应用生命周期](docs/architecture/twinny.md#系统托盘与退出) 验收任务保留、持久化、进程回收及单实例交接。
- **按键文案与原生菜单**：共享按键格式化与菜单命令。Windows、Linux 使用英文键名和「 + 」分隔，macOS 使用原生符号及 Tauri 系统全局菜单栏。保持现有绑定、权限与配置语义，遵守 [按键与菜单规范](docs/acceptance/platform-matrix.md#按键名称快捷键与原生菜单)。
- **P0 产品术语**：新增或修改任何用户界面先按本机正式版 Codex Desktop 双语界面及官方资源、OpenAI 产品文档、官方协议、Twinny 扩展命名的顺序核对 [统一术语表](docs/terminology.md)，区分聊天、会话、轮次、目标与任务。界面和用户文档采用已核实的术语。
- **打开项目与权限**：选择有效工作目录后直接加载项目及已有聊天。Twinny 禁止增设文件夹信任确认或白名单。打开目录与执行权限独立，沿用沙箱、审批及官方运行时信任机制，禁止自动改写信任、启动项目脚本或批准 Hooks。详见 [项目打开](docs/acceptance/platform-matrix.md#打开项目与工作目录)。
- **个人助理**：独立于项目开发的本地优先入口，复用 Rust 核心和官方 Codex。首次使用创建持久工作目录，由 Rust 解析 Twinny 路径覆盖。GitHub 备份默认关闭，用户选择范围和专用私有仓库后才通过 GitHub API 备份和恢复。Windows 七天高可用交付将个人助理运行时权限列为 P0。默认在当前系统用户权限内完整访问，Rust 按助理会话管理实际沙箱与审批，支持用户主动降权。完整访问不授予具体高风险操作权限，不扩大备份范围。工作区、权限、备份及适配规则见 [个人助理](docs/architecture/twinny.md#个人助理与-github-备份)。
- **新建会话与项目目录**：普通会话可直接新建。默认从系统 Documents 下的 Codex 目录分配独立项目目录，允许选用已有项目、自定义名称及位置。个人助理继续独立使用其持久工作目录与数据范围。详见 [会话与项目关联](docs/architecture/twinny.md#会话与项目关联)。
- **默认项目根目录**：共享 Rust Core 使用 Windows Documents Known Folder、Linux XDG Documents 或 macOS 用户域 Documents API，追加固定的 Codex。显式路径优先，系统目录不可用时提示选择已有目录。目录解析独立于界面语言和个人助理工作空间。
- **GitHub 集成**：Rust 提供共享 GitHub 服务和完整认证。项目 GUI 仅提供当前仓库开发能力，明确选定 Git 远端，区分 Fork 来源、上游和 PR 目标。Kody、自动化、发行及个人助理的独立私有仓库备份复用服务。接入前核实并优先复用成熟开源实现，相关项目、许可、功能路线及安全要求见 [GitHub 集成规范](docs/github-integration.md)。
- **供应商目录**：按真实公开资料和获授权的最小验证持续维护官方、聚合与兼容服务。按固定 OpenHub 来源提交核对共享元数据及证据层次，明确文档、鉴权与实测结果。目录不改写用户配置、默认模型或付费授权。详见 [供应商目录维护](docs/policies/供应商认证与安全规则.md#供应商目录维护)。
- **执行与安全**：Tool Call/Output 必须保持 call_id、Thread/Turn 和终态关联；Goal/Steer/取消、审批、Provider 与凭据保持官方语义及隔离。不得伪造工具结果、进度、审查或测试；未知副作用不能盲目重试。未经授权不得改变仓库所有权、可见性、重大安全策略或新增付费渠道。
- **可配置重试（P0）**：最大自动重试次数须由用户在 GUI/CLI 修改，支持按配置域全局默认与 Provider 覆盖、可取消的有界退避、真实生效状态和安全恢复；复用官方重试机制，避免叠加重试及未知副作用重放。首版必须通过适用真实验收；详见 [Provider 与安全](docs/policies/供应商认证与安全规则.md#长期规范可配置重试与故障恢复)。
- **持续开发**：**优先由大模型在同一活动 Turn 内连续完成真实开发**，包括分析、编码、工具执行、修复、测试与交付；Active Goal 有安全且已授权的可执行工作时，禁止 Agent 主动收尾、用状态总结代替执行或自行宣布完成。官方 Codex/Harness 决定 Turn 生命周期，Twinny 不伪造或阻止合法 `turn/completed`。Goal 只保持任务意图和恢复点，在 Turn 已结束且确有未完成工作、官方接口允许时才作为受控续跑兜底，绝不以反复开新 Turn 代替模型正常执行，也不自动循环注入“继续”。用户可以在活动 Turn 中通过官方支持的 Steer 纠偏，不能为了延长运行自动重复 Steer。目标完成、用户停止、必要授权缺失、全部任务阻塞及真实宿主边界均按原生规则处理。取消最低时长、工具次数、6/1000 回合等指标，不凑数、不空转。保留原 Goal、Thread、累计计时与工作树；详见 [开发规则](docs/policies/development.md)。
- **持续授权与全仓维护**：获 Oreki 授权的开发 Agent 按任务权限持续分诊、开发、维护及交付。每小时重读有效规则，每个整点前后盘点、提交推送并安全清理已结束的独立工作树。权限、节奏和原生调度边界见 [开发与协作规则](docs/policies/development.md)。
- **原子交付**：不抢占其他 Agent 的工作树；真实增量及时提交，所有新增 Git 提交标题及正文使用简体中文；仓库索引文本统一 LF。PR 超过 2 小时优先收口、4 小时强制收口；首个正式稳定版交付前，Twinny 开放 PR（含草稿）上限为 8 个，达到上限立即进入收口，稳定版交付后重新评估，超过 8 个须由用户明确批准；不通过空提交或反复审查制造绿灯。
- **质量门禁**：最新 HEAD 必须满足适用 CI、Rust、Kody、Socket、真实验收和 main 分支保护，不绕过、不删除架构矩阵、不把 skipped/未执行当作通过。GitHub Runner 无分配记录与真正作业死锁必须区分，失败定向修复，有限重试。完整定义见 [CI 与发行规则](docs/policies/ci-release.md)。
- **会话备份（P0）**：Rust 统一实现本地及 GitHub 私有仓库备份、恢复与跨设备迁移；首次明确启用远端后可自动增量同步。上传前验证私有属性并本地加密，恢复密钥独立保存，排除凭据并处理日志中的秘密；原子快照、完整性校验、冲突保护、保留策略、断网重试，不覆盖较新会话，不伪造运行状态。保留官方原始会话语义及多 CODEX_HOME 隔离；不得承诺恢复活动进程。
- **代理管理（P0）**：默认跟随系统代理，提供直连、自定义及多配置选择，支持 HTTP/HTTPS/SOCKS5/SOCKS5h、认证、例外列表及服务/Provider 覆盖。Rust 统一配置，按真实能力接入官方运行时、Git/GitHub、备份、Kody、MCP、更新和子进程；不修改系统代理，不关闭 TLS 校验，不静默直连，不虚报第三方代理生效。凭据安全存储，日志和备份脱敏。

- **双向同步**：修改长期规则或任务书任一项，必须同步核对并更新另一项，区分长期约束与阶段任务；每次交付完整、最新、可直接复制的 Goal Prompt，不重置既有 Goal/Thread/计时。不宣称未实际完成的 Space 或本地同步。

- **输入区布局**：首页与聊天共用输入区规范。检查等量内边距、底部操作居中、稳定的主操作位置和响应式换行，按 [输入区对齐与响应式布局](docs/acceptance/platform-matrix.md#输入区对齐与响应式布局) 实机验收。按 [消息附件](docs/acceptance/platform-matrix.md#消息附件) 验证文件标签、显式授权与实际发送。

## 按任务加载专题规则

| 任务类型 | 必须读取 |
|---|---|
| Goal、Turn、PR、工作树、Git、自动续跑与协作 | [开发与协作规则](docs/policies/development.md) |
| Rust Core、官方 Codex、兼容性、七类入口与斜杠命令 | [架构与接口](docs/architecture/twinny.md) |
| CI、Kody、Socket、迁移守卫、合并、CD、发行 | [CI 与发行规则](docs/policies/ci-release.md) |
| Provider、认证、凭据、代理、审批与配置迁移 | [Provider 与安全](docs/policies/供应商认证与安全规则.md) |
| Tauri/MD3、安装、OS/CPU/ABI、真实平台验收 | [平台与验收矩阵](docs/acceptance/platform-matrix.md) |
| Runner 排队、取消、超时与疑似死锁 | [CI 故障排查](docs/runbooks/CI故障排查.md) |

其他权威资料：[main 分支保护与验收](docs/main分支保护验收.md)、[Kody 规则快照](docs/kody-rules.md)、[Codex 上游命令基线](docs/upstream-command-baseline.md)、[Windows 兼容验收](docs/windows-compatibility-acceptance.md)。

## 文档职责与更新

- 本文件仅保留跨任务必守原则与路由；专题文件维护可操作细则；[任务书](docs/tasks/2026-12-04-twinny-native-delivery.md)维护阶段目标、验收与执行优先级；Git/Issue/PR/CHANGELOG 记录历史事实。
- 专题规则与任务书不可通过重复摘抄制造第二套权威定义。发现歧义时先保留更严格的安全与真实性门禁，记录冲突并在同一变更中消除；不得擅自放宽。
- 双文档同步指**语义与引用一致**，不要求复制相同长段落。文档内容结构调整不等于修改当前 Goal、模型或业务状态。
