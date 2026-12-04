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
  const sourceFiles = listSourceFiles(path.join(root, "src"));
  const sourceContents = sourceFiles.map((file) => ({
    file,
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

    for (const field of ["legacyPaths", "forbiddenImports", "forbiddenDependencies", "forbiddenPackageEntries"]) {
      if (!Array.isArray(module[field]) || module[field].some((value) => typeof value !== "string" || value.trim() === "")) {
        errors.push(`${module.id}: ${field} must be an array of non-empty strings`);
      }
    }

    for (const legacyPath of module.legacyPaths ?? []) {
      if (path.isAbsolute(legacyPath) || legacyPath.split(/[\\/]/).includes("..")) {
        errors.push(`${module.id}: unsafe legacy path ${legacyPath}`);
      } else if (existsSync(path.join(root, legacyPath))) {
        errors.push(`${module.id}: retired source path still exists: ${legacyPath}`);
      }
    }

    for (const specifier of module.forbiddenImports ?? []) {
      const escaped = escapeRegExp(specifier.replaceAll("\\", "/"));
      const pattern = new RegExp(`(?:\\bfrom\\s*|\\bimport\\s*(?:\\(\\s*)?|\\brequire\\s*\\(\\s*)["']${escaped}(?:["'/])`);
      for (const { file, text } of sourceContents) {
        if (pattern.test(text.replaceAll("\\", "/"))) {
          errors.push(`${module.id}: retired import ${specifier} found in ${path.relative(root, file)}`);
        }
      }
    }

    for (const dependency of module.forbiddenDependencies ?? []) {
      if (packageJson.dependencies?.[dependency] || packageJson.optionalDependencies?.[dependency]) {
        errors.push(`${module.id}: retired production dependency remains: ${dependency}`);
      }
    }

    for (const pointer of module.forbiddenPackageEntries ?? []) {
      const segments = pointer.split("/").filter(Boolean).map((part) => part.replaceAll("~1", "/").replaceAll("~0", "~"));
      let value = packageJson;
      for (const segment of segments) value = value?.[segment];
      if (segments.length > 0 && value !== undefined) {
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

function escapeRegExp(value) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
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
