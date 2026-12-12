import messages from "./messages.json" with { type: "json" };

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

export function reviewField(value: string | null | undefined, locale: keyof typeof messages, 显示原值 = false): string {
  const { reviewFields, reviewUnknown, reviewUnknownDetail } = messages[locale];
  if (!value) return reviewUnknown;
  if (Object.hasOwn(reviewFields, value)) return reviewFields[value as keyof typeof reviewFields];
  return 显示原值 ? reviewUnknownDetail.replace("{value}", () => value) : reviewUnknown;
}
