import hashlib
from http.client import IncompleteRead, RemoteDisconnected
import io
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
from urllib.error import HTTPError

from prepare_gui_fonts import 下载校验后的字体


class 下载响应(io.BytesIO):
    def __init__(self, 内容, 状态=200, 范围=None):
        super().__init__(内容)
        self.status = 状态
        self.headers = {} if 范围 is None else {"Content-Range": 范围}


class 分段截断响应(下载响应):
    def read(self, size=-1):
        数据 = super().read(size)
        if not 数据:
            raise IncompleteRead(b"", 1)
        return 数据


class 首块截断响应(下载响应):
    def read(self, size=-1):
        raise IncompleteRead(super().read(size), 1)


class 字体续传测试(unittest.TestCase):
    def 验证下载(self, 响应, 预期请求, 应当成功=True):
        数据 = b"verified-font"
        摘要 = hashlib.sha256(数据).hexdigest()
        with tempfile.TemporaryDirectory() as 临时:
            文件 = Path(临时) / "font.zip"
            with (
                patch("prepare_gui_fonts.urlopen", side_effect=响应) as 下载,
                patch("prepare_gui_fonts.time.sleep"),
            ):
                if 应当成功:
                    下载校验后的字体("https://example.com/font.zip", 文件, len(数据), 摘要)
                    self.assertEqual(文件.read_bytes(), 数据)
                else:
                    with self.assertRaises((OSError, ValueError)):
                        下载校验后的字体("https://example.com/font.zip", 文件, len(数据), 摘要)
                    self.assertEqual(list(文件.parent.iterdir()), [])
                self.assertEqual(
                    [调用.args[0].get_header("Range") for 调用 in 下载.call_args_list],
                    预期请求,
                )

    def test_从已收到的字节续传(self):
        self.验证下载(
            [分段截断响应(b"verif"), 下载响应(b"ied-font", 206, "bytes 5-12/13")],
            [None, "bytes=5-"],
        )

    def test_部分传输后网关超时保留已下载内容(self):
        地址 = "https://example.com/font.zip"
        self.验证下载(
            [分段截断响应(b"verif"),
             分段截断响应(b"ied", 206, "bytes 5-12/13"),
             HTTPError(地址, 504, "Gateway Timeout", None, None),
             下载响应(b"-font", 206, "bytes 8-12/13")],
            [None, "bytes=5-", "bytes=8-", "bytes=8-"],
        )

    def test_大归档分段并校验整包(self):
        with patch("prepare_gui_fonts.归档分段字节数", 5):
            self.验证下载(
                [下载响应(b"verif", 206, "bytes 0-4/13"),
                 下载响应(b"ied-f", 206, "bytes 5-9/13"),
                 下载响应(b"ont", 206, "bytes 10-12/13")],
                ["bytes=0-4", "bytes=5-9", "bytes=10-12"],
            )

    def test_网关断开连接后继续请求同一范围(self):
        self.验证下载(
            [下载响应(b"verif"), RemoteDisconnected("test disconnect"),
             下载响应(b"ied-font", 206, "bytes 5-12/13")],
            [None, "bytes=5-", "bytes=5-"],
        )

    def test_首次读取异常自带字节时按已收长度续传(self):
        self.验证下载(
            [首块截断响应(b"verif"), 下载响应(b"ied-font", 206, "bytes 5-12/13")],
            [None, "bytes=5-"],
        )

    def test_服务端忽略续传时重头校验(self):
        self.验证下载(
            [下载响应(b"verif"), 下载响应(b"verified-font")],
            [None, "bytes=5-"],
        )

    def test_摘要不符及反复截断不留下文件(self):
        self.验证下载(
            [下载响应(b"wrong-content"), 下载响应(b"verif"),
             分段截断响应(b"ie", 206, "bytes 5-12/13")],
            [None, None, "bytes=5-"],
            应当成功=False,
        )

    def test_错误字节范围丢弃旧数据(self):
        self.验证下载(
            [下载响应(b"verif"), 下载响应(b"ied-font", 206, "bytes 4-12/13"),
             下载响应(b"verified-font")],
            [None, "bytes=5-", None],
        )
