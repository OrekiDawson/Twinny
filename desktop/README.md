# Twinny desktop bootstrap

This is an early desktop host, not an Alpha release. It displays the version
returned by the native host. Refreshing sessions uses Twinny Core to query a
locally installed Codex app-server, using its inherited CODEX_HOME. Sessions
are loaded in pages of 50. Selecting one reads its returned
text messages and turn errors through a cold read. Sending messages is disabled
until the production turn coordinator and recovery barrier are integrated.
Interactive approval requests are not supported.
Concurrent turns for the same session are rejected by the host. An uncertain
turn remains blocked across restarts. Checking its result only unblocks a turn
with a recorded turn ID and a matching terminal status in an idle thread.
Older unknown turns without an ID remain blocked and require separate recovery.
Cold threads may report `notLoaded`; recovery does not resume them because a
resume can dispatch persisted queued work. They remain blocked until a safe
way to verify the result without dispatch is available.
The app-server process is closed after each request. Kody review status and
original comments can be loaded for a local Git worktree and an optional pull
request number. The read-only view uses the native Kody service and requires
the Kodus and GitHub CLIs and their configured access. Status and comments
can fail independently; unavailable data is reported rather than inferred.
Release readiness is not connected.

On Windows x64, install Node.js, the stable Rust MSVC toolchain, Visual Studio
C++ build tools and WebView2. From a Visual Studio x64 developer prompt:

```text
cd desktop
npm ci
npm run tauri -- build --no-bundle
```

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
