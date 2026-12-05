import { execFileSync } from "node:child_process";
import { pathToFileURL } from "node:url";

const 检查来源 = [
  ["Socket Security: Project Report", 156372],
  ["Socket Security: Pull Request Alerts", 156372],
];
const KODY = "Kody Code Review";
const KODY来源 = 413034;

function 最新检查(检查, 名称, 来源) {
  return 检查.filter((项) => 项.name === 名称 && 项.app?.id === 来源)
    .sort((甲, 乙) => 乙.id - 甲.id)[0];
}

function 跳过原因(项) {
  if (项?.conclusion !== "skipped") return null;
  const 摘要 = typeof 项.output?.summary === "string" ? 项.output.summary : "";
  if (摘要.startsWith("PR is paused due to multiple pushes in a short time window.")) return "短时间多次推送导致审查暂停";
  if (摘要.startsWith("Branch Mismatch")) return "目标分支不在审查范围";
  if (摘要.startsWith("No changed files")) return "没有待审变更；历史覆盖仍需核实";
  return "跳过原因无法确认";
}

function 文档路径(路径) {
  return typeof 路径 === "string" && /\.(?:md|mdx|rst|txt)$/i.test(路径);
}

export function 纯文档变更(文件, 预期数量) {
  return Number.isSafeInteger(预期数量) && 预期数量 > 0 && 文件.length === 预期数量 && 文件.every((项) =>
    文档路径(项.filename) && (项.status !== "renamed" || 文档路径(项.previous_filename))
  );
}

// 上游检查的 skipped/neutral 不等同成功；无法确认覆盖的历史审查一律保留阻断。
export function 判定审查门禁({ 检查, 文件, 文件数量, 线程 }) {
  const 原因 = [];
  for (const [名称, 来源] of 检查来源) {
    const 项 = 最新检查(检查, 名称, 来源);
    if (!项 || 项.status !== "completed" || 项.conclusion !== "success") {
      原因.push(`${名称} 未由预期来源成功完成`);
    }
  }
  const 文档候选 = 纯文档变更(文件, 文件数量);
  {
    const 项 = 最新检查(检查, KODY, KODY来源);
    if (!项 || 项.status !== "completed" || 项.conclusion !== "success") {
      const 跳过 = 跳过原因(项);
      原因.push(跳过 ? `Kody 跳过：${跳过}` : "Kody 未在当前 HEAD 完成有效审查；历史覆盖须另行核实");
    }
    if (!Array.isArray(线程)) {
      原因.push("无法核实 Kody 审查线程");
    } else if (线程.some((项) => !项.isResolved &&
      (项.author === "kody-ai" || 项.author === "kody-ai[bot]" || 项.author === null))) {
      原因.push("存在未解决的 Kody 审查线程，须先核实其有效性");
    }
  }
  return { 初核通过: 原因.length === 0, 文档候选, 文档豁免: "未核实", 业务验收: "未核实", 原因 };
}

// 初核不覆盖业务验收及跳过审查的历史覆盖，不能作为合并许可。
export function 初核退出码(结果) {
  return 结果.初核通过 ? 2 : 1;
}

function 请求(参数) {
  try {
    return JSON.parse(execFileSync("gh", ["api", ...参数], { encoding: "utf8", maxBuffer: 16 * 1024 * 1024, stdio: ["ignore", "pipe", "pipe"] }));
  } catch {
    throw new Error("GitHub API 查询失败，无法核实检查或审查覆盖");
  }
}

function 分页(路径, 字段) {
  const 结果 = [];
  for (let 页 = 1; 页 <= 30; 页++) {
    const 响应 = 请求([`${路径}${路径.includes("?") ? "&" : "?"}per_page=100&page=${页}`]);
    const 项 = 字段 ? 响应[字段] : 响应;
    if (!Array.isArray(项)) throw new Error("GitHub API 分页结果无效");
    结果.push(...项);
    if (项.length < 100) return 结果;
  }
  throw new Error("GitHub API 结果超出分页上限");
}

