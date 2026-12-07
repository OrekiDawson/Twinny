# Twinny｜Rust 原生化与全平台交付任务书（2026-12-04）

权威任务书为 [ChatGPT Space](https://chatgpt.com/space/page_2a5f7b4dcbe481919b8ad0c73c6764db)；无法访问 Space 时使用 GitHub 后备入口：同步 PR 尚未合并时读取其源分支，不得仅依赖 main；合并后读取经核实包含该同步版本的 main 或对应合并提交。 Space 侧同步核对由具备访问权限的 ChatGPT 承担；本地开发代理使用已同步的 GitHub 版本即可继续执行，不要求登录 Space，不因其不可访问阻塞 Goal。无法核实同步时明确记录差异风险，不宣称一致性验收通过。

本任务书仅维护当前有效目标、待办及验收标准；原位更新、合并重复要求、移除过期及已完成事项，历史记录由 Git、Space 版本及 Issue/PR 保存。继承现有 Active Goal、计时、工作树及已验证成果，不重复 /goal。旧任务书 docs/tasks/2026-12-01-twinny-reliability.md 中未完成且仍适用的可靠性任务继续继承；冲突以本版及用户最新指令为准。执行前重新核实远程开放 PR、目标分支及门禁，不把历史 PR 状态当作当前事实或功能验收。

## 1. 产品目标与优先级

官方 Codex CLI/App Server 是唯一执行引擎。

Twinny 的正式宿主系统为 Windows、Linux、macOS，交付 CLI、TUI、GUI、Web、飞书、微信、Android 接口七类入口；长期架构与权限边界以 AGENTS.md 的产品语义与架构规则为准。

P0 优先交付作者能够日常使用的 Windows 原生开发工作台，恢复真实 AD MOD 双端持续开发能力：Rust 核心生产链路、官方 Codex 会话与 Goal/Steer、Shell、并发与异常恢复、非默认配置域隔离、飞书远程交互、最小可用桌面 GUI、普通用户无黑框及可安装更新的真实发行产物；不依赖 Hermes 或额外通用 Agent 才能完成开发调度。

P1 在 P0 可用后滚动完成其余 Rust 迁移、完整 GUI、其他平台安装交付、Web/Android、微信及工具管理；P2 优化体验和高级多模态。

优先完成一条真实端到端可用链路，不等待全部功能齐备；未交付能力如实标明，保留全平台质量门禁及全部后续目标，不以首版可用代替完整任务书验收。

不得修改 AD MOD 业务或抢占其会话。

保留上游 Twinny 用户可见功能与官方 Codex 原生语义，不模拟核心能力。

## 2. 执行顺序与交付

### 交付顺序

1. P0（首个日常可用版本）：Goal 原生生产接管（#63，关联 #62）已合并，以当前 main 的 Rust 生产入口为基础继续开发，不再重复处理旧 WIP 或恢复 TS Goal fallback。
  保留已验证的取消、恢复所有权、租约、未知结果隔离、跨会话、乱序重复事件、背压与进程回收覆盖；实际缺陷在 Rust 或必要通信边界独立修复。
  优先收口 GitHub 当前仍开放的 PR，按真实最新状态推进，已合并的旧 Node 减量门禁 #110 不重复开发，禁止扩大白名单旧业务或降低 CI/Kody/Socket 门禁。
  按依赖并行完成其余 P0：官方 Codex 会话/流式交互与长跑调度、配置认证与非默认配置域隔离、Provider/模型切换与压缩专项（独立 Issue/PR）、飞书远程桥接、Windows 普通用户无黑框及 Git Bash/PowerShell Shell 兼容，以及最小可用桌面 GUI 和 Rust 安装更新。
  最小 GUI 选择性复用 CodexMonitor 前端并按统一 MD3 Desktop Compact 组件和 Twinny Rust 接口交付，支持配置域与引擎选择、会话新建/恢复、文本交互、流式状态、Goal/Steer、取消、官方审批及异常提示；桌面端在原会话处理审批，飞书提示用户返回该会话。
  真实触发审批并验证允许后操作执行、拒绝后操作不执行，且两种情况均解除原会话等待；不因完整界面重绘或非必要扩展延迟首个可用版本。
  以真实已授权 Provider 请求（优先当前已授权的 IKunCode GPT；其他 Provider 仅在专项确有必要且具备授权时测试）、同 Provider 模型切换与压缩、双会话、断流/进程异常及重启恢复、飞书跨设备控制、Windows 普通用户安装/启动/更新/失败回滚和持续开发调度验收，使用真实 AD MOD 开发场景验证但不修改 AD MOD 业务或抢占其会话。
  跨 Provider 专项缺少第二个已授权目标时在专项议题标记为未运行或阻塞，不计为通过，也不得擅自切换；其余首版验收与适用门禁通过后可发布 Alpha。
  两个目标均已获授权时须通过真实双向切换验收；未运行或失败均阻止首版 Alpha 发布。
  每组接管后同 PR 删除旧实现；合格即合并、自动发布可下载 Alpha 并核验 SHA-256，不等到全部 P1/P2 完成。
  首版验收目标是作者无需 Hermes 即可日常监督和控制 Codex 开发；仅在实际通过验收后宣称可用，不因赶进度降低门禁或提前发布稳定版。
2. P1：P0 可用后按第 3–6 节滚动完成其余原生迁移、完整 MD3 GUI、轻量管理 CLI、官方 Codex TUI 直启、统一控制 API、共享 Web、Android 接口及基于 Maid Native 的 MD3 Expressive 原生客户端、文字/图片/文件完整交互、微信、工具管理、三大宿主系统原生安装与 Nix；P2 推进语音、其他高级多模态和体验优化。复用已完成基础设施，不重复开发；P0 不削减正式产品路线，后续继续执行原 Goal。
3. 全程按第 7–8 节执行 PR 收口、最小充分验证、强制门禁及 CD；保留 Windows、Linux、macOS 适用的 CI 门禁。P0 产品验收限定于 Windows 首版范围，其他平台的原生安装和桌面界面以及 Windows 完整桌面界面随 P1 对应功能交付验收，完整任务书验收仍覆盖全部平台。核实实际发行资产、下载及 SHA-256。冻结非必要新增范围，不反复规划架构。报告真实功能、生产切换、测试、合并及发行证据，历史状态保存在 Issue/PR，不写入任务书。

## 3. 专题任务与验收依据

当前任务书以目标、依赖和交付证据为中心，以下专题包含从原任务书完整迁移的实施条件和验收细则，**引用内容与本任务书同样具有约束力**：

- [Rust 迁移、七类入口、官方功能与 Kody 命令](../architecture/twinny.md)
- [配置、认证、Provider、环境与迁移](../policies/provider-security.md)
- [持续执行、Goal 防空转、PR 生命周期与协作](../policies/development.md)
- [CI/CD、迁移守卫、Kody/Socket、main 门禁](../policies/ci-release.md)
- [Windows/Linux/macOS、Desktop GUI、安装升级与验收](../acceptance/platform-matrix.md)
- [GitHub Runner 阻塞与流水线依赖隔离专项](../runbooks/ci-stalls.md)

跨专题事项先读 [根规范](../../AGENTS.md) 的路由，按任务范围加载相关文件，不因目录拆分遗漏原有约束。

### Codex Desktop 上游竞态：责任边界与验收

用户观察到 DeepSeek 运行中的 Codex 开发线程收到消息或 Steer 时发生竞态；该现象尚未完成根因定位，不能认定由 DeepSeek、IKunCode 或 Twinny 引起。将 Desktop/App Server 的消息路由、Turn 生命周期竞态归 OpenAI 上游排查修复；保留脱敏日志和复现条件供上游报告，不将其列为 Twinny Rust Core 修复任务。Twinny 只需按官方协议正确处理活动 Turn、Steer/Queue、状态变化及错误，补充自身边界的最小并发回归验收，不修改官方内部数据库、不维护私有补丁或替代调度器。该外部问题不阻塞其他可交付的 Windows Alpha 工作；若证据定位到 Twinny 自身再另立原子修复任务。

### ChatGPT/Codex Desktop 历史故障核查（WorkBuddy 线索）

本节为外部宿主故障调查与 Twinny 兼容验收，不是 Twinny 重做官方 Codex 的任务。WorkBuddy 历史讨论摘要不等同于原始日志；逐项核对时间戳、Desktop/CLI/App Server 版本、OS、Provider/模型、Thread/Turn、脱敏 request_id、RPC/工具调用事件、实际复现步骤及最终状态。无原始证据的根因标记“待核实”，不宣称已修复。

- **工具结果配对失败**（12 月 7 日 WorkBuddy 记录）：`No tool output found for tool call call_00_L5PxjksDhMsYUbPbFpc62145`，关联 request_id `700a4cb4-1ebc-412c-a8bf-3c020629a56f`。核查 call_id 与输出、并行工具、历史恢复/压缩、Provider Responses 事件、网络断流和桥接责任；不得补造 Tool Output、篡改历史或盲目重试未知副作用。
- **Linux Desktop 权限继承**（12 月 2 日历史排查）：OWL NodeService 设置/继承 `NoNewPrivs=1`，使 Codex 子进程受限；当时诊断报告为 PASS、修复 BLOCKED。先复核当前版本与原始证据；不为规避上游问题关闭全局安全机制。
- **短 Turn 与未完成目标**（12 月 7 日）：Windows Desktop `26.1201.41126`、内置 App Server `0.174.0-alpha.17`、独立 CLI `0.174.0`，IKunCode / `gpt-6.1-terra` High；样本 Turn 约 33 秒，仅一次已配对工具调用，随后 `final_answer` → `task_complete`。原线程还出现额外 `ok`/JSON 完成标记要求。该样本**未证明宿主强制截断**；检查指令来源、模型终态、Provider finish 原因与同复杂度对照，不把推断写成结论。
- **活动 Turn 中发送消息/Steer 的竞态**（12 月 7 日用户报告）：DeepSeek 正在执行时，在 Codex 开发线程发送消息或 Steer 触发故障。保留时间线，核对 `turn/start`、`turn/steer`、`expectedTurnId`、`turn/started`、`turn/completed`、取消与错误响应；未取得原始事件序列前，根因与是否关联短 Turn 均待核实。
- **其他执行连续性问题**：Codex CLI 曾有短轮次重复检查、等待子 Agent、状态汇报多于交付的记录；区分 Agent 行为、Provider 协议和 Harness 调度，不能仅以执行时长认定缺陷。

**责任及验收**：官方 Desktop/App Server 内部故障交 OpenAI 上游；Provider 格式错误归对应服务；Twinny 只验证自己使用官方协议时的状态读取、Steer/Queue 分流、幂等及错误呈现，并为自身边界添加最小并发回归测试。不得改官方二进制/SQLite/rollout、伪造 Turn、维护私有补丁或创建替代调度器。外部故障不阻塞其他 P0 开发。核查结果按“已证实事实/推断/未验证/上游跟踪”记录到独立 Issue 或验收证据；原始日志应脱敏，禁止泄露凭据。

## 4. 同步与收口

长期规则 `AGENTS.md` 与本任务书必须双向同步：规则定义使用专题文件单一权威来源，本任务书仅列任务与验收入口；任何一方变化都核对另一方引用并提供完整最新 Goal Prompt。独立临时故障状态留在对应 GitHub Issue/PR，不在长期规则里积累流水账。

当前优先核查并收口仍开放的 #108、#112、#115，以**实时** PR/CI 状态为准；已合并 #110 不重复开发。文档拆分纳入 #112，保持同一 PR 的实际合并与验收门禁，不额外扩张其他 PR。对于 Runner 外部故障记录证据并有限重试，不伪造成功；能推进其他代码修复时不让 Goal 空转。

**本阶段执行方向**：以**大模型在单个活动 Turn 内持续开发**为主路径，禁止有安全且已授权的可执行任务时主动收尾或重复输出状态报告；Goal 保留原目标、待办及恢复点，只有原生 Turn 已结束、确有未完成工作且官方宿主支持时才受控续跑，不再通过反复启动新 Turn 或注入“继续”模拟连续执行。取消 15 分钟、6/1000 回合、最低工具调用及跨 Turn 计数等全部数量门槛。执行语义及安全例外以 [开发与协作规则](../policies/development.md) 和 [架构规范](../architecture/twinny.md) 为准，不得阻塞 #108、#112、#115 的合并。

**P0 持续执行验收项**：确认当前 Goal 是由官方 Codex/Harness 还是 Twinny 宿主派发；优先验证活动 Turn 内持续工具执行、合法 Steer、审批、上下文压缩及进展推进。验证自然完成后真实终态、必要时的受控续跑、断线和重启恢复，以及不因反复短总结造成重复任务或 Token 空转。不得通过规则文字宣称运行时已生效；涉及 Rust 调度器的产品实现单列原子任务/PR，不扩大 #112 文档拆分范围，已有 #63 生产接管成果保持不变。

## 5. 入口兼容性

原路径 `AGENTS.md` 和本任务书不更名、不删除；历史提及“第 2–8 节”的任务在上述专题文件中逐项查阅。更细的验证和持续开发流程见专题文档，已有 Issue/PR 中的完成和阻塞记录以远端实际状态为准。
