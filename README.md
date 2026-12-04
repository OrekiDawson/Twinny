<div align="center">

<img src="./configs/banner.png" alt="Codex Twinny Bridge" width="760">

# Codex Twinny Bridge

**把 Codex 留在电脑上，把开发现场带到飞书。**

[![GitHub Release](https://img.shields.io/github/v/release/OrekiDawson/codex-twinny-bridge)](https://github.com/OrekiDawson/codex-twinny-bridge/releases)
[![MIT License](https://img.shields.io/github/license/OrekiDawson/codex-twinny-bridge)](./LICENSE)

[快速开始](#快速开始) · [使用与配置参考](./docs/usage.md) · [Agent 安装指南](./agent_installation_guide.md) · [English](./README.en.md)

</div>

## 为什么有这个项目？

不必为了查看 Codex 的进度一直守在终端前，也不必每次离开电脑就中断手里的开发任务。

Codex Twinny Bridge 把运行在自己电脑上的 Codex CLI 接入飞书（Feishu）或 Lark。你可以在手机上交代任务、补充需求、查看进度，也可以回到电脑继续原来的会话。代码、工作目录和工具执行仍然由本机上的 Codex 管理。

这个项目源自 [Twinny](https://github.com/hachiwii/twinny)。我希望保留原项目自然的聊天式开发体验，同时让 Codex 的运行环境、模型和 API 供应商真正由使用者自己选择。

## 能做什么

- **远程继续开发**：在私聊或群聊中发送任务，查看 Codex 的进度和结果；支持排队、打断、追加指令及持续目标。
- **一个话题，一个开发现场**：通过飞书话题区分任务，切换工作目录，恢复本机的 Codex 会话，或从现有会话分出新的探索方向。
- **自选模型与 API**：指定 Codex CLI 路径和 `CODEX_HOME`，复用官方或兼容的第三方 API 配置。当前主干恢复会话时会读取 Codex 的有效模型、供应商与推理强度，并保留适用的同供应商显式模型覆盖。
- **按用途隔离环境**：为个人与协作任务配置不同 profile，也可以通过 `TWINNY_HOME` 运行多个独立实例。
- **常驻后台**：使用操作系统的服务管理机制运行，不必一直打开终端；支持定时任务及飞书文档评论触发。

### 与原版 Twinny 的区别

本 Fork 重点改善可自定义的 Codex 环境、第三方供应商接入和会话恢复，并处理 Codex Desktop 权限配置对本地托管服务的影响。面向个人开发者的 `host` profile 支持完整本地执行权限，guest profile 则保留自身的权限策略。

它不是新的 AI 模型，也不是 API 中转站。模型能力、工具协议、上下文长度及费用仍取决于 Codex 版本和你选择的供应商。切换供应商时，双方必须具有兼容的协议和工具能力。

## 快速开始

### 1. 准备环境

- Node.js **22.18.0 或更高版本**，包含 npm。
- Codex CLI **0.153.4 或更高版本**。安装向导也可以在缺少 Codex 时协助安装。
- 一个飞书或 Lark 机器人应用，以及完成授权和事件订阅所需的权限。

| 平台 | 后台运行方式 |
| --- | --- |
| Linux | systemd user service |
| macOS | LaunchAgent；无 GUI 环境可选 LaunchDaemon |
| Windows | 用户级 Task Scheduler 计划任务 |
| WSL2 | 启用 systemd 时使用 user service，否则前台运行 |

### 2. 安装

**交给 Codex 安装**

如果电脑上已经有 Codex，可以把下面这段话发给它：

```text
阅读 https://github.com/OrekiDawson/codex-twinny-bridge/blob/main/agent_installation_guide.md，按照指南安装 Codex Twinny Bridge。保留我的现有 Codex 配置和会话，遇到需要本人授权的步骤时告诉我。
```

**手动安装**

在线安装：

当前稳定版使用 npm `latest`；下一目标版本为 `1.0.0`，尚待完整验收。`1.0.0-alpha.N` 和 `1.0.0-rc.N` 为预发行版，使用 npm `next`，不会自动替换稳定版。

同一版本的 RC 接管 `next` 后，后续 Alpha 不会回退该标签；详见发行恢复文档。

```sh
npm install -g codex-twinny-bridge
codex-twinny-bridge install
```

离线安装时，先从 [GitHub Releases](https://github.com/OrekiDawson/codex-twinny-bridge/releases) 下载所需版本的完整 `.tgz` 包，再将文件路径替换为实际路径：

```sh
npm install -g "./codex-twinny-bridge-VERSION.tgz" --offline --no-audit --no-fund
codex-twinny-bridge install
```

离线安装软件包不需要联网；配置飞书机器人和使用远程模型仍需要网络。普通用户只需 Node.js 和 npm，无需 pnpm。

安装向导会询问 Codex 程序路径、凭据方式与会话目录。根据提示完成飞书机器人注册、owner 授权及开发者后台配置。

默认使用 CC Switch 管理的 `~/.codex-3rdparty`；显式 `CODEX_HOME` 或 profile 配置可指定其他目录。`~/.codex` 留给 ChatGPT Desktop，项目工作目录通过 `-C` 指定，与配置目录分离。向导的免官方登录模式要求所选目录的 `config.toml` 已配置有效的 `model_provider`、供应商 `base_url` 和 `requires_openai_auth = false`。API 密钥请按照供应商的实际认证方式配置，不要写进公开仓库。

机器人使用飞书/Lark 的事件长连接（WebSocket），无需为了接收消息额外开放公网回调端口。具体权限、事件订阅和菜单配置见 [飞书/Lark 应用配置](./docs/usage.md#飞书lark-应用配置)。

### 3. 开始聊天

安装完成后，向机器人发送：

```text
/status
```

确认当前会话和模型状态，再发送普通消息。例如：

```text
检查当前项目中尚未完成的任务，先修复一个可以独立验证的问题。
```

如果希望 Codex 持续执行一个明确目标：

```text
/goal 修复项目的登录流程并完成相关测试
```

在群聊中建议由 owner 先使用 `/activate owner_at host` 激活，仅允许 owner 通过 @ 机器人发送任务。不要在不可信的群聊中开放高权限 profile。

## 常用指令

| 指令 | 用途 |
| --- | --- |
| `/help` | 查看指令帮助 |
| `/status` | 查看线程、模型、Token 和队列状态 |
| `/workspace` / `/cd` | 查看或切换工作目录（owner） |
| `/resume` | 恢复本机已有 Codex 会话（owner） |
| `/goal <目标>` | 设置并运行持续目标 |
| `/steer <消息>` | 向正在执行的任务补充指令 |
| `/queue <消息>` | 将任务加入队列 |
| `/stop` | 停止当前任务并清空队列 |
| `/thread <消息>` | 为新任务建立独立话题 |
| `/fork <消息>` | 从当前会话分出新的话题 |
| `/model <模型> <强度>` | 更改当前线程后续使用的模型 |
| `/compact` | 压缩会话上下文 |

更多指令、组合语法、群聊权限、定时任务和跨线程工具见 [完整使用参考](./docs/usage.md#用法)。

## 管理后台服务

```sh
codex-twinny-bridge status
codex-twinny-bridge doctor
codex-twinny-bridge restart
codex-twinny-bridge update
```

`status` 查看服务状态，`doctor` 排查配置和运行环境。也可以使用 `start`、`stop`、`uninstall` 管理服务。自定义实例需要在每次调用时使用相同的 `TWINNY_HOME`。

## 权限与隐私

这是一座连接聊天软件与本地执行环境的桥，而不是面向陌生用户的沙箱服务。

当前主干的 `host` profile 使用 `danger-full-access`，可以在当前系统用户权限范围内执行命令，且无需逐次审批。请仅授权可信用户访问；协作场景使用独立 guest profile，限制文件、网络及工具权限。不要将高权限 host profile 绑定到允许所有成员发任务的群聊。

飞书应用密钥与主配置分开存放，具体位置因平台而异。支持遥测的构建可能发送经过处理的运行与可靠性数据，按项目设计不上传对话正文、API 密钥和凭据。可在 `config.toml` 中关闭：

```toml
[telemetry]
enabled = false
```

完整说明见 [安全与遥测](./docs/usage.md#安全说明)。

## 参与开发

欢迎提交 [Issue](https://github.com/OrekiDawson/codex-twinny-bridge/issues) 和 Pull Request。报告故障时，建议附上版本、操作系统、脱敏错误信息与复现步骤，不要提交 API Key、机器人密钥或私有会话。

本项目采用 TypeScript 和 Node.js。开发环境可使用：

```sh
git clone https://github.com/OrekiDawson/codex-twinny-bridge.git
cd codex-twinny-bridge
pnpm install --frozen-lockfile
pnpm typecheck
pnpm test
pnpm build
```

使用 pnpm 10.17.1，与仓库工具链保持一致。

## 致谢与许可

感谢 [hachiwii/twinny](https://github.com/hachiwii/twinny) 的原作者和贡献者。本项目基于 Twinny 修改与再发行，遵循 [MIT License](./LICENSE)。

希望你可以少守一会儿终端，多留一点时间给生活。
