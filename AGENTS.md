# 仓库开发规则

## 产品定位与 Rust 迁移

- Twinny 是面向 Codex 官方版的跨平台适配和远程交互桥接工具，不是 Codex 核心功能的二次实现。
- 官方 Codex CLI、App Server、协议和原生行为是唯一核心语义基准；优先调用官方接口，不自行模拟 Goal、Steer、会话恢复、上下文压缩、审批或任务完成。
- 新增和重写的后端业务逻辑使用 Rust、Tokio 与 Serde；Cargo Workspace 是原生后端的基础。逐模块替换旧 TypeScript/Node.js 后端，不做一次性重写，不长期维护两套生产后端。
- Tauri 2 负责跨平台桌面外壳，TypeScript、Vite 和 Material Design 3 负责 GUI。Node.js 仅用于前端构建；最终生产运行不得依赖 Node.js、npm、pnpm 或 Node.js Sidecar。
- 官方 Codex CLI / App Server 是唯一 Codex 执行引擎。Rust 只负责进程生命周期、官方协议传输、飞书桥接、配置/安全存储、桌面和平台适配，不复制 Codex 核心行为。
- 先以 #28 原生会话收口和 #29 必要 Windows 基础修复建立兼容基线；迁移模块小步验证、提交、推送和评审。Rust 版本完成真实验收后才切换生产环境并退役旧后端。
- 迁移必须保留配置、OAuth 凭据、会话及任务状态的读取和兼容迁移；不擅自切换模型供应商，也不回退到 OpenAI 付费 API。
- 记录迁移前后有效业务代码行数、依赖数、包体积、内存和后台行为作为观察数据，不把减少行数当作目标。

## 依赖与供应链安全

- Rust 优先使用标准库及成熟、活跃维护的 crate；保留 Tokio、Serde、serde_json、thiserror 等合理基础依赖，按需启用 features，避免 `full` 和功能重复的依赖。
- 使用最新兼容稳定版本，不盲目追新或无故降级；提交并维护 `Cargo.lock`，生产构建及 CI 使用 `--locked`。
- Rust CI 必须运行 `cargo audit` 与 `cargo deny`，检查已知漏洞、恶意/异常来源和许可证冲突。Socket.dev 检查继续保留；其综合评分只作风险参考，低分须看具体原因，不以评分本身作为门禁或替换成熟依赖的理由。
- 不关闭真实安全检查、不为绕过告警随意加白名单或降级依赖。漏洞按可利用性和影响处理；许可证策略保持明确且可审计。
- Rust 模块替换后，同步删除已无生产/测试用途的 TypeScript 实现和 npm 依赖，重点逐项评估 `undici`、`proper-lockfile`、`execa`、`commander`、`pino`/`pino-pretty`、`posthog-node`、`@larksuiteoapi/node-sdk`、`zod`、`vitest`/coverage。仍由 GUI、构建或未迁移模块使用的依赖可以保留；迁移未完成时不得误删仍在用代码。
- 最终生产运行不依赖 Node.js、npm、pnpm 或 Node.js Sidecar。GUI 构建和测试阶段可继续使用 Node.js。
- 迁移指标记录 Rust/TypeScript 有效业务代码行数、直接/间接及生产依赖数量、安装包和安装后占用、空闲/双会话内存、冷启动及后台稳定性。指标用于比较，不设脱离真实需求的减量目标。
## Rust 编译与链接工具链

