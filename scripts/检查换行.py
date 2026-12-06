"""统一 Git 索引、工作树和自有发行文件的换行策略。"""

from contextlib import contextmanager
from itertools import batched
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
    未配对换行 = 内容.replace(b"\r\n", b"") if 兼容 else 内容
    if b"\r" in 未配对换行 or (兼容 and b"\n" in 未配对换行):
        raise ValueError(f"{名称}: 必须使用 {'CRLF' if 兼容 else 'LF'}，不得混合换行")


@contextmanager
def Git管道(仓库, *参数, 环境=None):
    with subprocess.Popen(["git", *参数], cwd=仓库, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, env=环境) as 进程:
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


def 属性查询配置(仓库):
    Git根 = subprocess.run(["git", "rev-parse", "--show-toplevel"], cwd=仓库,
                           stdout=subprocess.PIPE, check=True).stdout
    if not Path(os.fsdecode(Git根.rstrip(b"\r\n"))).samefile(仓库):
        raise ValueError("发行换行策略必须使用当前仓库的 Git 根目录")
    # --cached 仍受 info/attributes 影响；拒绝本地覆盖，并禁止系统/用户属性。
    本地属性 = subprocess.run(
        ["git", "rev-parse", "--path-format=absolute", "--git-path", "info/attributes"],
        cwd=仓库, stdout=subprocess.PIPE, check=True).stdout
    属性文件 = Path(os.fsdecode(本地属性.rstrip(b"\r\n")))
    if 属性文件.exists():
        本地规则 = 属性文件.read_bytes().removeprefix(b"\xef\xbb\xbf")
        if any(行 and not 行.startswith(b"#")
               for 行 in (原行.strip(b" \t\r") for 原行 in 本地规则.split(b"\n"))):
            raise ValueError("发行换行策略不允许本地 info/attributes 覆盖，请使用仓库 .gitattributes")
    环境 = {**os.environ, "GIT_ATTR_NOSYSTEM": "1"}
    参数 = ("-c", f"core.attributesFile={os.devnull}", "check-attr", "--cached", "-z", "--stdin", "text", "eol")
    return 参数, 环境


def 解释换行属性(名称, 属性):
    if 属性[b"text"] == b"unset":
        return None
    预期 = b"crlf" if 兼容脚本(名称) else b"lf"
    if 属性[b"text"] != b"set" or 属性[b"eol"] != 预期:
        raise ValueError(f"{名称}: Git 文本或换行属性不符合规范")
    return 预期 == b"crlf"


@contextmanager
def 查询换行策略(仓库):
    参数, 环境 = 属性查询配置(仓库)
    with Git管道(仓库, *参数, 环境=环境) as (输入, 输出):
        def 查询(名称):
            路径 = os.fsencode(名称)
            输入.write(路径 + b"\0")
            输入.flush()
            属性 = {}
            for 键 in (b"text", b"eol"):
                if 读取字段(输出) != 路径 or 读取字段(输出) != 键:
                    raise ValueError(f"{名称}: Git 属性响应不匹配")
                属性[键] = 读取字段(输出)
            return 解释换行属性(名称, 属性)
        yield 查询


def 批量查询换行策略(仓库, 路径列表, 参数, 环境):
    属性响应 = subprocess.run(
        ["git", *参数], cwd=仓库, env=环境, input=b"".join(路径 + b"\0" for 路径 in 路径列表),
        stdout=subprocess.PIPE, check=True).stdout.split(b"\0")
    if len(属性响应) != len(路径列表) * 6 + 1 or 属性响应[-1]:
        raise ValueError("Git 属性响应不完整")
    策略 = {}
    for 序号, 路径 in enumerate(路径列表):
        文本路径, 文本键, 文本值, 换行路径, 换行键, 换行值 = 属性响应[序号*6:序号*6+6]
        if 文本路径 != 路径 or 换行路径 != 路径 or 文本键 != b"text" or 换行键 != b"eol":
            raise ValueError("Git 属性响应不匹配")
        策略[路径] = 解释换行属性(os.fsdecode(路径), {b"text": 文本值, b"eol": 换行值})
    return 策略


def 检查仓库(仓库):
    索引 = subprocess.run(["git", "ls-files", "--stage", "-z"], cwd=仓库,
                          stdout=subprocess.PIPE, check=True).stdout
    条目 = []
    for 记录 in 索引.split(b"\0"):
        if not 记录:
            continue
        元数据, 路径 = 记录.split(b"\t", 1)
        模式, 摘要, 阶段 = 元数据.split()
        if 阶段 != b"0":
            raise ValueError("存在未合并的索引条目")
        if 模式 in (b"100644", b"100755"):
            条目.append((路径, 摘要))
    参数, 环境 = 属性查询配置(仓库)
    错误列表 = []
    数量 = 0
    with Git管道(仓库, "cat-file", "--batch") as (输入, 输出):
        for 批次 in batched(条目, 128):
            策略 = 批量查询换行策略(仓库, [路径 for 路径, _ in 批次], 参数, 环境)
            for 路径, 摘要 in 批次:
                名称 = os.fsdecode(路径)
                兼容 = 策略[路径]
                if 兼容 is None:
                    continue
                # 每次只读取一个索引对象，避免仓库总量决定峰值内存。
                输入.write(摘要 + b"\n")
                输入.flush()
                实际摘要, 对象类型, 对象大小 = 输出.readline().split()
                if 实际摘要 != 摘要 or 对象类型 != b"blob":
                    raise ValueError(f"{名称}: 索引 blob 不匹配")
                内容 = 输出.read(int(对象大小))
                if len(内容) != int(对象大小) or 输出.read(1) != b"\n":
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
    脚本列表 = [文件 for 文件 in 暂存目录.rglob("*")
                if not 文件.is_symlink() and 文件.is_file() and 兼容脚本(文件.name)]
    # 暂存目录不含 Windows 脚本类文件时无需 Git 元数据；否则须从 Git 检出目录打包。
    if not 脚本列表:
        return
    with 查询换行策略(仓库) as 查询:
        for 文件 in 脚本列表:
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
    # Windows CI 的重定向标准流可能使用旧代码页，明确输出 UTF-8。
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8", errors="backslashreplace")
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
