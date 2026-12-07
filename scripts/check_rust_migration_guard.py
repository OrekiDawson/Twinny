"""Fail-closed checks for the Rust migration and the legacy backend."""

import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import re
import shutil
import stat
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parent.parent
MAX_GIT_OUTPUT = 16 * 1024 * 1024
SOURCE = re.compile(r"\.(?:[cm]?[jt]sx?|pyw?|sh|bash|zsh|fish|ksh|ps(?:1|d1|m1)|cmd|bat|kt|kts|java|scala|groovy|go|c|cc|cpp|cxx|h|hpp|cs|fs|fsx|rb|php|pl|lua|swift|m|mm|dart|zig|nim|r|jl|exs?|erl|hrl|clj[sc]?|lisp|vue|svelte|html|wasm)$", re.I)
BACKEND = re.compile(rb"\.(?:[cm]?[jt]s|[jt]sx)$", re.I)
TEST = re.compile(rb"(?:^|/)(?:__tests__|tests|fixtures)(?:/|$)|\.(?:test|spec)\.(?:[cm]?[jt]s|[jt]sx)$", re.I)
HASH = re.compile(r"[a-f0-9]{64}\Z")
OID = re.compile(r"(?:[a-f0-9]{40}|[a-f0-9]{64})\Z")
RESOURCES = {
    ".gitignore": "7fd3c3182f6c45fcf8b00917be3298b8ec35ed3e8dbc4f743a8daf58c8e6755a",
    ".python-version": "4f4c88910b6d485ae689143880e5e81b595a48a51ecb391b2f14feaec106d180",
    "LICENSE": "d708fac2c71873b82795fa5f5bfc9d5c28ee4534d11f3a7a245fcb65022d9935",
}


