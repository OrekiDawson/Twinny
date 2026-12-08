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
