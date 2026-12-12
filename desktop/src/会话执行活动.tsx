import type { 执行活动 } from "./live";
import type messages from "./messages.json";
import { 外部网页链接 } from "./外部网页链接";
import { use上下文菜单, 复制上下文文本 } from "./上下文菜单";

type 文案类型 = typeof messages["en-US"]["executionActivity"];

function use活动菜单(读取文本?: () => string) {
  return use上下文菜单<HTMLElement>((区域, 文案) => {
    const 详情 = 区域.parentElement;
    if (!(详情 instanceof HTMLDetailsElement)) return [];
    const 文本 = 读取文本?.();
    return [
      { label: 详情.open ? 文案.collapse : 文案.details, run: () => { 详情.open = !详情.open; } },
      ...(文本 ? [{ label: 文案.copy, run: () => 复制上下文文本(文本) }] : []),
    ];
  });
}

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
  const 菜单 = use活动菜单();
  if (活动.length === 1) return <会话执行活动 活动={活动[0]} 文案={文案} />;
  const 数量 = new Map<string, number>();
  for (const 条目 of 活动) {
    const 名称 = 条目.operation ? 文案.operations[条目.operation] : 文案.kinds[条目.kind];
    数量.set(名称, (数量.get(名称) ?? 0) + 1);
  }
  const 摘要 = [...数量].map(([名称, 次数]) => 次数 > 1 ? `${名称} ×${次数}` : 名称).join(" · ");
  const 异常 = 活动.filter(条目 => 条目.status === "failed" || 条目.status === "declined").length;
  const 执行中 = 活动.some(条目 => 条目.status === "running");
  const 未确认 = 活动.some(条目 => 条目.kind !== "diff" && 条目.status === "unknown");
  return <details className="执行活动">
    <summary onContextMenu={菜单.onContextMenu} onKeyDown={菜单.onKeyDown}><span className="执行活动标题">
      {摘要}
      {异常 > 0 && <small className="执行活动异常">{文案.issueCount.replace("{count}", String(异常))}</small>}
      {执行中 && <small>{文案.statuses.running}</small>}
      {未确认 && <small>{文案.statuses.unknown}</small>}
    </span></summary>
    {活动.map((条目, 序号) => <会话执行活动 key={序号} 活动={条目} 文案={文案} />)}
  </details>;
}

export function 会话执行活动({ 活动, 文案 }: {
  活动: 执行活动; 文案: 文案类型;
}) {
  const 菜单 = use活动菜单(() =>
    [活动.label, 活动.output, ...活动.files.map(改动 => [改动.path, 改动.diff].filter(Boolean).join("\n"))]
      .filter(Boolean).join("\n\n"),
  );
  const 标题 = <span className="执行活动标题">
    <span>{活动.operation ? 文案.operations[活动.operation] : 文案.kinds[活动.kind]}</span>
    {活动.summary && <bdi className="执行活动摘要">{活动.summary}</bdi>}
    {活动.kind !== "diff" && 活动.status !== "completed" && <small
      className={活动.status === "failed" || 活动.status === "declined" ? "执行活动异常" : undefined}>{文案.statuses[活动.status]}</small>}
  </span>;
  if (!活动.label && !活动.output && !活动.files.length && !活动.sources?.length && 活动.exitCode === null && !活动.truncated) {
    return <div className="执行活动">{标题}</div>;
  }
  return <details className="执行活动">
    <summary onContextMenu={菜单.onContextMenu} onKeyDown={菜单.onKeyDown}>{标题}</summary>
    {活动.exitCode !== null && <small>{文案.exitCode.replace("{code}", String(活动.exitCode))}</small>}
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