function 获取线程(仓库所有者, 仓库名, 编号) {
  const query = `query($owner:String!,$repo:String!,$number:Int!,$cursor:String) {
    repository(owner:$owner,name:$repo) { pullRequest(number:$number) {
      reviewThreads(first:100,after:$cursor) { pageInfo { hasNextPage endCursor }
        nodes { isResolved isOutdated comments(first:1) { nodes { author { login } } } } }
    } }
  }`;
  let 游标 = null;
  const 线程 = [];
  for (let 页 = 0; 页 < 30; 页++) {
    const 参数 = ["graphql", "-f", `query=${query}`, "-f", `owner=${仓库所有者}`, "-f", `repo=${仓库名}`, "-F", `number=${编号}`];
    if (游标) 参数.push("-f", `cursor=${游标}`);
    const 响应 = 请求(参数);
    const 结果 = 响应.data?.repository?.pullRequest?.reviewThreads;
    if (响应.errors || !结果 || !Array.isArray(结果.nodes)) throw new Error("无法核实 PR 审查线程");
    for (const 项 of 结果.nodes) {
      if (!项.comments?.nodes?.length) throw new Error("审查线程缺少原始评论");
      线程.push({ isResolved: 项.isResolved, isOutdated: 项.isOutdated, author: 项.comments.nodes[0].author?.login ?? null });
    }
    if (!结果.pageInfo?.hasNextPage) return 线程;
    游标 = 结果.pageInfo.endCursor;
    if (!游标) throw new Error("审查线程分页游标缺失");
  }
  throw new Error("审查线程超出分页上限");
}

export function 核验现有PR(仓库, 编号) {
  if (!/^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(仓库) || !/^[1-9][0-9]*$/.test(编号)) {
    throw new Error("仓库或 PR 编号无效");
  }
  const [所有者, 名称] = 仓库.split("/");
  const 路径 = `repos/${仓库}/pulls/${编号}`;
  const PR = 请求([路径]);
  const 头 = PR.head?.sha;
  const 基线 = PR.base?.sha;
  const 基线分支 = PR.base?.ref;
  if (!/^[0-9a-f]{40}$/.test(头 ?? "") || !/^[0-9a-f]{40}$/.test(基线 ?? "")) throw new Error("PR 提交标识无效");
  if (typeof 基线分支 !== "string" || !基线分支) throw new Error("PR 基线分支无效");
  const 分支路径 = `repos/${仓库}/branches/${encodeURIComponent(基线分支)}`;
  const 当前基线 = 请求([分支路径]).commit?.sha;
  if (!/^[0-9a-f]{40}$/.test(当前基线 ?? "")) throw new Error("无法核实基线分支");
  if (PR.changed_files > 3000) throw new Error("PR 文件超过 GitHub 接口覆盖范围");
  const 文件 = 分页(`${路径}/files`);
  const 检查 = 分页(`repos/${仓库}/commits/${头}/check-runs`, "check_runs").filter((项) => 项.head_sha === 头);
  const 线程 = 获取线程(所有者, 名称, 编号);
  const 再次读取 = 请求([路径]);
  const 最终基线 = 请求([分支路径]).commit?.sha;
  if (再次读取.head?.sha !== 头 || 再次读取.base?.sha !== 基线 || 再次读取.base?.ref !== 基线分支 || 再次读取.changed_files !== PR.changed_files || 最终基线 !== 当前基线) {
    throw new Error("核验期间 PR 发生变化，必须重新检查");
  }
  const 结果 = 判定审查门禁({ 检查, 文件, 文件数量: PR.changed_files, 线程 });
  if (当前基线 !== 基线) {
    结果.初核通过 = false;
    结果.原因.push("PR 基线不是目标分支当前提交，须重新核实审查覆盖");
  }
  return { head: 头, base: 基线, 当前基线, ...结果 };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    const 结果 = 核验现有PR(process.argv[2], process.argv[3]);
    console.log(JSON.stringify(结果, null, 2));
    process.exitCode = 初核退出码(结果);
  } catch (错误) {
    console.error(错误.message);
    process.exitCode = 2;
  }
}
