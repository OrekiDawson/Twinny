# Codex Twinny Bridge 安装指南 / Bridge installation

这份指南适用于 GitHub Releases 中的飞书／Lark 桥接版。它需要 Node.js **22.18.0 或更新版本**（含 npm）、已配置的 Codex CLI **0.153.4 或更新版本**，以及可以授权的飞书／Lark 机器人应用。桌面开发版见 [Twinny 首页](./README.md)。

This guide is for the Feishu/Lark bridge distributed on GitHub Releases. It requires Node.js **22.18.0 or newer** with npm, a configured Codex CLI **0.153.4 or newer**, and a Feishu/Lark bot app you can authorize. See the [Twinny homepage](./README.en.md) for desktop preview information.

## 安装发行包 / Install the release archive

从 [GitHub Releases](https://github.com/OrekiDawson/Twinny/releases) 下载同一版本的 `.tgz` 和 `SHA256SUMS`。进入下载目录，用以下命令核对 SHA-256，再安装。以下以 [已验证的 Alpha](https://github.com/OrekiDawson/Twinny/releases/tag/1.0.0-alpha.486659741690001) 为例。安装其他版本时，将示例文件名换成实际下载的文件名。

Download the `.tgz` and `SHA256SUMS` from the same [GitHub release](https://github.com/OrekiDawson/Twinny/releases). In the download directory, verify the SHA-256 before installing. These commands use the [verified Alpha](https://github.com/OrekiDawson/Twinny/releases/tag/1.0.0-alpha.486659741690001) as an example. Substitute the actual filename for any other version.

**Windows PowerShell**

```powershell
$archive = 'codex-twinny-bridge-1.0.0-alpha.486659741690001.tgz'
$entries = @(Get-Content -LiteralPath SHA256SUMS | Where-Object { ($_ -split '\s+', 2)[1] -eq $archive })
if ($entries.Count -ne 1) { throw 'Expected one SHA-256 entry for the archive' }
$expected = ($entries[0] -split '\s+', 2)[0]
if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ine $expected) { throw 'SHA-256 mismatch' }
npm.cmd install --global --offline --no-audit --no-fund ".\$archive"
if ($LASTEXITCODE -ne 0) { throw "npm install failed with exit code $LASTEXITCODE" }
codex-twinny-bridge.cmd --version
```

**Linux**

```sh
archive=codex-twinny-bridge-1.0.0-alpha.486659741690001.tgz
expected=$(awk -v name="$archive" 'substr($0, 67) == name && length($1) == 64 && $1 !~ /[^[:xdigit:]]/ {print tolower($1); count++} END {if (count != 1) exit 1}' SHA256SUMS) &&
actual=$(sha256sum "./$archive") &&
[ "${actual%% *}" = "$expected" ] &&
npm install --global --offline --no-audit --no-fund "./$archive" &&
codex-twinny-bridge --version
```

**macOS**

```sh
archive=codex-twinny-bridge-1.0.0-alpha.486659741690001.tgz
expected=$(awk -v name="$archive" 'substr($0, 67) == name && length($1) == 64 && $1 !~ /[^[:xdigit:]]/ {print tolower($1); count++} END {if (count != 1) exit 1}' SHA256SUMS) &&
actual=$(shasum -a 256 "./$archive") &&
[ "${actual%% *}" = "$expected" ] &&
npm install --global --offline --no-audit --no-fund "./$archive" &&
codex-twinny-bridge --version
```

## 授权并启动 / Authorize and start

运行 `codex-twinny-bridge install` 打开交互向导。它会询问 Codex 路径和配置目录，并引导你授权机器人。完成[飞书／Lark 应用配置](./docs/usage.md#飞书lark-应用配置)后，在机器人私聊发送 `/status`。授权和模型请求需要联网。Windows PowerShell 可使用上面的 `.cmd` 入口。

Run `codex-twinny-bridge install` for the interactive wizard. It asks for your Codex executable and configuration directory and guides you through bot authorization. Once you've completed [Feishu/Lark app setup](./docs/usage.md#飞书lark-应用配置), send `/status` in a direct message to the bot. Authorization and model requests require a network connection. On Windows PowerShell you can use the `.cmd` entry point shown above.

## 自动化安装 / Agent-assisted installation

`codex-twinny-bridge install agent` 以 NDJSON 输出进度。读取 `action_required` 时，将验证链接及授权码交由用户处理。完成后使用生成的 `guide_file_url` 完成应用配置，再运行 `codex-twinny-bridge status` 和 `codex-twinny-bridge doctor`。若使用自定义 `TWINNY_HOME`，后续命令沿用同一目录。保留既有配置、会话、任务及凭据。

`codex-twinny-bridge install agent` reports progress as NDJSON. When it emits `action_required`, give the verification link and authorization code to the user. Afterward, open the generated `guide_file_url` to complete the app setup, then run `codex-twinny-bridge status` and `codex-twinny-bridge doctor`. Keep using the same `TWINNY_HOME` if you chose a custom one. Preserve existing configuration, sessions, tasks, and credentials.

## 重试设置 / Retry settings

包含原生重试工具的发行包提供 `twinny-retry --help`。运行配置命令时指定 Codex 程序、`CODEX_HOME` 与项目目录。使用 `show-default` 查看配置域默认值，`set-default request 0` 关闭该域默认的请求重试，`reset-defaults` 恢复请求重试与流重连的默认继承。使用 `show <Provider>` 查看供应商覆盖，`set <Provider> request inherit` 清除请求重试覆盖，`reset-provider <Provider>` 清除该供应商的两项覆盖。`reset-connections` 清除该域的连接重试覆盖。已有会话继续使用启动时的配置。

Run `twinny-retry --help` in releases that ship the native retry tool. Configuration commands take the Codex executable, `CODEX_HOME`, and the project directory. Use `show-default` to inspect the configuration domain, `set-default request 0` to disable request retries by default, and `reset-defaults` to restore inheritance for request retries and stream reconnects. Use `show <Provider>` to see provider overrides, `set <Provider> request inherit` to clear its request retry override, or `reset-provider <Provider>` to clear both overrides. Use `reset-connections` to restore the engine’s connection retry behavior for that domain. Existing sessions keep their startup settings.

## 历史版本 / Older releases

旧版 npm 注册表安装及服务说明保留在[此前的安装文档](https://github.com/OrekiDawson/Twinny/blob/411883bc9b281d500418c06156ef55df30836c47/agent_installation_guide.md)。安装或更新当前桥接版时，使用 GitHub Releases 发布的目标版本。

The [previous installation guide](https://github.com/OrekiDawson/Twinny/blob/411883bc9b281d500418c06156ef55df30836c47/agent_installation_guide.md) documents the old npm registry installation and service options. For a current bridge installation or update, use the intended version from GitHub Releases.
