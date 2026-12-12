# Twinny 长期开发规范

启动、恢复、上下文压缩后及整点先从 GitHub 核对最新主干和适用规范 PR，再按固定 SHA 全文读取本文件与[当前任务书](docs/tasks/2026-12-04-twinny-native-delivery.md)。分段时补齐截断并记仓库、分支、SHA、路径、行范围及时间。保持提醒，按改动加载[专题索引](docs/tasks/twinny-delivery-reference.md)。保留原 Goal、Thread、计时、授权与成果。

## 架构与产品
- Rust/Tokio 生产核心，Tauri/MD3 共享前端，官方 Codex CLI/App Server 协议为准。优先交付图形界面，命令行、终端界面、无图形界面服务及 Web 共享业务、权限和事件。原子迁移并退役旧实现，自有工程工具逐步 Rust 化。见[架构](docs/architecture/twinny.md)、[运行时](docs/policies/runtime-interactions.md)。
- 所有授权独立会话实时进入统一目录；Subagent 仅在父会话右栏显示状态，不作为独立聊天。后台独立于 GUI，重连补齐去重。Agent Link 支持跨项目、跨设备对等联络、派生、原生 Steer、持久回执及授权隔离。个人助理与各通信渠道身份、会话分离。见[Agent Link](docs/architecture/agent-link.md)。
- Web 与移动端完整业务等价，宿主专属能力提供等效操作或明确限制。默认本机监听；可信本机直接访问，远程密码登录、可撤销会话、加密、限速、来源校验与权限隔离；不强制注册、配对、手动 Token 或终端授权。
- 所有交互接通真实业务；MD3、平台语义、国际化、触屏及无障碍统一。生产 WebView 使用业务上下文菜单；有适用操作的工作区必须提供替代菜单。项目的右键、更多按钮和触屏长按共用操作、权限与宿主能力判断，托盘使用原生菜单。耗时操作不得阻塞事件循环；外部请求超时、取消、恢复，局部故障隔离，正常 Turn 无任意整体硬超时。见[平台规范](docs/acceptance/platform-matrix.md)。
- 默认数据根 ~/Twinny，一级 sessions/config/projects/skills/logs/runtime/cache；独立受管 CODEX_HOME，不继承外部配置，显式授权迁移、保留源数据，凭据安全存储。四级权限：只读、工作区访问、完全访问（当前用户）、系统提权；会话独立，GUI 不提权，真实系统授权及撤销。见[认证安全](docs/policies/供应商认证与安全规则.md)。
- 内嵌官方 Codex 与获准再分发 Kodus，独立版本、校验、升级回滚；Kodus 如需 Node 使用私有运行时，不依赖系统 Node 或自有 Sidecar。Git/gh 独立检测安装。MIT 不覆盖第三方许可，未获再分发权不得打包。

## 开发与交付
- 快速迭代，实际可用性优先，暂停无关重构和重复审计。在原生活动 Turn 持续完成已授权工作，不主动结束、不空提交或纯状态汇报；安全边界、期限及实际阻断如实记录。
- 中文提交、Git 索引 LF、所属工作树隔离。整点及合并后检查 PR、回收已完成工作树和废弃构建；常态最多3个开放 PR，硬上限5个，超额强制收口，遵守2/4小时收口及磁盘阈值。见[开发协作](docs/policies/development.md)。
- Kody 独立复审，以最新 HEAD、CI、Rust、Socket 和真实验收为准；旧结论过期，重要 GUI 独立 UI/UX 复审。GitHub 工作台真实 Git/gh，右栏真实 Kody 门禁。见[CI发行](docs/policies/ci-release.md)。
- 各 P0 平台真实操作验收，截图、CI、测试数量不得替代产品可用性；禁止伪造。设备调度遵循[平台验收规则](docs/policies/development.md#设备调度与平台验收)及[用户级规则快照](.governance/user-rules.md#开发设备与平台验收)。桌面常驻入口原子切换至最新已验收候选，失败保留旧版，不强退实例或丢数据。后台无黑框。统一 SemVer、签名、校验、许可及双语 README。
- 双项目总控与 WowType 实际开发遵循[指定模型、授权例外与证据规则](docs/policies/供应商认证与安全规则.md#wowtype-真实开发验收)，不得静默降级。项目数据、规则和发行独立。

## 文档
任务书只写当前目标、优先级及完成条件；本文件只写永久约束。细节按专题查阅，具体缺陷与过程进入 Issue/PR。原位修改、去重，不逐轮追加；同步两份文档及相关专题，交付千字以内完整 Goal Prompt。Space 同步以真实证据为准。
