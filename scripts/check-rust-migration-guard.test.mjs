import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { checkMigrationGuard } from "./check-rust-migration-guard.mjs";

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
  writeFileSync(path.join(root, "src", "index.ts"), 'import "legacy-runtime";');
  writeFileSync(path.join(root, "package.json"), JSON.stringify({
    dependencies: { "legacy-runtime-package": "1.0.0" },
    bin: { "legacy-runtime": "dist/legacy.js" },
  }));

  const errors = checkMigrationGuard(root);
  assert.equal(errors.length, 4);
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
