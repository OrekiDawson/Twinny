# Twinny 专项索引

按改动加载已有专题。任务书记录当前交付和完成条件，AGENTS.md 记录长期要求。版本、缺陷和操作证据随对应 PR 或 Issue 保存。

| 工作 | 专题 |
| --- | --- |
| 会话、Shell、权限及恢复 | [运行时交互](../policies/runtime-interactions.md) · [可靠性](2026-12-01-twinny-reliability.md) |
| 工作台、键盘、设置、字体与无障碍 | [平台与实机矩阵](../acceptance/platform-matrix.md) · [界面字体](../policies/gui-fonts.md) |
| Provider、代理、配置域、凭据与 WowType 指定模型 | [供应商、认证与安全](../policies/供应商认证与安全规则.md) |
| 设备发现、配对、授权、会话同步及真实双机开发 | [Agent Link](../architecture/agent-link.md) |
| 通信适配、个人助理、MCP、Skills 与各入口 | [产品架构](../architecture/twinny.md) |
| PR 收口、独立审查、构建及发行 | [开发协作](../policies/development.md) · [CI 与发行](../policies/ci-release.md) · [分支保护](../main分支保护验收.md) |
| Windows 签名、安装、升级及系统授权 | [Windows 安装](../windows-installation.md) · [Windows 证据口径](../windows-compatibility-acceptance.md) |

## 对应变更的验收重点

- 会话与权限。真实确认接收方、身份、配置域、项目和有效权限。运行未知时先只读核对副作用，关窗或重连后按原协议恢复。普通会话及 Subagent 按各自归属观察。系统级授权须在目标执行设备确认；测试拒绝、撤销及同一 Thread 和 Goal 的恢复。
- 设置与网络。通过独立配置域使用当前授权 Provider。分别验证配置读取、远程发现、服务级代理覆盖、取消以及错误恢复。可断网或故障注入的验证独立执行，避免改变用户系统代理。
- 发布与桌面入口。真实安装、升级、卸载和回滚，覆盖数据保全及规则归属。注入替换失败后，按版本和路径核对入口仍指向上一个已通过适用实机验收的候选，再从该入口启动。线上资产按 GitHub 当前发布记录验证签名和 SHA-256。
- 双机与移动端。先在 Windows 与 Debian 验证系统授权、发现、配对和断线恢复，再用指定模型执行实际 WowType 开发。分别在 Android Chrome 与 iPhone Safari 验收触屏、软键盘、安全区及完整业务权限。自动化和模拟仅提供回归证据。
