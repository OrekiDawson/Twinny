import { createHash } from "node:crypto";
import { closeSync, createReadStream, createWriteStream, mkdirSync, openSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { Readable, Transform } from "node:stream";
import { pipeline } from "node:stream/promises";
import path from "node:path";
import { compareVersions, releaseKind, 读取发行标签 } from "./发行渠道.mjs";

const 仓库名 = "OrekiDawson/codex-twinny-bridge";
const 接口基址 = "https://api.github.com";
const 元数据最大字节 = 2 * 1024 * 1024;
const 归档最大字节 = 128 * 1024 * 1024;
const 校验文件最大字节 = 4 * 1024;
const 请求超时毫秒 = 5 * 60 * 1000;

function 解析稳定版版本(标签) {
  const 版本 = typeof 标签 === "string" && 标签.startsWith("v") ? 标签.slice(1) : 标签;
  try {
    return releaseKind(版本) === "stable" ? 版本 : null;
  } catch {
    return null;
  }
}

async function 读取有大小限制的正文(响应, 最大字节, 说明) {
  const 长度头 = 响应.headers.get("content-length");
  const 声明长度 = 长度头 === null ? Number.NaN : Number(长度头);
  if (Number.isFinite(声明长度) && 声明长度 > 最大字节) throw new Error(`${说明}超过大小限制`);
  if (!响应.body) return Buffer.alloc(0);
  const 读取器 = 响应.body.getReader();
  const 块列表 = [];
  let 已读字节 = 0;
  try {
    while (true) {
      const { done: 已结束, value: 数据块 } = await 读取器.read();
      if (已结束) break;
      已读字节 += 数据块.byteLength;
      if (已读字节 > 最大字节) {
        await 读取器.cancel();
        throw new Error(`${说明}超过大小限制`);
      }
      块列表.push(Buffer.from(数据块));
    }
  } finally {
    读取器.releaseLock();
  }
  return Buffer.concat(块列表, 已读字节);
}

export async function 读取最新稳定版(请求函数 = fetch, 读取标签 = 读取发行标签) {
  const 查询信号 = AbortSignal.timeout(请求超时毫秒);
  const 稳定版标签列表 = (await 读取标签())
    .filter((entry) => entry?.kind === "stable" && typeof entry.tag === "string" && typeof entry.version === "string")
    .sort((left, right) => compareVersions(right.version, left.version));
  const headers = { Accept: "application/vnd.github+json", "User-Agent": "twinny-release-acceptance" };
  for (const 标签 of 稳定版标签列表) {
    // SemVer tag refs form the immutable candidate index; skip tags with no published Release.
    const 响应 = await 请求函数(`${接口基址}/repos/${仓库名}/releases/tags/${encodeURIComponent(标签.tag)}`, {
      headers,
      signal: 查询信号
    });
    if (响应.status === 404) continue;
    if (!响应.ok) throw new Error(`读取 GitHub 稳定版发行记录失败：${响应.status}`);
    const 正文 = await 读取有大小限制的正文(响应, 元数据最大字节, "GitHub 稳定版发行记录");
    let 发布;
    try {
      发布 = JSON.parse(正文.toString("utf8"));
    } catch {
      throw new Error("GitHub 稳定版发行记录不是有效 JSON");
    }
    if (!发布 || typeof 发布 !== "object" || Array.isArray(发布) || 发布.tag_name !== 标签.tag || 发布.prerelease) {
      throw new Error("GitHub 稳定版发行记录与 SemVer 标签不一致");
    }
    if (发布.draft) continue;
    const 版本 = 解析稳定版版本(发布.tag_name);
    if (版本 !== 标签.version) throw new Error("GitHub stable release does not match its SemVer tag");
    return { 发布, 版本 };
  }
  return null;
}

function 验证GitHub下载地址(网址) {
  const 地址 = new URL(网址);
  const 可信主机 = 地址.hostname === "github.com" || 地址.hostname.endsWith(".githubusercontent.com");
  if (地址.protocol !== "https:" || !可信主机 || 地址.username || 地址.password || 地址.port) {
    throw new Error("GitHub 稳定版下载重定向到非受信任主机");
  }
  return 地址;
}

async function 请求GitHub下载(网址, 选项, 请求函数) {
  let 当前地址 = 网址;
  for (let 跳转次数 = 0; 跳转次数 <= 5; 跳转次数++) {
    const 已验证地址 = 验证GitHub下载地址(当前地址);
    const 响应 = await 请求函数(已验证地址.href, { ...选项, redirect: "manual" });
    if (![301, 302, 303, 307, 308].includes(响应.status)) return 响应;
    const 跳转地址 = 响应.headers.get("location");
    await 响应.body?.cancel();
    if (!跳转地址) throw new Error("GitHub 稳定版下载重定向缺少目标地址");
    if (跳转次数 === 5) throw new Error("GitHub 稳定版下载重定向次数超过限制");
    当前地址 = new URL(跳转地址, 已验证地址).href;
  }
  throw new Error("GitHub 稳定版下载重定向状态异常");
}

async function 写入受限归档(响应, 文件路径, 最大字节) {
  const 长度头 = 响应.headers.get("content-length");
  const 声明长度 = 长度头 === null ? Number.NaN : Number(长度头);
  if (Number.isFinite(声明长度) && 声明长度 > 最大字节) {
    await 响应.body?.cancel();
    throw new Error("GitHub 稳定版归档超过大小限制");
  }
  if (!响应.body) throw new Error("GitHub 稳定版归档响应为空");
  const 哈希器 = createHash("sha256");
  let 已写字节 = 0;
  const 限流变换器 = new Transform({
    transform(块, _编码, 完成) {
      已写字节 += 块.length;
      if (已写字节 > 最大字节) return 完成(new Error("GitHub 稳定版归档超过大小限制"));
      哈希器.update(块);
      完成(null, 块);
    }
  });
  let 文件已创建 = false;
  try {
    const 文件描述符 = openSync(文件路径, "wx");
    文件已创建 = true;
    let 输出流;
    try {
      输出流 = createWriteStream(文件路径, { fd: 文件描述符, autoClose: true });
      await pipeline(Readable.fromWeb(响应.body), 限流变换器, 输出流);
    } catch (错误) {
      if (!输出流) closeSync(文件描述符);
      throw 错误;
    }
    if (Number.isFinite(声明长度) && 声明长度 !== 已写字节) throw new Error("GitHub 稳定版归档长度与响应头不匹配");
    return 哈希器.digest("hex");
  } catch (错误) {
    if (文件已创建) rmSync(文件路径, { force: true });
    else await 响应.body?.cancel().catch(() => {});
    throw 错误;
  }
}

export async function 下载并校验稳定版产物({ 发布, 版本 }, 目录, 请求函数 = fetch) {
  const 文件名 = `codex-twinny-bridge-${版本}.tgz`;
  const 校验文件名 = "SHA256SUMS";
  const 归档资产 = 发布.assets.filter((资产) => 资产.name === 文件名);
  const 校验资产 = 发布.assets.filter((资产) => 资产.name === 校验文件名);
  if (归档资产.length !== 1 || 校验资产.length > 1) {
    throw new Error(`GitHub 稳定版 ${版本} 缺少唯一的归档或包含重复 SHA256SUMS 资产`);
  }
  const 资产摘要 = /^sha256:([a-f0-9]{64})$/i.exec(归档资产[0].digest ?? "")?.[1]?.toLowerCase();
  if (校验资产.length === 0 && !资产摘要) {
    throw new Error(`GitHub 稳定版 ${版本} 缺少 SHA256SUMS 或 GitHub SHA-256 digest`);
  }
  const 下载前缀 = `https://github.com/${仓库名}/releases/download/${encodeURIComponent(发布.tag_name)}/`;
  for (const 资产 of [...归档资产, ...校验资产]) {
    if (typeof 资产.browser_download_url !== "string" || !资产.browser_download_url.startsWith(下载前缀)) {
      throw new Error(`GitHub 稳定版资产地址异常：${资产.name}`);
    }
  }
  const 下载信号 = AbortSignal.timeout(请求超时毫秒);
  const 响应列表 = await Promise.all([
    请求GitHub下载(归档资产[0].browser_download_url, { signal: 下载信号 }, 请求函数),
    ...(校验资产.length ? [请求GitHub下载(校验资产[0].browser_download_url, { signal: 下载信号 }, 请求函数)] : [])
  ]);
  if (响应列表.some((响应) => !响应.ok)) {
    throw new Error(`GitHub 稳定版下载失败：${响应列表.map((响应) => 响应.status).join("/")}`);
  }
  mkdirSync(目录, { recursive: true });
  const 归档路径 = path.join(目录, 文件名);
  const 归档摘要 = await 写入受限归档(响应列表[0], 归档路径, 归档最大字节);
  try {
    if (资产摘要 && 归档摘要 !== 资产摘要) throw new Error(`GitHub 稳定版 API digest 不匹配：${版本}`);
    const 校验内容 = `${归档摘要}  ${文件名}\n`;
    if (校验资产.length) {
      const 校验响应正文 = await 读取有大小限制的正文(响应列表[1], 校验文件最大字节, "GitHub 稳定版 SHA256SUMS");
      if (校验响应正文.toString("utf8") !== 校验内容) throw new Error(`GitHub 稳定版 SHA-256 不匹配：${版本}`);
    }
    writeFileSync(path.join(目录, 校验文件名), 校验内容, { flag: "wx" });
    return { 版本, 文件名, 归档路径, 校验内容 };
  } catch (错误) {
    rmSync(归档路径, { force: true });
    throw 错误;
  }
}

export async function 校验稳定版本地归档(版本, 目录) {
  if (releaseKind(版本) !== "stable") throw new Error("稳定版归档校验需要正式版本");
  const 文件名 = `codex-twinny-bridge-${版本}.tgz`;
  const 归档路径 = path.join(目录, 文件名);
  const 校验路径 = path.join(目录, "SHA256SUMS");
  if (statSync(归档路径).size > 归档最大字节 || statSync(校验路径).size > 校验文件最大字节) {
    throw new Error("GitHub 稳定版本地归档超过大小限制");
  }
  const 校验内容 = readFileSync(校验路径, "utf8");
  const 哈希器 = createHash("sha256");
  let 已读字节 = 0;
  for await (const 数据块 of createReadStream(归档路径)) {
    已读字节 += 数据块.length;
    if (已读字节 > 归档最大字节) throw new Error("GitHub 稳定版本地归档超过大小限制");
    哈希器.update(数据块);
  }
  const 摘要 = 哈希器.digest("hex");
  if (校验内容 !== `${摘要}  ${文件名}\n`) throw new Error(`GitHub 稳定版本地 SHA-256 不匹配：${版本}`);
  return 文件名;
}

export function 比较稳定版版本(候选版本, 已发布版本) {
  if (releaseKind(候选版本) !== "stable" || releaseKind(已发布版本) !== "stable") {
    throw new Error("GitHub 稳定版升级需要两个正式版本");
  }
  return compareVersions(候选版本, 已发布版本);
}
