# Twinny 当前交付任务书

[权威 Space](https://chatgpt.com/space/page_2a5f7b4dcbe481919b8ad0c73c6764db) 与本文件维护同一目标。Space 不可用时使用 GitHub 最新同步分支，合并后以包含该版本的 main 为准。同步尚未核实须明确记录，无须等待 Space 登录。继承现有 Goal、Thread、七天期限、累计计时、工作树和有效授权。规则见 [AGENTS](../../AGENTS.md)。

## 1. 目标与产品定位

Twinny 是面向日常使用的 AI 开发工作台与长期个人助理，覆盖独立会话、产品级桌面交互、跨设备协作及可持续交付。采用 GUI First，Windows 与 Linux 同为 P0，在原定七天交付周期内并行交付不仅能用而且好用的桌面产品；可用性救援只是最低门槛，不改变原目标。Windows 台式机和 Debian 13 KDE 笔记本分别承担实际开发、构建、运行及验收。面向用户的新能力优先从 GUI 交付，保留 CLI 外部 Agent 联络、稳定程序化控制和无头运行。已适用的运维需求和 [可靠性专题](2026-12-01-twinny-reliability.md) 继续执行。使用隔离任务验证，不修改 AD MOD 业务或抢占其他项目会话。当前聊天按[真实项目驱动开发](../policies/development.md#双项目总控与真实项目驱动开发)统一负责 Twinny 基础设施和 [WowType 正式产品](https://github.com/OrekiDawson/WowType/blob/codex/goal-delivery-governance/docs/TASKBOOK.md)的调度与交付。

## 2. 开发范围与优先级

当前用户反馈 Twinny 仍几乎不可用，七天期限临近，立即进入产品可用性收口。最高 P0 为 Windows/Linux GUI 启动、项目与会话创建、Provider/模型/权限、真实消息流式响应、工具执行、结果、会话恢复、局域网联络及 WowType 正式开发闭环。先收口桌面主干集成 [PR #197](https://github.com/OrekiDawson/Twinny/pull/197) 及直接依赖，核实并修复其当前候选中整个 Turn 的 120 秒硬超时、超时后 App Server 终止、全局 busy 锁、工具事件展示、会话权限与发行阻断；不以简单延长超时或绕开许可证门禁解决。逐项实操复现、修复、复验；暂停非阻断架构扩展、技术债、TS/Python 迁移及重复审计。Kody 工作台、助理与通信渠道保留目标，非阻断扩展后置；不降低实际质量门禁。下表保留完整交付范围，本段决定当前执行顺序。

| 优先级 | 交付范围与权威专题 |
|---|---|
| 最高 P0 Windows 与 Linux GUI 产品化 | 先交付用户能操作并观察到的 MD3 Desktop Compact 增量，覆盖工作台、个人助理、设置、输入区、模型与权限菜单、Kody、弹窗及导航。每批以相同功能在两端启动当前候选，完成实际操作并保存截图。优先处理布局、交互、响应和用户语义，同步接通直接依赖的 Rust 生产能力。见[平台设计与真实验收](../acceptance/platform-matrix.md#平台设计策略)。 |
| P0 Windows 与 Linux 日常开发 | 官方会话、流式执行、Plan、Clarify、Approval、Goal、Steer、Queue、停止、进程及重启恢复。接通工具、终端、Diff、Git、GitHub、CI、Kody 与真实故障恢复。随上游检查官方新能力；智能伙伴沿用原生 TUI，GUI 以可复用协议及本机／局域网实测为交付条件。见 [运行时能力](../policies/runtime-interactions.md) 和 [架构](../architecture/twinny.md)。 |
| P0 配置与连续性 | 交付 [模型与供应商管理](../policies/供应商认证与安全规则.md)，按[供应商目录规范](../policies/供应商认证与安全规则.md#供应商目录维护)核对来源、预览及两平台接入。执行[新会话默认及既有会话独立权限](../policies/runtime-interactions.md#会话权限)和[共享输入区](../acceptance/platform-matrix.md#项目选择与输入区)验收。按用户目的组织设置，验收后台加载、保存恢复和作用范围。保留显式配置域、授权认证、切换与压缩、代理、重试、故障隔离、内置翻译及受支持 Shell。 |
| P0 生产链路收口 | 核对主干、活动 PR 和实际安装包入口，先补登已退役的模块，再按[迁移边界](../architecture/twinny.md#阶段任务rust-迁移与可靠性)原子接管其余 TS/Node 业务。优先完成 Windows／Linux 安装、更新、后台服务、配置及会话管理。使用同一版本的原生发行包，在缺少 Node.js、npm、pnpm 和 Node Sidecar 的目标环境实测，随后用 WowType 局域网真实开发回归。 |
| P0 能力继承 | [MCP 与 Skills 管理](../architecture/twinny.md#mcp-与-skills-管理)统一发现、迁移、验证并使用现有 Desktop/CLI 及项目能力。优先交付文件、浏览器、文档、PDF、表格、演示、图像、开发及个人助理所需能力，远程节点按授权使用。 |
| P0 个人助理与分布式 Agent | 交付[个人助理工作台](../architecture/twinny.md#个人助理与-github-备份)及独立身份和生命周期，覆盖任务、授权、历史、记忆、提醒及能力管理，保留独立工作区和主动降权。[飞书与微信](../architecture/twinny.md#个人助理通信渠道)从 GUI 真实绑定并共用助理主会话及后台任务。通过 [Agent Link](../architecture/agent-link.md) 交付本机和远程会话管理、双向子 Agent 派生、后台执行、历史与结果、项目认领、设备权限和协调。先本机闭环，再以 Windows 与 Debian 打通局域网最小闭环。达到 [双机接入条件](../architecture/agent-link.md#首个真实双机验收) 后立即用 WowType 正式需求验收，再用于 Twinny。独立排期推进双平台增量。单个平台非阻塞问题不暂停另一平台开发。 |
| P1 与 P2 | P1 高级会话与内容管理、个人助理扩展、macOS 原生安装、共享 Web、Maid Native 路线的 Android、容器与集群发行、Nix 可复现构建和跨平台交互。P2 语音、高级多模态及低频体验。按专题滚动推进，保留长期全平台范围。 |

按双平台桌面产品增量安排每轮工程优先级，必要的旧 TS/Node 生产能力随真实调用链接管。持续使用 WowType 正式开发与局域网联调发现交互缺陷。非阻断后端重构、Python 工具迁移和远期能力降低当前优先级。旧后端退役和双平台真实闭环均达标后，按[工程工具规范](../policies/ci-release.md#工程工具的-rust-迁移)接管自有 Python 工具。

## 3. 核心功能与交付

- **工作台**。产品级首页、侧栏、会话、三栏工作台、个人助理、设置中心与 Kody。新项目延迟创建，支持系统文档目录、合理回退、自定义和已有目录。按[平台 UX 适配](../acceptance/platform-matrix.md#平台设计策略)交付统一 MD3 与系统原生交互。验收固定左下角入口、折叠图标、菜单栏及模型菜单跳转，同一路由返回后保留工作台和后台状态。个人助理配置收纳在设置中心的专属分类。运行状态以真实证据核实，历史、草稿及附件随恢复保留。
- **独立工程审查（GUI P0）**。右侧 [Kody 工作台](../architecture/twinny.md#kody-命令交付与验收)从当前项目定位分支及 PR，呈现检查、证据和可授权的处理动作。用真实代码任务验证问题定位、单项及批量修复、委派、复审、过期、机器人无许可证、外部审查正文安全呈现及发布判断。用户可从 GitHub 查看自动审查，开发侧负责真实视觉检查。见 [独立审查](../acceptance/platform-matrix.md#gui-独立审查) 和 [CI 与发行](../policies/ci-release.md)。
- **运行与数据**。Windows 保留单实例、托盘及无黑框。两平台分别验收后台服务、关窗、退出 GUI 与停止；助理任务在前端退出后继续，重启恢复实际进度。两平台实测配置、代理和 [备份与恢复](../policies/供应商认证与安全规则.md#会话与助理备份)。未来入口复用同一存储和权限语义。

## 4. 平台与发布

宿主目标为 Windows、Linux、macOS。各入口按[产品架构](../architecture/twinny.md#阶段任务交互入口与产品优先级)验收，TUI 保留官方备用路径，Web 共用前端，飞书和微信面向个人助理与远程任务。Windows AMD64 与 Debian AMD64 并行验收，使用统一 SemVer、发行节奏和双平台 [CI/CD 门禁](../policies/ci-release.md#阶段任务cicd-与真实验收)。Windows 保留 [MSIX、ZIP／7z、签名、更新与数据迁移](../windows-installation.md)，Linux 保留 AppImage、原生包及一键安装；具体渠道见[平台发行矩阵](../acceptance/platform-matrix.md#阶段任务安装平台与版本)。候选与正式资产分别追踪，发行后下载并核验 SHA-256。继续交付 macOS、OCI、Helm、Nix Flake 及其他平台路线。完成独立原子双语 README 重写，使用真实桌面截图，按 main、可下载产物与运行证据核验版本、安装入口及能力阶段。

## 5. 验收与完成条件

以普通用户能否顺畅、可靠地使用 Twinny 承担日常 Codex Desktop 开发工作流为核心验收。在两台实机安装当前可追溯桌面候选，验证超过 120 秒的正常执行、实际长时开发及运行中切换项目与独立会话并行；保存版本、实际操作、结果、性能及阻断证据。区分能运行、能用与好用，前两者不得作为原目标达标。七天期限按原 Goal 实际起点计算，届满未达标记录未达成，不擅自延期、重置累计计时或宣布成功。

- Windows 与 Linux 实机完成安装、升级、恢复、交互及稳定性检查，使用实际任务和可追溯产物。正常付费模型与异常 Provider 分域验收，DeepSeek 遵循 [预算和资格条件](../policies/供应商认证与安全规则.md#真实模型与异常-provider-验收)。双 Provider 已获授权时验证真实双向恢复。目标 Provider 未授权时按实际完成度记录，不静默回退。
- Windows 与 Linux GUI 验收真实执行、附件和中文路径、审批允许与拒绝、Steer、并发、网络异常和恢复。深浅主题、宽窄屏、DPI、键盘、输入法及原生平台行为按 [界面与平台验收](../acceptance/platform-matrix.md) 执行。截图和协议运行证据分别保留。验证项目、会话和个人助理切换时应用菜单稳定、会话标题正确、项目操作可达及原生窗口管理可用。按平台规范验收多显示器混合 DPI 的首次及再次居中、设置路由返回后的工作台状态、关于的真实版本和更新，以及 Release 设置的响应时间和离线操作。Linux 以 KDE Plasma 为首验，覆盖 Wayland、X11 及 GNOME 兼容；macOS 保留其目标平台验收。共享功能按[双平台实机矩阵](../acceptance/platform-matrix.md#阶段任务安装平台与版本)分别记录。
- 通过个人助理真实创建、恢复和协调任务，验证历史、状态、审批与异常入口，关窗及重启后核对实际持久性。飞书及微信用授权账号验收绑定/解绑、双向收发、媒体、来源标签、会话同步、权限拒绝及后台恢复。对照真实入站协议，在持久入队与确认游标之间注入崩溃，核验重启后接续及去重；跨渠道检查受限数据未外发。
- 在隔离配置域通过真实运行时验收 MCP 与 Skills 发现、迁移、依赖处理、启停及调用，逐项记录迁移、等效、重新授权或不可用状态。分别注入 MCP 与 Skills 更新失败，核验回滚后原配置仍在、同一操作仍可执行。验证权限、历史及跨设备秘密隔离。
- Twinny 的[最小局域网真实开发链路](../policies/供应商认证与安全规则.md#wowtype-真实开发验收)可用后，立即自主恢复 WowType 正式开发，由 Twinny GUI 经真实局域网连接发起、管理和观察 [真实开发验收](../policies/供应商认证与安全规则.md#wowtype-真实开发验收)。Windows 与 Debian GUI 均须可见真实 WowType 项目、会话、设备归属和实时状态，并可观察消息、工具执行、文件修改、Diff、审批及结果；支持切换、Steer、Queue、停止和恢复，用户可直接进入原会话。常规使用 KimiArena GPT-6.2 Sol xhigh，核对已授权的 DeepSeek 官方切换专项。ChatGPT Desktop 继续负责 Twinny 修复与双项目总控，不得替代 Twinny GUI 的 WowType 开发；CLI、脚本、夹具或仅有截图不算 GUI 验收。逐步验收多机、跨会话与助理协作。有效开发成果走 WowType 的交付流程；阻塞性 Twinny 缺陷先修复并复验，非阻塞性缺陷并行处理。验收总控重启后能恢复两项目各自的调度状态。
- 两台实机按 [双机闭环](../architecture/agent-link.md#首个真实双机验收) 验证自动发现。禁用自动发现并保留单播，实测高级设置手动加地址、发起配对和双端指纹确认。继续核验信任与撤销、双向派生、结果、关窗、重启和重连。验收 CLI 托管会话查询、创建、排队、同 Turn Steer、事件订阅和回执；按实际能力测试跨容器与显式降级。互联网、NAT、中继与其他平台分别记录实际状态。
- 完成以真实功能、门禁、资产与平台证据为准。先交付独立合格增量，待验收、失败及阻塞按事实报告。按 [双项目仓库额度](../policies/development.md#双项目总控与真实项目驱动开发) 和 [PR 收口规则](../policies/development.md#长期规范pr-范围锁定与超期强制收口) 维护队列，WowType 的上游贡献继续独立推进。历史过程留在 Git 和 Issue/PR。
