import os
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

from 发行网络 import 网络时限错误, 执行网络操作


class 网络时限测试(unittest.TestCase):
    def test_子进程未读取请求体时仍能超时回收(self):
        with tempfile.TemporaryDirectory() as 目录:
            (Path(目录) / "sitecustomize.py").write_text("import time\ntime.sleep(10)\n", encoding="utf-8")
            with patch.dict(os.environ, {"PYTHONPATH": 目录}):
                开始 = time.monotonic()
                with self.assertRaises(网络时限错误):
                    执行网络操作({"operation": "api"}, 1.5, b"x" * (4 * 1024 * 1024))
                self.assertLess(time.monotonic() - 开始, 4)


if __name__ == "__main__":
    unittest.main()
