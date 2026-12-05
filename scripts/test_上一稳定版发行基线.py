import hashlib
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import 上一稳定版发行基线 as 基线


class 稳定版基线测试(unittest.TestCase):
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
            return b"archive" if 地址.endswith(".tgz") else f"{哈希}  {名称}\n".encode()
        with tempfile.TemporaryDirectory() as 目录, patch.object(基线, "下载", side_effect=下载):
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
        with tempfile.TemporaryDirectory() as 目录, patch.object(基线, "下载", return_value=b"archive"):
            self.assertEqual(基线.下载并校验稳定版(发行, "1.2.0", 目录), 名称)
            with self.assertRaises(FileExistsError):
                基线.下载并校验稳定版(发行, "1.2.0", 目录)
            self.assertEqual((Path(目录) / 名称).read_bytes(), b"archive")
        发行["assets"][0]["digest"] = None
        with tempfile.TemporaryDirectory() as 目录, self.assertRaises(ValueError):
            基线.下载并校验稳定版(发行, "1.2.0", 目录)


if __name__ == "__main__":
    unittest.main()
