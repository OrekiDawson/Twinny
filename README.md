> **项目状态：Superseded（已被 DSH Go 替代），2026-12-24 起停止主动开发。** 推荐使用 [DSH Go](https://github.com/ccch1mneyyy/dsh-Go)。本仓库保留源码与历史，以下内容为历史开发记录，不代表仍在推进的路线图。

<div align="center">

<img src="./configs/logo.png" alt="Twinny" width="120">

# Twinny

跨平台 AI 开发工作台。Rust 核心，Codex 执行，桌面优先。

**公开 Alpha 提供飞书／Lark 桥接，桌面工作台处于开发预览。**

[GitHub Releases](https://github.com/OrekiDawson/Twinny/releases) · [快速开始](#快速开始) · [MIT 许可证](./LICENSE) · [English](./README.en.md)

</div>

## 为什么做 Twinny？

Twinny 的起点很简单。我离开电脑时，想在飞书里补一句「先别提交，跑完测试再说」，回来还能接着用同一个 Codex 会话。后来我发现，坐在电脑前也有类似的麻烦。改动在一个窗口，测试在另一个窗口，审查意见又在浏览器里。等我找齐这三样，往往已经忘了刚才想追问什么。

我想做一个自己愿意每天打开的工作台。任务交给 Codex，项目、会话和审查就在手边。哪条命令在跑、哪一步等我确认、哪处改动还要复审，我希望扫一眼就能接上。

![Twinny Windows 桌面开发版：首页、新建会话输入框和项目侧栏](./docs/assets/windows-workbench-preview.png)

*Windows 实机截图，来自运行中的桌面开发版。也可以查看 [Linux KDE Plasma 开发版](./docs/assets/linux-kde-workbench-preview.png)。公开 Alpha 下载目前提供飞书／Lark 桥接包。*

## 现在能用到什么

| 状态 | 当前能力 |
| --- | --- |
| **已交付 · 主干** | Rust 原生 Codex App Server 桥接、模型与推理档位校验、重试配置、Goal 读写与计量、本机会话查询、局域网 CLI 设备配对，以及 GitHub PR 与 Kody 审查集成。主干能力与具体版本的发行资产分别判断。 |
| **公开 Alpha · 可下载** | 通过飞书／Lark 连接本机 Codex，发送任务、查看进度、排队或插话，并按话题管理会话。 |
| **开发中 · 桌面预览** | Windows 实机运行了项目工作台、流式会话、命令审批、主窗口内设置和 Kody 审查视图，Linux 已启动 KDE 桌面开发版。Agent Link 已在 Windows 与 Debian 间双向实测隔离任务、同轮插话和结果回传。Windows 上的真实开发仍取决于官方命令沙箱可用，桌面集成和个人助理通信仍在开发。 |
| **规划** | Windows 与 Linux 同版本桌面发行、macOS 安装包、共享 Web 前端及 Android 入口。 |

## 平台与入口

- **桌面 GUI** 是主要入口。Windows 和 Linux 同步开发，计划同版本发布。Windows 计划提供 MSIX 与 ZIP／7z 便携版，Linux 计划提供 AppImage、原生软件包与一键安装。macOS 仍在路线中。
- **CLI** 面向脚本、自动化和其他 Agent。外部 Agent 联络接口正在完善，设计上区分排队和运行中插话。实时插话通过官方 Codex App Server 的 Steer 能力执行。
- **终端界面（TUI）** 在桌面不可用时直接使用[官方 Codex TUI](https://github.com/openai/codex)。飞书／Lark 已有独立的聊天入口，微信面向后续个人助理通信。

## 快速开始

想体验桌面？上面的 Windows 截图来自 [Windows 开发版](https://github.com/OrekiDawson/Twinny/blob/30066eb6a00750551c9125d071634e4c60db8ae8/desktop/README.md)，当前还没有公开桌面安装包。

想现在就从飞书给本机 Codex 派个任务？从 [GitHub Releases](https://github.com/OrekiDawson/Twinny/releases) 选择标有 Alpha 的版本。[示例 Alpha](https://github.com/OrekiDawson/Twinny/releases/tag/1.0.0-alpha.486659741690001) 提供 `.tgz` 和 `SHA256SUMS`，桥接包覆盖 Windows x64、Linux x64 和 macOS Intel／Apple Silicon。

1. 准备 Node.js **22.18.0 或更新版本**（含 npm）、已配置的 Codex CLI **0.153.4 或更新版本**，以及可授权的飞书／Lark 机器人应用。按[桥接版安装指南](./agent_installation_guide.md) 校验并安装发行包。
2. 启动向导并完成机器人授权。需要时可查阅[飞书／Lark 应用配置](./docs/usage.md#飞书lark-应用配置)。
3. 在机器人私聊中发 `/status`。确认连接后，给它一件具体的小事，例如「找出这个项目最快的测试命令，跑一次，告诉我结果」。

## 从一台电脑到多台

如果所选发行提供 Windows 或 Linux AMD64 的 Agent Link ZIP，解压即可运行配对和联络命令。按[独立 CLI 指南](./docs/architecture/agent-link.md)核对 SHA-256，并为接收端配置本机的官方 Codex。

我希望把 Linux 构建交给另一台设备时，还能在 Windows 上接着问一句「现在跑到哪儿了？」这就是 Agent Link 要解决的问题。本机会话查询已经进入主干，跨设备任务正在用真实的 Windows 和 Debian 验证。桌面预览已有助理入口，查询与委派的桌面集成、跨渠道共用助理会话仍在开发。

## 让 Kody 再看一眼

Codex 写代码，Kody 从另一头看差异。Twinny 的 Rust 核心通过 GitHub 和 Kodus CLI 获取审查证据，桌面开发版可查看真实 PR 的检查与审查意见。提交修复后，仍以当前提交对应的 CI 和独立复审为准。服务异常、跳过和通过各有自己的状态。面板里的修复委派与完整复审交互还在完善。

## 工作台如何运转

**Rust / Tokio** 负责宿主逻辑和异步工作，**官方 Codex App Server** 负责执行、会话与审批协议。桌面预览使用 **Tauri 2、React、TypeScript** 和 **Material Design 3**，让项目、任务和审查各有自己的位置。公开桥接 Alpha 仍需 Node.js。下一步先退役旧后端，让 Windows 和 Linux 用户能运行原生版本，并用它跨机开发 WowType。原生版的目标是让用户装好就能用，运行时无需 Python 或 Node.js。完成双机交付后，我再用 Rust `xtask` 逐步接管仓库自有的 Python 构建、检查和发行工具。[架构文档](./docs/architecture/twinny.md) · [Codex App Server](https://developers.openai.com/codex/app-server)

我选了 [WowType](https://github.com/Gloridust/WowType) 做第一个长期用 Twinny 开发的真实项目。输入法有具体的需求、目标平台和回归问题。一次开发如果卡在改文件、接续会话或查审查意见上，这些问题也会回到 Twinny 的开发优先级里。WowType 的有效改动照常走自己的测试、审查和交付流程。

## 隐私与权限

飞书共享群若使用 `host` 配置，有权触发机器人的成员会继承宿主的完全访问执行权限。共享群请使用最小权限的独立配置。见[安全说明](./docs/usage.md#安全说明)。

代码、工作目录与工具执行由本机 Codex 管理。远程模型和已绑定的聊天服务会处理各自所需的数据，实际访问范围取决于 Codex 的权限模式、所选服务和账号授权。启用遥测的桥接构建可能发送脱敏的运行与用量事件，采集范围和关闭方式见[遥测说明](./docs/usage.md#telemetry)。

## 参与开发

欢迎提交复现清晰的 [Issue](https://github.com/OrekiDawson/Twinny/issues) 或改动集中的 PR。开始前请读[贡献与开发规则](./AGENTS.md)，反馈问题时可以附上平台、版本和脱敏日志。

感谢 [hachiwii 和原版 Twinny](https://github.com/hachiwii/twinny) 的贡献者，让我从一条好用的飞书桥接开始，也感谢 [Codex](https://github.com/openai/codex)、[Kodus](https://kodus.io/) 与 [Twinny 贡献者](https://github.com/OrekiDawson/Twinny/graphs/contributors)。项目按 [MIT 许可证](./LICENSE) 发布并保留原版权声明。第三方资源遵循各自许可。