- Rust 使用官方 stable 工具链；CI 在 Windows、Linux、macOS 原生 Runner 上构建和验收，不用交叉链接器替代平台验证。
- 开发机缺少本仓库所需的 Cargo、Rust target、MSVC、Windows SDK、WebView2 或前端构建工具时，先主动检查并通过官方渠道安装/修复必要组件；下载失败可安全重试并复用官方缓存，不因可解决的本机依赖缺失而长期停工。安装优先普通用户权限，必要系统级组件只做最小范围提权。
- Windows 生产构建使用 MSVC ABI 和 Visual Studio 提供的 `link.exe`。MinGW 不作为默认或发行工具链；可单独评估 `lld-link` 作为开发加速选项，不强制替换生产链接器。
- Windows 开发命令通过仓库的 MSVC 环境初始化入口调用 `VsDevCmd`/`vcvars64`，避免 Coreutils、Git Bash 或 Scoop 的同名 `link.exe` 抢先；不得为修复单个项目全局改写 PATH、删除 Coreutils 或影响其他项目。
- Linux 使用 GNU ABI；可采用 Clang 驱动与 LLVM LLD 链接。必须验证目标 Runner 的 GNU 系统库、动态链接和发行兼容性。
- 不为统一链接器而牺牲任一平台 ABI 或原生兼容性。
- Release 构建启用 Thin LTO，并评估体积优化；生产二进制必须保留可独立归档/上传的调试符号或平台等效符号文件，确保崩溃可追踪。禁止在未生成并验证独立符号产物时直接剥离符号。

## 应用版本管理

