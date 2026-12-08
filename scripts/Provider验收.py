"""Validate provider acceptance records before a daily-use Alpha release."""

import argparse
import hashlib
import hmac
import http.client
import io
import json
import os
import re
import time
import urllib.error
import urllib.parse
import urllib.request
import zipfile
import zlib


def 校验GitHub令牌(令牌):
    if not 令牌:
        raise ValueError("缺少 GitHub 令牌")
    if not isinstance(令牌, str) or not re.fullmatch(r"[\x21-\x7e]{1,4096}", 令牌, re.ASCII):
        raise ValueError("GitHub 令牌格式无效")


def 校验工作流来源(运行, 产物, 候选提交, 仓库编号, 工作流编号):
    """Check metadata obtained from the GitHub API; caller must authenticate it."""
    if not isinstance(候选提交, str) or not re.fullmatch(r"[0-9a-f]{40}", 候选提交):
        raise ValueError("候选提交无效")
    if any(type(值) is not int or 值 <= 0 for 值 in (仓库编号, 工作流编号)):
        raise ValueError("可信来源配置无效")
    if not isinstance(运行, dict) or not isinstance(产物, dict):
        raise ValueError("验收来源无效")
    运行编号 = 运行.get("id")
    仓库 = 运行.get("repository")
    头仓库 = 运行.get("head_repository")
    if (
        type(运行编号) is not int or 运行编号 <= 0
        or type(运行.get("run_attempt")) is not int or 运行["run_attempt"] <= 0
        or type(运行.get("workflow_id")) is not int or 运行.get("workflow_id") != 工作流编号
        or not isinstance(仓库, dict) or type(仓库.get("id")) is not int or 仓库.get("id") != 仓库编号
        or not isinstance(头仓库, dict) or type(头仓库.get("id")) is not int or 头仓库.get("id") != 仓库编号
        or 运行.get("head_branch") != "main"
        or 运行.get("head_sha") != 候选提交
        or 运行.get("event") != "workflow_dispatch"
        or 运行.get("status") != "completed"
        or 运行.get("conclusion") != "success"
    ):
        raise ValueError("验收工作流来源不可信")
    产物运行 = 产物.get("workflow_run")
    大小 = 产物.get("size_in_bytes")
    if (
        产物.get("name") != "provider-acceptance"
        or 产物.get("expired") is not False
        or type(大小) is not int or not 0 < 大小 <= 65536
        or not isinstance(产物运行, dict)
        or type(产物运行.get("id")) is not int or 产物运行.get("id") != 运行编号
        or 产物运行.get("head_sha") != 候选提交
        or type(产物运行.get("repository_id")) is not int or 产物运行.get("repository_id") != 仓库编号
        or type(产物运行.get("head_repository_id")) is not int or 产物运行.get("head_repository_id") != 仓库编号
    ):
        raise ValueError("验收产物来源不可信")


def 剩余时间(截止):
    剩余 = 截止 - time.monotonic()
    if 剩余 <= 0:
        raise TimeoutError("Provider 验收读取超时")
    return 剩余


def 查询验收元数据(接口, 运行编号, 候选提交, 仓库编号, 工作流编号, 截止=None):
    if type(运行编号) is not int or 运行编号 <= 0:
        raise ValueError("验收运行编号无效")
    if 截止 is None:
        截止 = time.monotonic() + 30
    状态, _, 运行 = 接口.请求(f"/actions/runs/{运行编号}", 超时=剩余时间(截止))
    if 状态 != 200 or not isinstance(运行, dict) or 运行.get("id") != 运行编号:
        raise ValueError("无法读取验收运行")
    状态, _, 列表 = 接口.请求(f"/actions/runs/{运行编号}/artifacts?per_page=100", 超时=剩余时间(截止))
    if 状态 != 200 or not isinstance(列表, dict):
        raise ValueError("无法读取验收产物列表")
    产物列表 = 列表.get("artifacts")
    总数 = 列表.get("total_count")
    if (not isinstance(产物列表, list) or type(总数) is not int
            or 总数 != len(产物列表) or 总数 > 100
            or any(not isinstance(项, dict) for 项 in 产物列表)):
        raise ValueError("验收产物列表不完整")
    候选 = [项 for 项 in 产物列表 if 项.get("name") == "provider-acceptance"]
    if len(候选) != 1 or type(候选[0].get("id")) is not int or 候选[0]["id"] <= 0:
        raise ValueError("验收产物缺失或重复")
    校验工作流来源(运行, 候选[0], 候选提交, 仓库编号, 工作流编号)
    return 运行, 候选[0]


