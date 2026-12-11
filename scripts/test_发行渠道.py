import copy
import gzip
import hashlib
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest.mock import patch

import 发行渠道 as 发行


def 构造归档(版本, 额外=None):
    数据 = io.BytesIO()
    内容 = {
        "package/package.json": json.dumps({"version": 版本}).encode(),
        "package/dist/version.json": json.dumps({"version": 版本}).encode(),
        "package/dist/version.js": f'export const TWINNY_VERSION = {json.dumps(版本)};\n'.encode(),
    }
    内容.update(额外 or {})
    with tarfile.open(fileobj=数据, mode="w:gz") as 归档:
        for 名称, 正文 in 内容.items():
            条目 = tarfile.TarInfo(名称)
            条目.size = len(正文)
            归档.addfile(条目, io.BytesIO(正文))
    return 数据.getvalue()


def 构造AgentLink测试归档(根, 发行目录, 版本, *, 含许可正文=True):
    声明 = 根 / "notices.txt"
    许可 = (Path(__file__).resolve().parents[1] / "LICENSE").read_bytes()
    标题 = b"Twinny Agent Link third-party notices\n"
    段落 = 发行._AgentLink许可分隔.encode("ascii") + b"MIT License (MIT)\n- iroh 1.6.0 https://crates.io/crates/iroh/1.6.0\n\n"
    声明.write_bytes(标题 + 段落 + (许可 if 含许可正文 else b""))
    for 目标, 扩展名 in 发行._AgentLink平台.values():
        原生 = 根 / f"native-{目标}"
        原生.mkdir()
        for 名称 in 发行.AgentLink程序名(扩展名):
            (原生 / 名称).write_bytes(f"fixture {目标} {名称}".encode("ascii"))
    发行.构建AgentLink归档(版本, 发行目录, 根, 声明)


class 模拟服务:
    def __init__(self):
        self.发行 = {"id": 42, "tag_name": "1.0.0-alpha.1", "draft": True, "prerelease": True, "body": "<!-- twinny-release-run:123 -->", "assets": []}
        self.检查次数 = 0
        self.失败于 = None
        self.公开次数 = 0
        self.标签有效 = True

    def 读取(self):
        return copy.deepcopy(self.发行)

    def 校验标签(self):
        if not self.标签有效:
            raise ValueError("发行标签未直接指向预期提交")

    def 校验顺序(self, 版本):
        self.检查次数 += 1
        if self.检查次数 == self.失败于:
            raise ValueError("已存在较新发行")

    def 上传(self, 编号, 名称, 内容):
        self.发行["assets"].append({"name": 名称, "state": "uploaded", "digest": "sha256:" + hashlib.sha256(内容).hexdigest()})

    def 公开(self, 编号, 最新版):
        assert not 最新版
        self.公开次数 += 1
        self.发行["draft"] = False


