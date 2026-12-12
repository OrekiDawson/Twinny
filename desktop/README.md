# Twinny desktop bootstrap

The desktop preview opens local folders from the system picker, keeps recent projects
in the sidebar, and offers a separate Personal Assistant workspace. The Rust core
queries the locally installed Codex App Server using the inherited CODEX_HOME.
Search and archived chats use App Server filters, with 50 chats per page.
New chats use their original App Server connection for sending and streaming
follow-up messages. The Rust host verifies the bound thread is idle before a
turn and records uncertain outcomes before dispatch. The Stop action sends
the active turn ID to the same connection and waits for Codex's terminal event.
Opening stored history uses a read-only request. Chats whose native connection
has closed remain read-only pending a coordinated resume.
In a live chat, Codex command and file change approval requests display their
available execution details and offer the decisions supported by the runtime.
The chat waits for Codex to resolve the request. Stop remains available while an
approval is pending. Other approval types remain subject to runtime protection.
Concurrent turns for the same session are rejected by the host. An uncertain
turn remains blocked across restarts. Checking its result only unblocks a turn
with a recorded turn ID and a matching terminal status and completion timestamp
in an idle or unloaded thread. Codex can project an unfinished turn as
interrupted without a completion timestamp. Those turns and records without a
turn ID remain blocked. Checking a cold turn uses `thread/read` without loading
its execution context or dispatching queued work.
Read-only requests close their separate App Server process after completion.
Kody review status and
original comments can be loaded for a local Git worktree and an optional pull
request number. The read-only view uses the native Kody service and requires
the Kodus and GitHub CLIs and their configured access. Status and comments
can fail independently; unavailable data is reported rather than inferred.

Use Settings in the sidebar or application menu to open settings in the
workbench window. The model menu links directly to Models. Return to the
workbench to continue the same chat and draft. Appearance follows the system
theme by default.

On Windows, closing the workbench hides its window and keeps its live Codex
connection running. Click the Twinny notification-area icon to restore it.
The icon menu opens settings, starts a chat, opens Personal Assistant, shows the
current workbench task, or quits Twinny. Quitting during an active desktop
operation asks for confirmation before stopping it.

Windows builds implementing the current launcher share one desktop instance
per OS user, including the installed and standalone executables. Launch Twinny
again to restore its window. A directory argument opens a project. A file
argument opens its containing directory and adds the file path to the
composer without sending a message. Relative arguments use the launcher's
working directory. An installed build can also receive
`twinny://open?path=C%3A%5CProjects%5CExample`. Launch targets wait while a turn
is running, and an existing draft can be kept while opening a pending target.
The desktop and its chat connections currently run in the same process.

On Windows x64, install Node.js, Python 3.8 or later, the stable Rust MSVC
toolchain, Visual Studio C++ build tools and WebView2. From a Visual Studio x64
developer prompt:

```text
cd desktop
npm ci
npm run tauri -- build --no-bundle
```

本地桌面验收使用 `npm run build:acceptance`，将候选及运行时暂存到当前用户的持久目录。按任务书完成实机验收后，用 `npm run build:acceptance -- --promote <版本目录>` 原子更新桌面「Twinny」。正在使用的应用继续运行，下次启动使用新版本。首次构建可用 `TWINNY_ACCEPTANCE_RUNTIME` 指定经校验的官方 Codex 运行时目录。

The executable is created in `src-tauri/target/release/`. This build does not
create an installer, bundle Codex, or validate installation, updates, signing,
or ordinary-user release acceptance. Those require separate implementation and
verification before shipping. An experimental NSIS package can be built with
`npm run tauri -- build --config src-tauri/tauri.candidate.conf.json --bundles nsis`.
The candidate installer rejects silent, passive and updater installs over a newer
version registered under the same product name. An interactive user may still
uninstall the newer version and install an older one.
It is not an Alpha installer: the required installation directory, startup
choice, channel conflict detection, upgrade, rollback, signing and isolated
ordinary-user installation checks have not been implemented or verified.

## 品牌图标

以仓库根目录下的 `configs/logo.png` 为唯一母版。运行 `npm ci` 后使用
`npm run generate:icons` 更新 Tauri 应用图标、Windows 安装及卸载图标和 Web favicon。
桌面前端构建会核对已提交资源是否与当前母版一致。只分发实际接入的资源，系统托盘、
Android 启动器及 PWA 图标随对应产品入口验收。
