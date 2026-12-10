"""为发行网络操作提供跨平台的总时限。"""

import json
import os
import subprocess
import sys
import threading
import time
from pathlib import Path


class 网络时限错误(TimeoutError):
    pass


class 网络执行错误(ValueError):
    def __init__(self, 类型, 消息):
        super().__init__(消息)
        self.类型 = 类型


def 执行网络操作(参数, 超时, 请求体=b""):
    if 超时 <= 0:
        raise 网络时限错误("发行网络操作超时")
    截止 = time.monotonic() + 超时
    数据 = json.dumps(参数, ensure_ascii=False).encode("utf-8") + b"\n" + 请求体
    剩余 = 截止 - time.monotonic()
    if 剩余 <= 0:
        raise 网络时限错误("发行网络操作超时")
    进程 = subprocess.Popen(
        [sys.executable, "-B", str(Path(__file__).resolve()), "--worker"],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0,
    )
    已超时 = threading.Event()
    def 终止超时进程():
        已超时.set()
        try:
            进程.kill()
        except OSError:
            pass
    定时器 = threading.Timer(max(0, 截止 - time.monotonic()), 终止超时进程)
    定时器.daemon = True
    定时器.start()
    try:
        try:
            输出, _ = 进程.communicate(数据, timeout=max(0, 截止 - time.monotonic()))
        except subprocess.TimeoutExpired as 错误:
            终止超时进程()
            进程.communicate()
            raise 网络时限错误("发行网络操作超时") from 错误
        except BaseException:
            终止超时进程()
            进程.wait()
            raise
    finally:
        定时器.cancel()
    if 已超时.is_set():
        raise 网络时限错误("发行网络操作超时")
    if 进程.returncode != 0:
        raise 网络执行错误("worker", "发行网络子进程失败")
    首行, 分隔符, 正文 = 输出.partition(b"\n")
    if not 分隔符 or len(首行) > 65536:
        raise 网络执行错误("worker", "发行网络子进程响应无效")
    try:
        元数据 = json.loads(首行)
    except (ValueError, UnicodeDecodeError) as 错误:
        raise 网络执行错误("worker", "发行网络子进程响应无效") from 错误
    if not 元数据.get("ok"):
        raise 网络执行错误(元数据.get("type"), 元数据.get("message", "发行网络操作失败"))
    return 元数据, 正文


def _执行子进程():
    参数 = json.loads(sys.stdin.buffer.readline(65537))
    请求体 = sys.stdin.buffer.read()
    try:
        if 参数["operation"] == "api":
            import urllib.request
            from 发行渠道 import GitHub接口, 禁止重定向
            接口 = GitHub接口(参数["token"], 请求器=urllib.request.build_opener(禁止重定向()), 允许匿名读取=True)
            数据 = json.loads(请求体) if 参数["json"] else (请求体 if 参数["has_body"] else None)
            状态, 头, 正文 = 接口.请求(参数["path"], 参数["method"], 数据, 参数["timeout"], 参数["base"])
            元数据 = {"ok": True, "status": 状态, "headers": list(头.items())}
            内容 = json.dumps(正文, ensure_ascii=False).encode("utf-8")
        elif 参数["operation"] == "download":
            from 上一稳定版发行基线 import 下载
            下载(参数["url"], 参数["limit"], time.monotonic() + 参数["timeout"], _目标=参数["target"])
            内容 = b""
            元数据 = {"ok": True}
        elif 参数["operation"] == "provider_artifact":
            from Provider验收 import 下载验收产物执行
            内容 = 下载验收产物执行(参数["token"], 参数["artifact_id"], 参数["timeout"])
            元数据 = {"ok": True}
        else:
            raise ValueError("无效网络操作")
    except Exception as 错误:
        元数据 = {"ok": False, "type": type(错误).__name__, "message": str(错误)}
        内容 = b""
    sys.stdout.buffer.write(json.dumps(元数据, ensure_ascii=False).encode("utf-8") + b"\n")
    sys.stdout.buffer.write(内容)


if __name__ == "__main__" and sys.argv[1:] == ["--worker"]:
    _执行子进程()