def 下载验收产物执行(令牌, 产物编号, 超时, 请求器=None):
    """Fetch a GitHub Actions artifact without forwarding credentials to storage."""
    校验GitHub令牌(令牌)
    if type(产物编号) is not int or 产物编号 <= 0 or 超时 <= 0:
        raise ValueError("验收产物下载参数无效")
    from 发行渠道 import 禁止重定向
    请求器 = 请求器 or urllib.request.build_opener(禁止重定向())
    截止 = time.monotonic() + 超时
    API地址 = f"https://api.github.com/repos/OrekiDawson/Twinny/actions/artifacts/{产物编号}/zip"
    API请求 = urllib.request.Request(API地址, headers={"Authorization": f"Bearer {令牌}",
                                                   "Accept": "application/vnd.github+json",
                                                   "User-Agent": "twinny-release"})
    try:
        with 请求器.open(API请求, timeout=超时):
            raise ValueError("验收产物下载未返回重定向")
    except urllib.error.HTTPError as 错误:
        try:
            if 错误.code != 302:
                raise ValueError("验收产物下载请求失败") from None
            地址列表 = 错误.headers.get_all("Location", [])
            if len(地址列表) != 1:
                raise ValueError("验收产物下载地址无效") from None
            地址 = 地址列表[0]
        finally:
            错误.close()
    except (urllib.error.URLError, TimeoutError, OSError):
        raise ValueError("验收产物下载请求失败") from None
    if not isinstance(地址, str):
        raise ValueError("验收产物下载地址无效")
    if any(ord(字符) <= 0x20 or ord(字符) == 0x7f for 字符 in 地址):
        raise ValueError("验收产物下载地址不可信")
    try:
        解析 = urllib.parse.urlsplit(地址)
        主机 = (解析.hostname or "").lower()
        if (解析.scheme != "https" or 解析.username or 解析.password or 解析.port
                or not re.fullmatch(r"productionresultssa[0-9]+\.blob\.core\.windows\.net", 主机)):
            raise ValueError("验收产物下载地址不可信")
    except ValueError:
        raise ValueError("验收产物下载地址不可信") from None
    剩余 = 截止 - time.monotonic()
    if 剩余 <= 0:
        raise TimeoutError("验收产物下载超时")
    存储请求 = urllib.request.Request(地址, headers={"User-Agent": "twinny-release"})
    try:
        with 请求器.open(存储请求, timeout=剩余) as 响应:
            if 响应.status != 200:
                raise ValueError("验收产物存储响应状态无效")
            长度 = 响应.headers.get("Content-Length")
            if 长度 is not None and (not 长度.isascii() or not 长度.isdigit() or int(长度) > 65536):
                raise ValueError("验收产物下载大小无效")
            内容 = 响应.read(65537)
            if len(内容) > 65536 or (长度 is not None and len(内容) != int(长度)):
                raise ValueError("验收产物下载大小无效")
            return 内容
    except (urllib.error.URLError, TimeoutError, OSError, http.client.HTTPException):
        raise ValueError("验收产物存储下载失败") from None


def 下载验收产物(令牌, 产物编号, 超时=30):
    校验GitHub令牌(令牌)
    from 发行网络 import 执行网络操作
    _, 内容 = 执行网络操作({"operation": "provider_artifact", "token": 令牌,
                      "artifact_id": 产物编号, "timeout": 超时}, 超时)
    return 内容


