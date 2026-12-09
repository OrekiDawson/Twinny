# Twinny 国际化术语表

本表是全部用户界面、本地化资源和用户文档的 P0 术语依据。核对顺序为本机正式版 Codex Desktop 的实际界面与官方中英文资源、OpenAI 产品文档、CLI/App Server/SDK 协议、Twinny 自有产品命名。新增或修改界面时先核对相关条目。Codex Desktop 更新后按变更影响复查并记录版本，既有协议字段、配置键、模型名与斜杠命令保持原样。

GitHub 的仓库、拉取请求、议题、Actions、Releases 等概念以 GitHub 官方界面及成熟客户端为参考，参见 [GitHub 集成规范](github-integration.md)。AI 开发交互继续参考 Codex Desktop。

## 核对基线

- Windows Microsoft Store 包 `OpenAI.Codex`，已安装版本 `26.1201.5006.0`，核对日期 2026-12-09。窗口可访问性树观察到中文「插件」「定时任务」「设置」。中英文对照使用该包内相同消息 ID 的英文默认文案和简体中文翻译，及 `app.asar/native-menu-locales/zh-CN.json` 的原生菜单。下表记录术语所对应的消息 ID。未逐项切换实际窗口语言。
- 本机 Codex CLI `0.174.0`。协议定义见 [官方 App Server](https://learn.chatgpt.com/docs/app-server)、[SDK](https://learn.chatgpt.com/docs/codex-sdk) 和 [0.174.0 源码](https://github.com/openai/codex/tree/rust-v0.174.0/codex-rs/app-server-protocol)。
- 产品资料见 [Codex 应用](https://openai.com/zh-Hans-CN/index/introducing-the-codex-app/)、[Codex Goals](https://developers.openai.com/cookbook/examples/codex/using_goals_in_codex)、[远程工作与侧边聊天](https://developers.openai.com/blog/mastering-codex-remote-for-engineering?site_locale=en)。实际 Desktop 文案优先于旧发布资料。证据缺失时保留待核验标记。

## 术语及映射

| 概念 | 官方英文 · 简体中文 | Twinny 文案及差异 | 语义 | 场景 | 协议及配置映射 | 参考来源 |
|---|---|---|---|---|---|---|
| Project | Project · 项目 | Project · 项目 | 包含聊天、项目设置及工作目录的用户级分组 | 项目导航、打开项目 | 桌面项目元数据，无通用 `Thread` 同义字段 | `projectsIndex.title`、`components.projectDropdown.title` |
| Workspace | Workspace · 工作空间 | Workspace · 工作空间（组织）；Working directory · 工作目录（执行路径） | 组织边界与执行目录分别表达 | 组织、工作台、目录选择 | 组织元数据；执行路径 `cwd` | `profile.viewWorkspace`、`settings.mcp.detail.cwd` |
| Thread | Chat · 聊天（用户界面） | Chat · 聊天；技术文档用 Thread · 线程 | 持久对话容器，含历史和多个轮次 | 聊天列表、技术诊断 | `Thread`、`threadId`、`thread/list` | `settings.storage.category.threads`、`codex.commandMenuTitle.newThread`；协议 |
| Chat | Chat · 聊天 | Chat · 聊天 | 对用户呈现的对话；Codex 聊天映射到对应线程 | 侧栏、搜索及聊天页 | 本产品 Codex 适配 `thread.id` | `threadWorkspace.tab.chat`、`sidebarElectron.recentChats` |
| Session | Sessions · 会话；Copy session ID · 复制会话 ID | Session · 会话 | 引擎会话或导入导出的运行记录。按来源识别具体 ID | 执行诊断、会话备份及导入 | 依版本核对 `sessionId`、rollout 与 `thread.id` | `externalAgentConfig.itemType.sessions`、原生菜单 `threadHeader.copySessionId`；协议 |
| Turn | Turns · 轮次 | Turn · 轮次 | 聊天内的一次执行及其终态 | 执行状态、取消、结果核查 | `turnId`、`turn/start`、`turn/completed` | `settings.usage.billing.turns.title`；协议 |
| Goal | Goal · 目标 | Goal · 目标 | 绑定聊天、可跨轮次继续的完成条件 | 目标管理、状态与计时 | `thread/goal/get`、`thread/goal/set` | `composer.goalModeIndicator`、`composer.goalSlashCommand.title`；官方 Goals 指南 |
| Task | Task · 任务 | Task · 任务 | 一次被安排的工作或工作项 | 调度与任务列表 | 按任务来源使用对应标识 | `codex.space.page.task.label`、`automations.scheduled.table.tasks` |
| Queue | Queue · 排队 | Queue · 排队 | 将新消息留待当前轮次结束后处理 | 输入框、后续消息 | 按入口支持的待派发消息契约 | `composer.submitButtonTooltip.queue` |
| Steer | Steer · 引导 | Steer · 引导 | 向仍在执行的轮次追加方向 | 活跃轮次输入 | `turn/steer`、`expectedTurnId` | `composer.queuedMessage.sendNow`；协议 |
| Fork | Branch chat · 创建聊天分支；Fork chat · 创建聊天分叉 | Branch chat · 创建聊天分支 | 复制已有历史到独立聊天，区别于 Git 分支及侧边聊天 | 聊天菜单 | `thread/fork`、`forkedFromId` | `codex.command.forkThread`、`threadHeader.forkChat`；协议 |
| Side Chat | Side chat · 侧边聊天 | Side chat · 侧边聊天 | 依附到主聊天的辅助对话 | 工作台辅助面板 | 按宿主所支持的侧边聊天关系 | `thread.sidePanel.openSideChat`；官方 Side chat 说明 |
| Worktree | Worktree · 工作树 | Worktree · 工作树 | 独立 Git 检出，可共享仓库对象 | 项目、环境与聊天切换 | Git 工作树路径；工作目录 `cwd` | `composer.worktreePrompt.title` |
| Model | Model · 模型 | Model · 模型 | 实际执行推理的模型 | 模型选择和状态 | `model`、`model/list` | `composer.modelSlashCommand.title` |
| Reasoning Effort | Reasoning effort · 推理强度 | Reasoning effort · 推理强度 | 模型用于推理的档位 | 模型与引擎设置 | `reasoningEffort`、`model_reasoning_effort`、`effort` | `workspaceAgents.builder.reasoningEffort`；协议 |
| Context | Context limit · 上下文上限（Prose） | Context · 上下文 | 当前对话提供给引擎的输入范围及容量 | 上下文用量 | `thread/tokenUsage/updated` | `settings.composer.contextUsage.help`；协议 |
| Compact | Compact · 压缩 | Compact context · 压缩上下文 | 压缩聊天历史以减少上下文用量 | 聊天操作 | `thread/compact/start`、`contextCompaction` | `composer.compactSlashCommand.title`；协议 |
| Skills | Skills · 技能 | Skills · 技能 | 可复用的说明资源及工作流程 | 技能管理与使用 | `skills/list`；技能配置 | `skills.page.heading`；官方中英文发布说明 |
| Plugins | Plugins · 插件 | Plugins · 插件 | 可安装的能力包 | 插件管理 | `plugin/list`；插件配置 | `sidebarElectron.rail.pluginsDestination` |
| MCP | MCP · MCP | MCP · MCP；MCP servers · MCP 服务器 | 通过 MCP 接入的服务器与工具 | 工具设置 | `mcp_servers`、`mcpServerStatus/list` | `codex.command.mcpSettings`、`skills.appsPage.manageTab.mcps` |
| Automations | Scheduled tasks · 定时任务；早期文档 Automations · 自动化功能 | Automations · 自动化（总称）；Scheduled tasks · 定时任务 | 按规则运行的后台工作，定时任务是其中入口 | 任务调度 | 按实际调度契约 | `codex.pages.automations.scheduledTasksTitle`；官方中英文发布说明 |
| Sandbox | Sandbox（官方协议）；本机对应 GUI 标签待核验 | Sandbox · 沙箱 | 限制进程可访问的资源范围 | 执行与权限设置 | `sandboxMode`、`sandbox_policy` 按接口核对 | App Server 文档及配置参考；中文为 Twinny 用语 |
| Permissions | Permissions · 权限 | Permissions · 权限 | 文件、命令、网络等访问范围 | 权限设置与确认 | `permissions`、权限配置 | `permissionRequest.permissionsLabel` |
| Approval | Requires approval · 需要批准；本机对应执行策略标题待核验 | Approval · 审批；请求按钮按动作使用批准或拒绝 | 对受限操作进行一次明确决策 | 审批弹窗、审批策略 | `approvalPolicy`、`item/commandExecution/requestApproval` | `settings.browserUse.sitePermissions.defaultValue.approvalRequired`；执行用语按协议 |
| Review | Review · 审查；Code review · 代码审查 | Review · 审查；Kody review · Kody 审查 | 检查代码并提供独立发现及证据 | 审查面板 | 官方 `review/start`；Kody 使用 Twinny 审查适配 | `settings.codeReview.repository.scope`、`composer.reviewMode.title` |
| Changes | Changes · 变更 | Changes · 变更 | 文件变更的集合 | 工作台变更页 | `fileChange`、Git 文件更改 | `thread.sidePanel.diffTab` |
| Diff | Show diff · 显示差异 | Diff · 差异 | 具体文件或提交间补丁 | 差异视图 | `turn/diff/updated`、Git diff | `pageCodeBlock.showDiff`；协议 |
| Archive | Archive · 归档；Archive chat · 归档聊天 | Archive · 归档 | 从活动列表移入档案，支持恢复 | 聊天及任务管理 | `thread/archive`、`thread/unarchive` | `composer.archiveSlashCommand.title`、`sidebarElectron.archiveThread` |
| Remote | Remote · 远程 | Remote · 远程 | 切换到远端连接或执行位置 | 运行位置与连接 | `environmentId` 或宿主连接 ID，按场景 | `composer.mode.remote`；官方远程说明 |
| Environment | Environment · 环境 | Environment · 环境；Execution environment · 运行环境 | 执行边界及其宿主、目录和 Shell | 连接、运行设置 | `environment/info`、`environmentId` | `threadEnvironment.summary.title`；协议 |
| Model Provider | Codex 协议 Model provider；官方 GUI 同功能待核验 | Model provider · 模型供应商 | Twinny 的供应商配置及覆盖 | 模型与供应商 | `modelProvider`、`model_providers` | 协议；Twinny 自有管理 |
| Personal Assistant | Twinny 扩展 | Personal Assistant · 个人助理 | 在专用持久工作目录中使用同一执行核心 | 主入口 | `TWINNY_WORKSPACE`、`cwd` | Twinny 产品规范 |

聊天是用户界面的内容单位，线程是持久协议对象，会话用于引擎运行、标识与备份，轮次是执行单位，目标是附于聊天的持续完成条件，任务是被安排的工作。分别保留这些对象的实际标识及生命周期。Kody 和模型供应商管理等 Twinny 扩展按自身归属呈现。

