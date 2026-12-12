"""GitHub 发行管理；仅用于构建和交付，不属于产品运行时。"""

import argparse
import email.message
import gzip
import hashlib
import io
import json
import os
import platform
import re
import socket
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
import zlib
import zipfile
from pathlib import Path
from 检查换行 import 查询换行策略, 校验文本
from 发行网络 import 网络执行错误, 网络时限错误, 执行网络操作


发行仓库 = "OrekiDawson/Twinny"
包名称 = "codex-twinny-bridge"
_核心版本 = r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)"
_版本表达式 = re.compile(rf"^{_核心版本}(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$", re.ASCII)
_响应上限 = 16 * 1024 * 1024
_分页预算 = 150
_归档上限 = 128 * 1024 * 1024
_摘要上限 = 4096
_解压上限 = 512 * 1024 * 1024
_条目上限 = 100000
_扩展头上限 = 1024 * 1024
_AgentLink摘要文件 = "SHA256SUMS-agent-link"
_AgentLink第三方许可 = "THIRD-PARTY-NOTICES.txt"
_AgentLink声明标题 = "Twinny Agent Link third-party notices"
_AgentLink许可分隔 = "\n" + "=" * 78 + "\n"
_AgentLink平台 = {
    "windows-amd64": ("x86_64-pc-windows-msvc", ".exe"),
    "linux-amd64": ("x86_64-unknown-linux-gnu", ""),
}


class 响应超限(ValueError):
    pass


class 请求超时(ValueError):
    pass


class 禁止重定向(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, 请求, 文件指针, 状态, 信息, 响应头, 新地址):
        return None


