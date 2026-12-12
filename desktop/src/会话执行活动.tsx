import type { 执行活动 } from "./live";
import type messages from "./messages.json";
import { 外部网页链接 } from "./外部网页链接";

type 文案类型 = typeof messages["en-US"]["executionActivity"];

export function 按活动分组<T>(条目: T[], 读取: (条目: T) => 执行活动 | undefined) {
  const 分组: ({ 开始: number; 活动: 执行活动[] } | { 开始: number; 原项: T })[] = [];
  条目.forEach((项, 开始) => {
    const 活动 = 读取(项);
    const 上组 = 分组.at(-1);
    if (!活动) 分组.push({ 开始, 原项: 项 });
    else if (上组 && "活动" in 上组) 上组.活动.push(活动);
    else 分组.push({ 开始, 活动: [活动] });
  });
  return 分组;
}

export function 会话活动组({ 活动, 文案 }: { 活动: 执行活动[]; 文案: 文案类型 }) {
  if (活动.length === 1) return <会话执行活动 活动={活动[0]} 文案={文案} />;
  const 异常 = 活动.filter(条目 => 条目.status === "failed" || 条目.status === "declined").length;
  const 执行中 = 活动.some(条目 => 条目.status === "running");
  const 未确认 = 活动.some(条目 => 条目.kind !== "diff" && 条目.status === "unknown");
  return <details className="执行活动">
    <summary><span className="执行活动标题">
      {文案.groupCount.replace("{count}", String(活动.length))}
      {异常 > 0 && <small>{文案.issueCount.replace("{count}", String(异常))}</small>}
      {执行中 && <small>{文案.statuses.running}</small>}
      {未确认 && <small>{文案.statuses.unknown}</small>}
    </span></summary>
    {活动.map((条目, 序号) => <会话执行活动 key={序号} 活动={条目} 文案={文案} />)}
  </details>;
}

export function 会话执行活动({ 活动, 文案 }: {
  活动: 执行活动; 文案: 文案类型;
}) {
  const 标题 = <span className="执行活动标题">
    <span>{文案.kinds[活动.kind]}</span>
    {活动.summary && <bdi className="执行活动摘要">{活动.summary}</bdi>}
    {活动.kind !== "diff" && 活动.status !== "completed" && <small>{文案.statuses[活动.status]}</small>}
    {活动.exitCode !== null && 活动.exitCode !== 0 && <small>{文案.exitCode.replace("{code}", String(活动.exitCode))}</small>}
  </span>;
  if (!活动.label && !活动.output && !活动.files.length && !活动.sources?.length && !活动.truncated) {
    return <div className="执行活动">{标题}</div>;
  }
  return <details className="执行活动">
    <summary>{标题}</summary>
    {活动.label && <pre dir="auto">{活动.label}</pre>}
    {活动.output && <pre dir={活动.kind === "diff" ? "ltr" : "auto"}>{活动.output}</pre>}
    {活动.files.map((改动, 序号) => <div key={序号}>
      <p dir="auto">{改动.path}</p>
      {改动.diff && <pre dir="ltr">{改动.diff}</pre>}
    </div>)}
    {活动.sources && <ul className="执行活动来源" aria-label={文案.sources}>
      {活动.sources.map(来源 => <li key={来源.url}>
        <外部网页链接 href={来源.url} failed={文案.sourceFailed}>{来源.title}</外部网页链接>
      </li>)}
    </ul>}
    {活动.truncated && <small>{文案.truncated}</small>}
  </details>;
}