- Twinny 对外应用版本严格采用 [SemVer 2.0.0](https://semver.org/)；新应用版本号和新 Git tag 均不得带 `v` 前缀。旧 `v` 前缀 tags/releases 是不可变历史，只可识别和校验，不改名、不覆盖、不复用其资产。
- Twinny 必须明确维护公共兼容性边界：文档化 CLI 命令、参数和退出行为；用户配置及数据迁移格式；文档化飞书指令与回调；以及公开集成协议。SemVer 增量按这些接口的实际兼容性决定，不按内部实现、Rust 重写或工作量决定。
- 在 `1.0.0` 正式版发布前，Twinny 属于 SemVer `0.y.z` 初始开发阶段，公共 API 不承诺稳定。兼容修复使用 PATCH；新增能力或不兼容的公开变更进入更高 MINOR 开发线并说明迁移影响。只有已经决定并记录稳定公共 API、且该版本通过发行门禁后，才发布 `1.0.0`；Rust 重写本身不得触发 MAJOR。已有 `1.0.0-alpha.N` 标签和当前清单中的 `1.0.0` 是既有候选历史，不代表 `1.0.0` 正式版已发行，也不要求重写或移动历史标签；继续发布该候选前仍须审查其公开兼容性承诺。
- `package.json.version` 是当前应用发行版本唯一来源。构建应将选定的完整 SemVer 同步到 runtime、CLI、GUI、Tauri（加入后）及平台发行元数据，并由 CI 检查；独立 Cargo crate 和第三方依赖保留自己的版本。版本盘点时分别检查 Git tags、GitHub Releases 和 npm registry，不把一个渠道的版本误报成所有渠道的最新版本。当前清单版本为 `1.0.0`；截至 2026-12-04，GitHub 最新稳定 Release 为 `0.1.2`（历史 tag `v0.1.2`），npm `latest` 为 `0.1.0`。不得重置 tag 或把历史发布伪装成新版本。
- 可选 prerelease 仅使用 `alpha.N`、`beta.N`、`rc.N` 项目约定。完整 SemVer 可有 prerelease/build metadata；比较版本时 build metadata 不参与优先级。stable 更新通道不得提供预发行版本，不能因仅构建元数据不同就触发升级。
- 版本排序、回退保护及升级选择遵循 SemVer 2.0.0。发布内容不可变；相同 SemVer 只能验证/复用完全相同的发布产物，修复必须使用新版本。
- 自动更新的版本优先级严格使用 SemVer 2.0.0：核心版本与 prerelease 标识按规范比较，build metadata 不参与排序。默认稳定通道不得下载或安装 prerelease；禁止以标签字符串、时间戳或词典排序替代 SemVer。
- Windows EXE/MSI 与其他平台安装器优先使用 Tauri/平台原生版本处理；如果平台内部字段不能表达完整 SemVer，必须采用经过真实安装/升级验证的兼容映射，验证 alpha/beta/rc 到正式版升级、稳定版升级和防降级，禁止截断后缀导致版本冲突。CI 检查所有已存在的应用发行元数据一致性，并运行真实覆盖安装/升级用例；平台 GUI/安装器尚未实现时，不得声称此验收已通过。
- Twinny 版本与 Codex CLI/App Server 版本分别检测、展示和记录，不共享版本号。

## 供应商注册表与动态模型

- 第三方供应商预设的唯一来源是 OpenHub 最新源码中已实现的 Provider Registry；不得从聊天记录、任务书、models.dev、官网名单或猜测重建预设。OpenHub 的任务书可提供背景，但不能替代已实现的注册表。当前检查到的 OpenHub `main` 尚无已实现的 AI Provider Registry，因此在其源码出现前只保留官方 OpenAI 与自定义入口，不新建第三方预设。
- 以每次同步的 OpenHub commit 为版本依据，保持供应商显示名、稳定 ID、排序、图标、官网和对应 Base URL 与其注册表一致。缺少或无法对应的字段保持缺失，并阻止声称完成同步；不得自行造值。
- 当前 Codex 兼容范围限 OpenAI Compatible 且使用 Responses API。Chat Completions 的支持状态必须单独表示；Codex 不支持 `wire_api = "chat"`，不可把 Chat Completions 供应商标成可用，也不可加协议转换层。支持多种协议的供应商只采用其明确可用的 Responses 配置。
- 供应商预设的存在不等于 Codex 可用。只有 OpenHub 来源配置和 Codex Responses 实际兼容依据都明确时才能标记可用；未知状态应显示为未验证。官方 ChatGPT 账号原生登录、OpenAI 官方 API Key 登录和用户自定义 OpenAI Compatible 入口始终保留。
- 安装向导与 Tauri/Material Design 3 设置中心只能读取同一份 Rust 注册表；不维护第二份 TypeScript 预设清单。用户可覆盖 Base URL、模型和 Provider 参数，升级不得覆盖用户值。
- 模型清单从用户当前选中的 Provider、区域、Base URL 和凭据所对应的 Models API 动态获取；不得把 models.dev 当成实际可用模型列表或把密钥发给它。models.dev 只可在不上传凭据的前提下补充缓存的名称/能力元数据。
- 动态模型列表采用有界缓存、手动刷新和失败时同一 Provider 的过期缓存回退；端点或配置/凭据版本变化时失效。Models API 不可用时允许用户手输模型 ID，不擅自改选供应商或跨供应商故障转移；不得用可能计费的推理请求探测模型。
- Twinny 不依赖 OpenHub 在线，也不在运行时请求 OpenHub。允许开发期/构建期同步已审查的注册表快照，并记录源 commit 与许可/署名信息。

## Codex 原生认证

- 首次向导和 Material Design 3 设置中心提供 ChatGPT 账号原生登录（默认推荐）、OpenAI 官方 API Key、OpenAI Compatible 第三方 API 三种独立认证方式。飞书授权单独管理，不混入 Codex 认证。
- ChatGPT 浏览器 OAuth 和设备授权一律启动当前 Codex CLI/App Server 官方支持的流程；Twinny 不实现 OAuth、不逆向私有接口、不自行处理 Codex Token。不得在注册表或 UI 中暴露敏感 Token。
- 读取和显示登录状态使用官方 Codex 行为；支持用户主动切换账号、退出和重新授权，且不得擅自切换认证方式。登录进程可能影响当前 Codex HOME 的凭据时，应先明确告知用户并保护已有会话，不自动中断其他会话。
- 复用已有 Codex HOME 与官方凭据，不要求已有用户重新授权。ChatGPT 登录凭据和 API Key 配置分离；API Key 仅写入官方支持的凭据存储/环境变量路径，不复制到 Twinny 日志或明文导出。
- 不以 OpenAI API Key、第三方 Provider 或任何付费故障转移替代 ChatGPT 登录。官方认证命令的 GUI 启动需保留用户可见的浏览器授权入口，同时后台父/子控制台窗口按平台规则隐藏。

## Codex 环境与一键迁移

- GUI 支持自动检测和手动选择 Codex CLI 可执行文件/安装目录，并允许选择现有 `CODEX_HOME` 或创建独立目录。多个环境的路径、认证方式、Provider、模型及推理强度彼此隔离。
- 首次向导与设置中心调用相同 Rust 环境管理和迁移服务；环境切换默认仅影响新会话，不得改变或中断正在运行会话绑定的 Codex 环境。
- 一键迁移只复制，不移动、删除或修改源数据。开始前展示清单/摘要；冲突逐项提供跳过、覆盖、保留副本选项；迁移失败回滚本次已写入内容。
- 默认迁移官方用户级 Skills（含资源/脚本/依赖说明）、MCP 配置和用户级 `AGENTS.md`。只有 Codex 官方机制能安全恢复时才提供历史会话/任务迁移。
- MCP 配置使用 TOML 结构化解析和按条目合并；不得整体覆盖目标 `config.toml`。目标环境已有的认证、Provider、模型、推理强度及其他用户配置必须保留。
- 默认排除 `auth.json`、API Key、OAuth/访问令牌、私钥及其他凭据；提供兼容的 Skill/MCP 依赖检查，识别外部环境变量、绝对路径、符号链接和系统凭据依赖，迁移前清楚展示需要手工处理的内容。
- 迁移实现完全使用 Rust 文件/配置 API，不调用 Node.js 后端或不必要的 Shell 中间层；遵循当前 Codex 官方目录和原生配置格式，不创建 Twinny 私有兼容格式。
- 完成后检查 Skills 是否可发现、MCP 配置是否可加载，并在不自动发起收费请求的前提下报告连接状态；真实连接测试必须由用户主动触发。

## 凭据与可信线上集成测试

- 源码、提交、日志、测试报告、构建产物和发行包不得包含凭据。维护者已配置的 Actions Repository Secrets `OPENAI_API_KEY`、`TWINNY_LARK_APP_ID`、`TWINNY_LARK_APP_SECRET` 仅用于明确授权的线上集成测试。
- 只有可信仓库分支上的受控工作流可注入这些 Secrets。`pull_request` 工作流和来自 fork/不可信分支的代码绝不获得 Secrets；线上测试优先由受限的手动触发工作流运行，并限定可信分支。
- Secret 只传给实际需要的单一步骤，使用 GitHub 日志脱敏；不打印请求头、Token、Key、完整环境变量、敏感响应体或可能含凭据的异常。测试报告只保存通过/失败、HTTP 状态类别和脱敏诊断。
- 线上测试允许低成本官方 API Responses 请求、官方 Codex App Server 模型请求、飞书应用认证/Token 获取/API 连接及授权测试会话消息收发、Rust 真实网络测试，以及迁移前后协议行为对比。每个关键迁移节点运行一次必要用例，避免重复收费请求和无意义长跑。
- 飞书消息测试只使用明确指定的隔离测试会话；不得向普通用户会话发送测试消息。ChatGPT 账号原生登录另行在桌面真实授权验收，不以 API Key 测试代替。
- 线上测试不得自动把官方 API 设置为生产默认 Provider；不得把测试密钥写入配置样例、源码、日志、测试报告、缓存或产物。DeepSeek 等密钥仅供用户显式选中的对应 Provider，禁止自动回退或切换供应商。
- 线上集成失败如实报告，禁止用 Mock、跳过步骤或静态检查结果冒充真实通过。普通 PR CI 继续无 Secrets 地运行。
## Codex 配置与环境管理

- Codex 默认配置目录为 Windows `%USERPROFILE%\.codex`、Linux/macOS `~/.codex`。通过平台 API/系统用户目录动态解析，不硬编码盘符和用户名。现有显式 `CODEX_HOME`、用户选择的目录及各 profile 配置必须保留并准确传给对应官方 Codex 子进程；不再把 `~/.codex-3rdparty` 当默认值。该目录只有在用户现有配置显式指向它时才继续使用。
- 首次启动读取已有官方 Codex CLI、版本、`config.toml`、认证状态、活动供应商/模型/推理强度、profiles、MCP、Skills、全局 `AGENTS.md` 与官方兼容会话目录。只报告认证类型/是否已登录，不把 Token/API Key 读入 Twinny 状态、日志或界面返回值；已有可用设置优先沿用，不强制再次授权或重配 MCP。
- Twinny 以 Rust 独立管理 Codex 配置，不依赖 CC Switch 安装、进程或运行时服务，也不调用它作为生产后端。参考 CC Switch 官方源码的配置读取、供应商字段所有权/合并、切换、备份和原子写入设计，不复制整项目或引入跨项目依赖。参考时记录上游 commit、遵守 MIT 许可证；当前对照版本 `cdca3115327608e2c0cf77f790f1c13638d0f15d`，主要路径为 `src-tauri/src/codex_config.rs`、`src-tauri/src/config.rs` 和 `src-tauri/src/services/provider/`。
- 使用官方 Codex `config.toml` 结构及保留格式/注释的 TOML 编辑器；更新活动 provider 时只改 Twinny 所有的字段，保留未知键、用户设置、profiles、MCP 与其他工具配置。供应商新增/编辑/删除/切换采用 Rust 同一服务；不自行转换协议、不默认回退或切换供应商，不覆盖用户配置。
- 修改前读取配置版本，写入前及原子替换前再次核对文件内容/版本；Twinny 各管理器通过用户级旁路文件锁串行写入。发现 Codex CLI、CC Switch、其他编辑器或用户手动修改冲突时停止并提示重新载入，不静默覆盖。写入在同目录创建临时文件、同步落盘、保留带时间标记的备份，再使用平台支持的原子替换；失败恢复原文件。普通文件系统没有可移植的“仅当内容仍匹配时替换”原子操作，因此不能声称可阻止不遵守 Twinny 锁的外部程序在最后一次比较后的极窄窗口内写入；应缩短该窗口、检测可观测冲突并如实说明。不得通过整文件重写丢失未识别字段。
- 只把敏感值交给 Codex 官方支持的认证和凭据存储流程。供应商配置只保存官方支持的环境变量键名等非敏感引用，不在 Twinny 注册表、环境元数据、备份导出、日志或 GUI 状态中保存/回传明文 API Key 或 OAuth Token。未经用户明确要求不复制 `auth.json`；新环境迁移默认排除全部凭据。
- 创建新 `CODEX_HOME` 默认以复制方式迁移 Skills、MCP 配置和用户级 `AGENTS.md`；保留目标 provider、模型、推理强度、认证配置及未知 TOML 项。历史会话仅在 Codex 官方机制兼容时支持；不删除/移动源目录，不影响已绑定其他环境的运行会话。
- 安装向导和设置中心必须复用同一 Rust 配置管理 API。创建/切换环境默认只影响新会话，配置覆盖升级不得要求重登或覆盖用户值。

## 普通用户权限与无控制台窗口

- Windows 默认程序安装目录为 `%USERPROFILE%\Twinny`，须通过 `USERPROFILE`/系统主目录动态解析，支持中文用户名、Unicode、空格及特殊字符；允许用户选择安装路径。不得硬编码盘符或用户名，也不得默认安装到 `Program Files`、`Program Files (x86)` 或 `WindowsApps`。
- Twinny 默认必须以当前普通用户权限运行；安装、升级、配置、日志、缓存、凭据、计划任务和 Codex 进程优先使用用户级目录与权限。
- 开始菜单、可选桌面快捷方式、PATH、自启动、应用列表与卸载入口优先使用当前用户范围。卸载默认保留用户配置、OAuth 凭据、会话、日志和开发工作树；升级须保留这些数据及任务状态。
- Windows 正式版本须提供标准 EXE 图形安装包，条件允许时同时提供 MSI；ZIP 仅可作为补充。支持静默部署、依赖检测、进度与错误提示、覆盖升级、失败回滚和卸载入口，优先复用仓库现有打包工具链。
- GitHub Actions 应构建 Windows 安装包；正式 GitHub Release 须附带安装包和 SHA-256。产品名称、版本、图标与发行信息保持一致；只有在真实证书可用时才做 Authenticode 签名，不得声称未完成的签名。
- 禁止把管理员权限、UAC、`sudo`、`runas`、`Start-Process -Verb RunAs` 或系统级安装作为正常启动条件。确需系统级操作时，说明操作及原因，只为该操作单独申请权限；不得提升整个 Twinny 进程。
- Windows 下，Twinny 创建的后台 Node.js 子进程必须在创建时使用 `windowsHide: true`。原生进程创建须按场景使用等效的无控制台创建标志；严禁先显示窗口再隐藏。
- 逐层检查间接子进程和孙进程，包括 Codex CLI/App Server、Shell、Git、GitHub CLI、Node/npm、安装升级助手、OAuth 辅助命令及计划任务。隐藏窗口时必须保留需要的 stdin/stdout/stderr、退出码、流式输出、Steer、取消和进程树回收。
- 后台计划任务以当前用户和受限运行级别运行，不创建可见控制台。用户主动打开的终端、浏览器授权窗口和其他正常 GUI 可以显示。
- Codex 的审批/沙箱策略是应用执行策略，与 Windows 管理员权限分开处理；不得通过关闭 UAC、修改全局安全策略或扩大系统目录权限绕开问题。

## Windows 兼容验收

- Windows 适配须按 `docs/windows-compatibility-acceptance.md` 执行全仓审计和普通用户桌面验收。静态检查和单元测试不能替代实际桌面观察。
- 安装、打包、依赖、升级、回滚与卸载的产品要求和发行门禁见 `docs/windows-installation.md`；不得只交付 ZIP 便携包作为 Windows 正式发行。
- 任何非用户主动请求的控制台窗口（包括瞬时闪现）均为验收失败。记录实际 Windows 版本、普通用户令牌、提交 SHA、场景、进程链及结果；受管执行层拒绝权限时，记录原始错误并与 Twinny 缺陷区分，不得提升权限绕过。
- 保留 Linux 与 macOS 的运行方式及合并门禁；不要为了让 Windows 测试变绿而跳过真实可适用的测试。

## Git 提交与发布语言

- 所有新建 Git Commit 的标题和正文必须使用简体中文，标题采用中文类型前缀，例如「修复：」「新增：」「优化：」「重构：」「文档：」「测试：」「构建：」「发布：」。
- 提交信息必须准确描述实际变更，技术术语、函数名、文件名、API 名称和版本号可以保留英文。
- Lead、Subagent、自动化脚本及 GitHub Actions 均须遵守上述规则。
- PR 标题、描述、合并提交和发布日志也必须使用简体中文。
- 英文 README 和英文用户文档不受此语言规则限制。
- 不追溯修改历史 Commit，不重写 Git 历史，不强制推送。

## 任务书审查

- 纯任务书、补充任务书、阶段任务书及验收清单的变更无需 Kody 审查；完成必要的基础 CI 后可合并。
- 混合任务书与业务代码的变更，业务代码仍须通过 Kody 审查；不得将业务代码放入任务书目录或伪装成任务书以绕过审查。
- 本规则适用于 Lead、Subagent 和自动化流程；不得伪造审查结果，无法配置触发或门禁时应明确报告。

## CI/CD 与发行

- CI 与 Kody 审查并行执行，同一 PR 的新提交取消过期 CI，同一 HEAD 不重复触发审查。
- 保留完整测试、类型检查和发行包检查；CI 失败或有效审查意见未解决时不得合并。
- 发行任务仅使用可信 main 分支的代码和最小必要权限，不使用不可信 PR 产物发布。
- 每个版本只构建一次，GitHub Releases 与 npm 使用同一份已验收的发行包；禁止覆盖不同内容或重复使用版本号。
- npm 优先使用 Trusted Publishing；缺少发布授权时必须明确失败，单渠道失败后应能使用已有产物安全补发。
- 预发行版使用 next，稳定版使用 latest；稳定版需完成跨平台安装、更新、启动和卸载验收。
- 工作流名称、任务名称和发行日志使用简体中文；不将凭据写入源码、日志或提交记录。
