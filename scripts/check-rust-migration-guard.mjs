import { closeSync, copyFileSync, existsSync, lstatSync, mkdtempSync, openSync, readFileSync, readSync, readdirSync, rmSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import path from "node:path";
import os from "node:os";
import { fileURLToPath } from "node:url";

const repositoryRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

export function checkMigrationGuard(root = repositoryRoot) {
  const errors = [];
  const manifestFile = path.join(root, ".github", "rust-migration-guard.json");
  const packageFile = path.join(root, "package.json");
  let manifest;
  let packageJson;

  try {
    manifest = JSON.parse(readFileSync(manifestFile, "utf8"));
  } catch (error) {
    return [`Invalid migration manifest: ${error.message}`];
  }
  try {
    packageJson = JSON.parse(readFileSync(packageFile, "utf8"));
  } catch (error) {
    return [`Invalid package.json: ${error.message}`];
  }

  if (manifest.schemaVersion !== 1 || !Array.isArray(manifest.retiredModules)) {
    return ["Migration manifest must have schemaVersion 1 and a retiredModules array"];
  }

  const ids = new Set();
  const sourceContents = listSourceFiles(path.join(root, "src")).map((file) => ({
    relativePath: path.relative(root, file).replaceAll("\\", "/"),
    text: readFileSync(file, "utf8"),
  }));

  for (const module of manifest.retiredModules) {
    if (!module || typeof module !== "object" || Array.isArray(module)) {
      errors.push("Each retired module must be an object");
      continue;
    }
    if (typeof module.id !== "string" || !/^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(module.id) || ids.has(module.id)) {
      errors.push(`Invalid or duplicate retired module id: ${String(module.id)}`);
      continue;
    }
    ids.add(module.id);
    if (typeof module.rustEntrypoint !== "string" || module.rustEntrypoint.trim() === "") {
      errors.push(`${module.id}: rustEntrypoint is required`);
    }

    let valid = true;
    for (const field of ["legacyPaths", "forbiddenImports", "forbiddenDependencies", "forbiddenPackageEntries"]) {
      if (!Array.isArray(module[field]) || module[field].some((value) => typeof value !== "string" || value.trim() === "")) {
        errors.push(`${module.id}: ${field} must be an array of non-empty strings`);
        valid = false;
      }
    }
    if (!valid) continue;

    for (const legacyPath of module.legacyPaths ?? []) {
      if (path.isAbsolute(legacyPath) || legacyPath.split(/[\\/]/).includes("..")) {
        errors.push(`${module.id}: unsafe legacy path ${legacyPath}`);
      } else if (existsSync(path.join(root, legacyPath))) {
        errors.push(`${module.id}: retired source path still exists: ${legacyPath}`);
      }
    }

    for (const specifier of module.forbiddenImports) {
      const pattern = importPattern(specifier);
      for (const { relativePath, text } of sourceContents) {
        if (pattern.test(text)) errors.push(`${module.id}: retired import ${specifier} found in ${relativePath}`);
      }
    }

    for (const dependency of module.forbiddenDependencies ?? []) {
      if (packageJson.dependencies?.[dependency] || packageJson.optionalDependencies?.[dependency] || packageJson.peerDependencies?.[dependency]) {
        errors.push(`${module.id}: retired production dependency remains: ${dependency}`);
      }
    }

    for (const pointer of module.forbiddenPackageEntries ?? []) {
      if (!isValidJsonPointer(pointer)) {
        errors.push(`${module.id}: invalid package entry JSON pointer ${pointer}`);
        continue;
      }
      const segments = pointer.slice(1).split("/").map((part) => part.replaceAll("~1", "/").replaceAll("~0", "~"));
      let value = packageJson;
      for (const segment of segments) value = value?.[segment];
      if (value !== undefined) {
        errors.push(`${module.id}: retired package entry remains: ${pointer}`);
      }
    }
  }

  return errors;
}

// 扫描 Git 追踪的整个项目，不依赖生产目录名称来认定新代码合法。
const sourceExtension = /\.(?:[cm]?[jt]sx?|pyw?|sh|bash|zsh|fish|ksh|ps(?:1|d1|m1)|cmd|bat|kt|kts|java|scala|groovy|go|c|cc|cpp|cxx|h|hpp|cs|fs|fsx|rb|php|pl|lua|swift|m|mm|dart|zig|nim|r|jl|exs?|erl|hrl|clj[sc]?|lisp|vue|svelte|html|wasm)$/i;
const 既有无扩展名资源 = {
  ".gitignore": "7fd3c3182f6c45fcf8b00917be3298b8ec35ed3e8dbc4f743a8daf58c8e6755a",
  ".python-version": "4f4c88910b6d485ae689143880e5e81b595a48a51ecb391b2f14feaec106d180",
  LICENSE: "d708fac2c71873b82795fa5f5bfc9d5c28ee4534d11f3a7a245fcb65022d9935",
};

function 含解释器声明(file) {
  const fd = openSync(file, "r");
  try {
    const header = Buffer.alloc(2);
    return readSync(fd, header, 0, 2, 0) === 2 && header[0] === 35 && header[1] === 33;
  } finally {
    closeSync(fd);
  }
}

function 计算资源摘要(file, 类型) {
  const fd = openSync(file, "r");
  const 哈希 = createHash("sha256");
  const 缓冲区 = Buffer.alloc(64 * 1024);
  let 待处理回车 = "";
  try {
    for (;;) {
      const 长度 = readSync(fd, 缓冲区, 0, 缓冲区.length, null);
      if (!长度) break;
      if (类型 !== "text") {
        哈希.update(缓冲区.subarray(0, 长度));
        continue;
      }
      let 分块 = 待处理回车 + 缓冲区.toString("latin1", 0, 长度);
      待处理回车 = 分块.endsWith("\r") ? "\r" : "";
      if (待处理回车) 分块 = 分块.slice(0, -1);
      哈希.update(分块.replaceAll("\r\n", "\n"), "latin1");
    }
    if (待处理回车) 哈希.update(待处理回车, "latin1");
    return 哈希.digest("hex");
  } finally {
    closeSync(fd);
  }
}

function 读取快照文本属性(仓库根目录, 文件) {
  const 路径 = (Git内部路径) => path.resolve(仓库根目录, execFileSync("git", ["rev-parse", "--git-path", Git内部路径], { cwd: 仓库根目录, encoding: "utf8" }).trim());
  const 索引路径 = 路径("index");
  const 对象路径 = 路径("objects");
  const 对象格式 = execFileSync("git", ["rev-parse", "--show-object-format=storage"], { cwd: 仓库根目录, encoding: "utf8" }).trim();
  const 共享索引 = execFileSync("git", ["rev-parse", "--shared-index-path"], { cwd: 仓库根目录, encoding: "utf8" }).trim();
  const 临时仓库 = mkdtempSync(path.join(os.tmpdir(), "twinny-git-attributes-"));
  const 环境 = Object.fromEntries(Object.entries(process.env).filter(([键]) => !键.toUpperCase().startsWith("GIT_")));
  Object.assign(环境, { GIT_ATTR_NOSYSTEM: "1", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: path.join(临时仓库, "no-global-config"),
    GIT_INDEX_FILE: 索引路径, GIT_OBJECT_DIRECTORY: 对象路径, GIT_TEMPLATE_DIR: "" });
  if (process.env.GIT_ALTERNATE_OBJECT_DIRECTORIES !== undefined) {
    环境.GIT_ALTERNATE_OBJECT_DIRECTORIES = process.env.GIT_ALTERNATE_OBJECT_DIRECTORIES;
  }
  try {
    execFileSync("git", ["init", "--bare", "--template=", `--object-format=${对象格式}`, "-q", 临时仓库], { env: 环境 });
    if (共享索引) {
      const 共享索引名称 = path.basename(共享索引);
      copyFileSync(路径(共享索引名称), path.join(临时仓库, 共享索引名称));
    }
    const 属性 = execFileSync("git", ["--git-dir", 临时仓库, "--work-tree", 仓库根目录, "-c", "core.attributesFile=", "check-attr", "--cached", "-z", "text", "--", 文件], {
      cwd: 仓库根目录, env: 环境,
    }).toString("utf8").split("\0");
    return 属性[2];
  } finally {
    rmSync(临时仓库, { recursive: true, force: true });
  }
}

function safeSourcePath(file) {
  return typeof file === "string" && file !== "" &&
    !/[\\:\0-\x1f\x7f*?]/.test(file) && file.split("/").every((part) => part && part !== "." && part !== "..");
}

function plainRecord(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function 显示单行值(值) {
  return JSON.stringify(String(值));
}

export function checkLanguageBoundary(root = repositoryRoot, trackedFiles) {
  let policy;
  try {
    policy = JSON.parse(readFileSync(path.join(root, ".github", "rust-language-boundary.policy"), "utf8"));
    trackedFiles ??= execFileSync("git", ["ls-files", "-z"], {
      cwd: root, encoding: "utf8", maxBuffer: 16 * 1024 * 1024,
    }).split("\0").filter(Boolean);
  } catch (error) {
    return [`无法读取 Rust 语言边界或 Git 文件清单：${error.message}`];
  }

  if (policy?.schemaVersion !== 1 || !plainRecord(policy.frozenLegacy) || !plainRecord(policy.allowedFiles) ||
      (policy.nonCodeResources !== undefined && !plainRecord(policy.nonCodeResources))) {
    return ["Rust 语言边界必须包含 schemaVersion 1、frozenLegacy 和 allowedFiles 对象"];
  }

  const files = new Set(trackedFiles);
  const errors = [];
  const { frozenLegacy, allowedFiles } = policy;
  const 非代码资源 = policy.nonCodeResources ?? {};
  for (const [file, hash] of Object.entries(frozenLegacy)) {
    if (!safeSourcePath(file) || !file.startsWith("src/") || !sourceExtension.test(file) ||
        typeof hash !== "string" || !/^[a-f0-9]{64}$/.test(hash)) {
      errors.push(`无效的存量冻结项：${显示单行值(file)}`);
    } else if (!files.has(file)) {
      errors.push(`冻结项已删除，请同步移除登记：${显示单行值(file)}`);
    }
    if (Object.hasOwn(allowedFiles, file)) errors.push(`重复分类：${显示单行值(file)}`);
  }
  for (const [file, purpose] of Object.entries(allowedFiles)) {
    if (!safeSourcePath(file) || typeof purpose !== "string" || !purpose.trim()) {
      errors.push(`无效的非 Rust 例外项：${显示单行值(file)}`);
    } else if (!files.has(file)) {
      errors.push(`例外文件已删除，请同步移除登记：${显示单行值(file)}`);
    }
  }

  for (const [file, 资源登记项] of Object.entries(非代码资源)) {
    if (!safeSourcePath(file) || path.extname(file) !== "" || !plainRecord(资源登记项) ||
        typeof 资源登记项.purpose !== "string" || !资源登记项.purpose.trim() ||
        !["text", "binary"].includes(资源登记项.kind) ||
        typeof 资源登记项.sha256 !== "string" || !/^[a-f0-9]{64}$/.test(资源登记项.sha256)) {
      errors.push(`无效的非代码资源项：${显示单行值(file)}`);
    } else if (!files.has(file)) {
      errors.push(`资源文件已删除，请同步移除登记：${显示单行值(file)}`);
    }
    if (Object.hasOwn(allowedFiles, file) || Object.hasOwn(frozenLegacy, file)) errors.push(`重复分类：${显示单行值(file)}`);
  }

  for (const file of files) {
    if (!safeSourcePath(file)) {
      errors.push(`无效 Git 文件路径：${显示单行值(file)}`);
      continue;
    }
    const absolute = path.join(root, file);
    // 无扩展名文件可能由解释器直接执行，无法仅凭 shebang 判定。
    const extensionless = path.extname(file) === "";
    let bytes;
    try {
      let source = sourceExtension.test(file) || extensionless;
      if (extensionless && (Object.hasOwn(既有无扩展名资源, file) || Object.hasOwn(非代码资源, file))) {
        if (!lstatSync(absolute).isFile()) {
          errors.push(`非代码资源必须是普通文件：${file}`);
          continue;
        }
        source = 含解释器声明(absolute);
        if (!source) {
          const 登记类型 = Object.hasOwn(非代码资源, file) ? 非代码资源[file]?.kind : "text";
          if (登记类型 === "binary") {
            if (读取快照文本属性(root, file) !== "unset") errors.push(`二进制资源须在 Git 属性中禁用换行转换：${file}`);
          }
          const 摘要 = 计算资源摘要(absolute, 登记类型);
          const 登记摘要 = Object.hasOwn(非代码资源, file) ? 非代码资源[file]?.sha256 : 既有无扩展名资源[file];
          if (摘要 !== 登记摘要) errors.push(`非代码资源内容已修改，请重新审核登记：${file}`);
        }
      }
      if (!source) continue;
      if (!lstatSync(absolute).isFile()) {
        errors.push(`非 Rust 源文件必须是普通文件：${file}`);
        continue;
      }
      if (Object.hasOwn(allowedFiles, file)) continue;
      if (!Object.hasOwn(frozenLegacy, file)) {
        errors.push(`未用 Rust 违规：${file}（新增非 Rust 代码未登记合法职责）`);
        continue;
      }
      bytes ??= readFileSync(absolute);
      const hash = createHash("sha256").update(bytes.toString("utf8").replaceAll("\r\n", "\n")).digest("hex");
      if (hash !== frozenLegacy[file]) {
        errors.push(`未用 Rust 违规：${file}（冻结的旧实现已修改；请迁移至 Rust）`);
      }
    } catch (error) {
      errors.push(`无法检查 ${显示单行值(file)}：${error.message}`);
    }
  }
  return errors;
}

// 旧 Node 后端的体积只允许单向减少。按提交树比较，不受工作区换行或文件重命名影响。
const 旧后端扩展名 = /\.(?:[cm]?[jt]s|[jt]sx)$/i;
const 测试源码 = /(?:^|\/)(?:__tests__|tests|fixtures)(?:\/|$)|\.(?:test|spec)\.(?:[cm]?[jt]s|[jt]sx)$/i;

function 是旧后端源码(文件) {
  return 文件.startsWith("src/") && 旧后端扩展名.test(文件) && !测试源码.test(文件);
}

function 后端快照(仓库根目录, 引用) {
  const 提交 = execFileSync("git", ["rev-parse", "--verify", "--end-of-options", 引用 + "^{commit}"], {
    cwd: 仓库根目录, encoding: "utf8",
  }).trim();
  const 原记录 = execFileSync("git", ["ls-tree", "-r", "-l", "-z", 提交, "--", "src"], {
    cwd: 仓库根目录, encoding: "buffer", maxBuffer: 16 * 1024 * 1024,
  });
  const 记录 = [];
  let 起点 = 0;
  for (let 位置 = 0; 位置 < 原记录.length; 位置++) {
    if (原记录[位置] !== 0) continue;
    记录.push(原记录.subarray(起点, 位置));
    起点 = 位置 + 1;
  }
  const 文件 = new Map();
  for (const 项 of 记录) {
    const 分隔 = 项.indexOf(9);
    if (分隔 < 0) throw new Error("Git 树记录缺少路径分隔符");
    const 头 = 项.subarray(0, 分隔).toString("ascii").trim();
    const 路径字节 = 项.subarray(分隔 + 1);
    let 路径;
    try {
      路径 = new TextDecoder("utf-8", { fatal: true }).decode(路径字节);
    } catch {
      throw new Error("Git 路径不是有效 UTF-8：" + 路径字节.toString("hex"));
    }
    if (!是旧后端源码(路径)) continue;
    const [, 类型, 对象, 字节数] = 头.split(/\s+/);
    if (类型 !== "blob" || !/^\d+$/.test(字节数)) throw new Error("无法统计旧后端源文件：" + 显示单行值(路径));
    文件.set(路径字节.toString("hex"), { 路径, 对象, 字节数: Number(字节数) });
  }
  return { 提交, 文件 };
}

function 增长例外键(项) {
  return JSON.stringify([项.path, 项.before, 项.after, 项.issue, 项.reason]);
}

function 基线增长例外(仓库根目录, 提交) {
  const 边界清单 = JSON.parse(execFileSync("git", ["show", 提交 + ":.github/rust-language-boundary.policy"], {
    cwd: 仓库根目录, encoding: "utf8",
  }));
  const 例外 = 边界清单.approvedBackendGrowth ?? [];
  if (!Array.isArray(例外)) throw new Error("基线旧 Node 后端增长例外须为数组");
  return new Set(例外.filter(plainRecord).map(增长例外键));
}

export function checkNodeBackendGrowth(仓库根目录, 基线, 头提交 = "HEAD", 报告 = () => {}) {
  try {
    const 旧 = 后端快照(仓库根目录, 基线);
    const 新 = 后端快照(仓库根目录, 头提交);
    return 检查旧后端快照(仓库根目录, 旧, 新, 报告);
  } catch (错误) {
    return ["无法核验旧 Node 后端增长：" + 错误.message];
  }
}

function 检查旧后端快照(仓库根目录, 旧, 新, 报告) {
  try {
    const 边界清单 = JSON.parse(execFileSync("git", ["show", 新.提交 + ":.github/rust-language-boundary.policy"], {
      cwd: 仓库根目录, encoding: "utf8",
    }));
    const 例外 = 边界清单.approvedBackendGrowth ?? [];
    if (!Array.isArray(例外)) return ["旧 Node 后端增长例外须为数组"];
    const 基线例外 = 基线增长例外(仓库根目录, 旧.提交);
    const 本次例外 = 例外.filter((项) => !基线例外.has(增长例外键(项)));
    const 已登记 = new Set();
    for (const 项 of 例外) {
      if (!plainRecord(项) || !safeSourcePath(项.path) || !是旧后端源码(项.path) ||
          已登记.has(项.path) || (项.before !== null && (typeof 项.before !== "string" || !/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(项.before))) ||
          typeof 项.after !== "string" || !/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(项.after) ||
          !Number.isSafeInteger(项.issue) || 项.issue <= 0 || typeof 项.reason !== "string" || !项.reason.trim()) {
        return ["无效的旧 Node 后端增长例外：须登记精确路径、前后 blob、Issue 和必要阻断修复原因"];
      }
      已登记.add(项.path);
    }
    let 净增 = 0;
    let 已登记增长 = 0;
    const 增长 = [];
    for (const 文件键 of new Set([...旧.文件.keys(), ...新.文件.keys()])) {
      const 旧文件 = 旧.文件.get(文件键);
      const 新文件 = 新.文件.get(文件键);
      const 路径 = 新文件?.路径 ?? 旧文件.路径;
      const 差值 = (新文件?.字节数 ?? 0) - (旧文件?.字节数 ?? 0);
      净增 += 差值;
      if (差值 > 0) {
        const 许可 = 本次例外.find(项 => 项.path === 路径 && 项.before === (旧文件?.对象 ?? null) && 项.after === 新文件.对象);
        if (许可) 已登记增长 += 差值;
        增长.push(JSON.stringify(路径) + " +" + 差值 + " B" + (许可 ? "（登记例外 #" + 许可.issue + "，须核实作者授权）" : ""));
      }
    }
    报告("旧 Node 生产后端净变化：" + (净增 >= 0 ? "+" : "") + 净增 + " B（已登记例外 " + 已登记增长 + " B）");
    for (const 明细 of 增长) 报告(明细);
    if (净增 > 已登记增长) {
      return ["未用 Rust 违规：旧 Node 生产后端净增长 " + 净增 + " B（已登记例外 " + 已登记增长 +
        " B）。请在同一 PR 移除被接管的旧实现；必要阻断修复须经作者授权并登记精确变更。",
        ...增长];
    }
    return [];
  } catch (错误) {
    return ["无法核验旧 Node 后端增长：" + 错误.message];
  }
}

export function 检查旧后端提交范围(仓库根目录, 基线, 头提交 = "HEAD", 报告 = () => {}) {
  try {
    const 解析提交 = (引用) => execFileSync(
      "git",
      ["rev-parse", "--verify", "--end-of-options", 引用 + "^{commit}"],
      { cwd: 仓库根目录, encoding: "utf8" },
    ).trim();
    const 基线提交 = 解析提交(基线);
    const 目标头提交 = 解析提交(头提交);
    const 提交列表 = execFileSync(
      "git",
      ["rev-list", "--first-parent", "--reverse", `${基线提交}..${目标头提交}`],
      { cwd: 仓库根目录, encoding: "utf8" },
    ).trim().split(/\r?\n/).filter(Boolean);
    const 错误 = [];
    let 上个快照;
    for (const 提交 of 提交列表) {
      try {
        const 父提交 = execFileSync("git", ["rev-parse", `${提交}^1`], {
          cwd: 仓库根目录, encoding: "utf8",
        }).trim();
        报告(`核验主干边界：${父提交}..${提交}`);
        let 旧快照;
        try {
          旧快照 = 上个快照?.提交 === 父提交
            ? 上个快照
            : 后端快照(仓库根目录, 父提交);
        } catch (错误信息) {
          错误.push(`无法核验旧 Node 后端主干父提交 ${父提交}：${错误信息.message}`);
        }
        let 当前快照;
        try {
          当前快照 = 后端快照(仓库根目录, 提交);
          上个快照 = 当前快照;
        } catch (错误信息) {
          错误.push(`无法核验旧 Node 后端主干提交 ${提交}：${错误信息.message}`);
        }
        if (旧快照 && 当前快照) {
          错误.push(...检查旧后端快照(仓库根目录, 旧快照, 当前快照, 报告));
        }
      } catch (错误信息) {
        错误.push(`无法核验旧 Node 后端主干边界 ${提交}：${错误信息.message}`);
      }
    }
    const 已核验头提交 = 提交列表.length > 0
      ? 提交列表.at(-1) === 目标头提交
      : 基线提交 === 目标头提交;
    if (!已核验头提交) {
      错误.push(`无法核验旧 Node 后端主干边界：范围未到达请求头 ${目标头提交}`);
    }
    return 错误;
  } catch (错误) {
    return ["无法核验旧 Node 后端主干边界：" + 错误.message];
  }
}

function listSourceFiles(directory) {
  if (!existsSync(directory)) return [];
  return readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
    const file = path.join(directory, entry.name);
    return entry.isDirectory()
      ? listSourceFiles(file)
      : /\.(?:[cm]?[jt]sx?)$/i.test(entry.name) && !entry.name.endsWith(".d.ts")
        ? [file]
        : [];
  });
}

