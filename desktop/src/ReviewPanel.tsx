import { invoke } from "@tauri-apps/api/core";
import { SettingsSelect } from "./SettingsSelect";
import { memo, useEffect, useRef, useState } from "react";
import { containsComposingInput } from "./composition";
import { Icon } from "./Icon";
import messages from "./messages.json";
import { ReviewLink, ReviewMarkdown } from "./ReviewMarkdown";
import { coverageForResults, reviewField, sameSnapshot } from "./review";
import type { Locale } from "./theme";

type Labels = typeof messages["en-US"];

type ReviewRecord = { status?: string; reviewedCommitSha?: string | null; createdAt?: string | null };
type ReviewStatus = { repository: string; coverage: string; reviewGate?: { state: string }; historyTruncated: boolean; localHeadSha: string; activeReview: ReviewRecord | null; recentReviews: ReviewRecord[]; currentEvidence: ReviewRecord | null; pullRequest: { number: number; headSha: string } };
type Finding = { id: string; kind?: string; threadId?: string | null; commitSha?: string | null; originalLine?: number | null; body?: string; type?: string; title?: string; summary?: string | null; bodyOmitted?: boolean; url?: string | null; author: string | null; path?: string | null; line?: number | null; status: string; severity: string };
type Findings = { repository: string; pullRequest: { number: number }; snapshot: string; headSha: string; findings: Finding[]; count: number; nextPage: string | null };
export type ProjectRepositories = [remote: string, repository: string][];

const 审查正文 = memo(ReviewMarkdown);

const 审查证据 = memo(function 审查证据({ item, labels }: { item: Finding; labels: Labels }) {
  const [已展开, 设置已展开] = useState(false);
  return <details onToggle={event => { if (event.currentTarget.open && !已展开) 设置已展开(true); }}>
    <summary>{labels.reviewEvidence}</summary>
    {已展开 && <>
      {item.bodyOmitted ? <p>{labels.reviewBodyOmitted}</p> : item.body &&
        <审查正文 body={item.body} source={item.url} failed={labels.reviewLinkFailed} 文案={labels.markdown} />}
      <p>{labels.reviewFindingId} · {item.id}</p>
      {item.threadId && <p>{labels.reviewThreadId} · {item.threadId}</p>}
      <p>{labels.reviewFindingCommit} · {item.commitSha || labels.reviewUnknown}</p>
      {item.url && <p><ReviewLink href={item.url} failed={labels.reviewLinkFailed}>{labels.reviewOpenComment}</ReviewLink></p>}
    </>}
  </details>;
});

function coverageLabel(coverage: ReturnType<typeof coverageForResults>, t: Labels): string {
  switch (coverage) {
    case "current": return t.reviewCoverageCurrent;
    case "running": return t.reviewCoverageRunning;
    case "failed": return t.reviewCoverageFailed;
    case "stale": return t.reviewCoverageStale;
    case "inconsistent": return t.reviewCoverageInconsistent;
    default: return t.reviewCoverageUnknown;
  }
}

type ReviewCheck = { name: string | null; state: string | null; conclusion: string | null };
type ReviewContext = { selection: "none" | "ambiguous" } | {
  selection: "resolved"; repository: string; branch: string; localHeadSha: string;
  pullRequest: { number: number; headSha: string; url: string };
  pullRequestBase: string | null; mergeState: string | null; checks: ReviewCheck[] | null;
};