def 校验产物摘要(产物, 下载内容):
    """Bind downloaded bytes to metadata authenticated by the caller."""
    if not isinstance(产物, dict) or not isinstance(下载内容, bytes):
        raise ValueError("验收产物无效")
    大小 = 产物.get("size_in_bytes")
    摘要 = 产物.get("digest")
    if type(大小) is not int or not 0 < 大小 <= 65536 or len(下载内容) != 大小:
        raise ValueError("验收产物大小不匹配")
    if not isinstance(摘要, str) or not re.fullmatch(r"sha256:[0-9a-f]{64}", 摘要):
        raise ValueError("验收产物摘要无效")
    实际 = "sha256:" + hashlib.sha256(下载内容).hexdigest()
    if not hmac.compare_digest(摘要, 实际):
        raise ValueError("验收产物摘要不匹配")


def 读取验收产物(产物, 下载内容):
    校验产物摘要(产物, 下载内容)

    def 唯一字段(字段):
        结果 = {}
        for 名称, 值 in 字段:
            if 名称 in 结果:
                raise ValueError("验收记录包含重复字段")
            结果[名称] = 值
        return 结果

    def 拒绝非常数(值):
        raise ValueError("验收记录包含无效数字")

    try:
        with zipfile.ZipFile(io.BytesIO(下载内容)) as 归档:
            条目 = 归档.infolist()
            if (len(条目) != 1 or 条目[0].filename != "provider-acceptance.json"
                    or 条目[0].is_dir() or 条目[0].flag_bits & 1
                    or 条目[0].compress_type not in (zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED)
                    or not 0 < 条目[0].file_size <= 32768):
                raise ValueError("验收产物内容无效")
            正文 = 归档.read(条目[0]).decode("utf-8")
        记录 = json.loads(正文, object_pairs_hook=唯一字段, parse_constant=拒绝非常数)
    except (zipfile.BadZipFile, UnicodeDecodeError, json.JSONDecodeError, RuntimeError,
            EOFError, NotImplementedError, RecursionError, zlib.error) as 错误:
        raise ValueError("无法读取验收产物") from 错误
    if not isinstance(记录, dict):
        raise ValueError("验收记录必须是对象")
    return 记录


def 校验验收记录(记录, 候选提交):
    if not isinstance(候选提交, str) or not re.fullmatch(r"[0-9a-f]{40}", 候选提交):
        raise ValueError("候选提交无效")
    if not isinstance(记录, dict) or 记录.get("candidate_sha") != 候选提交:
        raise ValueError("验收记录与候选提交不匹配")
    目标 = 记录.get("authorized_targets")
    if not isinstance(目标, list) or not all(isinstance(项, str) and 项.strip() == 项 and 项 for 项 in 目标):
        raise ValueError("授权目标无效")
    if len(目标) != len(set(目标)) or len(目标) not in (1, 2):
        raise ValueError("授权目标数量无效")
    双向 = 记录.get("cross_provider")
    if not isinstance(双向, dict):
        raise ValueError("缺少跨 Provider 验收记录")
    if len(目标) == 1:
        if 双向.get("status") not in ("not_run", "blocked") or 双向.get("reason") != "no_second_authorized_target":
            raise ValueError("缺少第二授权目标时必须明确记录未运行或阻塞")
        if "directions" in 双向 and 双向["directions"] != []:
            raise ValueError("缺少第二授权目标时不得包含双向验收结果")
        return 双向["status"]
    if 双向.get("status") != "passed":
        raise ValueError("双向验收未通过")
    if 双向.get("reason") == "no_second_authorized_target":
        raise ValueError("双向验收通过与缺少第二授权目标矛盾")
    方向 = 双向.get("directions")
    if not isinstance(方向, list) or len(方向) != 2:
        raise ValueError("双向验收记录不完整")
    预期 = {(目标[0], 目标[1]), (目标[1], 目标[0])}
    实际 = set()
    for 项 in 方向:
        if not isinstance(项, dict) or 项.get("status") != "passed":
            raise ValueError("双向验收未通过")
        来源, 目的 = 项.get("from"), 项.get("to")
        if not isinstance(来源, str) or not isinstance(目的, str):
            raise ValueError("验收方向无效")
        实际.add((来源, 目的))
    if 实际 != 预期:
        raise ValueError("验收方向不完整或不匹配")
    return "passed"


