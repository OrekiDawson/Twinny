# Twinny 开发规范

本文件是 Twinny 所有开发入口的**核心约束与专题导航**。工作开始先读取本文件及 [当前任务书](docs/tasks/2026-12-04-twinny-native-delivery.md)，再按改动范围读取对应专题。**专题规则具有约束力，不因未自动加载而失效**；不要求每次无差别读取所有专题，相关事项必须按需加载。

## 不可削弱的核心约束

- **生产架构**：Rust/Tokio 是唯一目标生产业务核心，官方 Codex CLI/App Server/协议为唯一执行语义基准。采用原子迁移和同 PR 删除退役 TS/Node 业务；不得重新实现官方 Agent/Goal/审批核心，或恢复已退役后端。前端与必要 CI 基础设施允许 TypeScript/Node/Python，Android 原生客户端使用 Kotlin。
- **范围与阶段**：宿主 Windows、Linux、macOS；入口 CLI、TUI、GUI、Web、飞书、微信、Android。Windows 日常可用 Alpha 是 P0；后续全平台目标不削减、不伪造完成。不得借文档调整修改 AD MOD 业务或抢占其会话。
- **Desktop 故障归因与证据**：区分历史报告、脱敏原始证据、可复现事实和推断。对照官方 Codex Desktop 直连及 Twinny 桥接入口，核查 Desktop/App Server、Provider、网络及 Twinny 的责任；证据不足时保持待归因。仅将证实的官方缺陷报告 OpenAI；修复已证实的 Twinny 协议调用、状态同步或事件处理缺陷，并在交付前通过相应的回归测试。Twinny 的兼容性回归按任务书验收，不随历史故障的归因变化。禁止修改官方内部状态、伪造 Turn、维护私有 Codex 补丁、替代官方调度器或盲目重试未知副作用。
- **AI 开发与独立审查工作台**：Windows Alpha P0 提供三栏工作台：左侧项目、会话及执行流，中间消息输入、轮次结果核验、目标、进度、测试、Diff 与交付，右侧 Kody 独立审查。面向非程序员以自然语言说明风险、影响和修复进度，保留原始证据、文件行号、PR 与 HEAD SHA。Kody 状态只能来自真实审查事件，执行 Agent 不得自行标记审查通过；新提交使旧 HEAD 的结论过期；核对新 HEAD 的独立审查状态，按 CI 与发行规则在确需常规审查且没有有效结果或自动审查等待时补审。自动修复须使用原生受控执行与授权，失败/阻塞如实呈现，严禁自动合并绕过 CI、Kody、Socket 与分支保护。P0 先完成最小真实闭环，后续入口与平台路线不削减。
- **GUI 原型与真实可用性分界**：桌面三栏可视原型、版本号、测试会话或演示数据不等于已打通 Codex、Kody 或发布链路；必须分别标注“界面可见/真实接口已接通/测试已通过/Windows 普通用户已验收”。会话与 Turn 终态未知时先查询并核验结果，查询仍无法确认时阻止受影响会话手动或自动发送新的执行请求，保留只读核验和安全中断；确认原轮次终态后按实际状态恢复发送；状态未知、Kody 数据不可用、发布未评估均应明确呈现，且不得变成“通过”或“可发布”。先接通真实会话/工具/审批、Kody 审查/HEAD、CI/发布证据并处理断线恢复，再完善 MD3 Compact 的深浅主题、可调三栏与非程序员中文解释，不以截图或测试数据冒充生产能力；保留真实可追溯证据。
- **统一设置中心**：现有及新增设置页面遵循统一 MD3 交互，所有可修改项提供独立恢复默认入口，组合设置另提供整组入口。GUI、CLI、TUI、Web 等入口共享 Rust 配置核心；分组、恢复、数据保护与三平台要求见 [统一设置中心](docs/acceptance/platform-matrix.md#统一设置中心)。
- **执行与安全**：Tool Call/Output 必须保持 call_id、Thread/Turn 和终态关联；Goal/Steer/取消、审批、Provider 与凭据保持官方语义及隔离。不得伪造工具结果、进度、审查或测试；未知副作用不能盲目重试。未经授权不得改变仓库所有权、可见性、重大安全策略或新增付费渠道。
- **可配置重试（P0）**：最大自动重试次数须由用户在 GUI/CLI 修改，支持按配置域全局默认与 Provider 覆盖、可取消的有界退避、真实生效状态和安全恢复；复用官方重试机制，避免叠加重试及未知副作用重放。首版必须通过适用真实验收；详见 [Provider 与安全](docs/policies/供应商认证与安全规则.md#长期规范可配置重试与故障恢复)。
- **持续开发**：**优先由大模型在同一活动 Turn 内连续完成真实开发**，包括分析、编码、工具执行、修复、测试与交付；Active Goal 有安全且已授权的可执行工作时，禁止 Agent 主动收尾、用状态总结代替执行或自行宣布完成。官方 Codex/Harness 决定 Turn 生命周期，Twinny 不伪造或阻止合法 `turn/completed`。Goal 只保持任务意图和恢复点，在 Turn 已结束且确有未完成工作、官方接口允许时才作为受控续跑兜底，绝不以反复开新 Turn 代替模型正常执行，也不自动循环注入“继续”。用户可以在活动 Turn 中通过官方支持的 Steer 纠偏，不能为了延长运行自动重复 Steer。目标完成、用户停止、必要授权缺失、全部任务阻塞及真实宿主边界均按原生规则处理。取消最低时长、工具次数、6/1000 回合等指标，不凑数、不空转。保留原 Goal、Thread、累计计时与工作树；详见 [开发规则](docs/policies/development.md)。
- **持续授权与全仓维护**：获 Oreki 授权的开发 Agent 按任务权限持续分诊、开发、维护及交付。每小时重读有效规则，每个整点前后盘点、提交推送并安全清理已结束的独立工作树。权限、节奏和原生调度边界见 [开发与协作规则](docs/policies/development.md)。
- **原子交付**：不抢占其他 Agent 的工作树；真实增量及时提交，所有新增 Git 提交标题及正文使用简体中文；仓库索引文本统一 LF。PR 超过 2 小时优先收口、4 小时强制收口；开放 PR 达到 5 个优先清队列；不通过空提交或反复审查制造绿灯。
- **质量门禁**：最新 HEAD 必须满足适用 CI、Rust、Kody、Socket、真实验收和 main 分支保护，不绕过、不删除架构矩阵、不把 skipped/未执行当作通过。GitHub Runner 无分配记录与真正作业死锁必须区分，失败定向修复，有限重试。完整定义见 [CI 与发行规则](docs/policies/ci-release.md)。
- **双向同步**：修改长期规则或任务书任一项，必须同步核对并更新另一项，区分长期约束与阶段任务；每次交付完整、最新、可直接复制的 Goal Prompt，不重置既有 Goal/Thread/计时。不宣称未实际完成的 Space 或本地同步。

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