def git(root, *args, env=None):
    with subprocess.Popen(["git", *args], cwd=root, env=env, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as process:
        output = process.stdout.read(MAX_GIT_OUTPUT + 1)
        if len(output) > MAX_GIT_OUTPUT:
            process.kill()
            process.wait()
            raise ValueError("Git output exceeds scan budget")
        if process.wait():
            raise ValueError("Git command failed")
        return output


def display(value):
    if isinstance(value, bytes):
        value = value.decode("utf-8", "surrogateescape")
    return json.dumps(str(value), ensure_ascii=True)


def safe_path(value):
    return (isinstance(value, str) and bool(value)
            and not re.search(r"[\\:\x00-\x1f\x7f*?]", value)
            and all(part not in ("", ".", "..") for part in value.split("/")))


def backend(path):
    return path.startswith(b"src/") and BACKEND.search(path) and not TEST.search(path)


def load_json(path):
    return json.loads(path.read_text(encoding="utf-8"))


def check_migration_guard(root=ROOT):
    try:
        manifest = load_json(root / ".github/rust-migration-guard.json")
    except (OSError, ValueError, UnicodeError):
        return ["Invalid migration manifest"]
    try:
        package = load_json(root / "package.json")
    except (OSError, ValueError, UnicodeError):
        return ["Invalid package.json"]
    if not isinstance(manifest, dict) or type(manifest.get("schemaVersion")) is not int or manifest["schemaVersion"] != 1 or not isinstance(manifest.get("retiredModules"), list):
        return ["Migration manifest must have schemaVersion 1 and a retiredModules array"]
    errors, ids = [], set()
    try:
        sources = []
        source_root = root / "src"
        for directory, dirs, files in os.walk(source_root, followlinks=False, onerror=lambda error: (_ for _ in ()).throw(error)) if source_root.exists() else []:
            for name in files + [name for name in dirs if (Path(directory) / name).is_symlink()]:
                if re.search(r"\.(?:[cm]?[jt]sx?)$", name, re.I) and not name.endswith(".d.ts"):
                    file = Path(directory) / name
                    sources.append((file.relative_to(root).as_posix(), file.read_text(encoding="utf-8", errors="replace")))
        for module in manifest["retiredModules"]:
            if not isinstance(module, dict):
                errors.append("Each retired module must be an object")
                continue
            ident = module.get("id")
            if not isinstance(ident, str) or not re.fullmatch(r"[a-z0-9]+(?:-[a-z0-9]+)*", ident) or ident in ids:
                errors.append("Invalid or duplicate retired module id: " + display(ident))
                continue
            ids.add(ident)
            if not isinstance(module.get("rustEntrypoint"), str) or not module["rustEntrypoint"].strip():
                errors.append(f"{ident}: rustEntrypoint is required")
            fields = ("legacyPaths", "forbiddenImports", "forbiddenDependencies", "forbiddenPackageEntries")
            invalid = False
            for field in fields:
                if not isinstance(module.get(field), list) or any(not isinstance(v, str) or not v.strip() for v in module[field]):
                    errors.append(f"{ident}: {field} must be an array of non-empty strings")
                    invalid = True
            if invalid:
                continue
            for legacy in module["legacyPaths"]:
                if os.path.isabs(legacy) or re.match(r"^[A-Za-z]:", legacy) or ".." in re.split(r"[\\/]", legacy):
                    errors.append(f"{ident}: unsafe legacy path {display(legacy)}")
                elif (root / legacy).exists():
                    errors.append(f"{ident}: retired source path still exists: {display(legacy)}")
            trivia = r"(?:\s|/\*[\s\S]*?\*/|//[^\r\n]*)*"
            for specifier in module["forbiddenImports"]:
                pattern = re.compile(r"(?:\bfrom" + trivia + r"|\bimport" + trivia + r"(?:\(" + trivia + r")?|\brequire" + trivia + r"\(" + trivia + r"|\.require" + trivia + r"\(" + trivia + r")[\"'`]" + re.escape(specifier) + r"(?:[\"'`/])")
                for filename, content in sources:
                    if pattern.search(content):
                        errors.append(f"{ident}: retired import {display(specifier)} found in {display(filename)}")
            for dependency in module["forbiddenDependencies"]:
                if any(isinstance(package.get(section), dict) and package[section].get(dependency) for section in ("dependencies", "optionalDependencies", "peerDependencies")):
                    errors.append(f"{ident}: retired production dependency remains: {display(dependency)}")
            for pointer in module["forbiddenPackageEntries"]:
                if not pointer.startswith("/") or len(pointer) < 2 or any(not s or re.search(r"~(?![01])", s) for s in pointer[1:].split("/")):
                    errors.append(f"{ident}: invalid package entry JSON pointer {display(pointer)}")
                    continue
                value = package
                for segment in pointer[1:].split("/"):
                    segment = segment.replace("~1", "/").replace("~0", "~")
                    if isinstance(value, dict) and segment in value:
                        value = value[segment]
                    elif isinstance(value, list) and segment.isdigit() and int(segment) < len(value):
                        value = value[int(segment)]
                    else:
                        break
                else:
                    errors.append(f"{ident}: retired package entry remains: {display(pointer)}")
    except (OSError, ValueError, UnicodeError, TypeError):
        errors.append("Unable to inspect migration manifest or sources")
    return errors


def snapshot_attribute(root, file):
    def git_path(name):
        result = git(root, "rev-parse", "--git-path", name).decode("utf-8").strip()
        return str((root / result).resolve())

    index, objects = git_path("index"), git_path("objects")
    object_format = git(root, "rev-parse", "--show-object-format=storage").decode("ascii").strip()
    shared = git(root, "rev-parse", "--shared-index-path").decode("utf-8").strip()
    with tempfile.TemporaryDirectory(prefix="twinny-git-attributes-") as temporary:
        env = {k: v for k, v in os.environ.items() if not k.upper().startswith("GIT_")}
        env.update(GIT_ATTR_NOSYSTEM="1", GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=str(Path(temporary) / "no-global-config"),
                   GIT_INDEX_FILE=index, GIT_OBJECT_DIRECTORY=objects, GIT_TEMPLATE_DIR="")
        if "GIT_ALTERNATE_OBJECT_DIRECTORIES" in os.environ:
            env["GIT_ALTERNATE_OBJECT_DIRECTORIES"] = os.environ["GIT_ALTERNATE_OBJECT_DIRECTORIES"]
        git(root, "init", "--bare", "--template=", "--object-format=" + object_format, "-q", temporary, env=env)
        if shared:
            shutil.copyfile(git_path(Path(shared).name), str(Path(temporary) / Path(shared).name))
        parts = git(root, "--git-dir", temporary, "--work-tree", str(root), "-c", "core.attributesFile=", "check-attr", "--cached", "-z", "text", "--", file, env=env).split(b"\0")
        if len(parts) != 4 or parts[1] != b"text":
            raise ValueError("invalid Git attribute output")
        return parts[2]


def resource_digest(path, kind):
    digest = hashlib.sha256()
    pending = b""
    with path.open("rb") as stream:
        while chunk := stream.read(65536):
            if kind == "text":
                chunk = pending + chunk
                pending = b"\r" if chunk.endswith(b"\r") else b""
                if pending:
                    chunk = chunk[:-1]
                chunk = chunk.replace(b"\r\n", b"\n")
            digest.update(chunk)
        digest.update(pending)
    return digest.hexdigest()


def check_language_boundary(root=ROOT, tracked_files=None):
    try:
        policy = load_json(root / ".github/rust-language-boundary.policy")
        if tracked_files is None:
            raw = git(root, "ls-files", "-z")
            if raw and not raw.endswith(b"\0"):
                raise ValueError("incomplete Git file list")
            tracked_files = [os.fsdecode(p) for p in raw.split(b"\0") if p]
    except (OSError, ValueError, UnicodeError):
        return ["无法读取 Rust 语言边界或 Git 文件清单"]
    if (not isinstance(policy, dict) or type(policy.get("schemaVersion")) is not int or policy["schemaVersion"] != 1
            or not isinstance(policy.get("frozenLegacy"), dict) or not isinstance(policy.get("allowedFiles"), dict)
            or not isinstance(policy.get("nonCodeResources", {}), dict)):
        return ["Rust 语言边界必须包含 schemaVersion 1、frozenLegacy 和 allowedFiles 对象"]
    files = set(tracked_files)
    errors = []
    frozen, allowed, resources = policy["frozenLegacy"], policy["allowedFiles"], policy.get("nonCodeResources", {})
    for file, digest in frozen.items():
        if not safe_path(file) or not file.startswith("src/") or not SOURCE.search(file) or not isinstance(digest, str) or not HASH.fullmatch(digest):
            errors.append("无效的存量冻结项：" + display(file))
        elif file not in files:
            errors.append("冻结项已删除，请同步移除登记：" + display(file))
        if file in allowed:
            errors.append("重复分类：" + display(file))
    for file, purpose in allowed.items():
        if not safe_path(file) or not isinstance(purpose, str) or not purpose.strip():
            errors.append("无效的非 Rust 例外项：" + display(file))
        elif file not in files:
            errors.append("例外文件已删除，请同步移除登记：" + display(file))
    for file, entry in resources.items():
        if (not safe_path(file) or PurePosixPath(file).suffix or not isinstance(entry, dict)
                or not isinstance(entry.get("purpose"), str) or not entry["purpose"].strip()
                or entry.get("kind") not in ("text", "binary") or not isinstance(entry.get("sha256"), str)
                or not HASH.fullmatch(entry["sha256"])):
            errors.append("无效的非代码资源项：" + display(file))
        elif file not in files:
            errors.append("资源文件已删除，请同步移除登记：" + display(file))
        if file in allowed or file in frozen:
            errors.append("重复分类：" + display(file))
    for file in files:
        if not safe_path(file):
            errors.append("无效 Git 文件路径：" + display(file))
            continue
        absolute = root / file
        extensionless = not PurePosixPath(file).suffix
        try:
            source = bool(SOURCE.search(file)) or extensionless
            if extensionless and (file in RESOURCES or file in resources):
                if not stat.S_ISREG(absolute.lstat().st_mode):
                    errors.append("非代码资源必须是普通文件：" + display(file))
                    continue
                with absolute.open("rb") as stream:
                    source = stream.read(2) == b"#!"
                if not source:
                    entry = resources.get(file, {})
                    kind = entry.get("kind", "text") if isinstance(entry, dict) else "text"
                    if kind == "binary" and snapshot_attribute(root, file) != b"unset":
                        errors.append("二进制资源须在 Git 属性中禁用换行转换：" + display(file))
                    if resource_digest(absolute, kind) != (entry.get("sha256") if file in resources and isinstance(entry, dict) else RESOURCES.get(file)):
                        errors.append("非代码资源内容已修改，请重新审核登记：" + display(file))
            if not source:
                continue
            if not stat.S_ISREG(absolute.lstat().st_mode):
                errors.append("非 Rust 源文件必须是普通文件：" + display(file))
            elif file in allowed:
                continue
            elif file not in frozen:
                errors.append("未用 Rust 违规：" + display(file) + "（新增非 Rust 代码未登记合法职责）")
            else:
                content = absolute.read_bytes().decode("utf-8", "replace").replace("\r\n", "\n").encode("utf-8")
                if hashlib.sha256(content).hexdigest() != frozen[file]:
                    errors.append("未用 Rust 违规：" + display(file) + "（冻结的旧实现已修改；请迁移至 Rust）")
        except (OSError, ValueError, UnicodeError):
            errors.append("无法检查 " + display(file))
    return errors


def resolve_commit(root, ref):
    return git(root, "rev-parse", "--verify", "--end-of-options", ref + "^{commit}").decode("ascii").strip()


def backend_snapshot(root, ref):
    commit = resolve_commit(root, ref)
    raw = git(root, "ls-tree", "-r", "-l", "-z", commit, "--", "src")
    if raw and not raw.endswith(b"\0"):
        raise ValueError("incomplete Git tree")
    files = {}
    for record in raw.split(b"\0"):
        if not record:
            continue
        header, separator, path = record.partition(b"\t")
        if not separator:
            raise ValueError("invalid Git tree record")
        if not backend(path):
            continue
        fields = header.split()
        if len(fields) != 4 or fields[1] != b"blob" or not fields[3].isdigit():
            raise ValueError("cannot count backend source " + display(path))
        files[path] = (fields[2].decode("ascii"), int(fields[3]))
    return commit, files


def read_growth_exceptions(root, commit):
    policy = json.loads(git(root, "show", commit + ":.github/rust-language-boundary.policy"))
    if not isinstance(policy, dict) or not isinstance(policy.get("approvedBackendGrowth", []), list):
        raise ValueError("旧 Node 后端增长例外须为数组")
    return policy.get("approvedBackendGrowth", [])


def exception_key(entry):
    return json.dumps([entry.get(key) for key in ("path", "before", "after", "issue", "reason")], ensure_ascii=True, separators=(",", ":"))


def compare_snapshots(root, old, new, report=lambda _: None):
    try:
        entries = read_growth_exceptions(root, new[0])
        previous = {exception_key(entry) for entry in read_growth_exceptions(root, old[0]) if isinstance(entry, dict)}
        seen = set()
        for entry in entries:
            if not isinstance(entry, dict):
                raise ValueError("无效的旧 Node 后端增长例外")
            path, before, after = entry.get("path"), entry.get("before"), entry.get("after")
            issue, reason = entry.get("issue"), entry.get("reason")
            if (not safe_path(path) or not backend(path.encode("utf-8", "surrogateescape")) or path in seen or "before" not in entry
                    or (before is not None and (not isinstance(before, str) or not OID.fullmatch(before)))
                    or not isinstance(after, str) or not OID.fullmatch(after)
                    or type(issue) is not int or issue <= 0 or issue > 9007199254740991
                    or not isinstance(reason, str) or not reason.strip()):
                raise ValueError("无效的旧 Node 后端增长例外")
            seen.add(path)
        fresh = [entry for entry in entries if exception_key(entry) not in previous]
        net = approved = 0
        growth = []
        for path in sorted(old[1].keys() | new[1].keys()):
            old_file, new_file = old[1].get(path), new[1].get(path)
            delta = (new_file[1] if new_file else 0) - (old_file[1] if old_file else 0)
            net += delta
            if delta > 0:
                matching = next((entry for entry in fresh if entry["path"].encode("utf-8", "surrogateescape") == path
                                 and entry["before"] == (old_file[0] if old_file else None)
                                 and entry["after"] == new_file[0]), None)
                if matching:
                    approved += delta
                growth.append(display(path) + f" +{delta} B" + (f"（登记例外 #{matching['issue']}，须核实作者授权）" if matching else ""))
        report(f"旧 Node 生产后端净变化：{net:+d} B（已登记例外 {approved} B）")
        for line in growth:
            report(line)
        if net > approved:
            return [f"未用 Rust 违规：旧 Node 生产后端净增长 {net} B（已登记例外 {approved} B）。请在同一 PR 移除被接管的旧实现；必要阻断修复须经作者授权并登记精确变更。", *growth]
        return []
    except (OSError, ValueError, UnicodeError, TypeError, KeyError):
        return ["无法核验旧 Node 后端增长：例外清单或 Git 对象无效"]


def check_node_backend_growth(root, base, head="HEAD", report=lambda _: None):
    try:
        return compare_snapshots(root, backend_snapshot(root, base), backend_snapshot(root, head), report)
    except (OSError, ValueError, UnicodeError):
        return ["无法核验旧 Node 后端增长：Git 提交或对象无效"]


def check_backend_range(root, base, head="HEAD", report=lambda _: None):
    try:
        base_commit, head_commit = resolve_commit(root, base), resolve_commit(root, head)
        commits = git(root, "rev-list", "--first-parent", "--reverse", base_commit + ".." + head_commit).decode("ascii").splitlines()
        errors = []
        previous = None
        expected_parent = base_commit
        for commit in commits:
            try:
                parent = resolve_commit(root, commit + "^1")
                report(f"核验主干边界：{parent}..{commit}")
                if parent != expected_parent:
                    errors.append(f"无法核验旧 Node 后端主干边界：提交 {commit} 的第一父链不连续")
                old = None
                try:
                    old = previous if previous and previous[0] == parent else backend_snapshot(root, parent)
                except (OSError, ValueError, UnicodeError):
                    errors.append(f"无法核验旧 Node 后端主干父提交 {parent}")
                current = None
                try:
                    current = backend_snapshot(root, commit)
                    previous = current
                except (OSError, ValueError, UnicodeError):
                    previous = None
                    errors.append(f"无法核验旧 Node 后端主干提交 {commit}")
                if old and current:
                    errors.extend(compare_snapshots(root, old, current, report))
            except (OSError, ValueError, UnicodeError):
                previous = None
                errors.append(f"无法核验旧 Node 后端主干边界 {commit}")
            expected_parent = commit
        if (commits[-1] if commits else base_commit) != head_commit:
            errors.append(f"无法核验旧 Node 后端主干边界：范围未到达请求头 {head_commit}")
        return errors
    except (OSError, ValueError, UnicodeError):
        return ["无法核验旧 Node 后端主干边界：Git 提交或对象无效"]


class GuardArgumentParser(argparse.ArgumentParser):
    def error(self, message):
        raise ValueError(message)


def main(argv=None):
    parser = GuardArgumentParser(add_help=False, allow_abbrev=False)
    parser.add_argument("--backend-base")
    parser.add_argument("--backend-range")
    parser.add_argument("--backend-head")
    try:
        args = parser.parse_args(argv)
        if any(value == "" for value in (args.backend_base, args.backend_range, args.backend_head)):
            raise ValueError("empty argument")
    except ValueError:
        print("无效的迁移检查参数", file=sys.stderr)
        return 1
    errors = check_migration_guard() + check_language_boundary()
    if args.backend_range:
        errors.extend(check_backend_range(ROOT, args.backend_range, args.backend_head or "HEAD", print))
    elif args.backend_base:
        errors.extend(check_node_backend_growth(ROOT, args.backend_base, args.backend_head or "HEAD", print))
    elif args.backend_head is not None:
        errors.append("无效的迁移检查参数")
    if errors:
        print("\n".join(errors), file=sys.stderr)
        return 1
    print("Rust 迁移防回归及项目语言边界检查通过。")
    return 0


if __name__ == "__main__":
    sys.exit(main())
