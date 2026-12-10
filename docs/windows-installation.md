# Twinny Windows 安装与发行

## 安装与运行模型

Windows AMD64 为主验收环境。保留 Rust 与 Tauri，采用 MSIX Full Trust Win32。Windows 管理只读安装位置，配置、授权、会话、数据库、日志和可独立更新的官方 Codex 及工具链放在适当的用户可写目录，沿用用户已选的 TWINNY_HOME 和配置域。支持 Unicode、空格路径及普通用户运行。便携 ZIP、7z 支持用户自选位置、独立可写目录和主实例互斥，不混用安装版数据。以前的用户级安装位置和安装向导作为迁移入口使用。

使用稳定 Package Identity、Publisher、应用 ID、图标和 App Execution Alias。开机自启的用户选择和各渠道验收见[平台规范](acceptance/platform-matrix.md#长期规范跨平台运行打包与验收)。升级保留选择，卸载清理自身注册。支持 twinny CLI/TUI、必要 Daemon、自启、托盘、关窗后继续、无黑框和显式退出。同一用户的新旧应用不重复启动服务。验收 GUI、CLI、TUI、Daemon、Codex App Server、ACP、Kody、远程 Agent Network、官方运行时独立更新及数据持久性。是否修改单实例、自启或别名按真实安装行为核验。

## 构建与签名

使用 Windows SDK MakeAppx、SignTool 或经验证的兼容工具。构建 MSIX、MSIXBundle、AppInstaller 及两种便携包，检查架构、包内容、身份、签名和 SHA-256。统一项目 SemVer，构建时映射为合法的四段版本。比较实际发行通道版本及升级顺序，拒绝映射碰撞、回退和溢出。同一身份使用稳定 Publisher 与可信签名，保护密钥。签名缺席的测试包隔离身份，不宣称正式安装和发布通过。

GitHub Actions、README、下载页、安装文档及发行脚本共用真实资产与版本。GitHub Releases 发布安装包和校验文件，稳定 HTTPS AppInstaller 地址服务自动更新。保留一条命令安装，按系统与已验证资产选择合适方式。保持系统签名验证、权限和网络边界。

## 更新、迁移和恢复

安装更新前核对当前任务。持久化活动状态并安全延迟到可切换边界，更新后恢复实际可恢复任务。失败时保留日志、前一版本、配置和工作树。卸载程序、快捷入口、自启及自身托盘服务时保留用户数据，清除数据须显式授权。

从传统 MSI、WiX 及现有 EXE 候选迁移时，核实目标包身份、原数据路径、OAuth 和授权状态、后台服务归属、便携版互斥及回滚。通过完整真实迁移与安装验收后，清理被替代的安装器代码和 CI。迁移阶段保留既有可用入口。

## 实机验收

真实 Windows 普通用户完成全新安装、重新安装、修复、卸载、覆盖升级、AppInstaller 自动更新、安全延迟、失败回滚、数据恢复、传统安装迁移及一键安装。测试 GUI 关闭后本机与远程 Agent 继续执行、升级重启后的会话恢复、命令别名和便携隔离。按 [Windows 兼容验收](windows-compatibility-acceptance.md) 核实无黑框及日志，按 [CI 与发行](policies/ci-release.md) 核验最终资产下载、签名及 SHA-256。