class 发行测试(unittest.TestCase):
    def test_持续返回数据仍受总时限约束(self):
        已发送 = threading.Event()
        class 慢响应(BaseHTTPRequestHandler):
            def log_message(self, *参数):
                pass

            def do_GET(self):
                self.send_response(200)
                self.end_headers()
                try:
                    for 字节 in b"[          ]":
                        self.wfile.write(bytes([字节]))
                        self.wfile.flush()
                        已发送.set()
                        time.sleep(0.2)
                except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError):
                    pass

        服务器 = ThreadingHTTPServer(("127.0.0.1", 0), 慢响应)
        线程 = threading.Thread(target=服务器.serve_forever, daemon=True)
        线程.start()
        try:
            接口 = 发行.GitHub接口("test")
            接口._基址 = f"http://127.0.0.1:{服务器.server_port}"
            开始 = time.monotonic()
            with self.assertRaises(发行.请求超时):
                接口.请求("/slow", 超时=1.5)
            self.assertTrue(已发送.is_set())
            self.assertLess(time.monotonic() - 开始, 4)
        finally:
            服务器.shutdown()
            服务器.server_close()
            线程.join()

    def test_渠道及版本顺序(self):
        self.assertEqual(发行.发行渠道("1.0.0-alpha.2.3"), "alpha")
        self.assertEqual(发行.发行渠道("1.0.0-rc.1"), "rc")
        for 版本 in ("1.0.0-alpha.0", "v1.0.0", "1.0.0+build", "1.0.0-beta.1"):
            with self.subTest(版本=版本), self.assertRaises(ValueError):
                发行.发行渠道(版本)
        self.assertLess(发行.比较版本("1.0.0-alpha.2", "1.0.0-alpha.10"), 0)
        self.assertLess(发行.比较版本("1.0.0-rc.1", "1.0.0"), 0)
        self.assertEqual(发行.比较版本("1.0.0+first", "1.0.0+second"), 0)
        self.assertRaises(ValueError, 发行.验证稳定版升级, "1.0.0", "1.0.0")

    def test_归档摘要(self):
        with tempfile.TemporaryDirectory() as 目录:
            路径 = Path(目录)
            名称 = "codex-twinny-bridge-1.0.0-alpha.1.tgz"
            内容 = 构造归档("1.0.0-alpha.1")
            (路径 / 名称).write_bytes(内容)
            (路径 / "SHA256SUMS").write_bytes(f"{hashlib.sha256(内容).hexdigest()}  {名称}\n".encode())
            self.assertIn(名称, 发行.读取归档("1.0.0-alpha.1", 路径))
            (路径 / 名称).write_bytes(b"changed")
            with self.assertRaises(ValueError):
                发行.读取归档("1.0.0-alpha.1", 路径)

    def test_AgentLink双平台归档校验且保留桥接摘要(self):
        with tempfile.TemporaryDirectory() as 临时目录:
            根 = Path(临时目录)
            版本 = "1.0.0-alpha.1"
            桥接名 = f"codex-twinny-bridge-{版本}.tgz"
            桥接 = 构造归档(版本)
            (根 / 桥接名).write_bytes(桥接)
            桥接摘要 = 发行.摘要清单({桥接名: 桥接})
            (根 / "SHA256SUMS").write_bytes(桥接摘要)
            构造AgentLink测试归档(根, 根, 版本)
            文件 = 发行.读取归档(版本, 根, 包含AgentLink=True)
            self.assertEqual(文件["SHA256SUMS"], 桥接摘要)
            self.assertEqual(len(文件), 5)
            self.assertEqual(发行.读取归档(版本, 根), {桥接名: 桥接, "SHA256SUMS": 桥接摘要})

            摘要 = 根 / "SHA256SUMS-agent-link"
            摘要.write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, "SHA-256"):
                发行.读取归档(版本, 根, 包含AgentLink=True)

    def test_AgentLink拒绝许可证只有标题和依赖链接(self):
        with tempfile.TemporaryDirectory() as 临时目录:
            根 = Path(临时目录)
            构造AgentLink测试归档(根, 根, "1.0.0-alpha.1", 含许可正文=False)
            with self.assertRaisesRegex(ValueError, "缺少依赖或许可正文"):
                发行.读取AgentLink发行("1.0.0-alpha.1", 根)

    def test_Git索引与工作树换行(self):
        with tempfile.TemporaryDirectory() as 临时目录:
            根 = Path(临时目录)
            源 = Path(__file__).resolve().parents[1]
            shutil.copyfile(源 / ".gitattributes", 根 / ".gitattributes")
            def 执行Git(*参数, 输入=None):
                return subprocess.run(["git", *参数], cwd=根, input=输入,
                                      capture_output=True, check=True).stdout
            def 检查():
                return subprocess.run([sys.executable, "-B", str(源 / "scripts/检查换行.py")],
                                      cwd=根, capture_output=True, env={**os.environ, "PYTHONIOENCODING": "cp1252"}).returncode
            执行Git("init", "-q")
            执行Git("config", "core.autocrlf", "true")
            (根 / "source.txt").write_bytes(b"one\ntwo\n")
            (根 / "setup.CMD").write_bytes(b"@echo off\n")
            (根 / "setup.ps1").write_bytes(b"Write-Output ok\n")
            (根 / "image.png").write_bytes(b"\x89PNG\r\n\0")
            执行Git("add", ".")
            for 名称 in ("source.txt", "setup.CMD", "setup.ps1", "image.png"):
                (根 / 名称).unlink()
            执行Git("checkout-index", "-a")
            self.assertEqual((根 / "source.txt").read_bytes(), b"one\ntwo\n")
            self.assertEqual((根 / "setup.CMD").read_bytes(), b"@echo off\r\n")
            self.assertEqual((根 / "setup.ps1").read_bytes(), b"Write-Output ok\r\n")
            self.assertEqual((根 / "image.png").read_bytes(), b"\x89PNG\r\n\0")
            self.assertEqual(检查(), 0)
            本地属性 = 根 / ".git/info/attributes"
            本地属性.parent.mkdir(parents=True, exist_ok=True)
            本地属性.write_bytes(b"\xef\xbb\xbf# local comment\r\n  # another comment\n\n")
            self.assertEqual(检查(), 0)
            本地属性.write_bytes(b"setup.CMD -text !eol\n")
            self.assertNotEqual(检查(), 0)
            本地属性.unlink()
            (根 / "source.txt").write_bytes(b"one\r\ntwo\n")
            self.assertNotEqual(检查(), 0)
            (根 / "source.txt").write_bytes(b"one\ntwo\n")
            (根 / "setup.CMD").write_bytes(b"@echo off\n")
            self.assertNotEqual(检查(), 0)
            (根 / "setup.CMD").write_bytes(b"@echo off\r\n")
            摘要 = 执行Git("hash-object", "-w", "--stdin", 输入=b"bad\r\n").strip().decode("ascii")
            执行Git("update-index", "--cacheinfo", f"100644,{摘要},source.txt")
            self.assertNotEqual(检查(), 0)

    @unittest.skipUnless(sys.platform.startswith("linux"), "Linux 支持非 UTF-8 文件名")
    def test_非UTF8文件名保留换行错误诊断(self):
        with tempfile.TemporaryDirectory() as 目录:
            根 = Path(目录)
            源 = Path(__file__).resolve().parents[1]
            shutil.copyfile(源 / ".gitattributes", 根 / ".gitattributes")
            subprocess.run(["git", "init", "-q"], cwd=根, check=True)
            文件 = 根 / os.fsdecode(b"invalid-\xff.txt")
            文件.write_bytes(b"good\n")
            subprocess.run(["git", "add", "."], cwd=根, check=True, capture_output=True)
            文件.write_bytes(b"bad\r\n")
            结果 = subprocess.run([sys.executable, "-B", str(源 / "scripts/检查换行.py")],
                                 cwd=根, capture_output=True,
                                 env={**os.environ, "PYTHONIOENCODING": "cp1252", "PYTHONUTF8": "1"})
            self.assertEqual(结果.returncode, 1)
            诊断 = 结果.stderr.decode("utf-8")
            self.assertIn("必须使用 LF", 诊断)
            self.assertIn(r"invalid-\udcff.txt", 诊断)
            self.assertNotIn("UnicodeEncodeError", 诊断)

    def test_发行换行规则(self):
        版本 = "1.0.0-alpha.1"
        发行.校验归档内容(构造归档(版本, {
            "package/README.md": b"one\ntwo\n",
            "package/dist/setup.cmd": b"@echo off\r\nexit /b 0\r\n",
            "package/dist/setup.ps1": b"Write-Output ok\r\n",
            "package/configs/logo.png": b"\x89PNG\r\n\0",
            "package/node_modules/example/README.md": b"third-party\r\n",
        }), 版本)
        for 名称, 内容 in [
            ("package/README.md", b"bad\r\n"),
            ("package/dist/setup.cmd", b"bad\n"),
            ("package/dist/setup.PS1", b"mixed\r\nbad\n"),
            ("package/dist/setup.ps1", b"bare\r"),
            ("package/dist/hidden.js", b"\0bad\r\n"),
        ]:
            with self.subTest(名称=名称), self.assertRaises(ValueError):
                发行.校验归档内容(构造归档(版本, {名称: 内容}), 版本)

    def test_发行精确路径例外保留文件原始字节(self):
        from 检查换行 import 准备发行
        with tempfile.TemporaryDirectory() as 目录:
            仓库 = Path(目录)
            属性 = Path(__file__).resolve().parents[1] / ".gitattributes"
            (仓库 / ".gitattributes").write_bytes(属性.read_bytes() + b"\n/configs/fixture.cmd -text !eol\n/configs/asset.bin -text !eol\n")
            subprocess.run(["git", "init", "-q"], cwd=仓库, check=True)
            subprocess.run(["git", "add", ".gitattributes"], cwd=仓库, check=True)
            暂存 = 仓库 / "stage"
            (暂存 / "configs").mkdir(parents=True)
            夹具 = b"fixture\nbinary\0\r\n"
            二进制 = b"\x89BIN\0\r\n"
            (暂存 / "configs/fixture.cmd").write_bytes(夹具)
            (暂存 / "configs/asset.bin").write_bytes(二进制)
            (暂存 / "configs/setup.ps1").write_bytes(b"Write-Output ok\n")
            准备发行(仓库, 暂存)
            self.assertEqual((暂存 / "configs/fixture.cmd").read_bytes(), 夹具)
            self.assertEqual((暂存 / "configs/asset.bin").read_bytes(), 二进制)
            子脚本 = (暂存 / "configs/setup.ps1").read_bytes()
            self.assertEqual(子脚本, b"Write-Output ok\r\n")
            版本 = "1.0.0-alpha.1"
            发行.校验归档内容(构造归档(版本, {
                "package/configs/fixture.cmd": 夹具,
                "package/configs/asset.bin": 二进制,
                "package/configs/setup.ps1": 子脚本,
            }), 版本, 仓库=仓库)
            with self.assertRaises(ValueError):
                发行.校验归档内容(构造归档(版本, {
                    "package/configs/other.bin": 二进制,
                }), 版本, 仓库=仓库)

    def test_不含Windows脚本类文件的源码快照无需Git元数据(self):
        from 检查换行 import 准备发行
        with tempfile.TemporaryDirectory() as 目录:
            仓库 = Path(目录)
            暂存 = 仓库 / "stage"
            暂存.mkdir()
            (暂存 / "README.md").write_bytes(b"hello\n")
            准备发行(仓库, 暂存)
            self.assertEqual((暂存 / "README.md").read_bytes(), b"hello\n")

    def test_嵌套源码快照不得使用外层Git属性(self):
        from 检查换行 import 准备发行
        with tempfile.TemporaryDirectory() as 目录:
            外层 = Path(目录)
            subprocess.run(["git", "init", "-q"], cwd=外层, check=True)
            (外层 / ".gitattributes").write_bytes(b"*.cmd -text\n")
            subprocess.run(["git", "add", ".gitattributes"], cwd=外层, check=True)
            快照 = 外层 / "snapshot"
            暂存 = 快照 / "stage"
            暂存.mkdir(parents=True)
            (暂存 / "setup.cmd").write_bytes(b"@echo off\n")
            with self.assertRaisesRegex(ValueError, "Git 根目录"):
                准备发行(快照, 暂存)
            self.assertEqual((暂存 / "setup.cmd").read_bytes(), b"@echo off\n")

    def test_归档拒绝错误版本及损坏条目头(self):
        内容 = 构造归档("1.0.0-alpha.1")
        with self.assertRaisesRegex(ValueError, "版本"):
            发行.校验归档内容(内容, "1.0.0-alpha.2")
        原始 = bytearray(gzip.decompress(内容))
        原始[0] ^= 1
        with self.assertRaisesRegex(ValueError, "无效"):
            发行.校验归档内容(gzip.compress(原始), "1.0.0-alpha.1")
        with patch.object(发行, "_解压上限", 1024), self.assertRaisesRegex(ValueError, "超限"):
            发行.校验归档内容(内容, "1.0.0-alpha.1")

    def test_解析前拒绝超大扩展头(self):
        for 类型 in (tarfile.XHDTYPE, tarfile.XGLTYPE, tarfile.GNUTYPE_LONGNAME, tarfile.GNUTYPE_LONGLINK):
            条目 = tarfile.TarInfo("extra")
            条目.type = 类型
            条目.size = 1024 * 1024 + 1
            with self.subTest(类型=类型), self.assertRaisesRegex(ValueError, "扩展头超限"):
                发行.校验归档内容(gzip.compress(条目.tobuf()), "1.0.0-alpha.1")

    def test_归档和摘要读取均受限(self):
        with tempfile.TemporaryDirectory() as 目录, patch.object(发行, "_归档上限", 8), patch.object(发行, "_摘要上限", 4):
            路径 = Path(目录)
            归档 = 路径 / "codex-twinny-bridge-1.0.0-alpha.1.tgz"
            归档.write_bytes(b"a" * 9)
            with self.assertRaisesRegex(ValueError, "超过大小限制"):
                发行.读取归档("1.0.0-alpha.1", 路径)
            归档.write_bytes(b"a")
            (路径 / "SHA256SUMS").write_bytes(b"a" * 5)
            with self.assertRaisesRegex(ValueError, "超过大小限制"):
                发行.读取归档("1.0.0-alpha.1", 路径)

    def test_恢复发行及上传前验证标签(self):
        服务 = 模拟服务()
        服务.标签有效 = False
        with self.assertRaisesRegex(ValueError, "标签"):
            发行.对齐发行(服务, "1.0.0-alpha.1", {"one": b"one"}, "123")
        self.assertFalse(服务.发行["assets"])
        服务.标签有效 = True
        服务.校验顺序 = lambda 版本: setattr(服务, "标签有效", False)
        with self.assertRaisesRegex(ValueError, "标签"):
            发行.对齐发行(服务, "1.0.0-alpha.1", {"one": b"one"}, "123")
        self.assertFalse(服务.发行["assets"])

    def test_上传期间发现新版本及幂等恢复(self):
        服务 = 模拟服务()
        文件 = {"one": b"one", "two": b"two"}
        服务.失败于 = 2
        with self.assertRaises(ValueError):
            发行.对齐发行(服务, "1.0.0-alpha.1", 文件, "123")
        self.assertEqual([资产["name"] for 资产 in 服务.发行["assets"]], ["one"])
        self.assertEqual(服务.公开次数, 0)
        服务.失败于 = None
        发行.对齐发行(服务, "1.0.0-alpha.1", 文件, "123")
        发行.对齐发行(服务, "1.0.0-alpha.1", 文件, "123")
        self.assertEqual(服务.公开次数, 1)

    def test_隔离HTTP发行流程(self):
        提交 = "a" * 40
        版本 = "1.0.0-alpha.1"
        状态 = {"tags": {}, "release": None, "latest": None}

        class 处理器(BaseHTTPRequestHandler):
            def log_message(self, *参数):
                pass

            def 回复(self, 码, 数据=None):
                正文 = json.dumps(数据).encode() if 数据 is not None else b""
                self.send_response(码)
                self.send_header("Content-Length", str(len(正文)))
                self.end_headers()
                self.wfile.write(正文)

            def do_GET(self):
                if self.path == "/tags":
                    return self.回复(200, 状态["tags"])
                if self.path.startswith("/releases?"):
                    return self.回复(200, [状态["release"]] if 状态["release"] else [])
                if self.path == "/releases/42":
                    return self.回复(200, 状态["release"])
                if self.path.startswith("/git/ref/tags/"):
                    名称 = self.path.rsplit("/", 1)[-1]
                    if 名称 not in 状态["tags"]:
                        return self.回复(404)
                    return self.回复(200, {"ref": "refs/tags/" + 名称, "object": {"type": "commit", "sha": 状态["tags"][名称]}})
                self.回复(404)

            def do_POST(self):
                内容 = self.rfile.read(int(self.headers["Content-Length"]))
                if self.path == "/git/refs":
                    标签 = json.loads(内容)
                    状态["tags"][标签["ref"].removeprefix("refs/tags/")] = 标签["sha"]
                    return self.回复(201, 标签)
                if self.path == "/releases":
                    状态["release"] = {"id": 42, **json.loads(内容), "assets": []}
                    return self.回复(201, 状态["release"])
                if self.path.startswith("/42/assets?"):
                    名称 = 发行.urllib.parse.parse_qs(发行.urllib.parse.urlsplit(self.path).query)["name"][0]
                    状态["release"]["assets"].append({"name": 名称, "state": "uploaded", "digest": "sha256:" + hashlib.sha256(内容).hexdigest()})
                    return self.回复(201, {})
                self.回复(404)

            def do_PATCH(self):
                if self.path != "/releases/42" or not 状态["release"] or 状态["release"]["id"] != 42:
                    return self.回复(404)
                变更 = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                状态["release"]["draft"] = 变更["draft"]
                状态["latest"] = 变更["make_latest"]
                self.回复(200, 状态["release"])

        服务器 = ThreadingHTTPServer(("127.0.0.1", 0), 处理器)
        线程 = threading.Thread(target=服务器.serve_forever, daemon=True)
        线程.start()
        class 隔离接口(发行.GitHub接口):
            def 请求(self, 路径, 方法="GET", 数据=None, 超时=30, 基址=None):
                return super().请求(路径, 方法, 数据, 超时, self._基址)

        接口 = 隔离接口("test")
        接口._基址 = f"http://127.0.0.1:{服务器.server_port}"
        try:
            with patch.object(发行, "读取标签", side_effect=lambda: {名: (名, 发行.发行渠道(名)) for 名 in 状态["tags"]}), patch.object(发行.time, "sleep"):
                self.assertEqual(发行.确保发行标签(接口, 版本, 提交), "created")
                服务 = 发行.发行服务(接口, 版本, 提交, "123")
                文件 = {"archive": b"archive", "SHA256SUMS": b"hash"}
                发行.对齐发行(服务, 版本, 文件, "123")
                发行.对齐发行(服务, 版本, 文件, "123")
            self.assertFalse(状态["release"]["draft"])
            self.assertEqual(状态["latest"], "false")
            self.assertEqual(len(状态["release"]["assets"]), 2)

            # 执行工作流中的原始命令，子进程只能连接隔离的本地 API。
            状态.update(tags={}, release=None, latest=None)
            工作流 = (Path(__file__).resolve().parent.parent / ".github/workflows/release.yml").read_text(encoding="utf-8")
            标签作业 = re.search(r"(?ms)^  tag:\s*\n(.*?)(?=^  github:)", 工作流)
            self.assertIsNotNone(标签作业)
            self.assertIn("RELEASE_VERSION: ${{ needs.build.outputs.version }}", 标签作业.group(1))
            self.assertIn("RELEASE_SHA: ${{ github.sha }}", 标签作业.group(1))
            标签命令 = re.findall(r"(?m)^\s*run: (uv run --locked python scripts/发行渠道\.py tag .+)$", 工作流)
            发布命令 = re.findall(r"(?m)^\s*run: (uv run --locked python scripts/发行渠道\.py github .+)$", 工作流)
            self.assertEqual(len(标签命令), 1)
            self.assertEqual(len(发布命令), 1)
            bash = shutil.which("bash")
            if not bash:
                self.skipTest("工作流使用 bash，当前环境没有 bash")
            with tempfile.TemporaryDirectory() as 目录:
                根 = Path(目录)
                (根 / "scripts").mkdir()
                for 配置 in ("pyproject.toml", "uv.lock", ".python-version", ".gitattributes"):
                    shutil.copy(Path(__file__).resolve().parent.parent / 配置, 根 / 配置)
                shutil.copy(Path(发行.__file__), 根 / "scripts/发行渠道.py")
                shutil.copy(Path(发行.__file__).with_name("发行网络.py"), 根 / "scripts/发行网络.py")
                shutil.copy(Path(发行.__file__).with_name("检查换行.py"), 根 / "scripts/检查换行.py")
                subprocess.run(["git", "init", "-q"], cwd=根, check=True)
                subprocess.run(["git", "add", ".gitattributes"], cwd=根, check=True)
                (根 / "artifacts").mkdir()
                名称 = f"codex-twinny-bridge-{版本}.tgz"
                内容 = 构造归档(版本)
                (根 / "artifacts" / 名称).write_bytes(内容)
                (根 / "artifacts/SHA256SUMS").write_bytes(f"{hashlib.sha256(内容).hexdigest()}  {名称}\n".encode("ascii"))
                构造AgentLink测试归档(根, 根 / "artifacts", 版本)
                (根 / "sitecustomize.py").write_text('''
import inspect, json, os, socket, subprocess, sys, types, urllib.parse, urllib.request
port = int(os.environ["TWINNY_TEST_PORT"])
原连接 = socket.create_connection
def 连接模拟服务(address, *参数, **选项):
    if address[0] != "127.0.0.1" or address[1] != port:
        raise RuntimeError("隔离演练禁止外部网络")
    return 原连接(address, *参数, **选项)
socket.create_connection = 连接模拟服务
original_open = urllib.request.OpenerDirector.open
def open_local(self, request, *args, **kwargs):
    url = urllib.parse.urlsplit(request.full_url)
    if url.hostname not in ("api.github.com", "uploads.github.com"):
        raise RuntimeError("隔离演练拒绝未知地址")
    prefix = "/repos/OrekiDawson/Twinny"
    if not url.path.startswith(prefix + "/"):
        raise RuntimeError("隔离演练拒绝未知仓库")
    path = url.path[len(prefix):]
    if url.hostname == "uploads.github.com":
        path = path.removeprefix("/releases")
    target = "http://127.0.0.1:" + str(port) + path + ("?" + url.query if url.query else "")
    local = urllib.request.Request(target, data=request.data, headers=dict(request.header_items()), method=request.get_method())
    return original_open(self, local, *args, **kwargs)
urllib.request.OpenerDirector.open = open_local
原进程创建 = subprocess.Popen
进程签名 = inspect.signature(原进程创建)
工作进程路径 = os.path.realpath(os.path.join(os.path.dirname(__file__), "scripts", "发行网络.py"))
def 校验并创建进程(*位置参数, **关键字参数):
    选项 = 进程签名.bind(*位置参数, **关键字参数).arguments
    参数 = 选项["args"]
    子进程环境 = 选项.get("env") if 选项.get("env") is not None else os.environ
    # 仅允许在隔离仓库查询已暂存的本地换行属性，不访问网络。
    if (参数 == ["git", "-c", f"core.attributesFile={os.devnull}", "check-attr", "--cached", "-z", "--stdin", "text", "eol"]
            and 子进程环境.get("GIT_ATTR_NOSYSTEM") == "1"
            and os.path.realpath(选项.get("cwd", "")) == os.path.dirname(__file__)
            and 选项.get("stdin") == subprocess.PIPE and 选项.get("stdout") == subprocess.PIPE
            and not 选项.get("shell", False) and 选项.get("executable") is None):
        return 原进程创建(*位置参数, **关键字参数)
    if (not isinstance(参数, (list, tuple)) or len(参数) != 4 or 参数[0] != sys.executable
            or 参数[1] != "-B" or os.path.realpath(参数[2]) != 工作进程路径 or 参数[3] != "--worker"
            or 选项.get("shell", False) or 选项.get("executable") not in (None, sys.executable)
            or 子进程环境.get("PYTHONPATH") != os.path.dirname(__file__)
            or 子进程环境.get("TWINNY_TEST_PORT") != str(port)):
        raise RuntimeError("隔离演练禁止其他子进程")
    return 原进程创建(*位置参数, **关键字参数)
subprocess.Popen = 校验并创建进程
def fake_git(args, **kwargs):
    if (args in (["git", "rev-parse", "--path-format=absolute", "--git-path", "info/attributes"],
                 ["git", "rev-parse", "--show-toplevel"])
            and os.path.realpath(kwargs.get("cwd", "")) == os.path.dirname(__file__)):
        with 原进程创建(args, cwd=kwargs["cwd"], stdout=subprocess.PIPE) as 进程:
            内容, _ = 进程.communicate()
            if 进程.returncode:
                raise RuntimeError("无法查询隔离仓库属性路径")
            return types.SimpleNamespace(stdout=内容)
    if args[:4] != ["git", "ls-remote", "--tags", "--refs"]:
        raise RuntimeError("隔离演练禁止其他子进程")
    import http.client
    client = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
    client.request("GET", "/tags")
    tags = json.loads(client.getresponse().read())
    client.close()
    return types.SimpleNamespace(stdout="".join(sha + "\\trefs/tags/" + name + "\\n" for name, sha in tags.items()))
subprocess.run = fake_git
''', encoding="utf-8")
                环境 = {k: os.environ[k] for k in ("PATH", "SYSTEMROOT", "WINDIR", "TEMP", "TMP") if k in os.environ}
                环境.update(PYTHONPATH=str(根), UV_PYTHON=sys.executable, UV_PYTHON_DOWNLOADS="never", TWINNY_TEST_PORT=str(服务器.server_port), GH_TOKEN="isolated-test", GITHUB_RUN_ID="123", GITHUB_SHA=提交, RELEASE_SHA=提交, RELEASE_VERSION=版本)
                拒绝缺少隔离配置 = '''
import pathlib, subprocess, sys
try:
    subprocess.Popen([sys.executable, "-B", str(pathlib.Path("scripts/发行网络.py").resolve()), "--worker"], env={})
except RuntimeError:
    pass
else:
    raise AssertionError("缺少隔离配置时仍启动子进程")
'''
                subprocess.run([sys.executable, "-c", 拒绝缺少隔离配置], cwd=根, env=环境, check=True, timeout=10)
                命令 = [标签命令[0], 发布命令[0].replace("${{ needs.build.outputs.version }}", "$RELEASE_VERSION")]
                for 条目 in 命令:
                    结果 = subprocess.run([bash, "-c", 条目], cwd=根, env=环境, timeout=30, capture_output=True, text=True, encoding="utf-8", errors="replace")
                    self.assertEqual(结果.returncode, 0, 结果.stderr)
                self.assertEqual(状态["tags"], {版本: 提交})
                self.assertFalse(状态["release"]["draft"])
                self.assertEqual(状态["latest"], "false")
                self.assertEqual(
                    {项["name"] for 项 in 状态["release"]["assets"]},
                    {名称, "SHA256SUMS", "SHA256SUMS-agent-link",
                     f"twinny-agent-link-{版本}-windows-amd64.zip", f"twinny-agent-link-{版本}-linux-amd64.zip"},
                )
        finally:
            服务器.shutdown()
            服务器.server_close()
            线程.join()

    def test_草稿归属及异常资产(self):
        服务 = 模拟服务()
        with self.assertRaises(ValueError):
            发行.对齐发行(服务, "1.0.0-alpha.1", {"one": b"one"}, "124")
        服务.发行["assets"].append({"name": "one", "state": "starter"})
        with self.assertRaises(ValueError):
            发行.对齐发行(服务, "1.0.0-alpha.1", {"one": b"one"}, "123")
        self.assertEqual(服务.公开次数, 0)

    def test_草稿含额外资产时拒绝公开(self):
        服务 = 模拟服务()
        服务.发行["assets"] = [{"name": "unexpected", "state": "uploaded"}]
        with self.assertRaisesRegex(ValueError, "未经验证"):
            发行.对齐发行(服务, "1.0.0-alpha.1", {"one": b"one"}, "123")
        self.assertEqual(服务.公开次数, 0)
        self.assertEqual(服务.发行["assets"][0]["name"], "unexpected")

    def test_公开时新增额外资产不得报告成功(self):
        服务 = 模拟服务()
        原公开 = 服务.公开
        def 公开并添加资产(编号, 最新版):
            服务.发行["assets"].append({"name": "unexpected", "state": "uploaded"})
            原公开(编号, 最新版)
        服务.公开 = 公开并添加资产
        with self.assertRaisesRegex(ValueError, "未经验证"):
            发行.对齐发行(服务, "1.0.0-alpha.1", {"one": b"one"}, "123")
        self.assertFalse(服务.发行["draft"])
        self.assertEqual(服务.发行["assets"][-1]["name"], "unexpected")
        with self.assertRaisesRegex(ValueError, "未经验证"):
            发行.对齐发行(服务, "1.0.0-alpha.1", {"one": b"one"}, "123")

    def test_顺序检查后再次确认归属和并发资产(self):
        文件 = {"one": b"one"}
        服务 = 模拟服务()
        def 改变归属(版本):
            服务.发行["body"] = "<!-- twinny-release-run:124 -->"
        服务.校验顺序 = 改变归属
        with self.assertRaisesRegex(ValueError, "其他"):
            发行.对齐发行(服务, "1.0.0-alpha.1", 文件, "123")
        self.assertFalse(服务.发行["assets"])

        服务 = 模拟服务()
        原检查 = 服务.校验顺序
        def 并发上传(版本):
            原检查(版本)
            if 服务.检查次数 == 1:
                服务.上传(42, "one", b"one")
        服务.校验顺序 = 并发上传
        发行.对齐发行(服务, "1.0.0-alpha.1", 文件, "123")
        self.assertEqual(len(服务.发行["assets"]), 1)
        self.assertEqual(服务.检查次数, 2)

    def test_新草稿读取超时有限重试且不重新创建(self):
        接口 = 发行.GitHub接口("test")
        服务 = 发行.发行服务(接口, "1.0.0-alpha.1", "a" * 40, "123")
        with patch.object(服务, "读取编号", side_effect=[发行.请求超时("timeout"), None, {"id": 42}]) as 读取, patch.object(发行.time, "sleep"):
            self.assertEqual(服务.等待草稿(42), {"id": 42})
            self.assertEqual(读取.call_count, 3)
            self.assertEqual(服务.编号, 42)

    def test_分页缩小后重扫且共享请求预算(self):
        接口 = 发行.GitHub接口("test")
        请求 = []
        def 模拟请求(路径, **参数):
            请求.append(路径)
            if "per_page=100" in 路径:
                raise 发行.响应超限("过大")
            页码 = int(发行.urllib.parse.parse_qs(发行.urllib.parse.urlsplit(路径).query)["page"][0])
            记录 = {"tag_name": f"1.0.{页码}", "draft": False, "prerelease": False}
            return 200, ({"Link": '<x>; rel="next"'} if 页码 == 1 else {}), [记录]
        接口.请求 = 模拟请求
        self.assertEqual(接口.发行列表(lambda 累计, 项: 累计 + [项["tag_name"]], []), ["1.0.1", "1.0.2"])
        self.assertEqual(len(请求), 3)

        def 无尽请求(路径, **参数):
            return 200, {"Link": '<x>; rel="next"'}, []
        接口.请求 = 无尽请求
        with patch.object(发行, "_分页预算", 3), self.assertRaisesRegex(ValueError, "预算"):
            接口.发行列表(lambda 累计, 项: 累计, None)

    def test_版本查询拒绝错误渠道并忽略草稿(self):
        接口 = 发行.GitHub接口("test")
        标签 = {"1.0.0-alpha.10": ("1.0.0-alpha.10", "alpha")}
        接口.发行列表 = lambda 函数, 初始: 函数(初始, {"tag_name": "1.0.0-alpha.10", "draft": True, "prerelease": True})
        self.assertIsNone(发行.校验发行顺序(接口, "1.0.0-alpha.1", 标签))
        接口.发行列表 = lambda 函数, 初始: 函数(初始, {"tag_name": "1.0.0-alpha.10", "draft": False, "prerelease": True})
        with self.assertRaisesRegex(ValueError, "更新"):
            发行.校验发行顺序(接口, "1.0.0-alpha.1", 标签)
        接口.发行列表 = lambda 函数, 初始: 函数(初始, {"tag_name": "1.0.0-alpha.10", "draft": False, "prerelease": False})
        with self.assertRaisesRegex(ValueError, "渠道"):
            发行.校验发行顺序(接口, "1.0.0-alpha.1", 标签)

    def test_读取草稿前完整扫描并拒绝重复标签(self):
        接口 = 发行.GitHub接口("test")
        记录 = {"id": 42, "tag_name": "1.0.0-alpha.1", "draft": True, "prerelease": True}
        接口.发行列表 = lambda 函数, 初始: 函数(函数(初始, 记录), 记录)
        服务 = 发行.发行服务(接口, "1.0.0-alpha.1", "a" * 40, "123")
        with self.assertRaisesRegex(ValueError, "重复"):
            服务.读取()
        self.assertIsNone(服务.编号)

    def test_标签存在时仅允许直接指向相同提交(self):
        提交 = "a" * 40
        class 接口:
            def __init__(self):
                self.调用 = []
                self.对象 = {"type": "commit", "sha": 提交}
            def 请求(self, 路径, 方法="GET", 数据=None):
                self.调用.append((路径, 方法))
                if 路径.endswith("/v1.0.0"):
                    return 404, {}, None
                if 路径 == "/git/refs":
                    return 422, {}, None
                return 200, {}, {"ref": "refs/tags/1.0.0", "object": self.对象}
        接口实例 = 接口()
        with patch.object(发行, "校验发行顺序"):
            self.assertEqual(发行.确保发行标签(接口实例, "1.0.0", 提交), "verified")
            for 对象 in ({"type": "tag", "sha": 提交}, {"type": "commit", "sha": "b" * 40}):
                接口实例.对象 = 对象
                with self.assertRaises(ValueError):
                    发行.确保发行标签(接口实例, "1.0.0", 提交)

    def test_公开后的发行不可修改且内容必须匹配(self):
        服务 = 模拟服务()
        文件 = {"one": b"one"}
        服务.上传(42, "one", b"one")
        服务.发行["draft"] = False
        服务.发行["body"] = "历史发行"
        发行.对齐发行(服务, "1.0.0-alpha.1", 文件, "123")
        服务.发行["assets"].append({"name": "notes.txt", "state": "uploaded"})
        发行.对齐发行(服务, "1.0.0-alpha.1", 文件, "123")
        self.assertEqual(服务.检查次数, 0)
        self.assertEqual(服务.公开次数, 0)
        服务.发行["assets"] = []
        with self.assertRaisesRegex(ValueError, "缺少"):
            发行.对齐发行(服务, "1.0.0-alpha.1", 文件, "123")

    def test_公开前状态变化阻止发布(self):
        for 变更 in ({"id": 43}, {"tag_name": "1.0.0-alpha.2"}, {"draft": False}, {"body": "<!-- twinny-release-run:124 -->"}):
            服务 = 模拟服务()
            原上传 = 服务.上传
            def 上传后变更(编号, 名称, 内容):
                原上传(编号, 名称, 内容)
                服务.发行.update(变更)
            服务.上传 = 上传后变更
            with self.subTest(变更=变更), self.assertRaises(ValueError):
                发行.对齐发行(服务, "1.0.0-alpha.1", {"one": b"one"}, "123")
            self.assertEqual(服务.公开次数, 0)

    def test_多个同名或错误摘要不得覆盖(self):
        服务 = 模拟服务()
        服务.上传(42, "one", b"wrong")
        with self.assertRaisesRegex(ValueError, "摘要"):
            发行.对齐发行(服务, "1.0.0-alpha.1", {"one": b"one"}, "123")
        服务.上传(42, "one", b"one")
        with self.assertRaisesRegex(ValueError, "重复"):
            发行.对齐发行(服务, "1.0.0-alpha.1", {"one": b"one"}, "123")
        self.assertEqual(服务.公开次数, 0)

    def test_发行元数据不完整时停止扫描(self):
        接口 = 发行.GitHub接口("test")
        for 记录 in ({}, {"tag_name": "", "draft": False, "prerelease": False}, {"tag_name": "x", "draft": 0, "prerelease": False}):
            接口.请求 = lambda *参数, **选项: (200, {}, [记录])
            with self.subTest(记录=记录), self.assertRaises(ValueError):
                接口.发行列表(lambda 累计, 项: 累计, None)


if __name__ == "__main__":
    unittest.main()
