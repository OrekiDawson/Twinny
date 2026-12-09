# GitHub 集成规范

## 长期能力与边界

由 Rust GitHub 服务对接官方 REST 和 GraphQL API。GUI、CLI、TUI、Web 与 Android 通过同一核心使用项目开发、Kody 审查、个人助理备份、自动化和版本发布能力。认证、请求、分页、版本、超时、限流、代理、错误及认证过期处理统一提供。读操作可按实际限流窗口有界重试，写操作先核验远端结果，未知提交不得盲重放。项目确需本地 Git 时复用本地 Git 适配，个人助理备份只用 GitHub API。兼容系统已有 gh 作为可选集成，Rust 核心的 GitHub 功能直接走 API。

## 账号与权限

普通用户默认使用 GitHub OAuth，桌面与移动端使用官方支持流程。保留 fine-grained PAT 和 classic PAT，包括用户主动配置完整权限的令牌。支持多账号、切换、退出、授权检测和凭据更新。凭据存放系统安全存储或受保护存储，普通配置仅保留非敏感元数据。按实际凭据类型、授权范围、仓库权限和组织政策决定入口及可执行动作。需要权限时解释限制与处理方法。以目标 API 的实际响应为准，读取到仓库角色不能证明令牌允许某项写操作。

删除仓库、公开私有内容、调整规则集和保护规则等高影响操作须有用户明确授权并遵循已有审批策略。禁止自动扩大权限、绕过组织规则或泄露凭据。企业实例按官方支持和已核验主机逐步适配。

## 复用与来源

下列版本于 2026-12-09 核对，四个仓库均活跃且未归档。采用代码或依赖前锁定版本，核对实际包和传递依赖、保留所需许可证、版权与归属。兼容源代码可选择性复用。

| 参考 | 核对版本及许可 | 复用范围与依赖边界 |
|---|---|---|
| [GitHub Desktop](https://github.com/desktop/desktop/tree/release-3.7.2) | 3.7.2，MIT | 账号认证交互、仓库、分支、提交、差异、冲突与桌面流程。其 Electron 界面仅作参考，产品继续使用 Tauri。 |
| [GitHub CLI](https://github.com/cli/cli/tree/v2.106.1) | 2.106.1，MIT | 参考 OAuth Device Flow、PAT、多账号和 Enterprise，复用 API 的命令语义、权限与错误处理经验。其 Go、go-gh、go-keyring 和 gh 二进制无需随应用部署。 |
| [Octocrab](https://github.com/XAMPPRocky/octocrab/tree/v0.55.4) | 0.55.4，MIT 或 Apache-2.0 | 优先复用类型、REST/GraphQL、认证请求及分页。核对实际特性，选配受控超时、代理和重定向行为。 |
| [Rocket](https://github.com/JasXTD/Rocket/tree/v0.92.10) | 0.92.10，发布清单 MIT 或 Apache-2.0 | 参考 Rust 本地 Git、凭据保护、并发写入、冲突与恢复。单独核对具体实现及许可，选择符合 Twinny 边界的部分。 |

当前 Twinny 有 Rust Kody 服务使用 gh 查询/触发审查，发行工作流使用 Python 连接 GitHub API。优先保留已验证的业务行为和跨平台安装门禁，按实际能力逐步迁移到共享服务。同一能力迁移完成时移除被替代的重复实现。

## 交付路线

- 仓库支持创建、Fork、克隆、归档、公开及私有仓库管理、文件读写和删除、分支、标签、提交、设置、协作者及权限、Rulesets、分支保护、Webhooks 及相关集成。
- 拉取请求支持创建和修改、草稿与可供审查、差异及提交、行级评论、审查线程、请求审查、合并、关闭、冲突和门禁状态。
- 议题支持创建、修改、关闭、标签、里程碑及负责人，逐步接入 GitHub Projects、Discussions、搜索和通知。
- Actions 支持工作流及手动运行、状态与日志、取消和重跑、Artifacts、权限及配置，以及获授权的 Secrets 和 Variables 管理。
- Releases 支持草稿、预发布、发布与修改、标签及资产传输、真实发布状态和完整性验证。
- 按实际适用性逐步接入 Pages、Gist、Packages、组织和团队管理等官方能力。
- 个人助理使用 GitHub API 自动或手动备份及恢复，默认关闭，限用户选定范围及经确认的专用私有仓库。遵循快照、数据排除、冲突保护与恢复前现状保留要求。验证真实上传和还原。

范围以官方实际 API 为准，按照产品阶段和依赖渐进交付。每个操作绑定真实结果和权限验证，保留适用的分支保护、CI、Kody、Socket 及发行门禁。

## 界面

设置中心统一管理 GitHub 账号、认证方式、连接及实际权限。项目工作台根据已接通的能力提供仓库、拉取请求、议题、Actions 和发行管理。个人助理只呈现备份相关 GitHub 功能。

GitHub 概念以 GitHub 官方中英文界面和上述成熟客户端为参考，Codex 概念按 [统一术语表](terminology.md) 处理。控件与布局采用 [Twinny MD3 设计规范](acceptance/platform-matrix.md#跨平台-gui-设计)。

官方参考 [OAuth](https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/authorizing-oauth-apps)、[REST 认证](https://docs.github.com/en/rest/authentication/authenticating-to-the-rest-api)、[仓库 API](https://docs.github.com/en/rest/repos/repos) 与 [GraphQL](https://docs.github.com/en/graphql/reference)。
