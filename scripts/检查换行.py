"""校验 Git 索引、检出文件及自有发行文本的换行格式。"""

import os
from pathlib import Path
import subprocess
import sys

WINDOWS_SUFFIXES = {".cmd", ".bat", ".ps1", ".psm1", ".psd1"}


def 兼容脚本(名称):
    return Path(名称).suffix.lower() in WINDOWS_SUFFIXES


def 校验文本(名称, 内容, *, crlf=False):
    try:
        内容.decode("utf-8")
    except UnicodeDecodeError as 错误:
        raise ValueError(f"{名称}: 文本必须为 UTF-8") from 错误
    if b"\0" in 内容:
        raise ValueError(f"{名称}: 文本含 NUL 字节，请显式声明真正的二进制文件")
    剩余 = 内容.replace(b"\r\n", b"") if crlf else 内容
    if b"\r" in 剩余 or (crlf and b"\n" in 剩余):
        raise ValueError(f"{名称}: 必须使用 {'CRLF' if crlf else 'LF'}，不得混合换行")


def git(*参数, 输入=None):
    return subprocess.run(["git", *参数], input=输入, stdout=subprocess.PIPE, check=True).stdout


def 检查仓库():
    条目 = []
    for 记录 in git("ls-files", "--stage", "-z").split(b"\0"):
        if not 记录:
            continue
        元数据, 路径 = 记录.split(b"\t", 1)
        模式, sha, 阶段 = 元数据.split()
        if 阶段 != b"0":
            raise ValueError("存在未合并的索引条目")
        if 模式 in (b"100644", b"100755"):
            条目.append((路径, sha))
    属性 = git("check-attr", "--cached", "-z", "--stdin", "text", "eol",
               输入=b"".join(路径 + b"\0" for 路径, _ in 条目)).split(b"\0")
    属性字典 = {}
    for i in range(0, len(属性) - 1, 3):
        路径, 键, 值 = 属性[i:i + 3]
        属性字典.setdefault(路径, {})[键] = 值
    文本 = []
    for 路径, sha in 条目:
        名称 = os.fsdecode(路径)
        值 = 属性字典[路径]
        if 值[b"text"] == b"unset":
            continue
        预期 = b"crlf" if 兼容脚本(名称) else b"lf"
        if 值[b"text"] != b"set" or 值[b"eol"] != 预期:
            raise ValueError(f"{名称}: Git 文本或换行属性不符合规范")
        文本.append((名称, sha, 预期 == b"crlf"))
    # 批量直接读取索引 blob，不能以已被 Git 转换的工作树代替。
    数据 = git("cat-file", "--batch", 输入=b"".join(sha + b"\n" for _, sha, _ in 文本))
    偏移 = 0
    错误列表 = []
    for 名称, sha, crlf in 文本:
        末尾 = 数据.index(b"\n", 偏移)
        实际sha, 类型, 大小 = 数据[偏移:末尾].split()
        if 实际sha != sha or 类型 != b"blob":
            raise ValueError(f"{名称}: 索引 blob 不匹配")
        起点 = 末尾 + 1
        终点 = 起点 + int(大小)
        if 数据[终点:终点 + 1] != b"\n":
            raise ValueError(f"{名称}: 索引 blob 不完整")
        偏移 = 终点 + 1
        for 位置, 内容, 兼容 in (("索引", 数据[起点:终点], False),
                             ("工作树", Path(名称).read_bytes(), crlf)):
            try:
                校验文本(f"{位置} {名称}", 内容, crlf=兼容)
            except ValueError as 错误:
                错误列表.append(str(错误))
    if 错误列表:
        raise ValueError("\n".join(错误列表))
    print(f"已验证 {len(文本)} 个跟踪文本文件的索引与工作树换行")


if __name__ == "__main__":
    try:
        检查仓库()
    except (ValueError, OSError, subprocess.CalledProcessError) as 错误:
        print(错误, file=sys.stderr)
        sys.exit(1)
