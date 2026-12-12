# Twinny 长期开发规范

- 默认数据根统一为用户主目录下可见的 `~/Twinny`（Windows `%USERPROFILE%\Twinny`），会话位于 `~/Twinny/sessions`；配置、受管 CODEX_HOME、日志及其他用户数据独立于外部 Codex，避免深层隐藏目录。设置提供打开目录、自定义位置及安全迁移；保留源数据、会话、Goal 和项目关联，敏感凭据使用系统安全存储。MSIX 必须验证实际可写性，不静默回退隐藏目录。 默认一级目录结构固定为 `sessions/`（会话）、`config/`（配置）、`projects/`（项目）、`skills/`（技能）、`logs/`（日志）、`runtime/`（内嵌运行时）、`cache/`（缓存），均直接位于 `~/Twinny` 下；不得将会话重复存储或要求用户移动已有外部项目。

启动、恢复 Goal、上下文压缩后及每小时规则刷新时，按[权威规范读取流程](docs/policies/development.md#长期规范持续开发与协作)核对 GitHub 项目、分支与最新 SHA，从头至尾读完本文件和 [Twinny 任务书](docs/tasks/2026-12-04-twinny-native-delivery.md)，加载适用专题，记录路径、版本、覆盖范围及时间，并立即按新要求纠偏。沿用原 Goal 和计时。

## 架构与技术原则

- Rust/Tokio 负责生产逻辑，官方 Codex CLI、App Server 和协议决定运行语义。按[运行时兼容规范](docs/policies/runtime-interactions.md)持续核对上游功能与实际宿主能力。遵循 GUI First，程序化 CLI、[外部 Agent 联络](docs/architecture/agent-link.md#外部-agent-联络与回执)与 Headless 能力完整，TUI 复用官方备用入口。各入口共享执行基础设施；飞书、微信、Telegram 与个人助理分别使用独立会话、Goal、上下文和记忆，不自动合并。所有由 Twinny 创建、接管或托管且当前用户有权查看的会话，无论来自 GUI、CLI、TUI、Web、个人助理、飞书、微信、Telegram、Android、后台服务或本机／局域网远程入口，都必须自动进入 GUI 统一会话目录，实时订阅原生状态、消息、工具、审批和结果。Subagent 属于父会话的委派执行单元，仅在父会话右栏的子 Agent 状态列表实时显示名称、任务、执行设备、状态及必要进度，不作为普通独立聊天条目，不展开详细会话；独立会话不因参与协作而被降级为 Subagent。不得依赖手动刷新、切换页面或任务结束后补录。后台与 GUI 生命周期独立，断线重连按事件游标补齐、去重并明确标记离线与未同步状态，尊重配置域、设备、项目及读取权限，不暴露无权会话。迁移以原子业务为单位，接管后同 PR 删除旧实现并登记退役范围。自有工程自动化以 Rust 为长期主语言，按[工程工具规范](docs/policies/ci-release.md#工程工具的-rust-迁移)逐步由 Rust 接管。前端、Android 客户端及必要平台引导沿用各自技术。见 [架构与接口](docs/architecture/twinny.md)。
- MCP、Skills 共用 Rust 管理与原生运行时，遵守显式迁移授权及按需加载。能力与作用域见 [MCP 与 Skills 管理](docs/architecture/twinny.md#mcp-与-skills-管理)。
- 供应商目录按固定来源提交核对共享元数据，区分公开资料、认证与实测能力。目录预览不写回用户配置。维护及验证见[供应商目录规范](docs/policies/供应商认证与安全规则.md#供应商目录维护)。
- [Agent Link](docs/architecture/agent-link.md) 统一本机、远程、已有会话与子 Agent。协议绑定身份、配置域、项目、设备、执行权和实际状态。独立会话对等联络不依赖父子关系或同一项目；GUI、CLI 与助理共享真实消息来源、授权、持久回执及原生 Steer，具体见 Agent Link 专题。[个人助理](docs/architecture/twinny.md#个人助理与-github-备份)共享这些能力并具备独立持久身份。通信和部署适配按[架构](docs/architecture/twinny.md)使用共享宿主、确定性权限与事件路由。具体工具和数据边界按 [运行时交互](docs/policies/runtime-interactions.md) 与 [Provider 和安全](docs/policies/供应商认证与安全规则.md) 核对。
- 采用[真实项目驱动开发](docs/policies/development.md#双项目总控与真实项目驱动开发)。既有总控聊天负责 Twinny 和 WowType，项目规则、工作树、会话和发行独立。WowType 正式开发以 [Twinny 局域网最小闭环](docs/architecture/agent-link.md#首个真实双机验收) 为接入条件，须由实际 Twinny GUI 发起、管理并观察真实会话；CLI、协议夹具、后台脚本仅作为支撑，不得替代 GUI 产品验收。总控可继续在 ChatGPT Desktop 修复 Twinny，不能把该宿主中的开发当作 Twinny 自身的使用证据。

- 发行包内嵌官方 Codex CLI/App Server 与获准再分发的 Kodus CLI，作为独立受管运行时按平台固定版本、完整性校验、升级及回滚；Codex 是开发执行引擎，Kodus 是独立审查工具，不内嵌 Kodus 服务端。若 Kodus 或官方微信适配需要 Node.js，仅随其隔离私有运行时交付，不要求用户安装 Node/npm，不恢复 Twinny 自有 Node Sidecar。Twinny 自有代码保持 MIT，第三方按实际发行版本保留独立许可证、NOTICE、归属及适用义务，生成依赖清单；未确认再分发权的产物不得打包，不以 MIT 覆盖第三方代码。Git 和 GitHub CLI（gh）不随 Twinny 安装包再分发，通过系统检测与官方安装渠道独立安装。

- Twinny 为独立应用，Codex 仅作为受管执行引擎。Windows 由 Rust 统一选择受管 PowerShell 7、可用的系统 PowerShell 7 或 Windows PowerShell。发行验收使用不安装外部 Desktop 应用的 Windows 环境，Linux 与 macOS 继续使用系统 Shell。默认使用 Twinny 独立配置、数据与运行时，不共享外部 Codex 配置或进程，只允许显式授权导入，详见[配置与认证](docs/policies/供应商认证与安全规则.md#长期规范codex-环境配置与认证)。

## 开发与代码

- 复用可验证的现有代码。先核对依赖的许可、版本与目标环境。真实改动及时提交，简体中文提交信息，Git 索引文本统一 LF。写入限定于所属工作树，保全其他 Agent、用户文件和历史。整点与合并后按[开发与协作](docs/policies/development.md#长期规范持续开发与协作)回收已完成工作树，核对磁盘阈值并协调共享缓存。

## Agent 执行与授权

- 个人助理和各通信渠道具有独立会话边界。飞书参照 Twinny 上游源码使用 Rust 重写，保留成熟卡片和交互；微信复用腾讯官方 [openclaw-weixin](https://github.com/Tencent/openclaw-weixin) TS 实现，不自行重写高风控登录及通信协议；Telegram 使用官方 Bot API 自研 Rust 适配。微信仅允许使用腾讯官方 openclaw-weixin TypeScript 代码及随包隔离、锁版本的必要运行时，通过 Rust 适配桥管理；不要求系统 Node/npm，不恢复 Twinny 自有 Node 业务核心。 GUI 各自绑定、连接测试、重连、解绑并实时展示来源会话，按渠道、账号、聊天及授权身份隔离，禁止自动关联个人助理主会话或跨渠道共享历史、目标、记忆。三个渠道统一支持 `/new`（开新会话并切换当前路由，保留旧历史）、`/stop`（停止当前会话活动执行及自动续跑，不影响其他会话）、`/goal <目标>`（每次明确替换当前会话的上一个目标，不追加、不拒绝已有 Goal、不另建并行目标；保留原 Thread 和历史，归档旧目标及其计时，更新后核验并回复实际状态）、`/help`（列出实际支持命令）；按来源身份、会话、授权和事件 ID 隔离、去重。 真实验收、凭据安全及会话恢复遵循[架构](docs/architecture/twinny.md#个人助理通信渠道)。
- 网络代理是共享生产能力，不是设置项占位。支持系统、直连和用户指定代理及适用 HTTP/HTTPS/SOCKS5，按需服务级覆盖；逐项保证受管运行时、Provider、搜索、渠道、Git/gh/Kodus、MCP 和下载的实际网络行为与配置一致。默认回环和局域网发现不代理，不擅改系统全局代理，不静默直连回退；秘密脱敏并以真实路由和故障恢复验收，不支持的链路明确反馈。 详见[统一网络代理](docs/policies/网络代理.md)与[通信渠道](docs/architecture/twinny.md#个人助理通信渠道)。

- 开发总控及受委派 Agent 在知识缺口、陌生错误、技术选型、上游/API/许可变化、产品设计及用户明确要求搜索时主动联网检索；优先官方文档、源码与发行记录，重要结论交叉验证并记录来源、版本及适用性。先查本地事实，不机械搜索或重复检索，不以搜索替代实测。无网络时明确限制并推进安全事项。
- Twinny 提供共享联网搜索与网页读取能力，优先复用实际可用的官方 Codex 原生接口，缺失时通过 Rust 统一工具适配层接入可配置搜索服务或受支持 MCP；按 Provider 实际能力选择，不伪造结果。普通会话、个人助理、子 Agent 与授权远端共用权限、预算、取消、来源引用和事件回执；外部网页视为不可信数据，禁止外发凭据、私有源码或敏感查询，未经授权不新增费用。GUI 按需展示搜索进度与可点击来源，默认收纳细节，不堆砌说明。

- 优先在原生活动 Turn 完成安全且已授权的工作。Goal 用于持久目标及合法恢复，保留原 Thread、累计计时和有效成果。跟进官方 Persistent 持久模式，按实际内嵌版本、模型与 Provider 能力复用原生协议，不自行模拟、不伪造支持；区分单轮持续推理与跨轮次项目 Goal，遵守授权、预算、停止及恢复语义。运行时能力、用户授权与高风险操作分别核对。未知副作用先只读核验，仅隔离受影响会话，并保留安全中断。
- 操作系统特权按[会话权限](docs/policies/runtime-interactions.md#会话权限)显式授权、隔离并可撤销。
- [桌面生命周期](docs/policies/runtime-interactions.md#桌面生命周期与自动恢复)由 Rust 统一管理。关窗及完全退出无需确认，关窗保留后台任务。启动自动恢复工作区及持久任务，重连已有实例，不重复派发或静默提权。未确认的副作用仅隔离相关任务，保留原 Goal 和累计计时。
- 保护凭据与作用域。跨设备、跨 Provider 或备份的数据外发按明确授权；维护人员权限、高风险操作和费用沿用现有边界。详见 [Provider 和安全](docs/policies/供应商认证与安全规则.md)。

- 会话菜单按请求批准、帮我批准、完全访问权限和系统级提权组织，前三项直接复用当前内嵌 Codex 原生沙箱、审批策略及审批事件，不另建风险判断器；保留任务的只读约束，默认由 Twinny 自身决定，禁止跟随外部 Codex 设置；系统提权与 Agent 沙箱分离，普通 GUI 不提权，默认不自动授予管理员权限。授权凭据、Linux/macOS 首次自绘引导、Windows 原生 Sudo 内联优先及 Rust 特权桥、隔离与撤销遵循[会话权限](docs/policies/runtime-interactions.md#会话权限)。

## 测试与真实验收

- GUI 必须达到正式产品质量：三栏可拖动、宽度持久化，右栏可折叠且无相关内容时不强占空间。普通、个人助理和远程会话共享固定标题和底部输入区，中央消息流独立滚动，浏览历史时保留阅读位置；本机与远程消息流共用结构化活动组件，连续执行默认聚合，Rust 按真实事件摘要，命令、退出码、输出和诊断按需展开。正常运行使用中性状态，执行组合按运行事实显示。Windows GUI 与后台命令从创建阶段避免控制台窗口。无 Goal 时不展示无关的「目标不可用」「刷新目标」，历史会话发送时恢复原会话，自动只读核对可能已执行的轮次，旧接收方及授权变化按实际提示；失败时保留草稿和重试。所有控件按适用状态显示，以图标、语义控件和状态表达功能。常用操作说明按需提供，任务书、协议字段、测试标识及技术诊断不进入普通页面。空态、加载、失败和恢复保留必要信息，安全与授权以真实交互提示。开发侧必须清理实际设备所属的已完成工作树及可再生缓存，先核验路径、容量和活跃任务，保留用户数据及未提交成果。

- 产品可用性优先于工程指标。用户反馈日常不可用时，立即以 Windows/Linux 实际 GUI 操作复现并修复阻断；暂停不直接解除阻断的重构、语言迁移、扩展平台及重复审计。以实际发行候选完成真实会话、工具执行、恢复和正式项目开发，并验证流畅、可靠、语义清晰及多会话独立操作；能启动、能发送或勉强可用不是好用。不得用 PR、代码比例、测试数量、截图或 CI 绿灯替代产品验收。正常活动 Turn 不设任意整体硬超时；连接、RPC、故障检测和中断分别管理，会话级状态不得锁住无关项目与会话。期限届满未达标须如实记录，不擅自延期或重置 Goal。

- 功能核验用真实运行时、目标平台和适用授权 Provider。界面截图用于视觉，运行证据用于功能。测试数据、上游推断和没运行的项目按实际标注。Windows 真实 Provider 与故障注入分域。WowType 开发验收沿用[指定运行组合、已授权切换例外、恢复条件与证据口径](docs/policies/供应商认证与安全规则.md#wowtype-真实开发验收)。两项目独立维护任务书、规则与进度。详见 [平台验收](docs/acceptance/platform-matrix.md)、[Windows 证据口径](docs/windows-compatibility-acceptance.md) 和 [故障排查](docs/runbooks/CI故障排查.md)。

## Git、CI、Kody 与持续交付

- PR 具有单一交付目标、验收、依赖和非目标，按真实首次创建时间执行范围锁定及 2/4 小时收口。Twinny 常态最多 3 个开放 PR，有明确独立并行需求时硬上限为 5 个。达到适用上限即冻结新增或重新打开，超额立即强制收口，低于硬上限才恢复。夜间同样自动执行。单个 PR 有效变更量硬上限为 1500 行（新增与删除之和）、30 个有效变更文件，两项任一超限即强制收口；创建前、每次推送前及整点核对与目标基线的完整差异，不以净行数或单次提交计算。 存量巨型 PR 冻结范围，只允许必要修复、验收与安全拆分；按独立可合并的纵向切片交付，保全成果，不绕过门禁。24 小时未收口须专项升级处理，既有 2/4 小时规则不变。详见 [PR 规模硬限制](docs/policies/development.md#pr-规模硬限制与拆分)。见[配额检查与强制收口](docs/policies/development.md#开放-pr-硬限制与强制收口)及[依赖维护](docs/policies/ci-release.md#依赖维护)。
- 合并时核验最新 HEAD 的 CI、Rust、Socket 和真实验收，按发行规则确认 GitHub Kody 审查覆盖当前有效差异。Kody 工作台依赖 [Rust 核验的独立审查证据](docs/architecture/twinny.md#kody-命令交付与验收)。重要 GUI 使用独立 UI/UX 专项复审。见 [CI 与发行](docs/policies/ci-release.md)、[规则快照](docs/kody-rules.md) 和 [分支保护](docs/main分支保护验收.md)。

- Git 与 GitHub（gh）在 GUI 中合为同一个「GitHub」工作台。左栏以 Lucide 风格 GitHub 线框图标进入（复用共享组件，24×24 视框、2 px 描边、圆形线端及圆角连接、currentColor；授权及正式品牌场景使用符合官方规范的标记），中央按当前项目、工作树和分支显示文件状态、Diff、暂存/取消暂存、中文提交、分支切换与创建、fetch/pull/push、PR、CI 与工作树管理；复用真实 Git/gh 执行链，写后刷新并隔离并发操作。分别检测 Git、gh 的安装、版本、路径和 gh 认证；缺失时提供一键安装所需或全部缺失工具，优先系统包管理器与官方来源，显示真实后台进度、权限提示、失败原因与重试，安装后重新探测并立即可用，无黑框、不要求重启 Twinny、不无故修改系统 PATH。登录与安装分离，复用用户已授权的 gh 认证，不自动获取更高权限。无远端、离线、未认证或检测失败仅在依赖对应能力的局部入口提示，不出现全局阻断横幅，普通会话、本地 Git 和无 Git 项目继续可用。
- 右栏常驻可折叠的 Kody 审查与 Subagent 状态区，Kody 按当前项目、工作树、PR 与最新 HEAD 展示真实 CI/审查门禁、问题位置、严重性、证据、处理状态及单项/批量修复、独立复审、授权合并动作；旧 HEAD 的结论明确过期，未运行不冒充通过，不用开发 Agent 自评替代独立审查。Subagent 只在父会话右栏显示实时状态列表，不展开详细子会话。

## 跨平台与发布

- 发行边界、第三方许可及运行时内嵌要求遵循 [Twinny 发行规范](docs/policies/ci-release.md#长期规范twinny-发行补充)。
- GUI First 是当前交付顺序。正式宿主矩阵为 Windows x64、Linux x64（同为 P0）与 macOS Apple Silicon（ARM64，P1），适用于开发、CI、验收和发布。Windows 提供独立签名 MSIX、AppInstaller 和 ZIP／7z。历史发行和源码自行编译继续保留。Windows 与 Linux 共同优先交付用户可见的桌面增量，必要的 Rust 生产调用链随对应产品功能接管。每批 GUI 变更按[实机验收](docs/acceptance/platform-matrix.md#平台设计策略)操作对应流程并保存证据。
- 平台按任务书确定交付优先级。共享变更覆盖适用的 P0 平台，平台专属变更在目标平台验收，非阻塞问题可独立推进。共用 Rust Core、Tauri、配置、协议、MD3 与[平台 UX 适配层](docs/acceptance/platform-matrix.md#平台设计策略)。权限、路径、快捷键、系统设置、安装与卸载、认证等平台语义由共享 Platform UX Adapter 与国际化资源统一呈现，按操作所涉及的设备选取语义。普通会话、个人助理及远程会话的键盘行为和提示复用[共享输入组件](docs/acceptance/platform-matrix.md#项目选择与输入区)，遵循当前输入设备的原生键名和输入法候选确认。工作台按[三栏与故障隔离约定](docs/acceptance/platform-matrix.md#会话工作台)呈现项目、独立会话、子 Agent 和审查。左栏使用「其他设备上的会话」及「GitHub」统一表示授权远端会话与 Git／GitHub 功能，导航图标共用尺寸、对齐、间距与主题状态，遵循同一工作台规范。可选集成异步读取，异常只在所属功能呈现。首次使用按[平台发行规范](docs/acceptance/platform-matrix.md#阶段任务安装平台与版本)引导局域网授权，遵循宿主安全机制与用户选择。外部审查内容按[平台规范](docs/acceptance/platform-matrix.md#kody-审查面板视觉)安全渲染。GUI 与后台服务生命周期独立，应用窗口定位、MD3 业务对话框及主窗口内非阻塞设置路由按平台规范集中实现。面向用户统一使用「会话」，实际目录名、模型与状态按来源呈现，翻译与协议键留在内部。设置按用户目的呈现，区分新会话默认与当前会话配置，先显示布局并后台加载及保存。系统控件遵循宿主语义。开发侧负责产品设计和实机验收。普通 GUI 文本通过全局 MD3 Desktop Compact 排版令牌使用内置 MiSans。代码、终端和 Diff 使用等宽字体与无衬线中文回退。快捷键复用共享「快捷键」组件和平台适配层，macOS 整组使用系统字体，Windows 和 Linux 继承 MiSans。MiSans 使用同账号受控的固定构建资源、官方来源或同一授权宿主的校验缓存，按字体规范保留许可及校验信息。正文与审查共用安全 Markdown，语法高亮与公式字形随包，原始消息保持不变。正式安装版本的双平台离线渲染按[字体规范](docs/policies/gui-fonts.md)验收，Windows 发行遵循[安装规范](docs/windows-installation.md)。

- 安装完成首次启动尽早执行语义化局域网防火墙授权，遵循系统原生确认、最小入站范围、已有授权复用、拒绝不阻断本机及更新/卸载生命周期，详见 [Agent Link](docs/architecture/agent-link.md#本机与局域网) 与 [Windows 安装](docs/windows-installation.md)。

## 文档维护

任务书只定义当前交付和达标条件。本文件只定义长期约束及阅读入口。专题是具体规则、协议和验收的权威来源，Git 与 Issue/PR 记载过程和已完成项。变更时原位更新对应语义章节，逐项保留仍生效要求，核对冲突、重复、过期状态与篇幅。双语 README 按[用户文档维护规则](docs/policies/development.md#长期规范依赖数据与完成状态)同步验证和更新。更新任务书及关联规则的引用并交付精简 Goal Prompt。Space 同步按任务书定义核验，以实际可读证据报告。
