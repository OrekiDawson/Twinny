# main 分支保护与验收

2026-12-05 通过 GitHub API 核验，仓库 `OrekiDawson/Twinny` 的 main 适用仓库 Ruleset `28808752`，状态为 active，目标为 `refs/heads/main`，无绕过者。规则要求通过 PR，禁止删除和非快进推送；最低人工审批数为零。发行标签另受 Ruleset `28478521` 保护，不能因调整分支保护而改变。

当前必需的常规 CI 与候选包检查来自 GitHub Actions（App ID `15368`）：`类型检查、测试与构建`、`候选包安装检查 (ubuntu-latest)`、`候选包安装检查 (macos-latest)` 和 `候选包安装检查 (windows-latest)`。在 PR #71 的 HEAD `f243b801ebf50c97aa6a750af27a37a3e919615e` 上，这四项均实际通过；此前检查运行期间该 PR 显示 `BLOCKED`。这一观察不证明失败检查的实际拒绝行为。

Rust 的 `Rust 检查门禁` 及三平台矩阵在同一 HEAD 实际通过，来源为 GitHub Actions。以 #71 分支为基线的纯文档 PR #72 在 HEAD `f57b73b` 上实际报告范围判断成功、矩阵 skipped、汇总检查成功，来源均为 GitHub Actions。该工作流已合并至 main。PR #80 的 HEAD `a4ab39a` 验证无关变更范围判断成功、矩阵跳过且汇总成功；PR #63 的 HEAD `ae48e33` 验证三平台及汇总成功，HEAD `8d8865a` 的 macOS 测试失败且汇总失败。main 的合并提交 `2017223` 触发三平台工作区检查并通过。Ruleset `28808752` 已将 `Rust 检查门禁` 绑定 GitHub Actions App ID `15368` 设为必需，API 回读确认生效；#63 在失败检查期间显示 BLOCKED，但同时存在其他未完成检查，不能单凭此状态证明 Rust 检查独立拦截。

同一 HEAD 的 `Kody Code Review`（App ID `413034`）和 `Socket Security: Project Report`、`Socket Security: Pull Request Alerts`（App ID `156372`）实际报告成功。2026-12-05 检查最近 12 个开放或已合并 PR 的 HEAD，两个 Socket 检查均成功上报，覆盖文档及 Draft PR；Socket App 订阅了 PR 事件。随后将两个检查及其 App ID 加入 main Ruleset，API 返回 active 且保留原检查及无绕过者。其完整远端触发配置无法读取，历史成功不能保证未来所有事件均上报；Socket 的 skipped、neutral 或缺失仍须按实际情况核验。2026-12-05 通过 `gh api repos/OrekiDawson/Twinny/rulesets/28808752` 回读确认：active 的 main Ruleset 将 `Kody Code Review` 绑定 App ID `413034` 列为必需检查，保留原有 CI、Socket 检查及空绕过者；Business Logic Review 未列为必需项。PR #63 的 Kody 检查曾因短时间多次推送而 skipped，GitHub 仍显示可合并；按项目规范，该结果缺少必要审查覆盖，不能合并。GitHub 将 required check 的 skipped 和 neutral 视为满足条件，直接要求 Kody 检查无法落实项目的审查覆盖规则。

后续变更必须依据最新真实 Check Run、来源及 Ruleset 重新验证，不以本记录代替当前状态。新增必需检查前须确认每种适用 PR 都能上报，核对失败、取消、跳过与缺失状态，防止循环依赖和永久等待；候选包检查运行于合并前，正式发行运行于合并后，不得把合并后发行设为合并前必需检查。不得通过伪造状态、移除必要检查或常规绕过规则解决阻断。
