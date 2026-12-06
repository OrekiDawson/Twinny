import assert from "node:assert/strict";
import { existsSync, mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { checkLanguageBoundary, checkMigrationGuard } from "./check-rust-migration-guard.mjs";

function 隔离Git环境(执行) {
  const 配置目录 = mkdtempSync(path.join(os.tmpdir(), "twinny-git-config-"));
  const 空配置 = path.join(配置目录, "config");
  const 原环境 = Object.fromEntries(Object.entries(process.env).filter(([键]) => 键.toUpperCase().startsWith("GIT_")));
  try {
    writeFileSync(空配置, "");
    for (const 键 of Object.keys(原环境)) delete process.env[键];
    process.env.GIT_CONFIG_NOSYSTEM = "1";
    process.env.GIT_CONFIG_GLOBAL = 空配置;
    process.env.GIT_ATTR_NOSYSTEM = "1";
    process.env.GIT_CONFIG_COUNT = "1";
    process.env.GIT_CONFIG_KEY_0 = "core.attributesFile";
    process.env.GIT_CONFIG_VALUE_0 = 空配置;
    return 执行();
  } finally {
    for (const 键 of Object.keys(process.env)) {
      if (键.toUpperCase().startsWith("GIT_")) delete process.env[键];
    }
    Object.assign(process.env, 原环境);
    rmSync(配置目录, { recursive: true, force: true });
  }
}

function fixture(t, module) {
  const root = mkdtempSync(path.join(os.tmpdir(), "twinny-migration-guard-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  mkdirSync(path.join(root, ".github"), { recursive: true });
  mkdirSync(path.join(root, "src"), { recursive: true });
  writeFileSync(path.join(root, "package.json"), JSON.stringify({ dependencies: {}, optionalDependencies: {} }));
  writeFileSync(path.join(root, ".github", "rust-migration-guard.json"), JSON.stringify({ schemaVersion: 1, retiredModules: module ? [module] : [] }));
  return root;
}

test("empty ledger passes while modules remain in migration", (t) => {
  assert.deepEqual(checkMigrationGuard(fixture(t)), []);
});

test("a fully removed module passes the guard", (t) => {
  const root = fixture(t, {
    id: "codex-runtime",
    rustEntrypoint: "twinny_core::runtime",
    legacyPaths: ["src/legacy-runtime.ts"],
    forbiddenImports: ["legacy-runtime"],
    forbiddenDependencies: ["legacy-runtime-package"],
    forbiddenPackageEntries: ["/bin/legacy-runtime"],
  });
  assert.deepEqual(checkMigrationGuard(root), []);
});

test("retired source, imports, production dependencies and package entries fail", (t) => {
  const root = fixture(t, {
    id: "codex-runtime",
    rustEntrypoint: "twinny_core::runtime",
    legacyPaths: ["src/legacy-runtime.ts"],
    forbiddenImports: ["legacy-runtime"],
    forbiddenDependencies: ["legacy-runtime-package"],
    forbiddenPackageEntries: ["/bin/legacy-runtime"],
  });
  writeFileSync(path.join(root, "src", "legacy-runtime.ts"), "export {};");
  writeFileSync(path.join(root, "src", "index.ts"), 'import /* retained for testing */ "legacy-runtime";');
  writeFileSync(path.join(root, "src", "dynamic.ts"), 'const imported = import(`legacy-runtime`);');
  writeFileSync(path.join(root, "src", "require.ts"), 'const required = module.require("legacy-runtime");');
  writeFileSync(path.join(root, "package.json"), JSON.stringify({
    dependencies: { "legacy-runtime-package": "1.0.0" },
    bin: { "legacy-runtime": "dist/legacy.js" },
  }));

  const errors = checkMigrationGuard(root);
  assert.equal(errors.length, 6);
  assert.match(errors.join("\n"), /retired source path still exists/);
  assert.match(errors.join("\n"), /retired import/);
  assert.match(errors.join("\n"), /retired production dependency remains/);
  assert.match(errors.join("\n"), /retired package entry remains/);
});

test("invalid ledger entries fail closed", (t) => {
  const root = fixture(t, {
    id: "../invalid",
    rustEntrypoint: "",
    legacyPaths: ["../outside"],
    forbiddenImports: [],
    forbiddenDependencies: [],
    forbiddenPackageEntries: [],
  });
  const errors = checkMigrationGuard(root);
  assert.ok(errors.some((error) => error.includes("Invalid or duplicate retired module id")));
});

test("malformed field types and package pointers fail with validation errors", (t) => {
  const root = fixture(t, {
    id: "codex-runtime",
    rustEntrypoint: "twinny_core::runtime",
    legacyPaths: {},
    forbiddenImports: [],
    forbiddenDependencies: [],
    forbiddenPackageEntries: ["/bin//invalid"],
  });
  const errors = checkMigrationGuard(root);
  assert.ok(errors.some((error) => error.includes("legacyPaths must be an array")));
  assert.ok(!errors.some((error) => error.includes("TypeError")));
});

test("empty package entry pointers fail with a validation error", (t) => {
  const root = fixture(t, {
    id: "codex-runtime",
    rustEntrypoint: "twinny_core::runtime",
    legacyPaths: [],
    forbiddenImports: [],
    forbiddenDependencies: [],
    forbiddenPackageEntries: ["/bin//invalid"],
  });
  assert.ok(checkMigrationGuard(root).some((error) => error.includes("invalid package entry JSON pointer")));
});


function languageFixture(t) {
  const root = fixture(t);
  const old = "export const old = 1;\n";
  mkdirSync(path.join(root, "scripts"), { recursive: true });
  writeFileSync(path.join(root, "src", "old.ts"), old);
  writeFileSync(path.join(root, "scripts", "build.py"), "print('build')\n");
  const policy = {
    schemaVersion: 1,
    frozenLegacy: { "src/old.ts": createHash("sha256").update(old).digest("hex") },
    allowedFiles: { "scripts/build.py": "CI 构建工具" },
  };
  const save = () => writeFileSync(path.join(root, ".github", "rust-language-boundary.policy"), JSON.stringify(policy));
  save();
  return { root, policy, save, files: ["src/old.ts", "scripts/build.py"] };
}

test("语言边界允许既有冻结文件、明确工具和 Rust，兼容 CRLF", (t) => {
  const { root, files } = languageFixture(t);
  writeFileSync(path.join(root, "src", "old.ts"), "export const old = 1;\r\n");
  writeFileSync(path.join(root, "src", "core.rs"), "fn main() {}\n");
  assert.deepEqual(checkLanguageBoundary(root, [...files, "src/core.rs"]), []);
});

test("旧业务修改及任意目录新增非 Rust 实现均失败", (t) => {
  const { root, files } = languageFixture(t);
  writeFileSync(path.join(root, "src", "old.ts"), "export const old = 2;\n");
  writeFileSync(path.join(root, "scripts", "backend.py"), "print('backend')\n");
  writeFileSync(path.join(root, "src", "新核心.ts"), "export {};\n");
  writeFileSync(path.join(root, "scripts", "hidden"), "#!/bin/sh\necho backend\n");
  const errors = checkLanguageBoundary(root, [...files, "scripts/backend.py", "src/新核心.ts", "scripts/hidden"]);
  assert.equal(errors.filter((error) => error.includes("未用 Rust 违规")).length, 4);
});

test("迁移删除旧代码时必须同步清除冻结登记；已移除路径不能直接回归", (t) => {
  const { root, policy, save, files } = languageFixture(t);
  rmSync(path.join(root, "src", "old.ts"));
  assert.match(checkLanguageBoundary(root, files.slice(1)).join("\n"), /冻结项已删除/);
  delete policy.frozenLegacy["src/old.ts"];
  save();
  assert.deepEqual(checkLanguageBoundary(root, files.slice(1)), []);
  writeFileSync(path.join(root, "src", "old.ts"), "export {};\n");
  assert.match(checkLanguageBoundary(root, files).join("\n"), /未用 Rust 违规/);
});

test("明确登记的前端和必要适配边界通过，通配符不能放行其他文件", (t) => {
  const { root, policy, save, files } = languageFixture(t);
  mkdirSync(path.join(root, "ui"), { recursive: true });
  writeFileSync(path.join(root, "ui", "View.tsx"), "export {};\n");
  policy.allowedFiles["ui/View.tsx"] = "Desktop UI";
  save();
  assert.deepEqual(checkLanguageBoundary(root, [...files, "ui/View.tsx"]), []);
  writeFileSync(path.join(root, "ui", "backend.js"), "export {};\n");
  policy.allowedFiles["ui/*"] = "不允许通配";
  save();
  assert.match(checkLanguageBoundary(root, [...files, "ui/View.tsx", "ui/backend.js"]).join("\n"), /未用 Rust 违规.*ui\/backend.js/);
});

test("语言边界配置错误时拒绝通过", (t) => {
  const { root, policy, save, files } = languageFixture(t);
  policy.frozenLegacy["../outside.ts"] = "bad";
  save();
  assert.match(checkLanguageBoundary(root, files).join("\n"), /无效的存量冻结项/);
  writeFileSync(path.join(root, ".github", "rust-language-boundary.policy"), "null");
  assert.match(checkLanguageBoundary(root, files).join("\n"), /必须包含/);
});

test("无 shebang 脚本和 PowerShell 模块需要登记", (t) => {
  const { root, files } = languageFixture(t);
  writeFileSync(path.join(root, "scripts", "task"), "echo task\n");
  writeFileSync(path.join(root, "scripts", "module.psm1"), "function task {}\n");
  const errors = checkLanguageBoundary(root, [...files, "scripts/task", "scripts/module.psm1"]);
  assert.match(errors.join("\n"), /未用 Rust 违规.*scripts\/task/);
  assert.match(errors.join("\n"), /未用 Rust 违规.*scripts\/module\.psm1/);
});

test("含方括号的真实路径按完整路径登记", (t) => {
  const { root, policy, save, files } = languageFixture(t);
  mkdirSync(path.join(root, "web", "routes"), { recursive: true });
  writeFileSync(path.join(root, "web", "routes", "[id].tsx"), "export {};\n");
  policy.allowedFiles["web/routes/[id].tsx"] = "Desktop UI";
  save();
  assert.deepEqual(checkLanguageBoundary(root, [...files, "web/routes/[id].tsx"]), []);
});

test("无扩展名资源须独立登记，脚本仍需代码例外", (t) => {
  const { root, policy, save, files } = languageFixture(t);
  writeFileSync(path.join(root, "NOTICE"), "License notice\n");
  writeFileSync(path.join(root, "LICENSE"), "#!/bin/sh\necho script\n");
  policy.nonCodeResources = { NOTICE: { purpose: "许可证声明", kind: "text", sha256: createHash("sha256").update("License notice\n").digest("hex") } };
  save();
  assert.deepEqual(checkLanguageBoundary(root, [...files, "NOTICE"]), []);
  writeFileSync(path.join(root, "NOTICE"), "echo script\n");
  assert.match(checkLanguageBoundary(root, [...files, "NOTICE"]).join("\n"), /非代码资源内容已修改.*NOTICE/);
  writeFileSync(path.join(root, "LICENSE"), "echo script\n");
  assert.match(checkLanguageBoundary(root, [...files, "NOTICE", "LICENSE"]).join("\n"), /非代码资源内容已修改.*LICENSE/);
  writeFileSync(path.join(root, "LICENSE"), "#!/bin/sh\necho script\n");
  assert.match(checkLanguageBoundary(root, [...files, "NOTICE", "LICENSE"]).join("\n"), /未用 Rust 违规.*LICENSE/);
  writeFileSync(path.join(root, "NOTICE"), "#!/bin/sh\necho script\n");
  assert.match(checkLanguageBoundary(root, [...files, "NOTICE"]).join("\n"), /未用 Rust 违规.*NOTICE/);
  policy.nonCodeResources.NOTICE.purpose = "";
  save();
  assert.match(checkLanguageBoundary(root, [...files, "NOTICE"]).join("\n"), /无效的非代码资源项/);
});

test("二进制资源摘要保留 CRLF 字节", (t) => 隔离Git环境(() => {
  const { root: 仓库根目录, policy: 边界清单, save: 保存清单, files: 受跟踪文件 } = languageFixture(t);
  const 内容 = Buffer.from([0, 13, 10, 255]);
  execFileSync("git", ["init", "-q", 仓库根目录]);
  writeFileSync(path.join(仓库根目录, ".gitattributes"), "二进制资源 -text\n");
  writeFileSync(path.join(仓库根目录, "二进制资源"), 内容);
  边界清单.nonCodeResources = { 二进制资源: { purpose: "二进制资源", kind: "binary", sha256: createHash("sha256").update(内容).digest("hex") } };
  保存清单();
  const 模板目录 = path.join(仓库根目录, "template");
  mkdirSync(path.join(模板目录, "info"), { recursive: true });
  writeFileSync(path.join(模板目录, "info", "attributes"), "二进制资源 -text\n");
  process.env.GIT_TEMPLATE_DIR = 模板目录;
  writeFileSync(path.join(仓库根目录, ".git", "info", "attributes"), "二进制资源 -text\n");
  assert.match(checkLanguageBoundary(仓库根目录, [...受跟踪文件, "二进制资源"]).join("\n"), /禁用换行转换.*二进制资源/);
  execFileSync("git", ["add", ".gitattributes"], { cwd: 仓库根目录 });
  writeFileSync(path.join(仓库根目录, ".git", "info", "attributes"), "OTHER -text\n");
  assert.deepEqual(checkLanguageBoundary(仓库根目录, [...受跟踪文件, "二进制资源"]), []);
  writeFileSync(path.join(仓库根目录, ".git", "info", "attributes"), "二进制资源 text\n");
  assert.deepEqual(checkLanguageBoundary(仓库根目录, [...受跟踪文件, "二进制资源"]), []);
  execFileSync("git", ["update-index", "--split-index"], { cwd: 仓库根目录 });
  assert.deepEqual(checkLanguageBoundary(仓库根目录, [...受跟踪文件, "二进制资源"]), []);
  const 原Git目录 = process.env.GIT_DIR;
  const 原工作目录 = process.env.GIT_WORK_TREE;
  process.env.GIT_DIR = path.join(仓库根目录, ".git");
  process.env.GIT_WORK_TREE = 仓库根目录;
  try {
    assert.deepEqual(checkLanguageBoundary(仓库根目录, [...受跟踪文件, "二进制资源"]), []);
  } finally {
    if (原Git目录 === undefined) delete process.env.GIT_DIR; else process.env.GIT_DIR = 原Git目录;
    if (原工作目录 === undefined) delete process.env.GIT_WORK_TREE; else process.env.GIT_WORK_TREE = 原工作目录;
  }
}));

test("二进制属性可从备用对象库读取", (t) => 隔离Git环境(() => {
  const { root: 仓库根目录, policy: 边界清单, save: 保存清单, files: 受跟踪文件 } = languageFixture(t);
  execFileSync("git", ["init", "-q", 仓库根目录]);
  const 备用目录 = path.join(仓库根目录, "备用对象");
  mkdirSync(备用目录);
  const 属性路径 = path.join(仓库根目录, ".gitattributes");
  writeFileSync(属性路径, "二进制资源 -text\n");
  const 内容 = Buffer.from([0, 13, 10, 255]);
  writeFileSync(path.join(仓库根目录, "二进制资源"), 内容);
  边界清单.nonCodeResources = { 二进制资源: { purpose: "二进制资源", kind: "binary", sha256: createHash("sha256").update(内容).digest("hex") } };
  保存清单();
  const 属性对象哈希 = execFileSync("git", ["hash-object", "-w", 属性路径], { cwd: 仓库根目录, env: { ...process.env, GIT_OBJECT_DIRECTORY: 备用目录 }, encoding: "utf8" }).trim();
  const 旧备用目录 = process.env.GIT_ALTERNATE_OBJECT_DIRECTORIES;
  process.env.GIT_ALTERNATE_OBJECT_DIRECTORIES = 备用目录;
  try {
    execFileSync("git", ["update-index", "--add", "--cacheinfo", "100644", 属性对象哈希, ".gitattributes"], { cwd: 仓库根目录 });
    assert.equal(existsSync(path.join(仓库根目录, ".git", "objects", 属性对象哈希.slice(0, 2), 属性对象哈希.slice(2))), false);
    assert.deepEqual(checkLanguageBoundary(仓库根目录, [...受跟踪文件, "二进制资源"]), []);
  } finally {
    if (旧备用目录 === undefined) delete process.env.GIT_ALTERNATE_OBJECT_DIRECTORIES; else process.env.GIT_ALTERNATE_OBJECT_DIRECTORIES = 旧备用目录;
  }
}));

test("二进制属性支持 SHA-256 格式仓库", (t) => 隔离Git环境(() => {
  const { root: 仓库根目录, policy: 边界清单, save: 保存清单, files: 受跟踪文件 } = languageFixture(t);
  execFileSync("git", ["init", "--object-format=sha256", "-q", 仓库根目录]);
  writeFileSync(path.join(仓库根目录, ".gitattributes"), "二进制资源 -text\n");
  const 内容 = Buffer.from([0, 13, 10, 255]);
  writeFileSync(path.join(仓库根目录, "二进制资源"), 内容);
  边界清单.nonCodeResources = { 二进制资源: { purpose: "二进制资源", kind: "binary", sha256: createHash("sha256").update(内容).digest("hex") } };
  保存清单();
  execFileSync("git", ["add", ".gitattributes"], { cwd: 仓库根目录 });
  assert.deepEqual(checkLanguageBoundary(仓库根目录, [...受跟踪文件, "二进制资源"]), []);
}));

test("文本资源摘要兼容跨块 CRLF 和末尾回车", (t) => {
  const { root, policy, save, files } = languageFixture(t);
  const 内容 = "a".repeat(65535) + "\r\nb\r";
  writeFileSync(path.join(root, "NOTICE"), 内容);
  policy.nonCodeResources = { NOTICE: { purpose: "许可证声明", kind: "text", sha256: createHash("sha256").update(内容.replaceAll("\r\n", "\n")).digest("hex") } };
  save();
  assert.deepEqual(checkLanguageBoundary(root, [...files, "NOTICE"]), []);
});
