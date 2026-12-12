import hashlib
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from prepare_gui_fonts import main, 下载校验后的字体, prepare


class 字体资源测试(unittest.TestCase):
    def test_可信原始字体和许可离线使用且错误文件无法回退(self):
        字体 = b"original font data"
        许可 = b"original font license"
        with tempfile.TemporaryDirectory() as 目录:
            根 = Path(目录)
            私有资源 = 根 / "source"
            私有资源.mkdir()
            清单 = 根 / "manifest.json"
            记录 = []
            for 名称, 内容 in [("MiSans.ttf", 字体), ("MiSans-license.pdf", 许可)]:
                (私有资源 / 名称).write_bytes(内容)
                记录.append({"file": 名称, "archive": 名称, "bytes": len(内容),
                             "sha256": hashlib.sha256(内容).hexdigest()})
            清单.write_text(json.dumps(记录), encoding="utf-8")
            with patch("prepare_gui_fonts.MANIFEST", 清单), patch("prepare_gui_fonts.urlopen") as 网络:
                prepare(根 / "cache", 根 / "dist", True, None, 私有资源)
                self.assertEqual((根 / "dist/MiSans.ttf").read_bytes(), 字体)
                self.assertEqual((根 / "dist/MiSans-license.pdf").read_bytes(), 许可)
                (私有资源 / "MiSans.ttf").write_bytes(b"invalid")
                # A warm build reuses staged bytes that still match the lock.
                prepare(根 / "cache", 根 / "dist", True, None, 私有资源)
                with self.assertRaises(ValueError):
                    prepare(根 / "cache", 根 / "fresh", False, None, 私有资源)
                self.assertFalse((根 / "fresh/MiSans.ttf").exists())
                网络.assert_not_called()

    def test_空资源环境变量允许使用官方缓存(self):
        with patch.dict("os.environ", {"TWINNY_MISANS_SOURCE": ""}), patch(
            "sys.argv", ["prepare_gui_fonts.py", "--out", "dist"]
        ), patch("prepare_gui_fonts.prepare") as 准备:
            self.assertEqual(main(), 0)
            self.assertIsNone(准备.call_args.args[4])

    def test_官方回退写入前核验完整摘要(self):
        数据 = b"verified"
        摘要 = hashlib.sha256(数据).hexdigest()
        with tempfile.TemporaryDirectory() as 目录:
            文件 = Path(目录) / "font.zip"
            with patch("prepare_gui_fonts.urlopen", side_effect=[io.BytesIO(b"corrupt!"), io.BytesIO(数据)]) as 网络:
                with self.assertRaises(ValueError):
                    下载校验后的字体("https://example.com/font.zip", 文件, len(数据), 摘要)
                self.assertEqual(list(文件.parent.iterdir()), [])
                下载校验后的字体("https://example.com/font.zip", 文件, len(数据), 摘要)
                self.assertEqual(文件.read_bytes(), 数据)
                self.assertEqual(网络.call_count, 2)
