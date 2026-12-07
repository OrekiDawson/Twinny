import hashlib
import contextlib
import io
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import tempfile
import unittest
from unittest import mock

import check_rust_migration_guard as guard


class GuardTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.git_env = {k: v for k, v in os.environ.items() if not k.upper().startswith("GIT_")}
        self.git_env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_ATTR_NOSYSTEM="1")
        original_git = guard.git
        def isolated_git(root, *args, env=None):
            return original_git(root, *args, env=self.git_env if env is None else env)
        self.git_patch = mock.patch.object(guard, "git", side_effect=isolated_git)
        self.git_patch.start()
        self.addCleanup(self.git_patch.stop)
        self.git("init", "-q")
        self.git("config", "user.email", "test@example.invalid")
        self.git("config", "user.name", "Test")
        self.write("package.json", json.dumps({"dependencies": {}, "optionalDependencies": {}}))
        self.manifest = {"schemaVersion": 1, "retiredModules": []}
        self.policy = {"schemaVersion": 1, "frozenLegacy": {}, "allowedFiles": {}}
        self.save()
        self.base = self.commit()

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.root, env=self.git_env, stderr=subprocess.PIPE).decode("utf-8").strip()

    def write(self, name, content):
        target = self.root / name
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(content.encode() if isinstance(content, str) else content)

    def save(self):
        self.write(".github/rust-migration-guard.json", json.dumps(self.manifest))
        self.write(".github/rust-language-boundary.policy", json.dumps(self.policy))

    def commit(self):
        self.git("add", "-A")
        self.git("-c", "commit.gpgsign=false", "commit", "--allow-empty", "-qm", "fixture")
        return self.git("rev-parse", "HEAD")

    def oid(self, name):
        return self.git("rev-parse", "HEAD:" + name)

    def test_retired_module_and_validation(self):
        module = {"id": "runtime", "rustEntrypoint": "core::runtime", "legacyPaths": ["src/old.ts"],
                  "forbiddenImports": ["legacy"], "forbiddenDependencies": ["legacy"], "forbiddenPackageEntries": ["/bin/legacy"]}
        self.manifest["retiredModules"] = [module]
        self.save()
        self.assertEqual(guard.check_migration_guard(self.root), [])
        self.write("src/old.ts", 'import /* comment */ "legacy";')
        self.write("src/dynamic.ts", "import(`legacy`); module.require('legacy/path');")
        self.write("package.json", json.dumps({"dependencies": {"legacy": "1"}, "bin": {"legacy": None}}))
        errors = guard.check_migration_guard(self.root)
        self.assertEqual(len(errors), 5)
        module["legacyPaths"] = ["../outside"]
        module["forbiddenPackageEntries"] = ["/bad//pointer"]
        self.save()
        errors = "\n".join(guard.check_migration_guard(self.root))
        self.assertIn("unsafe legacy path", errors)
        self.assertIn("invalid package entry JSON pointer", errors)
        module["legacyPaths"] = {}
        self.save()
        self.assertIn("legacyPaths must be an array", "\n".join(guard.check_migration_guard(self.root)))
        module["id"] = "../bad"
        self.save()
        self.assertIn("Invalid or duplicate", "\n".join(guard.check_migration_guard(self.root)))

    def test_frozen_and_allowed_code(self):
        old = b"export const old = 1;\n"
        self.write("src/old.ts", old.replace(b"\n", b"\r\n"))
        self.write("scripts/build.py", "print(1)\n")
        self.write("src/core.rs", "fn main() {}\n")
        self.policy["frozenLegacy"] = {"src/old.ts": hashlib.sha256(old).hexdigest()}
        self.policy["allowedFiles"] = {"scripts/build.py": "tool"}
        self.save()
        files = ["src/old.ts", "scripts/build.py", "src/core.rs"]
        self.assertEqual(guard.check_language_boundary(self.root, files), [])
        self.write("src/old.ts", "changed")
        self.write("scripts/hidden", "plain script")
        errors = "\n".join(guard.check_language_boundary(self.root, files + ["scripts/hidden"]))
        self.assertIn("冻结的旧实现已修改", errors)
        self.assertIn("scripts/hidden", errors)
        self.assertIn("冻结项已删除", "\n".join(guard.check_language_boundary(self.root, files[1:])))
        self.policy["allowedFiles"]["scripts/*"] = "invalid"
        self.save()
        self.assertIn("无效的非 Rust 例外项", "\n".join(guard.check_language_boundary(self.root, files)))

    def test_resource_hashes_attributes_and_special_paths(self):
        content = b"a" * 65535 + b"\r\nend\r"
        self.write("resource", content)
        self.write("binary", b"a\r\nb")
        self.write(".gitattributes", "binary -text\n")
        self.policy["nonCodeResources"] = {
            "resource": {"purpose": "fixture", "kind": "text", "sha256": hashlib.sha256(content.replace(b"\r\n", b"\n")).hexdigest()},
            "binary": {"purpose": "fixture", "kind": "binary", "sha256": hashlib.sha256(b"a\r\nb").hexdigest()},
        }
        self.save()
        self.git("add", ".gitattributes", "resource", "binary")
        self.assertEqual(guard.check_language_boundary(self.root, ["resource", "binary"]), [])
        self.write("resource", "#!/bin/sh\n")
        self.assertIn("未用 Rust 违规", "\n".join(guard.check_language_boundary(self.root, ["resource", "binary"])))
        self.write("scripts/[tool].py", "print(1)")
        self.policy["allowedFiles"]["scripts/[tool].py"] = "tool"
        self.save()
        self.assertEqual(guard.check_language_boundary(self.root, ["scripts/[tool].py", "resource", "binary"])[0].split("：")[0], "未用 Rust 违规")
        errors = guard.check_language_boundary(self.root, ["bad\nname.ts"])
        self.assertIn('bad\\nname.ts', "\n".join(errors))

    def test_binary_attributes_use_alternate_object_directory(self):
        self.write("binary", b"a\r\nb")
        self.write(".gitattributes", "binary -text\n")
        self.policy["nonCodeResources"] = {"binary": {"purpose": "data", "kind": "binary", "sha256": hashlib.sha256(b"a\r\nb").hexdigest()}}
        self.save()
        self.git("add", ".gitattributes", "binary")
        oid = self.git("hash-object", ".gitattributes")
        source = self.root / ".git" / "objects" / oid[:2] / oid[2:]
        alternate = self.root / "alternate-objects"
        destination = alternate / oid[:2] / oid[2:]
        destination.parent.mkdir(parents=True)
        shutil.move(source, destination)
        previous = os.environ.get("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        os.environ["GIT_ALTERNATE_OBJECT_DIRECTORIES"] = str(alternate)
        try:
            self.assertEqual(guard.check_language_boundary(self.root, ["binary"]), [])
        finally:
            if previous is None:
                del os.environ["GIT_ALTERNATE_OBJECT_DIRECTORIES"]
            else:
                os.environ["GIT_ALTERNATE_OBJECT_DIRECTORIES"] = previous

    def test_sha256_repository_attributes(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            init = subprocess.run(["git", "init", "-q", "--object-format=sha256", str(root)], env=self.git_env, capture_output=True)
            if init.returncode:
                self.skipTest("Git does not support SHA-256 repositories")
            (root / ".gitattributes").write_text("binary -text\n", encoding="utf-8")
            (root / "binary").write_bytes(b"data")
            subprocess.run(["git", "add", ".gitattributes", "binary"], cwd=root, env=self.git_env, check=True)
            self.assertEqual(guard.snapshot_attribute(root, "binary"), b"unset")

    def test_growth_net_reduction_and_test_exclusions(self):
        self.write("src/old.ts", "x" * 100)
        self.base = self.commit()
        self.write("src/old.ts", "x" * 5)
        self.write("src/new.tsx", "x" * 30)
        self.write("src/a.test.jsx", "x" * 200)
        self.write("src/fixtures/a.ts", "x" * 200)
        self.write("ui/a.ts", "x" * 200)
        self.write("src/core.rs", "x" * 200)
        head = self.commit()
        self.assertEqual(guard.check_node_backend_growth(self.root, self.base, head), [])
        self.write("src/old.ts", "x" * 101)
        errors = guard.check_node_backend_growth(self.root, self.base, self.commit())
        self.assertIn("旧 Node 生产后端净增长", "\n".join(errors))

    def test_spec_tsx_does_not_count_as_backend_growth(self):
        self.write("src/component.spec.tsx", "x" * 200)
        head = self.commit()
        self.assertEqual(guard.check_node_backend_growth(self.root, self.base, head), [])

    def test_exact_exception_and_no_reuse(self):
        self.write("src/adapter.ts", "a")
        self.base = self.commit()
        before = self.oid("src/adapter.ts")
        self.write("src/adapter.ts", "abcdef")
        after = self.git("hash-object", "src/adapter.ts")
        self.policy["approvedBackendGrowth"] = [{"path": "src/adapter.ts", "before": before, "after": after, "issue": 12, "reason": "required"}]
        self.save()
        accepted = self.commit()
        self.assertEqual(guard.check_node_backend_growth(self.root, self.base, accepted), [])
        self.write("src/adapter.ts", "a")
        reverted = self.commit()
        self.write("src/adapter.ts", "abcdef")
        reused = self.commit()
        self.assertIn("净增长", "\n".join(guard.check_node_backend_growth(self.root, reverted, reused)))
        self.write("src/adapter.ts", "abcdefgh")
        self.assertIn("净增长", "\n".join(guard.check_node_backend_growth(self.root, accepted, self.commit())))

    def test_invalid_exception_and_missing_commit(self):
        self.assertTrue(guard.check_node_backend_growth(self.root, "missing-ref"))
        self.policy["approvedBackendGrowth"] = [{"path": "src/a.ts", "before": None, "after": "bad", "issue": 1, "reason": "test"}]
        self.save()
        self.assertTrue(guard.check_node_backend_growth(self.root, self.base, self.commit()))
        self.policy["approvedBackendGrowth"] = [{"path": "src/a.ts", "after": "a" * 40, "issue": 1, "reason": "test"}]
        self.save()
        self.assertTrue(guard.check_node_backend_growth(self.root, self.base, self.commit()))

    def test_invalid_command_line_returns_one(self):
        for arguments in (["--backend-base"], ["--unknown", "value"], ["--backend-b", "HEAD"], ["--backend-head", "HEAD"], ["--backend-base", ""]):
            with self.subTest(arguments=arguments), mock.patch.object(guard, "check_migration_guard", return_value=[]), mock.patch.object(guard, "check_language_boundary", return_value=[]), contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(guard.main(arguments), 1)
    def test_missing_blob_fails_closed(self):
        self.write("src/missing.ts", "unique missing object")
        head = self.commit()
        oid = self.oid("src/missing.ts")
        obj = self.root / ".git" / "objects" / oid[:2] / oid[2:]
        obj.chmod(stat.S_IWRITE | stat.S_IREAD)
        obj.unlink()
        self.assertTrue(guard.check_node_backend_growth(self.root, self.base, head))

    def test_range_continues_after_unreadable_snapshot(self):
        self.write("src/first.ts", "first")
        first = self.commit()
        self.write("docs/one", "one")
        broken = self.commit()
        self.write("docs/two", "two")
        recovery = self.commit()
        self.write("src/later.ts", "later")
        last = self.commit()
        original = guard.backend_snapshot
        def snapshot(root, ref):
            if ref == broken:
                raise ValueError("unavailable")
            return original(root, ref)
        report = []
        with mock.patch.object(guard, "backend_snapshot", side_effect=snapshot):
            errors = guard.check_backend_range(self.root, self.base, last, report.append)
        self.assertEqual(sum("净增长" in error for error in errors), 2)
        self.assertEqual(sum("无法核验旧 Node 后端主干" in error for error in errors), 2)
        self.assertIn(f"核验主干边界：{recovery}..{last}", report)
        self.assertIn(f"核验主干边界：{self.base}..{first}", report)

    def test_snapshot_cache_checks_actual_parent(self):
        self.write("docs/one", "one")
        first = self.commit()
        self.write("docs/two", "two")
        second = self.commit()
        calls = []
        original = guard.backend_snapshot
        def snapshot(root, ref):
            calls.append(ref)
            return original(root, ref)
        with mock.patch.object(guard, "backend_snapshot", side_effect=snapshot):
            self.assertEqual(guard.check_backend_range(self.root, self.base, second), [])
        self.assertEqual(calls, [self.base, first, second])

    def test_symlink_source_is_rejected(self):
        self.write("target", "test")
        link = self.root / "source.py"
        try:
            link.symlink_to("target")
        except OSError:
            self.skipTest("symlink creation is unavailable")
        self.policy["allowedFiles"]["source.py"] = "test"
        self.save()
        self.assertIn("必须是普通文件", "\n".join(guard.check_language_boundary(self.root, ["source.py"])))

    def test_first_parent_range_and_head_continuity(self):
        main = self.git("branch", "--show-current")
        self.git("checkout", "-qb", "side")
        self.write("src/side.ts", "side")
        side = self.commit()
        self.git("checkout", "-q", main)
        self.write("docs/main.txt", "main")
        first = self.commit()
        self.git("merge", "--no-ff", "-qm", "merge", "side")
        merge = self.git("rev-parse", "HEAD")
        report = []
        errors = guard.check_backend_range(self.root, self.base, merge, report.append)
        self.assertIn("净增长", "\n".join(errors))
        self.assertEqual([line for line in report if line.startswith("核验主干边界")],
                         [f"核验主干边界：{self.base}..{first}", f"核验主干边界：{first}..{merge}"])
        self.assertTrue(guard.check_backend_range(self.root, merge, side))
        report = []
        errors = guard.check_backend_range(self.root, side, merge, report.append)
        self.assertIn("不连续", "\n".join(errors))
        self.assertIn(f"核验主干边界：{first}..{merge}", report)

    def test_second_parent_base_cannot_pass_clean_merge(self):
        main = self.git("branch", "--show-current")
        self.git("checkout", "-qb", "side")
        self.write("docs/side", "side")
        side = self.commit()
        self.git("checkout", "-q", main)
        self.write("docs/main", "main")
        first = self.commit()
        self.git("merge", "--no-ff", "-qm", "merge", "side")
        merge = self.git("rev-parse", "HEAD")
        self.assertEqual(self.git("rev-list", "--first-parent", "--reverse", f"{side}..{merge}").splitlines(), [first, merge])
        self.assertIn("不连续", "\n".join(guard.check_backend_range(self.root, side, merge)))
        self.assertEqual(guard.check_backend_range(self.root, self.base, merge), [])
        self.assertEqual(guard.check_backend_range(self.root, merge, merge), [])
        self.assertTrue(guard.check_backend_range(self.root, merge, first))

    def test_discontinuous_intermediate_parent_fails(self):
        self.write("docs/one", "one")
        first = self.commit()
        self.write("docs/two", "two")
        second = self.commit()
        self.write("docs/three", "three")
        head = self.commit()
        original = guard.git
        def truncated(root, *args, **kwargs):
            if args[:3] == ("rev-list", "--first-parent", "--reverse"):
                return f"{first}\n{head}\n".encode("ascii")
            return original(root, *args, **kwargs)
        with mock.patch.object(guard, "git", side_effect=truncated):
            errors = guard.check_backend_range(self.root, self.base, head)
        self.assertIn("不连续", "\n".join(errors))

    def test_symlink_blob_counted(self):
        blob = self.git("hash-object", "-w", "--stdin")
        self.git("update-index", "--add", "--cacheinfo", "120000," + blob + ",src/link.ts")
        self.git("-c", "commit.gpgsign=false", "commit", "-qm", "symlink")
        # A zero-byte symlink target is still a blob and must parse correctly.
        self.assertEqual(guard.check_node_backend_growth(self.root, self.base), [])
        self.write("link-target", "target-with-content")
        blob = self.git("hash-object", "-w", "link-target")
        self.git("update-index", "--cacheinfo", "120000," + blob + ",src/link.ts")
        self.git("-c", "commit.gpgsign=false", "commit", "-qm", "symlink growth")
        self.assertIn("净增长", "\n".join(guard.check_node_backend_growth(self.root, self.base)))

    @unittest.skipIf(os.name == "nt", "Git byte paths require a POSIX filesystem")
    def test_non_utf8_and_control_git_paths(self):
        directory = os.fsencode(self.root / "src")
        os.makedirs(directory, exist_ok=True)
        for name in (b"bad-\xff.ts", b"bad-\xfe.ts", b"line\nbreak.ts"):
            with open(directory + b"/" + name, "wb") as file:
                file.write(b"1234")
        head = self.commit()
        snapshot = guard.backend_snapshot(self.root, head)
        self.assertEqual(len(snapshot[1]), 3)
        errors = guard.check_node_backend_growth(self.root, self.base, head)
        self.assertIn("净增长 12 B", "\n".join(errors))
        self.assertIn("line\\nbreak.ts", "\n".join(errors))
        self.assertTrue(all("line\nbreak" not in line for line in errors))
        boundary = guard.check_language_boundary(self.root)
        self.assertTrue(any("bad-\\udcff.ts" in error for error in boundary))


if __name__ == "__main__":
    unittest.main()
