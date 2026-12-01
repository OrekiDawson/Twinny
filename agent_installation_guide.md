# Twinny Agent Installation Guide

Twinny ([https://github.com/OrekiDawson/codex-twinny-bridge](https://github.com/OrekiDawson/codex-twinny-bridge)) is a bridge between Feishu and Codex.

This guide is for a coding agent installing Codex Twinny Bridge through the non-interactive installer.

## Goal

Install Codex Twinny Bridge with:

```sh
npm install -g codex-twinny-bridge
codex-twinny-bridge install agent
```

For offline package installation, download the complete `.tgz` from GitHub Releases and use the actual local path:

```sh
npm install -g "./codex-twinny-bridge-VERSION.tgz" --offline --no-audit --no-fund
codex-twinny-bridge install agent
```

Feishu setup and remote model calls still require a network connection. Do not remove existing configuration, databases, sessions, or Goals during installation, updates, or uninstall.

Use the installed `codex-twinny-bridge` command for follow-up actions.

## Before Running

Run the installer in a background non-TTY shell process so stdout can be parsed as NDJSON.

Node.js 22.18.0 or newer with npm is required. Codex Twinny Bridge uses Node.js' built-in `node:sqlite` module.

## Recommended Command

Use the default homes unless the user requests another isolated instance:

```sh
codex-twinny-bridge install agent
```

For a custom home:

```sh
TWINNY_HOME="$HOME/.codex-twinny-bridge-work" CODEX_HOME="$HOME/.codex-3rdparty" codex-twinny-bridge install agent
```

Default agent-mode choices are:

- `--env-mode default`: import all recommended launch environment variables.
- `--install-codex auto`: install Codex CLI with npm if it is missing.
- `--install-lark-cli auto`: install lark-cli after Twinny resources are uploaded if it is missing.
- `--start true`: start the managed service after installation. In WSL2 without systemd, the installer cannot start a managed service and reports the foreground `codex-twinny-bridge run` command instead.
- `--system-daemon`: on macOS, install as a sudo-managed LaunchDaemon with `UserName` set to the current user. Use this when the installer reports that the current environment has no GUI LaunchAgent.

On native Windows, the installer creates a user-level Task Scheduler task. On Linux and WSL2 with systemd enabled, it creates a systemd user service.

Only override these when the user explicitly asks. For manual environment import, pass one `--env-key` per variable:

```sh
codex-twinny-bridge install agent --env-mode manual --env-key HTTP_PROXY --env-key HTTPS_PROXY
```

## Handling Installer Events

Read stdout line by line. Each line is a JSON object.

For `progress` events, keep waiting.

For `action_required` events, show the user the `verification_url` and `user_code`, then wait while the installer continues polling. These events are expected for:

- `bot_registration`: the user creates or authorizes the Feishu/Lark bot app in the browser.
- `owner_authorization`: the owner authorizes Twinny in the browser.

For `failed` events, report the `step`, `reason`, and `message`. Common recoveries:

- `codex_login`: ask the user to run `codex login`, then rerun the install command.
- `init`: the target `TWINNY_HOME` is not empty. Ask whether to use another home or clean the existing one.
- `bot_registration` or `owner_authorization`: ask the user to retry the browser flow and rerun the install command.

For `completed` events, record:

- `home`
- `app_id`
- `started`
- `guide_file_url`

Show `guide_file_url` to the user. It points to the local Twinny Feishu/Lark configuration guide generated for this bot app.

The installer stores secrets in Twinny home and should not print app secrets or access tokens. Do not echo secret files or environment values.

## After Install

Ask the user to open `guide_file_url` and finish the Feishu/Lark developer-console configuration shown there.

If the user cannot open the local page, read the file behind `guide_file_url` and summarize the required configuration steps. If you have browser-use, computer-use, or an equivalent browser automation capability, you can ask user to let you operate the browser.

Then verify:

```sh
codex-twinny-bridge status
codex-twinny-bridge doctor
```

If a custom home was used, pass the same `TWINNY_HOME` to every follow-up command.

## Updating Later

Update the installed Twinny runner with the same npm tag you want to install:

```sh
codex-twinny-bridge update
```

The update command restarts Twinny automatically when the current managed service uses the installed runner. To update without restart:

```sh
codex-twinny-bridge update --no-restart
```
