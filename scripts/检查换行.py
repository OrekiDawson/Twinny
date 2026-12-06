"""统一 Git 索引、工作树和自有发行文件的换行策略。"""

from contextlib import contextmanager
import os
from pathlib import Path
import subprocess
import sys

Windows脚本扩展名 = {".cmd", ".bat", ".ps1", ".psm1", ".psd1"}


def 兼容脚本(名称):
    return Path(名称).suffix.lower() in Windows脚本扩展名


def 校验文本(名称, 内容, *, 兼容=False):
    try:
        内容.decode("utf-8")
    except UnicodeDecodeError as 错误:
        raise ValueError(f"{名称}: 文本必须为 UTF-8") from 错误
    if b"\0" in 内容:
        raise ValueError(f"{名称}: 文本含 NUL 字节，请显式声明真正的二进制文件")
    剩余 = 内容.replace(b"\r\n", b"") if 兼容 else 内容
    if b"\r" in 剩余 or (兼容 and b"\n" in 剩余):
        raise ValueError(f"{名称}: 必须使用 {'CRLF' if 兼容 else 'LF'}，不得混合换行")


@contextmanager
def Git管道(仓库, *参数):
    with subprocess.Popen(["git", *参数], cwd=仓库, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE) as 进程:
        try:
            yield 进程.stdin, 进程.stdout
            进程.stdin.close()
            if 进程.wait() != 0:
                raise ValueError(f"Git {参数[0]} 执行失败")
        except BaseException:
            if 进程.poll() is None:
                进程.kill()
            raise


def 读取字段(输出):
    字节 = bytearray()
    while True:
        字符 = 输出.read(1)
        if 字符 == b"\0":
            return bytes(字节)
        if not 字符:
            raise ValueError("Git 属性响应不完整")
        字节.extend(字符)


@contextmanager
def 查询换行策略(仓库):
    # 使用真实索引的 .gitattributes，包括对子目录和生成文件路径的精确例外。
    with Git管道(仓库, "check-attr", "--cached", "-z", "--stdin", "text", "eol") as (输入, 输出):
        def 查询(名称):
            路径 = os.fsencode(名称)
            输入.write(路径 + b"\0")
            输入.flush()
            属性 = {}
            for 键 in (b"text", b"eol"):
                if 读取字段(输出) != 路径 or 读取字段(输出) != 键:
                    raise ValueError(f"{名称}: Git 属性响应不匹配")
                属性[键] = 读取字段(输出)
            if 属性[b"text"] == b"unset":
                return None
            预期 = b"crlf" if 兼容脚本(名称) else b"lf"
            if 属性[b"text"] != b"set" or 属性[b"eol"] != 预期:
                raise ValueError(f"{名称}: Git 文本或换行属性不符合规范")
            return 预期 == b"crlf"
        yield 查询


def 检查仓库(仓库):
    索引 = subprocess.run(["git", "ls-files", "--stage", "-z"], cwd=仓库,
                          stdout=subprocess.PIPE, check=True).stdout
    错误列表 = []
    数量 = 0
    with 查询换行策略(仓库) as 查询, Git管道(仓库, "cat-file", "--batch") as (输入, 输出):
        for 记录 in 索引.split(b"\0"):
            if not 记录:
                continue
            元数据, 路径 = 记录.split(b"\t", 1)
            模式, 摘要, 阶段 = 元数据.split()
            if 阶段 != b"0":
                raise ValueError("存在未合并的索引条目")
            if 模式 not in (b"100644", b"100755"):
                continue
            名称 = os.fsdecode(路径)
            兼容 = 查询(名称)
            if 兼容 is None:
                continue
            # 每次只读取一个索引对象，避免仓库总量决定峰值内存。
            输入.write(摘要 + b"\n")
            输入.flush()
            实际摘要, 类型, 大小 = 输出.readline().split()
            if 实际摘要 != 摘要 or 类型 != b"blob":
                raise ValueError(f"{名称}: 索引 blob 不匹配")
            内容 = 输出.read(int(大小))
            if len(内容) != int(大小) or 输出.read(1) != b"\n":
                raise ValueError(f"{名称}: 索引 blob 不完整")
            try:
                校验文本(f"索引 {名称}", 内容)
            except ValueError as 错误:
                错误列表.append(str(错误))
            del 内容
            try:
                校验文本(f"工作树 {名称}", (仓库 / 名称).read_bytes(), 兼容=兼容)
            except ValueError as 错误:
                错误列表.append(str(错误))
            数量 += 1
    if 错误列表:
        raise ValueError("\n".join(错误列表))
    print(f"已验证 {数量} 个跟踪文本文件的索引与工作树换行")


def 准备发行(仓库, 暂存目录):
    with 查询换行策略(仓库) as 查询:
        for 文件 in 暂存目录.rglob("*"):
            if 文件.is_symlink() or not 文件.is_file() or not 兼容脚本(文件.name):
                continue
            名称 = 文件.relative_to(暂存目录).as_posix()
            if 查询(名称) is None:
                continue
            原始 = 文件.read_bytes()
            # 只接受统一 LF 或 CRLF，保留编码和其他字节；不修复混合换行。
            校验文本(名称, 原始, 兼容=b"\r\n" in 原始)
            转换后 = 原始.replace(b"\r\n", b"\n").replace(b"\n", b"\r\n")
            if 原始 != 转换后:
                文件.write_bytes(转换后)


if __name__ == "__main__":
    try:
        仓库 = Path.cwd()
        if len(sys.argv) == 1:
            检查仓库(仓库)
        elif len(sys.argv) == 3 and sys.argv[1] == "--prepare-release":
            准备发行(仓库, Path(sys.argv[2]))
        else:
            raise ValueError("用法：检查换行.py [--prepare-release 暂存目录]")
    except (ValueError, OSError, subprocess.CalledProcessError) as 错误:
        print(错误, file=sys.stderr)
        sys.exit(1)
