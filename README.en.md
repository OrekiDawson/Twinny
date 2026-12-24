> **Status: Superseded by [DSH Go](https://github.com/ccch1mneyyy/dsh-Go) as of 2026-12-24.** Active development has ended. Source and history are retained; the following describes the historical project, not an active roadmap.

<div align="center">

<img src="./configs/logo.png" alt="Twinny" width="120">

# Twinny

A cross-platform AI development workbench. Built in Rust, powered by Codex, designed for the desktop.

**The public Alpha provides the Feishu/Lark bridge. The desktop workbench is in development.**

[GitHub Releases](https://github.com/OrekiDawson/Twinny/releases) · [Quick start](#quick-start) · [MIT License](./LICENSE) · [简体中文](./README.md)

</div>

## Why I built Twinny

It started with a small request I wanted to send from my phone: “Hold off on committing until the tests finish.” I wanted to send it in Lark and pick up the same Codex session when I got back. At my desk I had a similar problem. The diff was in one window, the tests in another, and the review in my browser. By the time I found all three, I'd often forgotten my next question.

I wanted a workbench I'd happily open every day. Codex does the work, with projects, sessions, and reviews close at hand. A quick look should tell me what's running, what needs my approval, and which change still needs a second look.

![Twinny desktop development build on Windows, showing the project sidebar and new-chat composer](./docs/assets/windows-workbench-preview.png)

*Captured from a running Windows desktop development build. See the [Linux preview on KDE Plasma](./docs/assets/linux-kde-workbench-preview.png) as well. The public Alpha download currently provides the Feishu/Lark bridge.*

## What you can use today

| Status | Capabilities |
| --- | --- |
| **Delivered on main** | A native Rust bridge to Codex App Server, model and reasoning effort validation, retry settings, Goal management and accounting, local session queries, LAN device pairing from the CLI, and GitHub PR and Kody review integration. Check the release assets for what is packaged in each version. |
| **Public Alpha · downloadable** | Connect your local Codex to Feishu/Lark to send tasks, follow progress, queue messages or steer an active turn, and organize sessions by topic. |
| **In development · desktop preview** | The project workbench, streaming chats, command approvals, in-window settings, and the Kody review view have run on Windows. A Linux desktop development build has launched on KDE Plasma. Agent Link has run isolated tasks in both directions between Windows and Debian, steered active turns, and returned results. Development on a Windows host depends on a working official command sandbox. Desktop integration and assistant messaging are in development. |
| **Planned** | Same-version Windows and Linux desktop releases, a macOS installer, a shared web frontend, and an Android client. |

## Platforms and ways to use Twinny

- **Desktop GUI** is the primary interface. Windows and Linux are being developed in parallel and are planned to ship on the same version. Windows is slated for MSIX and portable ZIP and 7z builds, and Linux for AppImage, native packages, and a one-command installer. macOS remains on the roadmap.
- **CLI** is for scripts, automation, and other agents. The external-agent interface is in development and distinguishes queuing a message from steering an active turn. Live steering uses the official Codex App Server capability.
- **Terminal UI** is the fallback when the desktop is unavailable and uses the [official Codex TUI](https://github.com/openai/codex) directly. Feishu/Lark already has its own chat entry point. WeChat is intended for future personal assistant messaging.

## Quick start

Want to see the desktop? The screenshot above comes from the [Windows development build](https://github.com/OrekiDawson/Twinny/blob/30066eb6a00750551c9125d071634e4c60db8ae8/desktop/README.md). A public desktop installer is pending.

Want to give your local Codex something to do from Feishu or Lark? Pick an Alpha on [GitHub Releases](https://github.com/OrekiDawson/Twinny/releases). This [example Alpha](https://github.com/OrekiDawson/Twinny/releases/tag/1.0.0-alpha.486659741690001) provides a `.tgz` and `SHA256SUMS`. Its bridge package covers Windows x64, Linux x64, and Intel and Apple Silicon Macs.

1. Have Node.js **22.18.0 or newer** with npm, a configured Codex CLI **0.153.4 or newer**, and a Feishu/Lark bot app you can authorize. Verify and install the package using the [bridge installation guide](./agent_installation_guide.md).
2. Run the installer and authorize the bot. See [Feishu/Lark app setup](./docs/usage.md#飞书lark-应用配置) for the platform settings.
3. Send `/status` in a direct message to the bot. Once connected, try a small task like “Find the quickest test command for this project, run it once, and tell me what happened.”

## From one computer to several

If your selected release includes a Windows or Linux AMD64 Agent Link ZIP, you can extract it and run the pairing and session commands directly. The [standalone CLI guide](./docs/architecture/agent-link.md) covers SHA-256 verification and configuring the receiving machine’s official Codex runtime.

I want to send a Linux build to another machine and still be able to ask “Where did it get to?” from Windows. That’s the problem Agent Link is meant to solve. Local session queries are on main, and I’m testing remote tasks on Windows and Debian machines. The desktop preview has an assistant entry point. Connecting it to task lookup, delegation, and a shared conversation across channels is still in development.

## A second look with Kody

Codex writes the code. Kody takes a fresh look at the diff. The Rust core retrieves review evidence through the GitHub and Kodus CLIs, and the desktop development build can display real PR checks and review comments. After a fix, the current commit still needs its CI results and an independent review. Service errors, skipped reviews, and passing checks each have their own status. Delegating fixes and managing the complete re-review workflow from the panel are in development.

## How it fits together

**Rust and Tokio** handle the host and its asynchronous work. The **official Codex App Server** provides execution, sessions, and the approval protocol. The desktop preview uses **Tauri 2, React, TypeScript**, and **Material Design 3** to put projects, tasks, and reviews within reach. The public bridge Alpha still runs on Node.js. First we’ll retire the old backend, ship native builds for Windows and Linux, and use them to work on WowType across machines. The goal is a native app you can install and run without Python or Node.js. Once that works across both machines, I’ll move the repo’s Python build, check, and release tools into a Rust `xtask`. [Architecture](./docs/architecture/twinny.md) · [Codex App Server](https://developers.openai.com/codex/app-server)

I chose [WowType](https://github.com/Gloridust/WowType), an input method with real features, target platforms, and regressions, as the first project to use Twinny long term. If editing a file, resuming a session, or finding a review comment slows that work down, it helps decide what Twinny needs next. Useful WowType changes go through its regular testing, review, and release process.

## Privacy and permissions

When a shared Feishu or Lark group uses the `host` profile, anyone allowed to trigger the bot can run tasks with the host’s full-access permissions. Use a separate, least-privilege profile for shared groups. See the [security guidance](./docs/usage.md#安全说明).

Your local Codex manages your code, working directories, and tool execution. Remote model providers and connected chat services process the data they need. Access depends on your Codex permission mode, the services you choose, and what you authorize. Bridge builds with telemetry enabled may send de-identified usage and reliability events. See [telemetry details](./docs/usage.md#telemetry) for the scope and opt-out.

## Contributing

Reproducible [issues](https://github.com/OrekiDawson/Twinny/issues) and focused pull requests are welcome. Read the [contributor guidelines](./AGENTS.md) before starting. A platform, version, and redacted log can make a report much easier to reproduce.

Thanks to [hachiwii and the original Twinny](https://github.com/hachiwii/twinny) contributors for the bridge that started this project, and to [Codex](https://github.com/openai/codex), [Kodus](https://kodus.io/), and [Twinny contributors](https://github.com/OrekiDawson/Twinny/graphs/contributors). Twinny is released under the [MIT License](./LICENSE) with the original copyright notice preserved. Third-party assets retain their own licenses.
