"""为隔离安装验收发现并验证上一稳定版。"""

import hashlib
import errno
import json
import os
import re
import shutil
import sys
import tempfile
import time
import urllib.parse
import urllib.request
from pathlib import Path

from 发行渠道 import GitHub接口, 发行渠道, 读取标签, 比较版本, 验证稳定版升级
from 发行网络 import 网络执行错误, 网络时限错误, 执行网络操作

_归档上限 = 128 * 1024 * 1024
_摘要上限 = 4096


def 读取最新稳定版(接口, 标签):
    def 检查(最高, 发行):
        记录 = 标签.get(发行["tag_name"])
        if 发行["draft"] or 发行["prerelease"] or not 记录 or 记录[1] != "stable":
            return 最高
        return (发行, 记录[0]) if 最高 is None or 比较版本(记录[0], 最高[1]) > 0 else 最高
    return 接口.发行列表(检查, None)


def 可信下载地址(地址):
    解析 = urllib.parse.urlsplit(地址)
    主机 = (解析.hostname or "").lower()
    if 解析.scheme != "https" or not (主机 == "github.com" or 主机.endswith(".githubusercontent.com")) or 解析.username or 解析.password or 解析.port:
        raise ValueError("不可信 GitHub 下载地址")
    return 地址


class 安全重定向(urllib.request.HTTPRedirectHandler):
    max_redirections = 5
    def redirect_request(self, 请求, 文件指针, 状态, 信息, 响应头, 新地址):
        return super().redirect_request(请求, 文件指针, 状态, 信息, 响应头, 可信下载地址(新地址))


def 下载(地址, 上限, 截止, _目标=None):
    剩余 = 截止 - time.monotonic()
    if 剩余 <= 0:
        raise TimeoutError("稳定版下载超时")
    if _目标 is None:
        with tempfile.TemporaryDirectory(prefix="twinny-release-download-") as 临时目录:
            文件路径 = Path(临时目录) / "asset"
            下载至文件(地址, 上限, 截止, 文件路径)
            with 文件路径.open("rb") as 文件:
                内容 = 文件.read(上限 + 1)
            if len(内容) > 上限:
                raise ValueError("下载超过大小限制")
            return 内容
    请求器 = urllib.request.build_opener(安全重定向())
    请求 = urllib.request.Request(可信下载地址(地址), headers={"User-Agent": "twinny-release-acceptance"})
    with 请求器.open(请求, timeout=剩余) as 响应:
        长度 = 响应.headers.get("Content-Length")
        if 长度 and int(长度) > 上限:
            raise ValueError("下载超过大小限制")
        已读 = 0
        with Path(_目标).open("xb") as 文件:
            while 数据 := 响应.read1(min(1024 * 1024, 上限 + 1 - 已读)):
                已读 += len(数据)
                if 已读 > 上限:
                    raise ValueError("下载超过大小限制")
                文件.write(数据)
        if time.monotonic() > 截止:
            raise TimeoutError("稳定版下载超时")
        if 长度 and 已读 != int(长度):
            raise ValueError("下载大小不匹配或超限")


def 下载至文件(地址, 上限, 截止, 文件路径):
    可信下载地址(地址)
    剩余 = 截止 - time.monotonic()
    try:
        执行网络操作({"operation": "download", "url": 地址, "limit": 上限, "timeout": 剩余, "target": str(文件路径)}, 剩余)
    except 网络时限错误 as 错误:
        raise TimeoutError("稳定版下载超时") from 错误
    except 网络执行错误 as 错误:
        if 错误.类型 in ("TimeoutError", "timeout"):
            raise TimeoutError("稳定版下载超时") from 错误
        raise ValueError(str(错误)) from 错误


