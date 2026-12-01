# 上游 Twinny 指令基线

基线来自 `hachiwii/twinny` 的 `master` 提交
`8c8abd08db249be5f11f6ee6f677f3e51ab11974`。本仓库与上游
`release/1.6.0` 引用的共同历史为 `a6aa654a6a6dc0227bf7c8f2cac973d5a8dd0dc5`。

上游消息解析器注册的指令：

`/stop`、`/next`、`/steer`、`/status`、`/workspace`、`/cd`、`/model`、
`/effort`、`/new`、`/thread`、`/fork`、`/resume`、`/watch`、`/cron`、
`/help`、`/activate`、`/pair`、`/reload`、`/restart`、`/upgrade`、
`/deactivate`、`/queue`、`/side`、`/btw`、`/goal`、`/plan`、`/exit`、
`/compact`、`/rewind`、`/rollback`、`/logo`、`/twinny`、`/banner`。

上游还提供机器人菜单和卡片操作入口；指令别名、会话类型、权限和交互动作
均需按实际契约验证，不能仅凭注册表判定功能正常。
机器人菜单事件包括 `stop`、`new`、`queue`、`status`、`help` 和
`new_session`（含 `new-session`、`new session`、`new_conversation`、
`new-conversation` 别名）。卡片操作清单仍待完整核对。
