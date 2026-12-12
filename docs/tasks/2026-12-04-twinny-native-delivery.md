# Twinny 当前交付任务书

GitHub 为规范来源，按 [AGENTS](../../AGENTS.md) 核对主干与规范 PR，确认合并后的主干包含全部有效更新后从主干读取。[Space](https://chatgpt.com/space/page_2a5f7b4dcbe481919b8ad0c73c6764db) 显示同步副本。继承原 Goal、Thread、七天期限、累计计时、授权、工作树与成果。具体执行及验收按需读取[专题索引](twinny-delivery-reference.md)。

## 目标与顺序
交付好用的 AI 开发工作台及长期个人助理。Windows 台式机、Debian 13 KDE 笔记本、完整 Web 与移动浏览器均为 P0。先解除真实可用性阻断，收口 PR #197 及直接依赖（核实当前状态），并行交付各入口；不延长原期限，不干扰 AD MOD 或其他项目。非阻断重构、TS/Python 迁移后置。原七天期限已于 2026-12-11 超期，继续收口核心功能。按[设备调度规则](../policies/development.md#设备调度与平台验收)在 Windows 和 Debian 原生推进，仅 Debian 不可用时由 WSL2 接管。macOS ARM64 保留 GitHub Actions 构建、测试和打包，未执行的真实设备验收记为 NOT RUN。

## P0 交付
1. 稳定性：复现模型页未响应、供应商持续加载、代理测试等待，排查主线程、IPC、锁及子进程。移除正常 Turn 的 120 秒硬超时和全局忙碌锁，本地配置与远程模型获取解耦。代理测试在成功、断网、502/429、超时或取消后结束加载，给出对应结果并允许重试。切页返回无残留等待，其他会话始终可操作。
2. 工作台：项目、搜索、归档、三栏、设置、模型、附件、工具、终端、Diff、Plan/Clarify/Approval/Goal/Steer/Queue、停止及恢复，真实流式状态。Windows 和 Debian KDE 从项目整行右键与「⋮」实测共享 MD3 菜单的新建会话、打开目录和终端、重命名、项目设置及移除，覆盖键盘、Esc、外部关闭和边缘定位；支持触屏的桌面候选同时实测长按，按 AGENTS.md 核对三个入口的操作和可用性；无适用触屏设备时记为 NOT RUN。核对会话、文件、消息的区域菜单。Web 验证右键，移动浏览器验证长按与「⋮」，系统操作按可用宿主能力呈现。新会话居中显示输入框和至少 20 种本地化欢迎语，首条消息后输入框固定底部。四级权限实际生效。管理员授权由执行设备原生处理：Windows UAC、Linux polkit/pkexec 或 sudo、macOS 系统授权。仅指定会话及必要子进程提权，保留历史、Goal 与恢复状态，并验证取消、拒绝、隔离和撤销。
3. 配置：Provider 目录、认证、代理、重试、Shell、独立数据根及迁移；MCP/Skills 发现、迁移、调用、更新回滚。设置真实后台加载、保存及错误反馈。
4. GitHub/Kody：真实 Git/gh 检测、一键安装及认证，文件、暂存、提交、分支、工作树、远端、PR/CI；右栏真实问题、修复、独立复审、授权合并；离线及缺失依赖局部降级。
5. Agent Link：本机及 Windows/Debian 局域网发现、手动地址、配对、撤销、双向派生、独立会话联络、同步、回执、重连及后台运行。设备页真实状态、防火墙授权可拒绝且不阻断本机。个人助理独立身份、记忆、提醒、协调、备份。飞书、微信分别独立会话，支持 /new、/stop、/goal；Telegram P1，同样隔离。
6. Web：可启动部署，复用前端与 Rust 核心，IPC/Web API 分离；桌面全部业务功能等价，手机无需本地 Codex。简单密码认证按 AGENTS 执行。移动端抽屉、单栏、按需审查、触屏、软键盘、安全区、代码滚动与附件。
7. 发行：Windows MSIX/ZIP/7z、Linux AppImage/原生包、一键安装、受管 Codex/Kodus、更新回滚、签名、SHA-256、双语 README。两台开发设备固定桌面入口 Twinny，候选及启动资源存于工作树与构建清理范围外，全部适用验收通过后原子切换。清理和重启后从同一入口核对运行版本，另验证替换失败后仍启动上一已验收版本。
8. WowType：双机最小闭环后立即由 Twinny GUI 发起、管理和观察正式开发，常规 KimiArena GPT-6.2 Sol xhigh，授权切换例外按专题；ChatGPT Desktop 负责 Twinny 修复与双项目总控，不替代验收。真实项目成果独立交付。

## P1/P2
P1 设置 MD3 统一、代理文案与测试诊断、关于页分层、高级会话、助理扩展、Telegram、macOS、Maid Native Android、OCI/Helm、Nix、跨平台交互。P2 语音、高级多模态及低频体验。非阻断项不拖延 P0。

## 完成条件
- Windows/Linux 实机安装、升级、权限、长时运行、并发、恢复、真实项目开发；KDE 首验，覆盖 Wayland/X11 与 GNOME 兼容。桌面浏览器、Android 实机 Chrome、iPhone 实机 Safari 完整业务及移动交互验收，模拟不算实机通过。
- 验证所有入口会话实时可见、Subagent 仅父会话右栏、后台关窗继续、重启及断线去重、授权隔离；实际特权身份、取消及撤销；真实 Provider 与故障注入分域。
- 无预装 Git/gh/Node 环境验收运行时、独立安装、许可、更新回滚；真实 Git/Kody 闭环、数据路径、迁移、MCP/Skills 回滚、通信渠道及助理恢复。按[专题索引](twinny-delivery-reference.md)加载对应矩阵。
- 保留版本、实际操作、结果、性能及阻断证据。Windows C盘大型构建恢复前至少30GB，其他主机检查实际挂载点容量及 inode。期限届满未达标如实记录，不重置或延期。