function importPattern(specifier) {
  const escaped = specifier.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const trivia = String.raw`(?:\s|\/\*[\s\S]*?\*\/|\/\/[^\r\n]*)*`;
  return new RegExp(String.raw`(?:\bfrom${trivia}|\bimport${trivia}(?:\(${trivia})?|\brequire${trivia}\(${trivia}|\.require${trivia}\(${trivia})["'\x60]${escaped}(?:["'\x60/])`);
}

function isValidJsonPointer(pointer) {
  if (typeof pointer !== "string" || !pointer.startsWith("/") || pointer.length < 2) return false;
  return pointer.slice(1).split("/").every((segment) => segment !== "" && !/~(?![01])/.test(segment));
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const 参数 = process.argv.slice(2);
  const errors = [...checkMigrationGuard(), ...checkLanguageBoundary()];
  if (参数.length) {
    let 后端基线;
    let 后端头提交 = "HEAD";
    let 后端范围;
    for (let 位置 = 0; 位置 < 参数.length; 位置 += 2) {
      if (参数[位置] === "--backend-base" && 参数[位置 + 1]) 后端基线 = 参数[位置 + 1];
      else if (参数[位置] === "--backend-head" && 参数[位置 + 1]) 后端头提交 = 参数[位置 + 1];
      else if (参数[位置] === "--backend-range" && 参数[位置 + 1]) 后端范围 = 参数[位置 + 1];
      else {
        后端基线 = undefined;
        后端范围 = undefined;
        break;
      }
    }
    if (后端范围) errors.push(...检查旧后端提交范围(repositoryRoot, 后端范围, 后端头提交, console.log));
    else if (!后端基线) errors.push("无效的迁移检查参数");
    else errors.push(...checkNodeBackendGrowth(repositoryRoot, 后端基线, 后端头提交, console.log));
  }
  if (errors.length > 0) {
    console.error(errors.join("\n"));
    process.exitCode = 1;
  } else {
    console.log("Rust 迁移防回归及项目语言边界检查通过。");
  }
}