def 下载并校验稳定版(发行, 版本, 目录):
    if 发行渠道(版本) != "stable":
        raise ValueError("基线必须为稳定版")
    名称 = f"codex-twinny-bridge-{版本}.tgz"
    列表 = 发行["assets"]
    归档 = [项 for 项 in 列表 if 项.get("name") == 名称]
    摘要 = [项 for 项 in 列表 if 项.get("name") == "SHA256SUMS"]
    if len(归档) != 1 or len(摘要) > 1:
        raise ValueError("稳定版资产缺失或重复")
    API摘要 = 归档[0].get("digest")
    if API摘要 and not re.fullmatch(r"sha256:[a-fA-F0-9]{64}", API摘要):
        API摘要 = None
    if not 摘要 and not API摘要:
        raise ValueError("稳定版缺少可信摘要")
    标签 = urllib.parse.quote(发行["tag_name"], safe="")
    前缀 = tuple(f"https://github.com/{仓库}/releases/download/{标签}/" for 仓库 in ("OrekiDawson/Twinny", "OrekiDawson/codex-twinny-bridge"))
    for 项 in 归档 + 摘要:
        地址 = 项.get("browser_download_url")
        if not isinstance(地址, str) or not 地址.startswith(前缀):
            raise ValueError("稳定版资产地址不匹配")
    截止 = time.monotonic() + 300
    目录 = Path(目录)
    目录.mkdir(parents=True, exist_ok=True)
    归档路径 = 目录 / 名称
    with tempfile.TemporaryDirectory(prefix=".twinny-release-", dir=目录) as 临时目录:
        暂存 = Path(临时目录) / 名称
        下载至文件(归档[0]["browser_download_url"], _归档上限, 截止, 暂存)
        摘要器, 已读 = hashlib.sha256(), 0
        with 暂存.open("rb") as 文件:
            while 数据 := 文件.read(1024 * 1024):
                已读 += len(数据)
                if 已读 > _归档上限:
                    raise ValueError("稳定版归档超限")
                摘要器.update(数据)
        哈希 = 摘要器.hexdigest()
        if API摘要 and API摘要.lower() != f"sha256:{哈希}":
            raise ValueError("GitHub 资产摘要不匹配")
        校验内容 = f"{哈希}  {名称}\n".encode()
        if 摘要 and 下载(摘要[0]["browser_download_url"], _摘要上限, 截止) != 校验内容:
            raise ValueError("SHA256SUMS 不匹配")
        已创建 = False
        摘要已创建 = False
        完成 = False
        try:
            try:
                os.link(暂存, 归档路径)
                已创建 = True
            except OSError as 错误:
                if 错误.errno not in (errno.ENOTSUP, errno.EOPNOTSUPP, errno.ENOSYS, errno.EPERM) and getattr(错误, "winerror", None) not in (1, 50):
                    raise
                with 归档路径.open("xb") as 文件:
                    已创建 = True
                    with 暂存.open("rb") as 源:
                        shutil.copyfileobj(源, 文件, length=1024 * 1024)
            with (目录 / "SHA256SUMS").open("xb") as 文件:
                摘要已创建 = True
                文件.write(校验内容)
            完成 = True
        finally:
            if not 完成:
                原错误 = sys.exc_info()[1]
                清理错误 = []
                for 需要清理, 路径 in ((已创建, 归档路径), (摘要已创建, 目录 / "SHA256SUMS")):
                    if 需要清理:
                        try:
                            路径.unlink(missing_ok=True)
                        except OSError as 错误:
                            清理错误.append(f"回滚删除 {路径} 失败：{错误!r}")
                if 清理错误:
                    if 原错误 is not None and hasattr(原错误, "add_note"):
                        for 信息 in 清理错误:
                            原错误.add_note(信息)
                    else:
                        raise RuntimeError("\n".join(清理错误)) from 原错误
    return 名称


def 校验稳定版本地归档(版本, 目录):
    if 发行渠道(版本) != "stable":
        raise ValueError("本地基线必须为稳定版")
    目录 = Path(目录)
    名称 = f"codex-twinny-bridge-{版本}.tgz"
    归档路径, 摘要路径 = 目录 / 名称, 目录 / "SHA256SUMS"
    if 归档路径.stat().st_size > _归档上限 or 摘要路径.stat().st_size > _摘要上限:
        raise ValueError("本地稳定版文件超限")
    哈希 = hashlib.sha256()
    已读 = 0
    with 归档路径.open("rb") as 文件:
        while 数据 := 文件.read(1024 * 1024):
            已读 += len(数据)
            if 已读 > _归档上限:
                raise ValueError("本地稳定版归档超限")
            哈希.update(数据)
    if 摘要路径.read_bytes() != f"{哈希.hexdigest()}  {名称}\n".encode():
        raise ValueError("本地稳定版 SHA-256 不匹配")
    return 名称


def main():
    if len(sys.argv) != 3:
        raise ValueError("用法：上一稳定版发行基线.py <候选版本> <目录>")
    候选版本, 目录 = sys.argv[1:]
    if 发行渠道(候选版本) != "stable":
        raise ValueError("候选版本必须为稳定版")
    接口 = GitHub接口(os.environ.get("GH_TOKEN"), 允许匿名读取=True)
    基线 = 读取最新稳定版(接口, 读取标签())
    if 基线 is None:
        raise ValueError("没有找到已发布稳定版基线")
    发行, 版本 = 基线
    验证稳定版升级(版本, 候选版本)
    名称 = 下载并校验稳定版(发行, 版本, 目录)
    print(json.dumps({"version": 版本, "filename": 名称}, ensure_ascii=False))


if __name__ == "__main__":
    main()
