# Twinny 开发规范

本文件是 Twinny 所有开发入口的**核心约束与专题导航**。工作开始先读取本文件及 [当前任务书](docs/tasks/2026-12-04-twinny-native-delivery.md)，再按改动范围读取对应专题。**专题规则具有约束力，不因未自动加载而失效**；不要求每次无差别读取所有专题，相关事项必须按需加载。

## 不可削弱的核心约束

- **生产架构**：Rust/Tokio 是唯一目标生产业务核心，官方 Codex CLI/App Server/协议为唯一执行语义基准。采用原子迁移和同 PR 删除退役 TS/Node 业务；不得重新实现官方 Agent/Goal/审批核心，或恢复已退役后端。前端与必要 CI 基础设施允许 TypeScript/Node/Python，Android 原生客户端使用 Kotlin。
- **范围与阶段**：宿主 Windows、Linux、macOS；入口 CLI、TUI、GUI、Web、飞书、微信、Android。Windows 日常可用 Alpha 是 P0；后续全平台目标不削减、不伪造完成。不得借文档调整修改 AD MOD 业务或抢占其会话。
- **执行与安全**：Tool Call/Output 必须保持 call_id、Thread/Turn 和终态关联；Goal/Steer/取消、审批、Provider 与凭据保持官方语义及隔离。不得伪造工具结果、进度、审查或测试；未知副作用不能盲目重试。未经授权不得改变仓库所有权、可见性、重大安全策略或新增付费渠道。
- **持续开发**：保留 Active Goal、Thread、累计计时和工作树。区分模型 Turn 与持续开发轮次：单个 Turn 原则上不少于 15 分钟的有效工作；每轮持续开发批次以累计至少 **1000 个真实、可核验的动作—反馈回合**为长期执行目标，可跨多个模型 Turn、上下文压缩和恢复累计，不要求单次模型回复或单 Turn 完成 1000 次工具调用。只有真实未完成的可执行任务才继续；目标已完成、用户中断、需授权、Harness 强制边界或全部工作受阻可提前结束。禁止刷工具次数、sleep、无差异轮询及消耗 Token 凑数；详见 [开发规则](docs/policies/development.md)。
- **原子交付**：不抢占其他 Agent 的工作树；真实增量及时提交，所有新增 Git 提交标题及正文使用简体中文；仓库索引文本统一 LF。PR 超过 2 小时优先收口、4 小时强制收口；开放 PR 达到 5 个优先清队列；不通过空提交或反复审查制造绿灯。
- **质量门禁**：最新 HEAD 必须满足适用 CI、Rust、Kody、Socket、真实验收和 main 分支保护，不绕过、不删除架构矩阵；skipped/未执行不等于通过，须按专题规则核查适用范围、已有审查覆盖及明确豁免。GitHub Runner 无分配记录与真正作业死锁必须区分，失败定向修复，有限重试。完整定义见 [CI 与发行规则](docs/policies/ci-release.md)。
- **双向同步**：修改长期规则或任务书任一项，必须同步核对并更新另一项，区分长期约束与阶段任务；每次交付完整、最新、可直接复制的 Goal Prompt，不重置既有 Goal/Thread/计时。不宣称未实际完成的 Space 或本地同步。

## 按任务加载专题规则

所有开发均须读取 [Kody 规则快照](docs/kody-rules.md)；新会话及规则变更时按 [CI 与发行规则](docs/policies/ci-release.md) 查询并核对实际规则。

| 任务类型 | 必须读取 |
|---|---|
| Goal、Turn、PR、工作树、Git、自动续跑与协作 | [开发与协作规则](docs/policies/development.md) |
| Rust Core、官方 Codex、兼容性、七类入口与斜杠命令 | [架构与接口](docs/architecture/twinny.md) |
| CI、Kody、Socket、迁移守卫、合并、CD、发行 | [CI 与发行规则](docs/policies/ci-release.md) |
| Provider、认证、凭据、代理、审批与配置迁移 | [Provider 与安全](docs/policies/provider-security.md) |
| Tauri/MD3、安装、OS/CPU/ABI、真实平台验收 | [平台与验收矩阵](docs/acceptance/platform-matrix.md) |
| Runner 排队、取消、超时与疑似死锁 | [CI 故障排查](docs/runbooks/ci-stalls.md) |

其他权威资料：[main 分支保护与验收](docs/main分支保护验收.md)、[Kody 规则快照](docs/kody-rules.md)、[Codex 上游命令基线](docs/upstream-command-baseline.md)、[Windows 兼容验收](docs/windows-compatibility-acceptance.md)。

## 文档职责与更新

- 本文件仅保留跨任务必守原则与路由；专题文件维护可操作细则，任务书通过专题入口引用这些细则；[任务书](docs/tasks/2026-12-04-twinny-native-delivery.md)维护阶段目标、验收与执行优先级；Git/Issue/PR/CHANGELOG 记录历史事实。
- 专题规则与任务书不可通过重复摘抄制造第二套权威定义。发现歧义时先保留更严格的安全与真实性门禁，记录冲突并在同一变更中消除；不得擅自放宽。
- 双文档同步指**语义与引用一致**，不要求复制相同长段落。文档内容结构调整不等于修改当前 Goal、模型或业务状态。
