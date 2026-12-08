export type SnapshotIdentity = {
  repository: string;
  pullRequest: { number: number };
  snapshot: string;
  headSha: string;
};

export function sameSnapshot(a: SnapshotIdentity, b: SnapshotIdentity): boolean {
  return !!a.snapshot && a.snapshot === b.snapshot && a.repository === b.repository &&
    a.pullRequest.number === b.pullRequest.number && a.headSha === b.headSha;
}

export function coverageKey(coverage: string): "current" | "running" | "failed" | "stale" | "unknown" {
  switch (coverage) {
    case "current": return "current";
    case "running-or-queued": return "running";
    case "failed": return "failed";
    case "stale": return "stale";
    default: return "unknown";
  }
}

type ReviewTarget = { repository: string; pullRequest: { number: number; headSha: string } };
type FindingTarget = { repository: string; pullRequest: { number: number }; headSha: string };

export function coverageForResults(coverage: string, status: ReviewTarget, findings: FindingTarget | null): ReturnType<typeof coverageKey> | "inconsistent" {
  if (findings && (status.repository !== findings.repository || status.pullRequest.number !== findings.pullRequest.number || status.pullRequest.headSha !== findings.headSha)) {
    return "inconsistent";
  }
  return coverageKey(coverage);
}

const 中文审查字段: Record<string, string> = {
  critical: "严重", high: "高", medium: "中", low: "低", unknown: "未知",
  resolved: "已解决", unresolved: "未解决", outdated: "已过期",
  thread: "审查线程", "root-comment": "PR 评论", review: "审查正文",
  success: "已完成", failed: "失败", error: "失败", pending: "排队中",
  in_progress: "进行中", skipped: "已跳过", paused_retryable: "已暂停",
  approved: "已批准", changes_requested: "要求修改", commented: "已评论", dismissed: "已撤销"
};

export function reviewField(value: string | null | undefined, locale: "zh-CN" | "en-US"): string {
  if (!value) return locale === "zh-CN" ? "未知" : "Unknown";
  if (locale === "en-US") return value;
  return Object.hasOwn(中文审查字段, value) ? 中文审查字段[value] : `未知（${value}）`;
}
