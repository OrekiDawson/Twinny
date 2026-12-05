import hashlib
import errno
import os
import tempfile
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest.mock import patch

import 上一稳定版发行基线 as 基线


class 稳定版基线测试(unittest.TestCase):
    def test_稳定版慢速下载受总时限约束(self):
        已发送 = threading.Event()
        class 慢响应(BaseHTTPRequestHandler):
            def log_message(self, *参数):
                pass

            def do_GET(self):
                self.send_response(200)
                self.end_headers()
                try:
                    for _ in range(20):
                        self.wfile.write(b"x")
                        self.wfile.flush()
                        已发送.set()
                        time.sleep(0.2)
                except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError):
                    pass

        服务器 = ThreadingHTTPServer(("127.0.0.1", 0), 慢响应)
        线程 = threading.Thread(target=服务器.serve_forever, daemon=True)
        线程.start()
        try:
            with tempfile.TemporaryDirectory() as 目录:
                (Path(目录) / "sitecustomize.py").write_text('''
import os, urllib.request
原打开 = urllib.request.OpenerDirector.open
def 本地打开(self, 请求, *参数, **选项):
    if 请求.full_url != "https://github.com/slow":
        raise RuntimeError("隔离演练拒绝未知地址")
    本地请求 = urllib.request.Request("http://127.0.0.1:" + os.environ["TWINNY_TEST_PORT"] + "/slow")
    return 原打开(self, 本地请求, *参数, **选项)
urllib.request.OpenerDirector.open = 本地打开
''', encoding="utf-8")
                with patch.dict(os.environ, {"PYTHONPATH": 目录, "TWINNY_TEST_PORT": str(服务器.server_port)}):
                    开始 = time.monotonic()
                    with self.assertRaises(TimeoutError):
                        基线.下载("https://github.com/slow", 1024, 开始 + 1.5)
                    self.assertTrue(已发送.is_set())
                    self.assertLess(time.monotonic() - 开始, 4)
                    with self.assertRaisesRegex(ValueError, "大小限制"):
                        基线.下载("https://github.com/slow", 2, time.monotonic() + 5)
        finally:
            服务器.shutdown()
            服务器.server_close()
            线程.join()

    def test_选择最高已发布稳定版(self):
        记录 = [
            {"tag_name": "2.0.0", "draft": True, "prerelease": False},
            {"tag_name": "v1.0.0", "draft": False, "prerelease": False},
            {"tag_name": "1.2.0", "draft": False, "prerelease": False},
        ]
        class 接口:
            def 发行列表(self, 检查, 初始):
                for 项 in 记录:
                    初始 = 检查(初始, 项)
                return 初始
        标签 = {"2.0.0": ("2.0.0", "stable"), "v1.0.0": ("1.0.0", "stable"), "1.2.0": ("1.2.0", "stable")}
        self.assertEqual(基线.读取最新稳定版(接口(), 标签)[1], "1.2.0")

    def test_资产来源及摘要(self):
        名称 = "codex-twinny-bridge-1.2.0.tgz"
        哈希 = hashlib.sha256(b"archive").hexdigest()
        根 = "https://github.com/OrekiDawson/Twinny/releases/download/1.2.0/"
        发行 = {"tag_name": "1.2.0", "assets": [
            {"name": 名称, "browser_download_url": 根 + 名称, "digest": "sha256:" + 哈希},
            {"name": "SHA256SUMS", "browser_download_url": 根 + "SHA256SUMS"},
        ]}
        def 下载(地址, 上限, 截止):
            return f"{哈希}  {名称}\n".encode()
        def 下载至文件(地址, 上限, 截止, 文件路径):
            文件路径.write_bytes(b"archive")
        with tempfile.TemporaryDirectory() as 目录, patch.object(基线, "下载", side_effect=下载), patch.object(基线, "下载至文件", side_effect=下载至文件):
            self.assertEqual(基线.下载并校验稳定版(发行, "1.2.0", 目录), 名称)
            self.assertEqual((Path(目录) / 名称).read_bytes(), b"archive")
        发行["assets"][0]["browser_download_url"] = "https://evil.example/archive.tgz"
        with tempfile.TemporaryDirectory() as 目录, self.assertRaises(ValueError):
            基线.下载并校验稳定版(发行, "1.2.0", 目录)

    def test_拒绝不可信下载和重定向(self):
        for 地址 in ("http://github.com/a", "https://github.com.evil.example/a", "https://user@github.com/a", "https://github.com:444/a"):
            with self.subTest(地址=地址), self.assertRaises(ValueError):
                基线.可信下载地址(地址)

    def test_本地归档拒绝篡改和超限摘要(self):
        名称 = "codex-twinny-bridge-1.2.0.tgz"
        哈希 = hashlib.sha256(b"archive").hexdigest()
        with tempfile.TemporaryDirectory() as 目录:
            路径 = Path(目录)
            (路径 / 名称).write_bytes(b"archive")
            (路径 / "SHA256SUMS").write_bytes(f"{哈希}  {名称}\n".encode())
            self.assertEqual(基线.校验稳定版本地归档("1.2.0", 路径), 名称)
            (路径 / 名称).write_bytes(b"tampered")
            with self.assertRaises(ValueError):
                基线.校验稳定版本地归档("1.2.0", 路径)
            (路径 / "SHA256SUMS").write_bytes(b"x" * 4097)
            with self.assertRaisesRegex(ValueError, "超限"):
                基线.校验稳定版本地归档("1.2.0", 路径)

    def test_历史仓库和单独API摘要可用但不可覆盖已有文件(self):
        名称 = "codex-twinny-bridge-1.2.0.tgz"
        地址 = f"https://github.com/OrekiDawson/codex-twinny-bridge/releases/download/v1.2.0/{名称}"
        发行 = {"tag_name": "v1.2.0", "assets": [{"name": 名称, "browser_download_url": 地址, "digest": "sha256:" + hashlib.sha256(b"archive").hexdigest()}]}
        def 下载至文件(地址, 上限, 截止, 文件路径):
            文件路径.write_bytes(b"archive")
        with tempfile.TemporaryDirectory() as 目录, patch.object(基线, "下载至文件", side_effect=下载至文件):
            self.assertEqual(基线.下载并校验稳定版(发行, "1.2.0", 目录), 名称)
            with self.assertRaises(FileExistsError):
                基线.下载并校验稳定版(发行, "1.2.0", 目录)
            self.assertEqual((Path(目录) / 名称).read_bytes(), b"archive")
        发行["assets"][0]["digest"] = None
        with tempfile.TemporaryDirectory() as 目录, self.assertRaises(ValueError):
            基线.下载并校验稳定版(发行, "1.2.0", 目录)

    def test_不支持硬链接时安全复制并清理失败(self):
        名称 = "codex-twinny-bridge-1.2.0.tgz"
        地址 = f"https://github.com/OrekiDawson/Twinny/releases/download/1.2.0/{名称}"
        发行 = {"tag_name": "1.2.0", "assets": [{"name": 名称, "browser_download_url": 地址, "digest": "sha256:" + hashlib.sha256(b"archive").hexdigest()}]}
        def 下载至文件(地址, 上限, 截止, 文件路径):
            文件路径.write_bytes(b"archive")
        with tempfile.TemporaryDirectory() as 目录, patch.object(基线, "下载至文件", side_effect=下载至文件), patch.object(基线.os, "link", side_effect=OSError(errno.ENOTSUP, "unsupported")):
            with patch.object(基线.shutil, "copyfileobj", side_effect=OSError("copy failed")):
                with self.assertRaisesRegex(OSError, "copy failed"):
                    基线.下载并校验稳定版(发行, "1.2.0", 目录)
            self.assertFalse((Path(目录) / 名称).exists())
            with patch.object(基线.shutil, "copyfileobj", side_effect=KeyboardInterrupt):
                with self.assertRaises(KeyboardInterrupt):
                    基线.下载并校验稳定版(发行, "1.2.0", 目录)
            self.assertFalse((Path(目录) / 名称).exists())
            self.assertEqual(基线.下载并校验稳定版(发行, "1.2.0", 目录), 名称)
            with self.assertRaises(FileExistsError):
                基线.下载并校验稳定版(发行, "1.2.0", 目录)
            self.assertEqual((Path(目录) / 名称).read_bytes(), b"archive")

    def test_清理归档失败仍清理摘要并保留原错误(self):
        名称 = "codex-twinny-bridge-1.2.0.tgz"
        地址 = f"https://github.com/OrekiDawson/Twinny/releases/download/1.2.0/{名称}"
        发行 = {"tag_name": "1.2.0", "assets": [{"name": 名称, "browser_download_url": 地址, "digest": "sha256:" + hashlib.sha256(b"archive").hexdigest()}]}
        原打开, 原删除 = Path.open, Path.unlink
        class 摘要写入失败:
            def __init__(self, 文件):
                self.文件 = 文件
            def __enter__(self):
                return self
            def __exit__(self, *参数):
                self.文件.close()
            def write(self, 内容):
                raise OSError("摘要写入失败")
        def 打开(路径, *参数, **选项):
            文件 = 原打开(路径, *参数, **选项)
            return 摘要写入失败(文件) if 路径.name == "SHA256SUMS" else 文件
        def 删除(路径, *参数, **选项):
            if 路径.name == 名称:
                raise OSError("归档被占用")
            return 原删除(路径, *参数, **选项)
        def 下载至文件(地址, 上限, 截止, 路径):
            路径.write_bytes(b"archive")
        with tempfile.TemporaryDirectory() as 目录:
            with patch.object(基线, "下载至文件", side_effect=下载至文件), patch.object(Path, "open", 打开), patch.object(Path, "unlink", 删除):
                if hasattr(OSError, "add_note"):
                    with self.assertRaisesRegex(OSError, "摘要写入失败") as 异常:
                        基线.下载并校验稳定版(发行, "1.2.0", 目录)
                    self.assertIn("归档被占用", " ".join(异常.exception.__notes__))
                else:
                    with self.assertRaisesRegex(RuntimeError, "归档被占用") as 异常:
                        基线.下载并校验稳定版(发行, "1.2.0", 目录)
                    self.assertIsInstance(异常.exception.__cause__, OSError)
                    self.assertIn("摘要写入失败", str(异常.exception.__cause__))
            self.assertFalse((Path(目录) / "SHA256SUMS").exists())

    def test_硬链接权限错误时可安全复制(self):
        名称 = "codex-twinny-bridge-1.2.0.tgz"
        地址 = f"https://github.com/OrekiDawson/Twinny/releases/download/1.2.0/{名称}"
        发行 = {"tag_name": "1.2.0", "assets": [{"name": 名称, "browser_download_url": 地址, "digest": "sha256:" + hashlib.sha256(b"archive").hexdigest()}]}
        def 下载至文件(地址, 上限, 截止, 路径):
            路径.write_bytes(b"archive")
        with tempfile.TemporaryDirectory() as 目录, patch.object(基线, "下载至文件", side_effect=下载至文件), patch.object(基线.os, "link", side_effect=OSError(errno.EPERM, "unsupported")):
            self.assertEqual(基线.下载并校验稳定版(发行, "1.2.0", 目录), 名称)


if __name__ == "__main__":
    unittest.main()
