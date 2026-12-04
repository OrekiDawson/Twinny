import { existsSync, readFileSync, readdirSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repositoryRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const manifestPath = path.join(repositoryRoot, ".github", "rust-migration-guard.json");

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
  const errors = checkMigrationGuard();
  if (errors.length > 0) {
    console.error(errors.join("\n"));
    process.exitCode = 1;
  } else {
    console.log("Rust migration anti-regression check passed.");
  }
}