export default function ReviewPanel({ workspace, locale, repositories, visible, close }: {
  workspace: string; locale: Locale; repositories: ProjectRepositories; visible: boolean; close: () => void;
}) {
  const t = messages[locale];
  const [repository, setRepository] = useState(repositories.length === 1 ? repositories[0][1] : "");
  const [pr, setPr] = useState("");
  const [context, setContext] = useState<ReviewContext | null>(null);
  const [status, setStatus] = useState<ReviewStatus | null>(null);
  const [findings, setFindings] = useState<Findings | null>(null);
  const [contextError, setContextError] = useState(false);
  const [statusError, setStatusError] = useState(false);
  const [findingsError, setFindingsError] = useState(false);
  const [loading, setLoading] = useState(false);
  const [target, setTarget] = useState<{workspace: string; repository: string; pr: number} | null>(null);
  const attempted = useRef(false);

  async function load(repository: string, pr: number) {
    const selected = { workspace, repository, pr };
    setTarget(selected);
    const [review, opinions] = await Promise.allSettled([
      invoke<ReviewStatus>("read_kody", { ...selected, kind: "status", next: null }),
      invoke<Findings>("read_kody", { ...selected, kind: "findings", next: null }),
    ]);
    if (review.status === "fulfilled") setStatus(review.value); else setStatusError(true);
    if (opinions.status === "fulfilled") setFindings(opinions.value); else setFindingsError(true);
  }

  function clearResults() {
    setContext(null);
    setContextError(false);
    setStatus(null);
    setStatusError(false);
    setFindings(null);
    setFindingsError(false);
    setTarget(null);
  }

  async function locate() {
    clearResults();
    setLoading(true);
    try {
      const result = await invoke<ReviewContext>("kody_workbench_context", { workspace });
      setContext(result);
      if (result.selection !== "resolved") return;
      setRepository(result.repository);
      setPr(String(result.pullRequest.number));
      await load(result.repository, result.pullRequest.number);
    } catch { setContextError(true); }
    finally { setLoading(false); }
  }

  useEffect(() => {
    if (!visible || attempted.current) return;
    attempted.current = true;
    void locate();
  }, [visible]);

  async function search(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (containsComposingInput(event.currentTarget)) return;
    const number = Number(pr);
    if (!repository || !Number.isSafeInteger(number) || number < 1) return;
    clearResults();
    setLoading(true);
    try { await load(repository, number); }
    finally { setLoading(false); }
  }

  async function more() {
    if (!target || !findings?.nextPage) return;
    setLoading(true);
    setFindingsError(false);
    try {
      const page = await invoke<Findings>("read_kody", { ...target, kind: "findings", next: findings.nextPage });
      if (!sameSnapshot(page, findings)) throw new Error("snapshot changed");
      setFindings({ ...page, findings: [...findings.findings, ...page.findings] });
    } catch { setFindingsError(true); }
    finally { setLoading(false); }
  }

  const resolved = context?.selection === "resolved" ? context : null;
  const heads = [resolved?.pullRequest.headSha, status?.pullRequest.headSha, findings?.headSha].filter(Boolean);
  const changed = new Set(heads).size > 1;
  const localHead = resolved?.localHeadSha ?? status?.localHeadSha;
  const prHead = resolved?.pullRequest.headSha ?? status?.pullRequest.headSha;
  const identified = resolved?.pullRequest ?? status?.pullRequest ?? findings?.pullRequest;
  const repo = resolved?.repository ?? target?.repository;
  const severityGroups = new Map<string, Finding[]>();
  for (const item of findings?.findings ?? []) {
    const group = severityGroups.get(item.severity) ?? [];
    group.push(item);
    severityGroups.set(item.severity, group);
  }
  const severityOrder = ["critical", "high", "medium", "low"];
  const ordered = [...severityGroups].sort(([left], [right]) =>
    (severityOrder.includes(left) ? severityOrder.indexOf(left) : severityOrder.length) -
    (severityOrder.includes(right) ? severityOrder.indexOf(right) : severityOrder.length));
  return <>
    <div className="review-heading"><h2>{t.review}</h2>
      <button type="button" className="quiet-button workbench-icon" aria-label={t.closeReview} title={t.closeReview} onClick={close}>
        <Icon name="close" />
      </button>
    </div>
    {identified && <div className="review-target">
      <h3>{resolved ? <ReviewLink href={resolved.pullRequest.url} failed={t.reviewLinkFailed}>
        {repo} #{identified.number}
      </ReviewLink> : `${repo} #${identified.number}`}</h3>
      {resolved && <p dir="auto">{resolved.branch}{resolved.pullRequestBase ? " → " + resolved.pullRequestBase : ""}</p>}
    </div>}
    {loading && <p role="status">{t.reviewLoading}</p>}
    {(contextError || statusError) && <p role="alert">{t.reviewStatusUnavailable}</p>}
    {context?.selection === "none" && <p>{t.reviewNoBranchPr}</p>}
    {context?.selection === "ambiguous" && <p>{t.reviewMultiplePrs}</p>}
    {changed && <p role="alert">{t.reviewHeadChanged}</p>}
    {localHead && prHead && localHead !== prHead && <p role="status">{t.reviewLocalHeadDiffers}</p>}
    <div className="review-actions">
      <button type="button" className="quiet-button icon-label" disabled={loading} onClick={() => void locate()}>
        <Icon name="refresh" />{t.reviewCurrentBranch}
      </button>
    </div>
    {resolved && !changed && <section className="review-summary">
      <p>{t.reviewMergeState} · {reviewField(resolved.mergeState?.toLowerCase(), locale)}</p>
      {resolved.checks?.length ? <details>
        <summary>{t.reviewChecks} ({resolved.checks.length})</summary>
        <ul>{resolved.checks.map((check, index) => <li key={index}>
          {check.name ?? t.reviewUnknown} · {reviewField((check.conclusion || check.state)?.toLowerCase(), locale, true)}
        </li>)}</ul>
      </details> : <p>{resolved.checks ? t.reviewNoChecks : t.reviewUnknown}</p>}
    </section>}
    {status && !changed && <section className="review-summary">
      <h3>{coverageLabel(coverageForResults(status.coverage, status, findings), t)}</h3>
      <p role="status">{t.reviewGateState[status.reviewGate?.state as keyof typeof t.reviewGateState] ?? t.reviewGateState.unknown}</p>
      <details>
        <summary>{t.reviewEvidence}</summary>
        <p>{t.reviewCoverageNotice}</p>
        <dl>
          <dt>{t.reviewHead}</dt><dd><code>{status.pullRequest.headSha}</code></dd>
          <dt>{t.reviewLocalHead}</dt><dd><code>{status.localHeadSha}</code></dd>
          <dt>{t.reviewReviewedHead}</dt><dd><code>{status.currentEvidence?.reviewedCommitSha || t.reviewUnknown}</code></dd>
          {status.activeReview && <><dt>{t.reviewActive}</dt><dd>{reviewField(status.activeReview.status, locale, true)} · {status.activeReview.reviewedCommitSha || t.reviewUnknown}</dd></>}
        </dl>
        {status.recentReviews?.length > 0 && <><p>{t.reviewRecent}</p>
          <ul>{status.recentReviews.map((record, index) => <li key={index}>
            <small>{reviewField(record.status, locale, true)} · {record.reviewedCommitSha || t.reviewUnknown}{record.createdAt ? " · " + record.createdAt : ""}</small>
          </li>)}</ul></>}
        {status.historyTruncated && <p role="status">{t.reviewHistoryTruncated}</p>}
      </details>
    </section>}
    {findingsError && <p role="alert">{t.reviewFindingsUnavailable}</p>}
    {findings && !changed && <section className="review-summary review-findings">
      <h3>{t.reviewFindings} ({findings.count})</h3>
      {!status && <details><summary>{t.reviewEvidence}</summary><p>{t.reviewHead} · <code>{findings.headSha}</code></p></details>}
      {ordered.map(([severity, items]) => <details key={severity} open>
        <summary><span className="review-chip" data-severity={severity}>{reviewField(severity, locale)}</span> ({items.length})</summary>
        <ul>{items.map(item => {
          const line = item.line ?? item.originalLine;
          return <li key={item.id}>
            {item.title && <p className="review-author">{item.title}</p>}
            {item.path && <p className="review-location" dir="auto">{item.path}{line == null ? "" : ":" + line}</p>}
            <div className="review-item-meta">
              {item.type && <span className="review-chip">{reviewField(item.type, locale)}</span>}
              <small>{reviewField(item.status, locale)} · {item.author || t.reviewUnknown}</small>
            </div>
            {item.summary && <审查正文 body={item.summary} source={item.url} failed={t.reviewLinkFailed} 文案={t.markdown} />}
            <审查证据 item={item} labels={t} />
          </li>;
        })}</ul>
      </details>)}
      {findings.nextPage && <button disabled={loading} onClick={() => void more()}>{t.reviewMore}</button>}
    </section>}
    <details className="review-manual">
      <summary>{t.reviewManualTarget}</summary>
      <form onSubmit={search}>
        <label htmlFor="review-repository">{t.reviewRepository}</label>
        <SettingsSelect id="review-repository" label={t.reviewRepository} value={repository} disabled={loading}
          onChange={setRepository} options={[
            { value: "", label: t.reviewRepositoryChoose },
            ...Array.from(new Map(repositories.map(([remote, name]) => [name, { value: name, label: remote + " · " + name }])).values()),
          ]} />
        <label htmlFor="review-pr">{t.reviewPr}</label>
        <input id="review-pr" type="number" min="1" step="1" value={pr} disabled={loading} required
          onChange={event => setPr(event.target.value)} />
        <button disabled={loading || !repository || !pr}>{t.reviewRefresh}</button>
      </form>
    </details>
  </>;
}
