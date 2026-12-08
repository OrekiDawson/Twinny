import hashlib
import contextlib
import errno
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

import 检查Rust迁移守卫 as guard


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
        return subprocess.check_output(["git", *args], cwd=self.root, env=self.git_env, stdin=subprocess.DEVNULL, stderr=subprocess.PIPE).decode("utf-8").strip()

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

    def test_退役模块与清单校验(self):
        module = {"id": "runtime", "rustEntrypoint": "core::runtime", "legacyPaths": ["src/old.ts"],
                  "forbiddenImports": ["legacy"], "forbiddenDependencies": ["legacy"], "forbiddenPackageEntries": ["/bin/legacy"]}
        self.manifest["retiredModules"] = [module]
        self.save()
        self.assertEqual(guard.检查迁移守卫(self.root), [])
        self.write("src/old.ts", 'import /* comment */ "legacy";')
        self.write("src/dynamic.ts", "import(`legacy`); module.require('legacy/path');")
        self.write("package.json", json.dumps({"dependencies": {"legacy": "1"}, "bin": {"legacy": None}}))
        errors = guard.检查迁移守卫(self.root)
        self.assertEqual(len(errors), 5)
        module["legacyPaths"] = ["../outside"]
        module["forbiddenPackageEntries"] = ["/bad//pointer"]
        self.save()
        errors = "\n".join(guard.检查迁移守卫(self.root))
        self.assertIn("unsafe legacy path", errors)
        self.assertIn("invalid package entry JSON pointer", errors)
        module["legacyPaths"] = {}
        self.save()
        self.assertIn("legacyPaths must be an array", "\n".join(guard.检查迁移守卫(self.root)))
        module["id"] = "../bad"
        self.save()
        self.assertIn("Invalid or duplicate", "\n".join(guard.检查迁移守卫(self.root)))

    def test_无导入候选时不扫描模板范围(self):
        self.manifest["retiredModules"] = [{"id": "runtime", "rustEntrypoint": "core",
            "legacyPaths": [], "forbiddenImports": ["legacy"], "forbiddenDependencies": [],
            "forbiddenPackageEntries": []}]
        self.save()
        self.write("src/大型模板.ts", "const 模板文本 = `" + "a" * 1000000 + "`;\n")
        with mock.patch.object(guard, "明确的字符串范围", wraps=guard.明确的字符串范围) as 扫描:
            self.assertEqual(guard.检查迁移守卫(self.root), [])
            扫描.assert_not_called()

    def test_冻结代码和允许代码(self):
        old = b"export const old = 1;\n"
        self.write("src/old.ts", old.replace(b"\n", b"\r\n"))
        self.write("scripts/build.py", "print(1)\n")
        self.write("src/core.rs", "fn main() {}\n")
        self.policy["frozenLegacy"] = {"src/old.ts": hashlib.sha256(old).hexdigest()}
        self.policy["allowedFiles"] = {"scripts/build.py": "tool"}
        self.save()
        files = ["src/old.ts", "scripts/build.py", "src/core.rs"]
        self.assertEqual(guard.检查语言边界(self.root, files), [])
        self.write("src/old.ts", "changed")
        self.write("scripts/hidden", "plain script")
        errors = "\n".join(guard.检查语言边界(self.root, files + ["scripts/hidden"]))
        self.assertIn("冻结的旧实现已修改", errors)
        self.assertIn("scripts/hidden", errors)
        self.assertIn("冻结项已删除", "\n".join(guard.检查语言边界(self.root, files[1:])))
        self.policy["allowedFiles"]["scripts/*"] = "invalid"
        self.save()
        self.assertIn("无效的非 Rust 例外项", "\n".join(guard.检查语言边界(self.root, files)))

    def test_退役路径和访问失败(self):
        module = {"id": "runtime", "rustEntrypoint": "core", "legacyPaths": ["retired-entry"],
                  "forbiddenImports": [], "forbiddenDependencies": [], "forbiddenPackageEntries": []}
        self.manifest["retiredModules"] = [module]
        self.save()
        self.assertEqual(guard.检查迁移守卫(self.root), [])
        target = self.root / "retired-entry"
        original = Path.lstat
        def deny(path, *args, **kwargs):
            if path == target:
                raise PermissionError("denied")
            return original(path, *args, **kwargs)
        with mock.patch.object(Path, "lstat", deny):
            self.assertIn("Unable to inspect", "\n".join(guard.检查迁移守卫(self.root)))

    def test_退役路径悬空链接(self):
        self.manifest["retiredModules"] = [{"id": "runtime", "rustEntrypoint": "core", "legacyPaths": ["retired-entry"],
                                           "forbiddenImports": [], "forbiddenDependencies": [], "forbiddenPackageEntries": []}]
        self.save()
        target = self.root / "retired-entry"
        try:
            target.symlink_to("missing-target")
        except OSError:
            self.skipTest("symlink creation is unavailable")
        self.assertIn("retired source path still exists", "\n".join(guard.检查迁移守卫(self.root)))

    def test_按规则扫描并失败关闭(self):
        module = {"id": "runtime", "rustEntrypoint": "core", "legacyPaths": [],
                  "forbiddenImports": [], "forbiddenDependencies": [], "forbiddenPackageEntries": []}
        self.manifest["retiredModules"] = [module]
        self.write("src/a.ts", "import 'legacy';")
        self.write("src/b.ts", "require('legacy/child');")
        self.save()
        with mock.patch.object(guard.os, "scandir", side_effect=AssertionError("unexpected source scan")):
            self.assertEqual(guard.检查迁移守卫(self.root), [])
        module["forbiddenImports"] = ["legacy", "unused"]
        self.save()
        errors = guard.检查迁移守卫(self.root)
        self.assertEqual(sum("retired import" in error for error in errors), 2)
        source_root = self.root / "src"
        original = Path.stat
        def deny(path, *args, **kwargs):
            if path == source_root:
                raise PermissionError("denied")
            return original(path, *args, **kwargs)
        with mock.patch.object(Path, "stat", deny):
            self.assertIn("Unable to inspect", "\n".join(guard.检查迁移守卫(self.root)))
        with mock.patch.object(guard.os, "scandir", side_effect=PermissionError("denied")):
            self.assertIn("Unable to inspect", "\n".join(guard.检查迁移守卫(self.root)))

    def test_目录项类型检查失败时拒绝通过(self):
        self.manifest["retiredModules"] = [{"id": "runtime", "rustEntrypoint": "core", "legacyPaths": [],
                                           "forbiddenImports": ["legacy"], "forbiddenDependencies": [], "forbiddenPackageEntries": []}]
        self.write("src/nested/hidden.ts", "import 'legacy';")
        self.save()
        errors = guard.检查迁移守卫(self.root)
        self.assertTrue(any("retired import" in error and "src/nested/hidden.ts" in error for error in errors), errors)
        条目 = mock.Mock()
        条目.is_dir.side_effect = OSError("metadata unavailable")
        扫描 = mock.MagicMock()
        扫描.__enter__.return_value = iter([条目])
        with mock.patch.object(guard.os, "scandir", return_value=扫描):
            self.assertIn("Unable to inspect", "\n".join(guard.检查迁移守卫(self.root)))

    def test_JS字节顺序标记空白不能绕过导入检查(self):
        self.manifest["retiredModules"] = [{"id": "runtime", "rustEntrypoint": "core", "legacyPaths": [],
                                           "forbiddenImports": ["legacy"], "forbiddenDependencies": [], "forbiddenPackageEntries": []}]
        self.write("src/hidden.ts", "import\ufeff'legacy';")
        self.save()
        self.assertIn("retired import", "\n".join(guard.检查迁移守卫(self.root)))

    def test_非标准JSON常量失败关闭(self):
        self.write("package.json", '{"unused":NaN}')
        self.assertIn("Invalid package.json", guard.检查迁移守卫(self.root))
        测试策略 = dict(self.policy, approvedBackendGrowth=[], unused=None)
        self.write(".github/rust-language-boundary.policy", json.dumps(测试策略))
        self.assertEqual(guard.检查语言边界(self.root, []), [])
        self.assertEqual(guard.检查旧后端增长(self.root, self.base, self.commit()), [])
        测试策略["unused"] = float("inf")
        self.write(".github/rust-language-boundary.policy", json.dumps(测试策略))
        self.assertTrue(guard.检查语言边界(self.root, []))
        head = self.commit()
        self.assertTrue(guard.检查旧后端增长(self.root, self.base, head))

    def test_连续块注释不阻塞正常导入(self):
        self.manifest["retiredModules"] = [{"id": "runtime", "rustEntrypoint": "core", "legacyPaths": [],
                                           "forbiddenImports": ["legacy"], "forbiddenDependencies": [], "forbiddenPackageEntries": []}]
        self.write("src/allowed.ts", "import " + "/* comment */" * 80 + " 'other';")
        self.write("src/retired.ts", "import /* a */ /* b */ 'legacy';")
        self.save()
        守卫错误列表 = guard.检查迁移守卫(self.root)
        self.assertFalse(any("src/allowed.ts" in 错误消息 for 错误消息 in 守卫错误列表), 守卫错误列表)
        self.assertTrue(any("retired import" in 错误消息 and "src/retired.ts" in 错误消息 for 错误消息 in 守卫错误列表), 守卫错误列表)

    def test_长注释及重复行注释不阻塞正常导入(self):
        self.manifest["retiredModules"] = [{"id": "runtime", "rustEntrypoint": "core", "legacyPaths": [],
                                           "forbiddenImports": ["legacy"], "forbiddenDependencies": [], "forbiddenPackageEntries": []}]
        self.write("src/allowed.ts", "import /*" + "x" * 1000000 + "*/ 'other';\n"
                   + "import //" + "// text " * 60 + "\n 'other';")
        self.write("src/retired.ts", "import // comment\n 'legacy';")
        self.save()
        守卫错误列表 = guard.检查迁移守卫(self.root)
        self.assertFalse(any("src/allowed.ts" in 错误消息 for 错误消息 in 守卫错误列表), 守卫错误列表)
        self.assertTrue(any("retired import" in 错误消息 and "src/retired.ts" in 错误消息 for 错误消息 in 守卫错误列表), 守卫错误列表)

    def test_JS行终止符不能绕过退役导入检查(self):
        self.manifest["retiredModules"] = [{"id": "runtime", "rustEntrypoint": "core", "legacyPaths": [],
                                           "forbiddenImports": ["legacy"], "forbiddenDependencies": [], "forbiddenPackageEntries": []}]
        self.save()
        for 终止符 in ("\u2028", "\u2029"):
            with self.subTest(终止符=终止符):
                self.write("src/hidden.ts", "import // comment" + 终止符 + "'legacy';")
                self.assertIn("retired import", "\n".join(guard.检查迁移守卫(self.root)))

    def test_转义模块说明符及误报(self):
        self.manifest["retiredModules"] = [{"id": "runtime", "rustEntrypoint": "core", "legacyPaths": [],
                                           "forbiddenImports": ["legacy", "包😀"], "forbiddenDependencies": [], "forbiddenPackageEntries": []}]
        self.save()
        for 源码 in (r"import 'leg\u0061cy';", r"export {x} from 'leg\x61cy';",
                   r"require('leg\u{00000061}cy');", r"loader.require('leg\acy');",
                   "import('leg\\\r\nacy');", r"import('legacy\x2fchild');",
                   r"import('包\uD83D\uDE00');", r"import(`leg\u0061cy`);"):
            with self.subTest(源码=源码):
                self.write("src/hidden.ts", 源码)
                self.assertIn("retired import", "\n".join(guard.检查迁移守卫(self.root)))
        for 源码 in (r"import 'leg\\u0061cy';", r"import 'leg\u0061cys';",
                   r"import 'leg\x62cy';", r"import('leg\u{110000}cy');",
                   r"import(`leg${value}acy`);", r"// import('leg\u0061cy');",
                   r'''const text = "import('leg\\u0061cy')";'''):
            with self.subTest(源码=源码):
                self.write("src/hidden.ts", 源码)
                self.assertEqual(guard.检查迁移守卫(self.root), [])

    def test_模板换行的退役说明符(self):
        self.manifest["retiredModules"] = [{"id": "runtime", "rustEntrypoint": "core", "legacyPaths": [],
                                           "forbiddenImports": ["legacy\nmodule"], "forbiddenDependencies": [], "forbiddenPackageEntries": []}]
        self.save()
        for 终止符 in ("\n", "\r\n", "\r"):
            with self.subTest(终止符=终止符):
                self.write("src/hidden.ts", "import(`legacy" + 终止符 + "module`);")
                self.assertIn("retired import", "\n".join(guard.检查迁移守卫(self.root)))
                self.assertTrue(guard.匹配退役说明符("`legacy" + 终止符 + "module`", 0, "legacy\nmodule"))
        self.assertFalse(guard.匹配退役说明符("'legacy\nmodule'", 0, "legacy\nmodule"))
        self.assertFalse(guard.匹配退役说明符("`legacy\nmodules`", 0, "legacy\nmodule"))

    def test_未闭合Unicode转义不搜索文件尾部(self):
        class 禁止搜索字符串(str):
            def find(self, *参数):
                raise AssertionError("不能搜索当前转义之外的内容")
        源码 = 禁止搜索字符串(r"'leg\u{61x" + "x" * 100000)
        self.assertFalse(guard.匹配退役说明符(源码, 0, "legacy"))
        self.assertTrue(guard.匹配退役说明符(r"'leg\u{00000061}cy'", 0, "legacy"))

    def test_超长码点转义与边界(self):
        前导零 = "0" * 100000
        self.assertTrue(guard.匹配退役说明符("'leg\\u{" + 前导零 + "61}cy'", 0, "legacy"))
        self.assertTrue(guard.匹配退役说明符("'\\u{" + 前导零 + "}'", 0, "\0"))
        self.assertFalse(guard.匹配退役说明符(r"'\u{}'", 0, "\0"))
        for 数字 in (前导零 + "110000", 前导零 + "1234567", 前导零 + "61x"):
            with self.subTest(结尾=数字[-10:]):
                self.assertFalse(guard.匹配退役说明符("'\\u{" + 数字 + "}'", 0, "a"))

    def test_字符串中的伪导入与真实导入(self):
        self.manifest["retiredModules"] = [{"id": "runtime", "rustEntrypoint": "core", "legacyPaths": [],
                                           "forbiddenImports": ["legacy"], "forbiddenDependencies": [], "forbiddenPackageEntries": []}]
        self.save()
        for 终止符 in ("\u2028", "\u2029"):
            with self.subTest(终止符=终止符):
                self.write("src/hidden.ts", 'const text = "import // 示例' + 终止符 + "'legacy'\";")
                self.assertEqual(guard.检查迁移守卫(self.root), [])
                self.write("src/hidden.ts", 'const text = "安全"; import // 示例' + 终止符 + "'legacy';")
                self.assertIn("retired import", "\n".join(guard.检查迁移守卫(self.root)))

    def test_比较后的字符串与真实导入(self):
        self.manifest["retiredModules"] = [{"id": "runtime", "rustEntrypoint": "core", "legacyPaths": [],
                                           "forbiddenImports": ["legacy"], "forbiddenDependencies": [], "forbiddenPackageEntries": []}]
        self.save()
        for 比较 in ("1 < 2", "1<2", "10 <= 20", "left < right", "left<right", "left <= 2", "a + 1 < b", "a + 10 <= limit"):
            with self.subTest(比较=比较):
                前缀 = f"const less = {比较}; const text = \"import 'legacy'\"; "
                self.write("src/hidden.ts", 前缀)
                self.assertEqual(guard.检查迁移守卫(self.root), [])
                for 导入 in ("import('legacy');", "const text2 = `${import('legacy')}`;", "const text2 = `${`${require('legacy')}`}`;"):
                    self.write("src/hidden.ts", 前缀 + 导入)
                    self.assertIn("retired import", "\n".join(guard.检查迁移守卫(self.root)))

        for 源码 in ("async function f() { const x = await <div>\" {import('legacy')} \"</div>; }",
                   "function* f() { const x = yield <div>\" {import('legacy')} \"</div>; }",
                   "const element = <div>\" {import('legacy')} </div>;",
                   "function f() { return <div>\" {import('legacy')} </div>; }"):
            with self.subTest(源码=源码):
                self.write("src/hidden.ts", 源码)
                self.assertIn("retired import", "\n".join(guard.检查迁移守卫(self.root)))

        (self.root / "src/hidden.ts").unlink()
        self.write("src/hidden.tsx", "if (a + 1 < b) {} const text = \"import 'legacy'\";")
        self.assertEqual(guard.检查迁移守卫(self.root), [])
        for 源码 in ("if (a + 1 < b) {} const text = \"import 'legacy'\"; import('legacy');",
                   "if (a + 1 < b) {} const text = \"import 'legacy'\"; const view = <div>\" {import('legacy')} </div>;",
                   "if (a + 1 < b) {} const text = \"import 'legacy'\"; const regex = /[\"']/; import('legacy');"):
            with self.subTest(源码=源码):
                self.write("src/hidden.tsx", 源码)
                self.assertIn("retired import", "\n".join(guard.检查迁移守卫(self.root)))

    def test_加法比较后的文案和真实导入(self):
        self.manifest["retiredModules"] = [{"id": "runtime", "rustEntrypoint": "core", "legacyPaths": [],
                                           "forbiddenImports": ["legacy"], "forbiddenDependencies": [], "forbiddenPackageEntries": []}]
        self.save()
        for 前缀 in ("if (left + right < limit) {}", "if(left+right<=limit){}"):
            for 文案 in ("const text = \"import 'legacy'\";", "const text = `import('legacy')`;"):
                with self.subTest(前缀=前缀, 文案=文案):
                    self.write("src/hidden.tsx", 前缀 + 文案)
                    self.assertEqual(guard.检查迁移守卫(self.root), [])
                    for 导入 in ("import('legacy');", "const x = `${import('legacy')}`;",
                               "const x = <div>\" {import('legacy')} </div>;",
                               "const x = /[\"']/; import('legacy');"):
                        self.write("src/hidden.tsx", 前缀 + 文案 + 导入)
                        self.assertIn("retired import", "\n".join(guard.检查迁移守卫(self.root)))

        for 源码 in ("async function f(){if (left + await <div>\" {import('legacy')} </div>) {}}",
                   "function* f(){if (left + (yield <div>\" {import('legacy')} </div>)) {}}",
                   "const x = <div>if (left + right < limit) \" {import('legacy')} </div>;"):
            with self.subTest(源码=源码):
                self.write("src/hidden.tsx", 源码)
                self.assertIn("retired import", "\n".join(guard.检查迁移守卫(self.root)))

    def test_条件比较及函数体除法后的模板(self):
        self.manifest["retiredModules"] = [{"id": "runtime", "rustEntrypoint": "core", "legacyPaths": [],
                                           "forbiddenImports": ["legacy"], "forbiddenDependencies": [], "forbiddenPackageEntries": []}]
        self.save()
        原例 = r'''function f(){const x = a / b; const text = `import("leg\u0061cy")`;'''
        self.write("src/hidden.ts", 原例 + "}")
        self.assertEqual(guard.检查迁移守卫(self.root), [])
        for 导入 in ("import('legacy');", "const y = `${import('legacy')}`;"):
            self.write("src/hidden.ts", 原例 + 导入 + "}")
            self.assertIn("retired import", "\n".join(guard.检查迁移守卫(self.root)))
        (self.root / "src/hidden.ts").unlink()
        self.write("src/hidden.tsx", 原例 + "const y = <div>\" {import('legacy')} </div>;}")
        self.assertIn("retired import", "\n".join(guard.检查迁移守卫(self.root)))
        (self.root / "src/hidden.tsx").unlink()
        for 前缀 in ("if (a < b) {}", "if(left<=right) {}", "function f(){const x = a / b;}",
                   "function f(){let x=a/b;}", "function f(){var x = left / right;}"):
            for 文案 in (r'''const text = `import("leg\u0061cy")`;''', '''const text = "import 'legacy'";'''):
                with self.subTest(前缀=前缀, 文案=文案):
                    self.write("src/hidden.ts", 前缀 + 文案)
                    self.assertEqual(guard.检查迁移守卫(self.root), [])
                    for 导入 in ("import('legacy');", "const y = `${import('legacy')}`;",
                               "const y = `${`${require('legacy')}`}`;", "const r = /[\"']/; import('legacy');"):
                        self.write("src/hidden.ts", 前缀 + 文案 + 导入)
                        self.assertIn("retired import", "\n".join(guard.检查迁移守卫(self.root)))
                    (self.root / "src/hidden.ts").unlink()
                    self.write("src/hidden.tsx", 前缀 + 文案 + "const y = <div>\" {import('legacy')} </div>;")
                    self.assertIn("retired import", "\n".join(guard.检查迁移守卫(self.root)))
                    (self.root / "src/hidden.tsx").unlink()
        for 源码 in ("async function f(){if (await <div>\" {import('legacy')} </div>) {}}",
                   "function* f(){if (yield <div>\" {import('legacy')} </div>) {}}",
                   "async function f(){const x = await /[\"']/; import('legacy');}",
                   "function* f(){const x = yield /[\"']/; import('legacy');}"):
            with self.subTest(源码=源码):
                self.write("src/hidden.tsx", 源码)
                self.assertIn("retired import", "\n".join(guard.检查迁移守卫(self.root)))

    def test_模板插值与真实导入不得漏报(self):
        self.manifest["retiredModules"] = [{"id": "runtime", "rustEntrypoint": "core", "legacyPaths": [],
                                           "forbiddenImports": ["legacy"], "forbiddenDependencies": [], "forbiddenPackageEntries": []}]
        self.save()
        for 源码 in ("const text = `${import('legacy')}`;",
                   "const text = `${`${require('legacy')}`}`;",
                   "const regex = /[\"']/; import('legacy');",
                   "#! /*\nimport('legacy');",
                   "#! /*\u2028import('legacy');",
                   "#! /*\u2029import('legacy');",
                   "const 正则 = /aimport/*import('legacy'); /* end */ 'legacy';",
                   "const element = <div>\" {import('legacy')} </div>;",
                   "const text = 'ok'; const x = 8 / 2; import('legacy');",
                   "import /* 注释 */ 'legacy';",
                   "import // 注释\u2028 'legacy';",
                   "import // 注释\u2029 'legacy';"):
            with self.subTest(源码=源码):
                self.write("src/hidden.ts", 源码)
                self.assertIn("retired import", "\n".join(guard.检查迁移守卫(self.root)))

    def test_模板原文与插值边界(self):
        self.manifest["retiredModules"] = [{"id": "runtime", "rustEntrypoint": "core", "legacyPaths": [],
                                           "forbiddenImports": ["legacy"], "forbiddenDependencies": [], "forbiddenPackageEntries": []}]
        self.save()
        for 源码 in (r'''const text = `import("leg\u0061cy")`;''',
                   r'''const text = `\${import('legacy')} \` require('legacy')`;''',
                   r'''const text = `before ${value} import('legacy')`;''',
                   r'''const text = `outer ${`inner import('legacy')`} require('legacy')`;''',
                   r'''const text = `before ${{value: "}"}.value} import('legacy')`;'''):
            with self.subTest(源码=源码):
                self.write("src/hidden.ts", 源码)
                self.assertEqual(guard.检查迁移守卫(self.root), [])
        for 源码 in (r'''const text = `before ${import('legacy')} after`;''',
                   r'''const text = `outer ${`inner ${require('legacy')}`} after`;''',
                   r'''const text = `before ${{value: import('legacy')}.value} after`;''',
                   r'''const text = `import('legacy')`; import('legacy');''',
                   r'''const text = `${/[}]/.test(value) && import('legacy')}`;''',
                   r'''const text = `${<div>{import('legacy')}</div>}`;''',
                   r'''const regex = /["']/; const text = `${import('legacy')}`;''',
                   r'''const element = <div>{`text ${import('legacy')}`}</div>;'''):
            with self.subTest(源码=源码):
                self.write("src/hidden.ts", 源码)
                self.assertIn("retired import", "\n".join(guard.检查迁移守卫(self.root)))

    def test_明确注释内不报告伪导入(self):
        self.manifest["retiredModules"] = [{"id": "runtime", "rustEntrypoint": "core", "legacyPaths": [],
                                           "forbiddenImports": ["legacy"], "forbiddenDependencies": [], "forbiddenPackageEntries": []}]
        self.save()
        self.write("src/hidden.ts", "const 普通变量_import = 0; 普通变量_import /* import('legacy') */\n'legacy'; // require('legacy')\n")
        self.assertEqual(guard.检查迁移守卫(self.root), [])
        self.write("src/hidden.ts", "// import('legacy')\n")
        self.assertEqual(guard.检查迁移守卫(self.root), [])
        self.write("src/hidden.ts", "import /* 注释 */ 'legacy';")
        self.assertIn("retired import", "\n".join(guard.检查迁移守卫(self.root)))
        self.write("src/hidden.ts", "/* import('legacy') */ import('legacy');")
        self.assertIn("retired import", "\n".join(guard.检查迁移守卫(self.root)))

    def test_除法后的行注释与真实导入(self):
        self.manifest["retiredModules"] = [{"id": "runtime", "rustEntrypoint": "core", "legacyPaths": [],
                                           "forbiddenImports": ["legacy"], "forbiddenDependencies": [], "forbiddenPackageEntries": []}]
        self.save()
        for 运算 in ("8 / 2", "8/2", "10 / 5"):
            for 终止符 in ("\n", "\r\n", "\u2028", "\u2029"):
                with self.subTest(运算=运算, 终止符=终止符):
                    前缀 = f"const value = {运算}; // import('legacy')" + 终止符
                    self.write("src/hidden.ts", 前缀)
                    self.assertEqual(guard.检查迁移守卫(self.root), [])
                    for 导入 in ("import('legacy');", "import // 注释\n 'legacy';", "const text = `${import('legacy')}`;"):
                        self.write("src/hidden.ts", 前缀 + 导入)
                        self.assertIn("retired import", "\n".join(guard.检查迁移守卫(self.root)))

    def test_标识符除法后的模板和歧义(self):
        self.manifest["retiredModules"] = [{"id": "runtime", "rustEntrypoint": "core", "legacyPaths": [],
                                           "forbiddenImports": ["legacy"], "forbiddenDependencies": [], "forbiddenPackageEntries": []}]
        self.save()
        for 运算 in ("const x = a / b;", "let x=a/b;", "var x = left / right;"):
            with self.subTest(运算=运算):
                前缀 = 运算 + r''' const text = `import("leg\u0061cy")`; '''
                self.write("src/hidden.ts", 前缀)
                self.assertEqual(guard.检查迁移守卫(self.root), [])
                for 导入 in ("import('legacy');", "const y = `${import('legacy')}`;",
                           "const y = `${`${require('legacy')}`}`;",
                           "const r = /[\"']/; import('legacy');",
                           "const y = <div>\" {import('legacy')} </div>;"):
                    self.write("src/hidden.ts", 前缀 + 导入)
                    self.assertIn("retired import", "\n".join(guard.检查迁移守卫(self.root)))
        for 源码 in ("async function f() { const x = await /[\"']/; import('legacy'); }",
                   "function* f() { const x = yield /[\"']/; import('legacy'); }",
                   "const r = /const x = a /; import('legacy');",
                   "const element = <div>\" {import('legacy')} </div>;"):
            with self.subTest(源码=源码):
                self.write("src/hidden.ts", 源码)
                self.assertIn("retired import", "\n".join(guard.检查迁移守卫(self.root)))

    def test_行首HTML结束注释不隐藏下一行导入(self):
        self.manifest["retiredModules"] = [{"id": "runtime", "rustEntrypoint": "core", "legacyPaths": [],
                                           "forbiddenImports": ["legacy"], "forbiddenDependencies": [], "forbiddenPackageEntries": []}]
        self.save()
        for 终止符 in ("\n", "\r\n", "\u2028", "\u2029"):
            for 前缀 in ("", "  ", "\t"):
                with self.subTest(终止符=终止符, 前缀=前缀):
                    源码 = "const n = 1 < 2;" + 终止符 + 前缀 + '--> "\\' + 终止符
                    self.write("src/hidden.ts", 源码 + "import('legacy'); // \"")
                    self.assertIn("retired import", "\n".join(guard.检查迁移守卫(self.root)))

    def test_JS空白与扩展名大小写遵守原守卫语义(self):
        self.manifest["retiredModules"] = [{"id": "runtime", "rustEntrypoint": "core", "legacyPaths": [],
                                           "forbiddenImports": ["legacy"], "forbiddenDependencies": [], "forbiddenPackageEntries": []}]
        self.save()
        self.write("src/string.ts", "const x = \"import\u0085'legacy'\";")
        self.write("src/non-js.tſ", "import 'legacy';")
        self.assertEqual(guard.检查迁移守卫(self.root), [])
        self.write("src/upper.TS", "import\u00a0'legacy';")
        self.assertIn("src/upper.TS", "\n".join(guard.检查迁移守卫(self.root)))
        for 标识符 in ("éimport", "变量require", "$import", "a\u0301import", "a\u200cimport", "a\u00b7import"):
            with self.subTest(标识符=标识符):
                self.write("src/boundary.ts", 标识符 + "('legacy');")
                self.assertNotIn("src/boundary.ts", "\n".join(guard.检查迁移守卫(self.root)))
        self.write("src/boundary.ts", "import('legacy');")
        self.assertIn("src/boundary.ts", "\n".join(guard.检查迁移守卫(self.root)))
        self.write("src/boundary.ts", "loader.require('legacy');")
        self.assertIn("src/boundary.ts", "\n".join(guard.检查迁移守卫(self.root)))

    def test_策略快照拒绝非UTF8和BOM(self):
        for encoding in ("utf-8-sig", "utf-16"):
            with self.subTest(encoding=encoding):
                self.write(".github/rust-language-boundary.policy", json.dumps(self.policy).encode(encoding))
                self.assertTrue(guard.检查旧后端增长(self.root, self.base, self.commit()))

    def test_提交范围拒绝中间提交的非UTF8策略(self):
        self.write(".github/rust-language-boundary.policy", json.dumps(self.policy).encode("utf-16"))
        无效提交 = self.commit()
        self.save()
        恢复提交 = self.commit()
        self.assertEqual(guard.检查旧后端增长(self.root, self.base, 恢复提交), [])
        单边界错误 = guard.检查旧后端提交范围(self.root, self.base, 无效提交)
        self.assertIn("无法核验旧 Node 后端增长", "\n".join(单边界错误))
        日志 = []
        errors = guard.检查旧后端提交范围(self.root, self.base, 恢复提交, 日志.append)
        self.assertIn("无法核验旧 Node 后端增长", "\n".join(errors))
        self.assertIn(f"核验主干边界：{self.base}..{无效提交}", 日志)

    def test_JSON整数的等价表示(self):
        self.write(".github/rust-migration-guard.json", '{"schemaVersion":1.0,"retiredModules":[]}')
        self.assertEqual(guard.检查迁移守卫(self.root), [])
        self.write(".github/rust-language-boundary.policy", '{"schemaVersion":1e0,"frozenLegacy":{},"allowedFiles":{}}')
        self.assertEqual(guard.检查语言边界(self.root, []), [])
        self.assertEqual(guard.增长例外键({"issue": 1}), guard.增长例外键({"issue": 1.0}))

    def test_源码目录悬空链接失败关闭(self):
        self.manifest["retiredModules"] = [{"id": "runtime", "rustEntrypoint": "core", "legacyPaths": [],
                                           "forbiddenImports": ["legacy"], "forbiddenDependencies": [], "forbiddenPackageEntries": []}]
        self.save()
        try:
            (self.root / "src").symlink_to("missing", target_is_directory=True)
        except OSError:
            self.skipTest("symlink creation is unavailable")
        self.assertIn("Unable to inspect", "\n".join(guard.检查迁移守卫(self.root)))

    def test_资源摘要属性和特殊路径(self):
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
        self.assertEqual(guard.检查语言边界(self.root, ["resource", "binary"]), [])
        self.write("resource", "#!/bin/sh\n")
        self.assertIn("未用 Rust 违规", "\n".join(guard.检查语言边界(self.root, ["resource", "binary"])))
        self.write("scripts/[tool].py", "print(1)")
        self.policy["allowedFiles"]["scripts/[tool].py"] = "tool"
        self.save()
        self.assertEqual(guard.检查语言边界(self.root, ["scripts/[tool].py", "resource", "binary"])[0].split("：")[0], "未用 Rust 违规")
        errors = guard.检查语言边界(self.root, ["bad\nname.ts"])
        self.assertIn('bad\\nname.ts', "\n".join(errors))

    def test_二进制属性备用对象目录(self):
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
            self.assertEqual(guard.检查语言边界(self.root, ["binary"]), [])
        finally:
            if previous is None:
                del os.environ["GIT_ALTERNATE_OBJECT_DIRECTORIES"]
            else:
                os.environ["GIT_ALTERNATE_OBJECT_DIRECTORIES"] = previous

    def test_SHA256仓库属性(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            init = subprocess.run(["git", "init", "-q", "--object-format=sha256", str(root)], env=self.git_env, capture_output=True)
            if init.returncode:
                self.skipTest("Git does not support SHA-256 repositories")
            (root / ".gitattributes").write_text("binary -text\n", encoding="utf-8")
            (root / "binary").write_bytes(b"data")
            subprocess.run(["git", "add", ".gitattributes", "binary"], cwd=root, env=self.git_env, check=True)
            self.assertEqual(guard.读取快照属性(root, "binary"), b"unset")

    def test_净减少及测试排除(self):
        self.write("src/old.ts", "x" * 100)
        self.base = self.commit()
        self.write("src/old.ts", "x" * 5)
        self.write("src/new.tsx", "x" * 30)
        self.write("src/a.test.jsx", "x" * 200)
        self.write("src/fixtures/a.ts", "x" * 200)
        self.write("ui/a.ts", "x" * 200)
        self.write("src/core.rs", "x" * 200)
        head = self.commit()
        self.assertEqual(guard.检查旧后端增长(self.root, self.base, head), [])
        self.write("src/old.ts", "x" * 101)
        errors = guard.检查旧后端增长(self.root, self.base, self.commit())
        self.assertIn("旧 Node 生产后端净增长", "\n".join(errors))

    def test_spec_tsx不计入后端增长(self):
        self.write("src/component.spec.tsx", "x" * 200)
        head = self.commit()
        self.assertEqual(guard.检查旧后端增长(self.root, self.base, head), [])

    def test_精确增长例外不可复用(self):
        self.write("src/adapter.ts", "a")
        self.base = self.commit()
        before = self.oid("src/adapter.ts")
        self.write("src/adapter.ts", "abcdef")
        增长后对象标识 = self.git("hash-object", "src/adapter.ts")
        self.policy["approvedBackendGrowth"] = [{"path": "src/adapter.ts", "before": before, "after": 增长后对象标识, "issue": 12, "reason": "required"}]
        self.save()
        accepted = self.commit()
        self.assertEqual(guard.检查旧后端增长(self.root, self.base, accepted), [])
        self.write("src/adapter.ts", "a")
        reverted = self.commit()
        self.write("src/adapter.ts", "abcdef")
        reused = self.commit()
        self.assertIn("净增长", "\n".join(guard.检查旧后端增长(self.root, reverted, reused)))
        self.write("src/adapter.ts", "abcdefgh")
        self.assertIn("净增长", "\n".join(guard.检查旧后端增长(self.root, accepted, self.commit())))

    def test_第一父链精确授权增长后减量(self):
        self.write("src/adapter.ts", "a")
        base = self.commit()
        before = self.oid("src/adapter.ts")
        self.write("src/adapter.ts", "abcdef")
        增长后对象标识 = self.git("hash-object", "src/adapter.ts")
        self.policy["approvedBackendGrowth"] = [{"path": "src/adapter.ts", "before": before, "after": 增长后对象标识, "issue": 12, "reason": "required"}]
        self.save()
        self.commit()
        self.write("src/adapter.ts", "ab")
        head = self.commit()
        self.assertEqual(guard.检查旧后端提交范围(self.root, base, head), [])

    def test_浮点形式整数例外不可复用(self):
        self.write("src/adapter.ts", "a")
        base = self.commit()
        before = self.oid("src/adapter.ts")
        self.write("src/adapter.ts", "abcdef")
        after = self.git("hash-object", "src/adapter.ts")
        self.policy["approvedBackendGrowth"] = [{"path": "src/adapter.ts", "before": before, "after": after, "issue": 1.0, "reason": "required"}]
        self.save()
        accepted = self.commit()
        self.assertEqual(guard.检查旧后端增长(self.root, base, accepted), [])
        self.write("src/adapter.ts", "a")
        reverted = self.commit()
        self.policy["approvedBackendGrowth"][0]["issue"] = 1
        self.write("src/adapter.ts", "abcdef")
        self.save()
        self.assertTrue(guard.检查旧后端增长(self.root, reverted, self.commit()))

    def test_无效例外和缺失提交(self):
        self.assertTrue(guard.检查旧后端增长(self.root, "missing-ref"))
        self.policy["approvedBackendGrowth"] = [{"path": "src/a.ts", "before": None, "after": "bad", "issue": 1, "reason": "test"}]
        self.save()
        self.assertTrue(guard.检查旧后端增长(self.root, self.base, self.commit()))
        self.policy["approvedBackendGrowth"] = [{"path": "src/a.ts", "after": "a" * 40, "issue": 1, "reason": "test"}]
        self.save()
        self.assertTrue(guard.检查旧后端增长(self.root, self.base, self.commit()))

    def test_无效参数返回失败(self):
        for arguments in (["--backend-base"], ["--unknown", "value"], ["--backend-b", "HEAD"], ["--backend-head", "HEAD"], ["--backend-base", ""], ["--backend-base", "HEAD", "--backend-range", "HEAD"]):
            with self.subTest(arguments=arguments), mock.patch.object(guard, "检查迁移守卫", return_value=[]), mock.patch.object(guard, "检查语言边界", return_value=[]), contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(guard.main(arguments), 1)
    def test_缺失对象失败关闭(self):
        self.write("src/missing.ts", "unique missing object")
        head = self.commit()
        oid = self.oid("src/missing.ts")
        obj = self.root / ".git" / "objects" / oid[:2] / oid[2:]
        obj.chmod(stat.S_IWRITE | stat.S_IREAD)
        obj.unlink()
        self.assertTrue(guard.检查旧后端增长(self.root, self.base, head))

    def test_快照不可读后继续检查(self):
        self.write("src/first.ts", "first")
        first = self.commit()
        self.write("docs/one", "one")
        broken = self.commit()
        self.write("docs/two", "two")
        recovery = self.commit()
        self.write("src/later.ts", "later")
        last = self.commit()
        original = guard.读取旧后端快照
        def snapshot(root, ref):
            if ref == broken:
                raise ValueError("unavailable")
            return original(root, ref)
        report = []
        with mock.patch.object(guard, "读取旧后端快照", side_effect=snapshot):
            errors = guard.检查旧后端提交范围(self.root, self.base, last, report.append)
        self.assertEqual(sum("净增长" in error for error in errors), 2)
        self.assertEqual(sum("无法核验旧 Node 后端主干" in error for error in errors), 2)
        self.assertIn(f"核验主干边界：{recovery}..{last}", report)
        self.assertIn(f"核验主干边界：{self.base}..{first}", report)

    def test_快照缓存检查实际父提交(self):
        self.write("docs/one", "one")
        first = self.commit()
        self.write("docs/two", "two")
        second = self.commit()
        calls = []
        original = guard.读取旧后端快照
        def snapshot(root, ref):
            calls.append(ref)
            return original(root, ref)
        with mock.patch.object(guard, "读取旧后端快照", side_effect=snapshot):
            self.assertEqual(guard.检查旧后端提交范围(self.root, self.base, second), [])
        self.assertEqual(calls, [self.base, first, second])

    def test_拒绝源码符号链接(self):
        self.write("target", "test")
        link = self.root / "source.py"
        try:
            link.symlink_to("target")
        except OSError:
            self.skipTest("symlink creation is unavailable")
        self.policy["allowedFiles"]["source.py"] = "test"
        self.save()
        self.assertIn("必须是普通文件", "\n".join(guard.检查语言边界(self.root, ["source.py"])))

    def test_第一父链及头提交连续性(self):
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
        errors = guard.检查旧后端提交范围(self.root, self.base, merge, report.append)
        self.assertIn("净增长", "\n".join(errors))
        self.assertEqual([line for line in report if line.startswith("核验主干边界")],
                         [f"核验主干边界：{self.base}..{first}", f"核验主干边界：{first}..{merge}"])
        self.assertTrue(guard.检查旧后端提交范围(self.root, merge, side))
        report = []
        errors = guard.检查旧后端提交范围(self.root, side, merge, report.append)
        self.assertIn("不连续", "\n".join(errors))
        self.assertIn(f"核验主干边界：{first}..{merge}", report)

    def test_第二父链起点不得通过(self):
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
        self.assertIn("不连续", "\n".join(guard.检查旧后端提交范围(self.root, side, merge)))
        self.assertEqual(guard.检查旧后端提交范围(self.root, self.base, merge), [])
        self.assertEqual(guard.检查旧后端提交范围(self.root, merge, merge), [])
        self.assertTrue(guard.检查旧后端提交范围(self.root, merge, first))

    def test_中间父提交不连续失败(self):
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
            errors = guard.检查旧后端提交范围(self.root, self.base, head)
        self.assertIn("不连续", "\n".join(errors))

    def test_符号链接对象计入增长(self):
        blob = self.git("hash-object", "-w", "--stdin")
        self.git("update-index", "--add", "--cacheinfo", "120000," + blob + ",src/link.ts")
        self.git("-c", "commit.gpgsign=false", "commit", "-qm", "symlink")
        # A zero-byte symlink target is still a blob and must parse correctly.
        self.assertEqual(guard.检查旧后端增长(self.root, self.base), [])
        self.write("link-target", "target-with-content")
        blob = self.git("hash-object", "-w", "link-target")
        self.git("update-index", "--cacheinfo", "120000," + blob + ",src/link.ts")
        self.git("-c", "commit.gpgsign=false", "commit", "-qm", "symlink growth")
        self.assertIn("净增长", "\n".join(guard.检查旧后端增长(self.root, self.base)))

    @unittest.skipIf(os.name == "nt", "Git byte paths require a POSIX filesystem")
    def test_非UTF8和控制字符Git路径(self):
        directory = os.fsencode(self.root / "src")
        os.makedirs(directory, exist_ok=True)
        created = set()
        for 名称 in (b"bad-\xff.ts", b"bad-\xfe.ts", b"line\nbreak.ts"):
            try:
                with open(directory + b"/" + 名称, "wb") as file:
                    file.write(b"1234")
                created.add(名称)
            except OSError as 错误:
                if 错误.errno != errno.EILSEQ or 名称 == b"line\nbreak.ts":
                    raise
        blob = subprocess.check_output(
            ["git", "hash-object", "-w", "--stdin"], input=b"1234", cwd=self.root, env=self.git_env
        ).strip()
        条目 = b"".join(b"100644 " + blob + b"\t" + 名称 + b"\0" for 名称 in
                           (b"src/bad-\xff.ts", b"src/bad-\xfe.ts", b"src/line\nbreak.ts"))
        subprocess.run(["git", "update-index", "-z", "--index-info"], input=条目,
                       cwd=self.root, env=self.git_env, check=True)
        self.git("-c", "commit.gpgsign=false", "commit", "-qm", "byte paths")
        head = self.git("rev-parse", "HEAD")
        snapshot = guard.读取旧后端快照(self.root, head)
        self.assertEqual(len(snapshot[1]), 3)
        errors = guard.检查旧后端增长(self.root, self.base, head)
        self.assertIn("净增长 12 B", "\n".join(errors))
        self.assertIn("line\\nbreak.ts", "\n".join(errors))
        self.assertTrue(all("line\nbreak" not in line for line in errors))
        boundary = guard.检查语言边界(self.root)
        self.assertTrue(any("bad-\\udcff.ts" in error for error in boundary))
        self.assertTrue(any("无效 Git 文件路径" in error and "line\\nbreak.ts" in error for error in boundary))
        if b"bad-\xff.ts" in created:
            self.assertTrue(any("未用 Rust 违规" in error and "bad-\\udcff.ts" in error for error in boundary))


if __name__ == "__main__":
    unittest.main()
