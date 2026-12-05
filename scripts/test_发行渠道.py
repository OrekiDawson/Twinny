import copy
import hashlib
import json
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest.mock import patch

import 发行渠道 as 发行


class 模拟服务:
    def __init__(self):
        self.发行 = {"id": 42, "tag_name": "1.0.0-alpha.1", "draft": True, "prerelease": True, "body": "<!-- twinny-release-run:123 -->", "assets": []}
        self.检查次数 = 0
        self.失败于 = None
        self.公开次数 = 0

    def 读取(self):
        return copy.deepcopy(self.发行)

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
    def test_渠道及版本顺序(self):
        self.assertEqual(发行.发行渠道("1.0.0-alpha.2.3"), "alpha")
        self.assertEqual(发行.发行渠道("1.0.0-rc.1"), "rc")
        for 版本 in ("1.0.0-alpha.0", "v1.0.0", "1.0.0+build", "1.0.0-beta.1"):
            with self.subTest(版本=版本), self.assertRaises(ValueError):
                发行.发行渠道(版本)
        self.assertLess(发行.比较版本("1.0.0-alpha.2", "1.0.0-alpha.10"), 0)
        self.assertLess(发行.比较版本("1.0.0-rc.1", "1.0.0"), 0)
        self.assertRaises(ValueError, 发行.验证稳定版升级, "1.0.0", "1.0.0")

    def test_归档摘要(self):
        with tempfile.TemporaryDirectory() as 目录:
            路径 = Path(目录)
            名称 = "codex-twinny-bridge-1.0.0-alpha.1.tgz"
            (路径 / 名称).write_bytes(b"archive")
            (路径 / "SHA256SUMS").write_bytes(f"{hashlib.sha256(b'archive').hexdigest()}  {名称}\n".encode())
            self.assertIn(名称, 发行.读取归档("1.0.0-alpha.1", 路径))
            (路径 / 名称).write_bytes(b"changed")
            with self.assertRaises(ValueError):
                发行.读取归档("1.0.0-alpha.1", 路径)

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


if __name__ == "__main__":
    unittest.main()
