# Twinny Windows 与跨平台兼容性验收规范

此规范适用于 Twinny 的开发、安装、升级和发行验收。Windows 的控制台窗口与普通用户权限要求属于强制门槛；静态审查和单元测试不能单独构成通过证据。

## 权限边界

- 标准安装目标为 `%USERPROFILE%\Twinny`，从系统环境动态解析用户主目录；允许自定义位置，并验证中文、Unicode、空格及特殊字符。既有版本升级后必须仍能找到原配置和数据。
- Windows 默认在当前普通用户令牌下运行。用户目录中的配置、日志、缓存、凭据、工作区、升级文件及计划任务不得要求管理员权限。
- Linux 和 macOS 同样优先使用用户级目录和服务。只在真正需要系统级安装或系统目录写入时请求最小范围提权，并说明原因。不得通过 `sudo` 启动整个 Twinny。
- 计划任务默认以当前用户和受限运行级别执行。Codex App Server、Shell、Git、调度及进程回收不应依赖管理员权限。
- Codex 审批、沙箱及执行模式独立于操作系统账户权限；允许 Codex 的某种工具访问不代表需要管理员令牌。
- 不得关闭 UAC、放宽全局安全策略或扩展系统目录访问权限来处理普通兼容问题。

## 进程与窗口规则

- 盘点所有进程创建入口和间接子进程。Windows 下 Node.js 创建的后台进程使用 `windowsHide: true`；调用原生 Windows 创建 API 时使用与场景相符的无控制台标志（例如 `CREATE_NO_WINDOW`）。
- 窗口必须在进程创建时被抑制，禁止创建可见控制台后再隐藏。
- `windowsHide` 不得改变 stdin/stdout/stderr 管道、退出码、错误传播、流式协议、Steer、取消、超时或整个进程树回收。
- 检查 Codex CLI、App Server、Git Bash、PowerShell、CMD、Git、GitHub CLI、Node.js/npm、安装与升级助手、计划任务以及这些程序继续创建的子进程和孙进程。
- Twinny 内部日志写入日志文件或应用界面。用户主动请求打开的终端、浏览器授权窗口及正常 GUI 不属于需要隐藏的窗口。

## Windows 原生桌面验收

在普通用户、非管理员 Windows 桌面上，对候选提交逐项实际运行并观察窗口；使用过程记录或窗口/进程观察工具记录证据。任何非用户主动请求的控制台窗口出现或瞬间闪现，都判定为 **FAIL**。

| 场景 | 必须验证 |
| --- | --- |
| 冷启动与退出 | Twinny 启动、后台服务及退出无控制台窗口；退出码和日志正确 |
| 安装与升级 | 当前用户权限可安装、升级、恢复配置与凭据；升级助手和重启无窗口闪现 |
| 正式安装包 | GUI EXE 安装、静默部署、覆盖升级、失败回滚、卸载/重装可用；验证应用列表入口、开始菜单项、可选桌面项及 SHA-256 |
| Codex 执行 | 默认发现官方 `%USERPROFILE%\.codex` / `~/.codex`，保留用户显式 `CODEX_HOME`（包括既有 `codex-3rdparty`）、IKunCode 与 `gpt-6.1-terra high` 配置；真实 Codex 请求可启动 App Server 并返回结果 |
| Shell 与 Git | Git Bash、PowerShell、CMD、Git 和 GitHub CLI 的文件、网络及仓库操作可用；不产生可见黑框 |
| Codex 认证 | ChatGPT 原生登录默认推荐；浏览器/官方设备授权只调用 Codex CLI 支持的流程；检查已有登录状态、账号切换、退出、重新授权及凭据保留；分别验证官方 API Key 与 Responses 兼容 Provider，不混用认证状态、不自动回退 |
| 环境与迁移 | 自动检测/手动选择 CLI 和 `CODEX_HOME`；新建独立环境；复制 Skills/MCP/AGENTS；逐项冲突处理、失败回滚；不复制认证密钥；现有会话不中断；验证 Skills 可发现和 MCP 加载 |
| 配置与供应商管理 | 无 CC Switch 安装/进程也可读取官方配置；识别已有账号登录状态、模型、推理强度、供应商、profiles、MCP、Skills、AGENTS 与兼容会话；增删改/切换只修改供应商字段，保留未知键和 MCP；CLI/其他管理器外部编辑时拒绝旧版本写入；配置备份、原子更新和失败恢复可用；只用 Responses API，不接收/回传明文凭据 |
| 飞书 OAuth | 保留既有飞书授权；它与 Codex 账号相互独立。授权时仅显示用户请求的浏览器 GUI，后台回调监听不弹控制台 |
| 并发与长跑 | 双会话并行、Steer、`/goal` 长跑、异常退出恢复、子进程回收、断线重连和会话恢复正常 |
| 后台计划任务 | 普通用户权限注册、启动、停止、日志读取与重启恢复正常，且无控制台窗口 |

每次验收记录 Windows 版本、是否为管理员、用户令牌类型、提交 SHA、操作步骤、进程链、窗口观察结果、权限错误原文及日志位置。未能在真实 Windows 桌面执行的项目标记为 **NOT VERIFIED**，不得以模拟、单测或静态检查替代。

## 可信线上集成测试

- 普通 `pull_request` CI 不注入 Repository Secrets。线上工作流仅允许可信仓库分支受控触发，并把 `OPENAI_API_KEY`、`TWINNY_LARK_APP_ID`、`TWINNY_LARK_APP_SECRET` 限定传给必要步骤；fork PR 和不可信代码不得接触 Secrets。
- 以低 Token、低费用真实请求验证 OpenAI Responses、官方 Codex App Server 和 Rust 网络路径；飞书认证与消息测试限定隔离授权会话。ChatGPT 原生登录须独立做桌面授权验收。
- 任何真实集成结果均须脱敏；报告不含凭据或敏感响应体。失败必须标为失败，不可用 Mock 代替。测试不能改变生产默认供应商或触发自动付费回退。
## 权限受限的受管执行层

若当前自动化环境拒绝任务计划程序、桌面交互、进程终止或其他 OS 操作，先保存可核验错误（例如拒绝访问/HRESULT），区分 Twinny 代码路径与受管执行层的能力边界。不得自动提升权限或修改系统策略。该场景仍为 **NOT VERIFIED**，需在用户普通桌面权限环境中另行完成验收。

## 原生编译与发行符号

- 使用官方 stable Rust；Windows 用 MSVC ABI 和 `link.exe` 原生构建，Linux 用 GNU ABI，可使用 Clang/LLVM LLD；macOS 使用原生 Apple 工具链。各平台 CI 必须由对应原生 Runner 执行。
- Windows 不以 MinGW 为默认生产工具链。`lld-link` 仅可作为验证过的开发加速选项。
- Release 启用 Thin LTO；体积裁剪必须保留并归档独立 PDB/dSYM/debug 符号等平台符号文件。验收构建产物时确认符号与二进制版本对应。
## 跨平台回归门禁

- Windows 修复不得改变 Linux/macOS 的 Shell、服务、进程组信号、文件权限或安装行为。
- CI 保留完整测试、类型检查、构建及发行包检查；有效的 Kody/独立审查意见须先处理，禁止通过跳过适用测试或放宽门禁获得通过。
- Windows 正式 Release 必须附带标准 EXE 安装包及其 SHA-256；条件允许时也附 MSI。ZIP 只能作为补充。签名状态必须来自有效 Authenticode 验证结果。
- Windows 上为其他操作系统专属实现编写的测试应通过显式平台依赖或注入验证；测试不能使用宿主平台路径运算去错误模拟另一平台的路径语义。