def 校验候选验收(运行, 产物, 下载内容, 候选提交, 仓库编号, 工作流编号):
    """Validate metadata and bytes authenticated by the caller against one candidate."""
    校验工作流来源(运行, 产物, 候选提交, 仓库编号, 工作流编号)
    记录 = 读取验收产物(产物, 下载内容)
    if type(记录.get("run_id")) is not int or 记录["run_id"] != 运行["id"]:
        raise ValueError("验收记录与工作流运行编号不匹配")
    尝试 = 运行.get("run_attempt")
    if (type(尝试) is not int or 尝试 <= 0 or type(记录.get("run_attempt")) is not int
            or 记录["run_attempt"] != 尝试):
        raise ValueError("验收记录与工作流运行尝试不匹配")
    return 校验验收记录(记录, 候选提交)


def 读取验收工作流编号(接口, 截止=None):
    路径 = ".github/workflows/provider-acceptance.yml"
    if 截止 is None:
        截止 = time.monotonic() + 30
    状态, _, 工作流 = 接口.请求("/actions/workflows/provider-acceptance.yml", 超时=剩余时间(截止))
    if (状态 != 200 or not isinstance(工作流, dict) or 工作流.get("path") != 路径
            or 工作流.get("state") != "active" or type(工作流.get("id")) is not int
            or 工作流["id"] <= 0):
        raise ValueError("验收工作流缺失或不可用")
    return 工作流["id"]


def 获取并校验候选验收(接口, 令牌, 运行编号, 候选提交, 仓库编号):
    """Fetch through the authenticated API and verify the resulting artifact."""
    校验GitHub令牌(令牌)
    截止 = time.monotonic() + 30
    工作流编号 = 读取验收工作流编号(接口, 截止)
    运行, 产物 = 查询验收元数据(接口, 运行编号, 候选提交, 仓库编号, 工作流编号, 截止)
    内容 = 下载验收产物(令牌, 产物["id"], 剩余时间(截止))
    if 读取验收工作流编号(接口, 截止) != 工作流编号:
        raise ValueError("验收工作流已变化")
    状态, _, 复核 = 接口.请求(f"/actions/runs/{运行编号}", 超时=剩余时间(截止))
    if (状态 != 200 or not isinstance(复核, dict) or type(复核.get("id")) is not int
            or 复核["id"] != 运行编号 or type(复核.get("run_attempt")) is not int
            or 复核["run_attempt"] != 运行["run_attempt"]):
        raise ValueError("验收工作流运行已变化")
    状态, _, 复核产物 = 接口.请求(f"/actions/artifacts/{产物['id']}", 超时=剩余时间(截止))
    关键字段 = ("id", "name", "size_in_bytes", "digest", "expired", "workflow_run")
    if (状态 != 200 or not isinstance(复核产物, dict)
            or any(复核产物.get(字段) != 产物.get(字段) for 字段 in 关键字段)):
        raise ValueError("验收产物已变化或不可用")
    结果 = 校验候选验收(复核, 复核产物, 内容, 候选提交, 仓库编号, 工作流编号)
    剩余时间(截止)
    return 结果


def main(参数=None):
    from 发行渠道 import GitHub接口
    解析器 = argparse.ArgumentParser(description="校验候选提交的 Provider 验收证据")
    解析器.add_argument("run_id", type=int)
    解析器.add_argument("candidate_sha")
    选项 = 解析器.parse_args(参数)
    令牌 = os.environ.get("GH_TOKEN")
    校验GitHub令牌(令牌)
    结果 = 获取并校验候选验收(GitHub接口(令牌), 令牌, 选项.run_id, 选项.candidate_sha, 1475715305)
    print(f"Provider 验收状态：{结果}")


if __name__ == "__main__":
    main()