class GitHub接口:
    def __init__(self, 令牌, 请求器=None, 允许匿名读取=False):
        if not 令牌 and not 允许匿名读取:
            raise ValueError("缺少 GitHub 令牌")
        self._令牌 = 令牌
        self._请求器 = 请求器
        self._基址 = f"https://api.github.com/repos/{发行仓库}"

    def 请求(self, 路径, 方法="GET", 数据=None, 超时=30, 基址=None):
        地址 = (基址 or self._基址) + 路径
        if 方法 != "GET" and not self._令牌:
            raise ValueError("写入发行需要 GitHub 令牌")
        if self._请求器 is None:
            是JSON = isinstance(数据, (dict, list))
            请求体 = json.dumps(数据, ensure_ascii=False).encode("utf-8") if 是JSON else (数据 or b"")
            参数 = {"operation": "api", "token": self._令牌, "path": 路径, "method": 方法,
                  "timeout": 超时, "base": 基址 or self._基址, "json": 是JSON, "has_body": 数据 is not None}
            try:
                元数据, 正文 = 执行网络操作(参数, 超时, 请求体)
            except 网络时限错误 as 错误:
                raise 请求超时("GitHub 请求超时") from 错误
            except 网络执行错误 as 错误:
                if 错误.类型 == "响应超限":
                    raise 响应超限(str(错误)) from 错误
                if 错误.类型 == "请求超时":
                    raise 请求超时(str(错误)) from 错误
                raise ValueError(str(错误)) from 错误
            响应头 = email.message.Message()
            for 名称, 值 in 元数据["headers"]:
                响应头[名称] = 值
            return 元数据["status"], 响应头, json.loads(正文)
        请求头 = {"Accept": "application/vnd.github+json", "User-Agent": "twinny-release"}
        if self._令牌:
            请求头["Authorization"] = f"Bearer {self._令牌}"
        if isinstance(数据, (dict, list)):
            数据 = json.dumps(数据, ensure_ascii=False).encode("utf-8")
            请求头["Content-Type"] = "application/json"
        elif 数据 is not None:
            请求头["Content-Type"] = "application/octet-stream"
        请求 = urllib.request.Request(地址, data=数据, headers=请求头, method=方法)
        try:
            响应 = self._请求器.open(请求, timeout=超时)
        except urllib.error.HTTPError as 错误:
            状态 = 错误.code
            错误.close()
            if 状态 in (404, 422):
                return 状态, {}, None
            raise ValueError(f"GitHub 请求失败：HTTP {状态}") from None
        except (urllib.error.URLError, TimeoutError) as 错误:
            if isinstance(错误, (TimeoutError, socket.timeout)) or isinstance(getattr(错误, "reason", None), (TimeoutError, socket.timeout)):
                raise 请求超时("GitHub 请求超时") from 错误
            raise ValueError("GitHub 请求失败或超时") from 错误
        with 响应:
            长度 = 响应.headers.get("Content-Length")
            if 长度 and int(长度) > _响应上限:
                raise 响应超限("GitHub 响应超限")
            try:
                正文 = 响应.read(_响应上限 + 1)
            except (TimeoutError, socket.timeout) as 错误:
                raise 请求超时("读取 GitHub 响应超时") from 错误
            if len(正文) > _响应上限:
                raise 响应超限("GitHub 响应超限")
            return 响应.status, 响应.headers, json.loads(正文) if 正文 else None

    def 发行列表(self, 处理, 初始):
        截止 = time.monotonic() + 30
        请求次数, 每页 = 0, 100
        while True:
            结果, 页码 = 初始, 1
            while True:
                剩余 = 截止 - time.monotonic()
                if 剩余 <= 0 or 请求次数 >= _分页预算:
                    raise ValueError("GitHub 发行历史超出时间或请求预算")
                请求次数 += 1
                try:
                    状态, 头, 记录 = self.请求(f"/releases?per_page={每页}&page={页码}", 超时=剩余)
                except 响应超限:
                    if 每页 == 1:
                        raise
                    每页 = max(1, 每页 // 2)
                    break
                if 状态 != 200 or not isinstance(记录, list):
                    raise ValueError("无效 GitHub 发行列表")
                for 发行 in 记录:
                    if not isinstance(发行, dict) or not isinstance(发行.get("tag_name"), str) or not 发行["tag_name"] or type(发行.get("draft")) is not bool or type(发行.get("prerelease")) is not bool:
                        raise ValueError("无效 GitHub 发行元数据")
                    结果 = 处理(结果, 发行)
                链接 = 头.get("Link")
                有下一页 = len(记录) == 每页 if 链接 is None else bool(re.search(r';\s*rel="?next"?(?:\s*;|\s*(?:,|$))', 链接, re.I))
                if not 有下一页:
                    return 结果
                页码 += 1


def 读取标签():
    参数 = ["git", "ls-remote", "--tags", "--refs", f"https://github.com/{发行仓库}.git"]
    结果 = subprocess.run(参数, check=True, capture_output=True, text=True, timeout=30, creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0)
    标签 = {}
    for 行 in 结果.stdout.splitlines():
        字段 = 行.split()
        if len(字段) != 2 or not 字段[1].startswith("refs/tags/"):
            continue
        名称 = 字段[1][len("refs/tags/"):]
        版本 = 名称.removeprefix("v")
        try:
            标签[名称] = (版本, 发行渠道(版本))
        except ValueError:
            continue
    return 标签


def 校验发行顺序(接口, 候选版本, 标签=None):
    渠道 = 发行渠道(候选版本)
    标签 = 读取标签() if 标签 is None else 标签
    if not any(记录[1] == 渠道 for 记录 in 标签.values()):
        return None
    def 检查(最高, 发行):
        标签记录 = 标签.get(发行["tag_name"])
        if 发行["draft"] or not 标签记录 or 标签记录[1] != 渠道:
            return 最高
        if 渠道 == "stable" and 发行["prerelease"]:
            return 最高
        if 发行["prerelease"] != (渠道 != "stable"):
            raise ValueError("GitHub 发行渠道与标签不匹配")
        版本 = 标签记录[0]
        return 版本 if 最高 is None or 比较版本(版本, 最高) > 0 else 最高
    最高 = 接口.发行列表(检查, None)
    if 最高 is not None and 比较版本(候选版本, 最高) < 0:
        raise ValueError(f"已有更新的 {渠道} 发行：{最高}")
    return 最高


def 校验提交(提交):
    if not re.fullmatch(r"[0-9a-fA-F]{40}", 提交 or "", re.ASCII):
        raise ValueError("发行提交必须是完整 Git SHA")


def 校验标签身份(接口, 版本, 提交):
    校验提交(提交)
    状态, _, 标签 = 接口.请求(f"/git/ref/tags/{urllib.parse.quote(版本, safe='')}")
    if 状态 != 200 or not isinstance(标签, dict) or 标签.get("ref") != f"refs/tags/{版本}" or 标签.get("object", {}).get("type") != "commit" or 标签.get("object", {}).get("sha") != 提交:
        raise ValueError("发行标签未直接指向预期提交")


def 确保发行标签(接口, 版本, 提交):
    发行渠道(版本)
    校验提交(提交)
    校验发行顺序(接口, 版本)
    状态, _, _ = 接口.请求(f"/git/ref/tags/{urllib.parse.quote('v' + 版本, safe='')}")
    if 状态 != 404:
        raise ValueError("历史 v 前缀标签存在或无法验证")
    状态, _, _ = 接口.请求("/git/refs", "POST", {"ref": f"refs/tags/{版本}", "sha": 提交})
    if 状态 == 201:
        return "created"
    if 状态 == 422:
        校验标签身份(接口, 版本, 提交)
        return "verified"
    raise ValueError(f"创建发行标签失败：HTTP {状态}")


class 发行服务:
    def __init__(self, 接口, 版本, 提交, 运行标识):
        self.接口, self.版本, self.提交, self.运行标识 = 接口, 版本, 提交, 运行标识
        self.编号 = None

    def 校验顺序(self, 版本):
        校验发行顺序(self.接口, 版本)

    def 校验标签(self):
        校验标签身份(self.接口, self.版本, self.提交)

    def 读取编号(self, 编号):
        if type(编号) is not int or 编号 <= 0:
            raise ValueError("无效发行编号")
        状态, _, 发行 = self.接口.请求(f"/releases/{编号}")
        if 状态 == 404:
            return None
        if 状态 != 200 or not isinstance(发行, dict) or 发行.get("id") != 编号 or 发行.get("tag_name") != self.版本:
            raise ValueError("发行编号或标签不匹配")
        return 发行

    def 读取(self):
        if self.编号 is None:
            def 匹配(结果, 发行):
                return 结果 + [发行] if 发行["tag_name"] == self.版本 else 结果
            记录 = self.接口.发行列表(匹配, [])
            if len(记录) > 1:
                raise ValueError("发行标签重复")
            if not 记录:
                return None
            编号 = 记录[0].get("id")
            if type(编号) is not int or 编号 <= 0:
                raise ValueError("无效发行编号")
            self.编号 = 编号
        发行 = self.读取编号(self.编号)
        if 发行 is None:
            raise ValueError("发行不存在")
        return 发行

    def 创建草稿(self, 版本):
        校验标签身份(self.接口, 版本, self.提交)
        渠道 = 发行渠道(版本)
        标签 = {"stable": "稳定版", "alpha": "Alpha", "rc": "RC"}[渠道]
        说明 = "稳定版发行。" if 渠道 == "stable" else f"自动构建的 {标签} 预发行版本。"
        下载 = (
            "正式平台：Windows x64、Linux x64、macOS Apple Silicon（ARM64）。"
            "下载本页实际提供的对应资产及 SHA-256 校验文件。"
            "Windows 桌面安装使用签名 MSIX；提供 AppInstaller 时，可用它订阅更新。"
        )
        状态, _, 发行 = self.接口.请求("/releases", "POST", {
            "tag_name": 版本, "name": f"{标签} {版本}",
            "body": f"{说明}\n\n{下载}\n\n<!-- twinny-release-run:{self.运行标识} -->",
            "draft": True, "prerelease": 渠道 != "stable",
            "make_latest": "true" if 渠道 == "stable" else "false",
        })
        if 状态 != 201 or not isinstance(发行, dict) or type(发行.get("id")) is not int or 发行["id"] <= 0 or 发行.get("tag_name") != 版本 or 发行.get("draft") is not True or 发行.get("prerelease") is not (渠道 != "stable"):
            raise ValueError("新草稿返回的元数据无效")
        return 发行["id"]

    def 等待草稿(self, 编号):
        最后超时 = None
        for 尝试 in range(5):
            time.sleep(0.25 * 2 ** 尝试)
            try:
                发行 = self.读取编号(编号)
            except 请求超时 as 错误:
                最后超时 = 错误
                continue
            if 发行:
                self.编号 = 编号
                return 发行
        if 最后超时:
            raise 最后超时
        raise ValueError("新草稿不可见")

    def 上传(self, 编号, 名称, 内容):
        地址 = f"/{编号}/assets?{urllib.parse.urlencode({'name': 名称})}"
        状态, _, _ = self.接口.请求(地址, "POST", 内容, 超时=180, 基址=f"https://uploads.github.com/repos/{发行仓库}/releases")
        if 状态 != 201:
            raise ValueError(f"发行资产上传失败：HTTP {状态}")

    def 公开(self, 编号, 最新版):
        状态, _, _ = self.接口.请求(f"/releases/{编号}", "PATCH", {"draft": False, "make_latest": "true" if 最新版 else "false"})
        if 状态 != 200:
            raise ValueError(f"公开发行失败：HTTP {状态}")


def 发行渠道(版本):
    匹配 = _版本表达式.fullmatch(版本)
    if not 匹配 or 匹配.group(5) is not None:
        raise ValueError("无效发行版本")
    预发行 = 匹配.group(4)
    if 预发行 is None:
        return "stable"
    if re.fullmatch(r"alpha\.[1-9][0-9]*(?:\.[1-9][0-9]*)?", 预发行, re.ASCII):
        return "alpha"
    if re.fullmatch(r"rc\.[1-9][0-9]*", 预发行, re.ASCII):
        return "rc"
    raise ValueError("无效发行版本")


def 比较版本(左版本, 右版本):
    def 解析(版本):
        匹配 = _版本表达式.fullmatch(版本)
        if not 匹配:
            raise ValueError("无效版本")
        主版本 = tuple(map(int, 匹配.group(1, 2, 3)))
        部分 = 匹配.group(4).split(".") if 匹配.group(4) else None
        if 部分 and any(项.isascii() and 项.isdigit() and len(项) > 1 and 项[0] == "0" for 项 in 部分):
            raise ValueError("无效预发行版本")
        return 主版本, 部分

    左核心, 左预发行 = 解析(左版本)
    右核心, 右预发行 = 解析(右版本)
    if 左核心 != 右核心:
        return 1 if 左核心 > 右核心 else -1
    if 左预发行 is None or 右预发行 is None:
        return 0 if 左预发行 is 右预发行 else (1 if 左预发行 is None else -1)
    for 左, 右 in zip(左预发行, 右预发行):
        if 左 == 右:
            continue
        左数字, 右数字 = 左.isdigit(), 右.isdigit()
        if 左数字 and 右数字:
            return 1 if int(左) > int(右) else -1
        if 左数字 != 右数字:
            return -1 if 左数字 else 1
        return 1 if 左 > 右 else -1
    return (len(左预发行) > len(右预发行)) - (len(左预发行) < len(右预发行))


def 验证稳定版升级(旧版本, 候选版本):
    if 发行渠道(旧版本) != "stable" or 发行渠道(候选版本) != "stable" or 比较版本(候选版本, 旧版本) <= 0:
        raise ValueError("候选版本必须高于已有稳定版")


def 读取受限(路径, 上限):
    with 路径.open("rb") as 文件:
        内容 = 文件.read(上限 + 1)
    if len(内容) > 上限:
        raise ValueError("发行文件超过大小限制")
    return 内容


def AgentLink资产名(版本, 平台):
    return f"twinny-agent-link-{版本}-{平台}.zip"


def AgentLink程序名(扩展名):
    return [f"{名称}{扩展名}" for 名称 in ("twinny-agent-link", "twinny-agent-pair")]


def 摘要清单(文件):
    return "".join(f"{hashlib.sha256(字节).hexdigest()}  {名称}\n" for 名称, 字节 in 文件.items()).encode("ascii")


def 构建AgentLink归档(版本, 目录, 原生目录, 许可声明, *, 许可证=Path(__file__).resolve().parents[1] / "LICENSE"):
    发行渠道(版本)
    目录, 原生目录 = Path(目录), Path(原生目录)
    许可证字节 = 读取受限(许可证, 65536)
    第三方许可字节 = 读取受限(Path(许可声明), _扩展头上限)
    文件 = {}
    for 平台, (目标, 扩展名) in _AgentLink平台.items():
        程序 = AgentLink程序名(扩展名)
        内容 = {名称: 读取受限(原生目录 / f"native-{目标}" / 名称, _归档上限 // 2) for 名称 in 程序}
        内容.update(LICENSE=许可证字节, VERSION=f"{版本}\n".encode("ascii"))
        内容[_AgentLink第三方许可] = 第三方许可字节
        缓冲 = io.BytesIO()
        with zipfile.ZipFile(缓冲, "w") as 归档:
            for 名称, 字节 in 内容.items():
                条目 = zipfile.ZipInfo(名称)
                条目.create_system = 3
                权限 = 0o755 if 名称 in 程序 else 0o644
                条目.external_attr = (stat.S_IFREG | 权限) << 16
                归档.writestr(条目, 字节, compress_type=zipfile.ZIP_DEFLATED)
        文件[AgentLink资产名(版本, 平台)] = 缓冲.getvalue()
    for 名称, 字节 in 文件.items():
        with (目录 / 名称).open("xb") as 输出:
            输出.write(字节)
    with (目录 / _AgentLink摘要文件).open("xb") as 输出:
        输出.write(摘要清单(文件))


def 校验AgentLink归档(内容, 版本, 平台):
    程序 = AgentLink程序名(_AgentLink平台[平台][1])
    必需 = set(程序) | {"LICENSE", "VERSION", _AgentLink第三方许可}
    try:
        with zipfile.ZipFile(io.BytesIO(内容)) as 归档:
            条目 = 归档.infolist()
            if len(条目) != len(必需) or {项.filename for 项 in 条目} != 必需:
                raise ValueError("Agent Link 归档条目缺失、重复或超出预期")
            for 项 in 条目:
                权限 = 项.external_attr >> 16
                上限 = _归档上限 // 2 if 项.filename in 程序 else _扩展头上限
                if not stat.S_ISREG(权限) or not 0 < 项.file_size <= 上限:
                    raise ValueError("Agent Link 归档条目类型或大小无效")
                if 项.filename in 程序 and not 权限 & stat.S_IXUSR:
                    raise ValueError("Agent Link 归档缺少可执行权限")
            if 归档.read("VERSION") != f"{版本}\n".encode("ascii"):
                raise ValueError("Agent Link 归档版本不匹配")
            许可声明 = 归档.read(_AgentLink第三方许可).decode("utf-8").replace("\r\n", "\n")
            标题, *许可段落 = 许可声明.split(_AgentLink许可分隔)
            if not 标题.startswith(_AgentLink声明标题) or not 许可段落:
                raise ValueError("Agent Link 缺少生成的第三方许可声明")
            已声明库 = set()
            for 段落 in 许可段落:
                段落标题, _, 正文 = 段落.strip().partition("\n\n")
                依赖名单 = re.findall(r"^- (\S+) \S+ https://crates\.io/crates/", 段落标题, re.MULTILINE)
                if not 依赖名单 or not 正文.strip():
                    raise ValueError("Agent Link 第三方许可段落缺少依赖或许可正文")
                已声明库.update(依赖名单)
            if "iroh" not in 已声明库:
                raise ValueError("Agent Link 缺少 Iroh 第三方许可声明")
            if 归档.testzip() is not None:
                raise ValueError("Agent Link 归档条目损坏")
    except (zipfile.BadZipFile, OSError, EOFError, RuntimeError, UnicodeDecodeError, zlib.error) as 错误:
        raise ValueError("Agent Link 归档无效") from 错误


def 读取AgentLink发行(版本, 目录):
    发行渠道(版本)
    目录 = Path(目录)
    文件 = {}
    for 平台 in _AgentLink平台:
        名称 = AgentLink资产名(版本, 平台)
        内容 = 读取受限(目录 / 名称, _归档上限)
        校验AgentLink归档(内容, 版本, 平台)
        文件[名称] = 内容
    摘要 = 读取受限(目录 / _AgentLink摘要文件, _摘要上限)
    if 摘要 != 摘要清单(文件):
        raise ValueError("Agent Link SHA-256 不匹配")
    return {**文件, _AgentLink摘要文件: 摘要}


def 验证AgentLink启动(版本, 目录):
    if platform.machine().lower() not in {"amd64", "x86_64"} or sys.platform not in {"win32", "linux"}:
        raise ValueError("Agent Link 启动验收只适用于 Windows 和 Linux AMD64")
    平台 = "windows-amd64" if sys.platform == "win32" else "linux-amd64"
    文件 = 读取AgentLink发行(版本, 目录)
    程序 = AgentLink程序名(_AgentLink平台[平台][1])
    with tempfile.TemporaryDirectory(prefix="twinny-agent-link-") as 临时目录:
        根 = Path(临时目录)
        空路径 = 根 / "empty-executable-search-path"
        空路径.mkdir()
        with zipfile.ZipFile(io.BytesIO(文件[AgentLink资产名(版本, 平台)])) as 归档:
            for 名称 in 程序:
                可执行文件 = 根 / 名称
                可执行文件.write_bytes(归档.read(名称))
                可执行文件.chmod(0o700)
                响应 = subprocess.run(
                    [str(可执行文件), "--help"], cwd=根, env={**os.environ, "PATH": str(空路径)},
                    capture_output=True, timeout=15, check=True,
                )
                if 名称.encode("ascii").removesuffix(b".exe") not in 响应.stdout:
                    raise ValueError(f"Agent Link 启动响应不匹配：{名称}")


def 读取归档(版本, 目录, *, 包含AgentLink=False):
    发行渠道(版本)
    目录 = Path(目录)
    名称 = f"{包名称}-{版本}.tgz"
    归档 = 读取受限(目录 / 名称, _归档上限)
    摘要文件 = 读取受限(目录 / "SHA256SUMS", _摘要上限)
    if 摘要文件 != f"{hashlib.sha256(归档).hexdigest()}  {名称}\n".encode():
        raise ValueError("本地 SHA256SUMS 不匹配")
    校验归档内容(归档, 版本)
    文件 = {名称: 归档, "SHA256SUMS": 摘要文件}
    if 包含AgentLink:
        文件.update(读取AgentLink发行(版本, 目录))
    return 文件


def 校验归档内容(归档, 版本, *, 仓库=Path(__file__).resolve().parents[1]):
    class 受限条目(tarfile.TarInfo):
        def _proc_member(self, 归档流):
            if self.type in (tarfile.XHDTYPE, tarfile.XGLTYPE, tarfile.SOLARIS_XHDTYPE, tarfile.GNUTYPE_LONGNAME, tarfile.GNUTYPE_LONGLINK):
                if self.size < 0 or self.size > _扩展头上限:
                    raise ValueError("发行归档扩展头超限")
            if self.type == tarfile.GNUTYPE_SPARSE:
                raise ValueError("发行归档不支持稀疏条目")
            return super()._proc_member(归档流)

        def _proc_gnusparse_00(self, *参数):
            raise ValueError("发行归档不支持稀疏条目")

        _proc_gnusparse_01 = _proc_gnusparse_00
        _proc_gnusparse_10 = _proc_gnusparse_00

    class 限制流:
        def __init__(self, 源):
            self.源, self.已读 = 源, 0
        def read(self, 大小=-1):
            剩余 = _解压上限 + 1 - self.已读
            数据 = self.源.read(剩余 if 大小 < 0 else min(大小, 剩余))
            self.已读 += len(数据)
            if self.已读 > _解压上限:
                raise ValueError("发行归档解压数据超限")
            return 数据
    必需 = {"package/package.json", "package/dist/version.json", "package/dist/version.js"}
    已读取 = {}
    try:
        with 查询换行策略(仓库) as 查询, gzip.GzipFile(fileobj=io.BytesIO(归档)) as 解压:
            流 = 限制流(解压)
            with tarfile.open(fileobj=流, mode="r|", tarinfo=受限条目) as 归档流:
                for 数量, 条目 in enumerate(归档流, 1):
                    if 数量 > _条目上限:
                        raise ValueError("发行归档条目超限")
                    if 条目.name in 必需:
                        if 条目.name in 已读取 or not 条目.isfile() or 条目.size > 1024 * 1024:
                            raise ValueError("发行归档版本文件无效或重复")
                        已读取[条目.name] = 归档流.extractfile(条目).read()
                    名称 = 条目.name
                    if (条目.isfile() and 名称.startswith("package/")
                            and not 名称.startswith("package/node_modules/")):
                        相对名称 = 名称.removeprefix("package/")
                        if any(片段 in ("", ".", "..") for 片段 in 相对名称.split("/")) or "\\" in 相对名称:
                            raise ValueError("发行归档路径无效")
                        兼容 = 查询(相对名称)
                        if 兼容 is None and 名称 not in 必需:
                            continue
                        if 条目.size > 64 * 1024 * 1024:
                            raise ValueError("自有发行文本超过大小限制")
                        内容 = 已读取[名称] if 名称 in 已读取 else 归档流.extractfile(条目).read()
                        校验文本(名称, 内容, 兼容=bool(兼容))
            while 流.read(1024 * 1024):
                pass
        if set(已读取) != 必需:
            raise ValueError("发行归档缺少版本文件")
        for 名称 in ("package/package.json", "package/dist/version.json"):
            记录 = json.loads(已读取[名称])
            if not isinstance(记录, dict) or 记录.get("version") != 版本:
                raise ValueError("发行归档版本不匹配")
        if 已读取["package/dist/version.js"] != f'export const TWINNY_VERSION = {json.dumps(版本)};\n'.encode():
            raise ValueError("发行归档运行时版本不匹配")
    except (tarfile.TarError, OSError, EOFError, UnicodeDecodeError, json.JSONDecodeError, zlib.error, RecursionError) as 错误:
        raise ValueError("发行归档无效") from 错误


def 校验发行(发行, 编号, 版本, 文件, 运行标识, 允许额外资产=False):
    if not isinstance(发行, dict) or type(编号) is not int or 编号 <= 0 or 发行.get("id") != 编号 or 发行.get("tag_name") != 版本 or type(发行.get("draft")) is not bool or 发行.get("prerelease") is not (发行渠道(版本) != "stable"):
        raise ValueError("GitHub 发行身份不匹配")
    if 发行["draft"] and f"<!-- twinny-release-run:{运行标识} -->" not in (发行.get("body") or "").splitlines():
        raise ValueError("草稿属于其他工作流运行")
    资产列表 = 发行.get("assets")
    if not isinstance(资产列表, list):
        raise ValueError("无效资产列表")
    if any(not isinstance(资产, dict) or (not 允许额外资产 and 资产.get("name") not in 文件) for 资产 in 资产列表):
        raise ValueError("发行包含未经验证的资产，须人工检查")
    缺失 = []
    for 名称, 内容 in 文件.items():
        匹配 = [资产 for 资产 in 资产列表 if 资产.get("name") == 名称]
        if not 匹配:
            缺失.append(名称)
        elif len(匹配) != 1 or 匹配[0].get("state") != "uploaded" or 匹配[0].get("digest") != f"sha256:{hashlib.sha256(内容).hexdigest()}":
            raise ValueError(f"资产重复、未完成或摘要不匹配：{名称}")
    return 缺失


def 对齐发行(服务, 版本, 文件, 运行标识):
    渠道 = 发行渠道(版本)
    if not re.fullmatch(r"[1-9][0-9]*", 运行标识 or "", re.ASCII):
        raise ValueError("缺少有效的工作流运行标识")
    发行 = 服务.读取()
    if 发行 is None:
        服务.校验顺序(版本)
        编号 = 服务.创建草稿(版本)
        发行 = 服务.等待草稿(编号)
        if not 发行 or 发行.get("id") != 编号 or 发行.get("draft") is not True:
            raise ValueError("新草稿身份或状态改变")
    服务.校验标签()
    编号 = 发行.get("id")
    本次运行 = f"<!-- twinny-release-run:{运行标识} -->" in (发行.get("body") or "").splitlines()
    缺失 = 校验发行(发行, 编号, 版本, 文件, 运行标识, 允许额外资产=not 发行.get("draft", True) and not 本次运行)
    if not 发行["draft"]:
        if 缺失:
            raise ValueError("已公开发行缺少资产")
        return

    def 读取草稿(即将写入=False):
        if 即将写入:
            服务.校验标签()
        当前 = 服务.读取()
        if not 当前 or 当前.get("draft") is not True:
            raise ValueError("草稿状态改变")
        return 校验发行(当前, 编号, 版本, 文件, 运行标识)

    for 名称, 内容 in 文件.items():
        if 名称 not in 读取草稿():
            continue
        服务.校验顺序(版本)
        if 名称 in 读取草稿(即将写入=True):
            服务.上传(编号, 名称, 内容)
    if 读取草稿():
        raise ValueError("发行资产缺失")
    服务.校验顺序(版本)
    if 读取草稿(即将写入=True):
        raise ValueError("发行资产缺失")
    服务.公开(编号, 渠道 == "stable")
    已发布 = 服务.读取()
    if not 已发布 or 已发布.get("draft") is not False or 校验发行(已发布, 编号, 版本, 文件, 运行标识):
        raise ValueError("发行公开后校验失败")


def main():
    解析器 = argparse.ArgumentParser(description="Twinny GitHub 发行管理")
    子命令 = 解析器.add_subparsers(dest="命令", required=True)
    for 名称 in ("kind", "artifact", "tag", "github", "pack-agent-link", "smoke-agent-link"):
        子 = 子命令.add_parser(名称)
        子.add_argument("version")
        if 名称 in {"artifact", "github", "pack-agent-link", "smoke-agent-link"}:
            子.add_argument("directory")
        if 名称 in {"artifact", "github"}:
            子.add_argument("--agent-link", action="store_true")
        if 名称 == "pack-agent-link":
            子.add_argument("native_directory")
            子.add_argument("notices")
        if 名称 == "tag":
            子.add_argument("commit")
        if 名称 == "github":
            子.add_argument("commit", nargs="?")
    参数 = 解析器.parse_args()
    if 参数.命令 == "kind":
        print(发行渠道(参数.version))
    elif 参数.命令 == "artifact":
        读取归档(参数.version, 参数.directory, 包含AgentLink=参数.agent_link)
    elif 参数.命令 == "pack-agent-link":
        构建AgentLink归档(参数.version, 参数.directory, 参数.native_directory, 参数.notices)
    elif 参数.命令 == "smoke-agent-link":
        验证AgentLink启动(参数.version, 参数.directory)
    elif 参数.命令 == "tag":
        print(确保发行标签(GitHub接口(os.environ.get("GH_TOKEN")), 参数.version, 参数.commit))
    else:
        接口 = GitHub接口(os.environ.get("GH_TOKEN"))
        运行标识 = os.environ.get("GITHUB_RUN_ID")
        提交 = os.environ.get("GITHUB_SHA") or 参数.commit
        服务 = 发行服务(接口, 参数.version, 提交, 运行标识)
        文件 = 读取归档(参数.version, 参数.directory, 包含AgentLink=参数.agent_link)
        对齐发行(服务, 参数.version, 文件, 运行标识)
        print(f"GitHub 发行版本及资产摘要已验证：{参数.version}")


if __name__ == "__main__":
    main()
