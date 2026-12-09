"""检查 Rust 迁移与旧后端边界，遇到无法核验的情况拒绝通过。"""

import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import unicodedata

ROOT = Path(__file__).resolve().parent.parent
MAX_GIT_OUTPUT = 16 * 1024 * 1024
SOURCE = re.compile(r"\.(?:[cm]?[jt]sx?|pyw?|sh|bash|zsh|fish|ksh|ps(?:1|d1|m1)|cmd|bat|kt|kts|java|scala|groovy|go|c|cc|cpp|cxx|h|hpp|cs|fs|fsx|rb|php|pl|lua|swift|m|mm|dart|zig|nim|r|jl|exs?|erl|hrl|clj[sc]?|lisp|vue|svelte|html|wasm)$", re.I)
BACKEND = re.compile(rb"\.(?:[cm]?[jt]s|[jt]sx)$", re.I)
TEST = re.compile(rb"(?:^|/)(?:__tests__|tests|fixtures)(?:/|$)|\.(?:test|spec)\.(?:[cm]?[jt]s|[jt]sx)$", re.I)
HASH = re.compile(r"[a-f0-9]{64}\Z")
OID = re.compile(r"(?:[a-f0-9]{40}|[a-f0-9]{64})\Z")
行终止符模式 = re.compile(r"[\r\n\u2028\u2029]")
导入候选模式 = re.compile(r"(?=from|import|require|\.require)")
码点数字模式 = re.compile(r"0*([1-9a-fA-F][0-9a-fA-F]*)?")
除法右操作数模式 = re.compile(r"[ \t]*[A-Za-z_$][\w$]*[ \t]*;", re.ASCII)
RESOURCES = {
    ".gitignore": "7fd3c3182f6c45fcf8b00917be3298b8ec35ed3e8dbc4f743a8daf58c8e6755a",
    ".python-version": "4f4c88910b6d485ae689143880e5e81b595a48a51ecb391b2f14feaec106d180",
    "LICENSE": "d708fac2c71873b82795fa5f5bfc9d5c28ee4534d11f3a7a245fcb65022d9935",
}


def git(root, *args, env=None):
    with subprocess.Popen(["git", *args], cwd=root, env=env, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as process:
        output = process.stdout.read(MAX_GIT_OUTPUT + 1)
        if len(output) > MAX_GIT_OUTPUT:
            process.kill()
            process.wait()
            raise ValueError("Git output exceeds scan budget")
        if process.wait():
            raise ValueError("Git command failed")
        return output


def 显示单行值(value):
    if isinstance(value, bytes):
        value = value.decode("utf-8", "surrogateescape")
    return json.dumps(str(value), ensure_ascii=True)


def 路径安全(value):
    return (isinstance(value, str) and bool(value)
            and not re.search(r"[\\:\x00-\x1f\x7f*?]", value)
            and all(part not in ("", ".", "..") for part in value.split("/")))


def 是旧后端源码(path):
    return path.startswith(b"src/") and BACKEND.search(path) and not TEST.search(path)


def 解析JSON(content):
    def 拒绝非标准常量(value):
        raise ValueError("invalid JSON constant")
    if isinstance(content, bytes):
        content = content.decode("utf-8")
    return json.loads(content, parse_constant=拒绝非标准常量)


def 读取JSON(path):
    return 解析JSON(path.read_text(encoding="utf-8"))


def 是JS标识符组成字符(字符):
    # 反斜杠是标识符转义前缀，边界检查时保守视为组成字符。
    return 字符 in "$_\u200c\u200d\\\u00b7\u0387\u1369\u136a\u136b\u136c\u136d\u136e\u136f\u1370\u1371\u19da\u1885\u1886\u2118\u212e\u309b\u309c" or unicodedata.category(字符) in (
        "Lu", "Ll", "Lt", "Lm", "Lo", "Nl", "Mn", "Mc", "Nd", "Pc"
    )


def 匹配退役说明符(源码, 起点, 说明符):
    引号 = 源码[起点]
    # JavaScript 按 UTF-16 码元比较；surrogatepass 允许代理对分开编码。
    目标 = 说明符.encode("utf-16-le", "surrogatepass")
    已读 = bytearray()
    位置 = 起点 + 1
    while 位置 < len(源码):
        字符 = 源码[位置]
        if 字符 == 引号:
            return 已读 == 目标
        if 引号 == "`" and 源码.startswith("${", 位置):
            return False
        if 字符 in "\r\n":
            if 引号 != "`":
                return False
            if 字符 == "\r":
                if 位置 + 1 < len(源码) and 源码[位置 + 1] == "\n":
                    位置 += 1
                字符 = "\n"
        位置 += 1
        if 字符 == "\\":
            if 位置 >= len(源码):
                return False
            字符 = 源码[位置]
            位置 += 1
            if 字符 in "\r\n\u2028\u2029":
                if 字符 == "\r" and 位置 < len(源码) and 源码[位置] == "\n":
                    位置 += 1
                continue
            if 字符 in "xu":
                if 字符 == "u" and 位置 < len(源码) and 源码[位置] == "{":
                    起始 = 位置 + 1
                    匹配 = 码点数字模式.match(源码, 起始)
                    结束 = 匹配.end()
                    if 结束 == 起始 or 结束 == len(源码) or 源码[结束] != "}":
                        return False
                    有效起始, 有效结束 = 匹配.span(1)
                    if 有效结束 - 有效起始 > 6:
                        return False
                    数字 = 源码[有效起始:有效结束] if 有效起始 >= 0 else "0"
                    if int(数字, 16) > 0x10ffff:
                        return False
                    位置 = 结束 + 1
                else:
                    长度 = 2 if 字符 == "x" else 4
                    数字 = 源码[位置:位置 + 长度]
                    if len(数字) != 长度 or not re.fullmatch(r"[0-9a-fA-F]+", 数字):
                        return False
                    位置 += 长度
                字符 = chr(int(数字, 16))
            elif 字符 in "01234567":
                数字 = 字符
                限制 = 3 if 字符 in "0123" else 2
                while len(数字) < 限制 and 位置 < len(源码) and 源码[位置] in "01234567":
                    数字 += 源码[位置]
                    位置 += 1
                字符 = chr(int(数字, 8))
            else:
                字符 = {"b": "\b", "f": "\f", "n": "\n", "r": "\r", "t": "\t", "v": "\v"}.get(字符, 字符)
        编码 = 字符.encode("utf-16-le", "surrogatepass")
        if 已读 == 目标:
            return 字符 == "/"
        已读.extend(编码)
        if not 目标.startswith(已读):
            return False
    return False


def 明确的字符串范围(源码):
    # 遇到可能为正则、除法或 JSX 的歧义时停止排除，避免隐藏真实导入。
    位置 = 0
    插值花括号深度栈 = []
    模板原文起点 = None
    if 源码.startswith("#!"):
        结束 = 行终止符模式.search(源码, 2)
        位置 = 结束.start() if 结束 else len(源码)
        yield (0, 位置)
    while 位置 < len(源码):
        字符 = 源码[位置]
        if 模板原文起点 is not None:
            if 字符 == "\\":
                位置 += 2
            elif 字符 == "`":
                位置 += 1
                yield (模板原文起点, 位置)
                模板原文起点 = None
            elif 源码.startswith("${", 位置):
                yield (模板原文起点, 位置 + 2)
                插值花括号深度栈.append(0)
                模板原文起点 = None
                位置 += 2
            else:
                位置 += 1
            continue
        if 插值花括号深度栈 and 字符 == "{":
            插值花括号深度栈[-1] += 1
            位置 += 1
            continue
        if 插值花括号深度栈 and 字符 == "}":
            if 插值花括号深度栈[-1]:
                插值花括号深度栈[-1] -= 1
            else:
                插值花括号深度栈.pop()
                模板原文起点 = 位置
            位置 += 1
            continue
        # 传统脚本中 --> 仅在同一行前面没有非空白字符时是单行注释。
        if 源码.startswith("-->", 位置):
            行首 = 位置 - 1
            while 行首 >= 0 and 源码[行首] in "\u0009\u000b\u000c\u0020\u00a0\u1680\u2000\u2001\u2002\u2003\u2004\u2005\u2006\u2007\u2008\u2009\u200a\u202f\u205f\u3000\ufeff":
                行首 -= 1
            if 行首 < 0 or 源码[行首] in "\r\n\u2028\u2029":
                结束 = 行终止符模式.search(源码, 位置 + 3)
                yield (位置, 结束.start() if 结束 else len(源码))
                if 结束 is None:
                    break
                位置 = 结束.start()
                continue
        if 字符 == "<":
            左侧 = 位置 - 1
            while 左侧 >= 0 and 源码[左侧] in " \t":
                左侧 -= 1
            数字末尾 = 左侧
            while 左侧 >= 0 and 源码[左侧] in "0123456789":
                左侧 -= 1
            右侧 = 位置 + 1
            if 右侧 < len(源码) and 源码[右侧] == "=":
                右侧 += 1
            while 右侧 < len(源码) and 源码[右侧] in " \t":
                右侧 += 1
            if (左侧 < 数字末尾 and (左侧 < 0 or not 是JS标识符组成字符(源码[左侧]) and 源码[左侧] != ".")
                    and 右侧 < len(源码) and (源码[右侧] in "0123456789_$" or "a" <= 源码[右侧] <= "z" or "A" <= 源码[右侧] <= "Z")):
                位置 += 1
                continue
            # 局部启发式：排除关键字后的 JSX，不代表已解析完整表达式。
            区间起点 = max(0, 位置 - 512)
            条件 = re.search(r"(?<![\w$])if[ \t]*\([ \t]*([A-Za-z_$][\w$]*)[ \t]*\Z", 源码[区间起点:位置], re.ASCII)
            if (条件 and (区间起点 + 条件.start() == 0
                        or not 是JS标识符组成字符(源码[区间起点 + 条件.start() - 1]))
                    and 条件.group(1) not in ("await", "yield", "return", "throw", "new", "typeof", "void", "delete")
                    and re.match(r"[A-Za-z_$][\w$]*[ \t]*\)", 源码[右侧:右侧 + 512], re.ASCII)):
                位置 += 1
                continue
            加法条件 = re.search(r"(?<![\w$])if[ \t]*\([ \t]*([A-Za-z_$][\w$]*)[ \t]*\+[ \t]*([A-Za-z_$][\w$]*)[ \t]*\Z", 源码[区间起点:位置], re.ASCII)
            右操作数 = re.match(r"([A-Za-z_$][\w$]*)[ \t]*\)", 源码[右侧:右侧 + 512], re.ASCII)
            比较启发式排除词 = ("await", "yield", "return", "throw", "new", "typeof", "void", "delete")
            if (加法条件 and 右操作数
                    and (区间起点 + 加法条件.start() == 0
                         or not 是JS标识符组成字符(源码[区间起点 + 加法条件.start() - 1]))
                    and all(名称 not in 比较启发式排除词 for 名称 in (*加法条件.groups(), 右操作数.group(1)))):
                位置 += 1
                continue
            初始化 = re.search(r"(?<![\w$])(?:const|let|var)[ \t]+[A-Za-z_$][\w$]*[ \t]*=[ \t]*[A-Za-z_$][\w$]*[ \t]*\Z", 源码[区间起点:位置], re.ASCII)
            if (初始化 and (区间起点 + 初始化.start() == 0
                        or not 是JS标识符组成字符(源码[区间起点 + 初始化.start() - 1]))
                    and 右侧 < len(源码) and (源码[右侧] in "0123456789_$" or "a" <= 源码[右侧] <= "z" or "A" <= 源码[右侧] <= "Z")):
                左操作数 = re.search(r"[A-Za-z_$][\w$]*[ \t]*\Z", 初始化.group(), re.ASCII).group().strip()
                if 左操作数 not in ("return", "yield", "await", "throw", "new", "typeof", "void", "delete"):
                    位置 += 1
                    continue
            break
        if 字符 == "`":
            模板原文起点 = 位置
            位置 += 1
            continue
        if 字符 == "/":
            if 源码.startswith("//", 位置):
                开始 = 位置
                结束 = 行终止符模式.search(源码, 位置 + 2)
                if 结束 is None:
                    yield (开始, len(源码))
                    break
                yield (开始, 结束.start())
                位置 = 结束.start()
                continue
            if 源码.startswith("/*", 位置):
                开始 = 位置
                结束 = 源码.find("*/", 位置 + 2)
                if 结束 < 0:
                    yield (开始, len(源码))
                    break
                位置 = 结束 + 2
                yield (开始, 位置)
                continue
            # 数字两侧的局部检查不验证完整表达式；其余斜杠保持保守处理。
            左侧 = 位置 - 1
            while 左侧 >= 0 and 源码[左侧] in " \t":
                左侧 -= 1
            数字末尾 = 左侧
            while 左侧 >= 0 and 源码[左侧] in "0123456789":
                左侧 -= 1
            右侧 = 位置 + 1
            while 右侧 < len(源码) and 源码[右侧] in " \t":
                右侧 += 1
            if (左侧 < 数字末尾 and (左侧 < 0 or not 是JS标识符组成字符(源码[左侧]) and 源码[左侧] != ".")
                    and 右侧 < len(源码) and 源码[右侧] in "0123456789"):
                位置 += 1
                continue
            # 只识别完整的简单声明，其他正则与除法歧义仍停止排除。
            区间起点 = max(0, 位置 - 512)
            声明 = re.search(r"(?:\A|[;{])[ \t\r\n]*(?:const|let|var)[ \t]+[A-Za-z_$][\w$]*[ \t]*=[ \t]*([A-Za-z_$][\w$]*)[ \t]*\Z", 源码[区间起点:位置], re.ASCII)
            if (声明 and (区间起点 == 0 or 声明.start() > 0 or 源码[区间起点] in ";{")
                    and 声明.group(1) not in ("await", "yield", "return", "throw", "new", "typeof", "void", "delete")
                    and 除法右操作数模式.match(源码, 位置 + 1)):
                位置 += 1
                continue
            break
        if 字符 in "\"'":
            开始 = 位置
            位置 += 1
            while 位置 < len(源码):
                if 源码[位置] == "\\":
                    位置 += 2
                elif 源码[位置] == 字符:
                    位置 += 1
                    yield (开始, 位置)
                    break
                elif 源码[位置] in "\r\n":
                    return
                else:
                    位置 += 1
            else:
                break
            continue
        位置 += 1


def 检查迁移守卫(root=ROOT):
    try:
        manifest = 读取JSON(root / ".github/rust-migration-guard.json")
    except (OSError, ValueError, UnicodeError):
        return ["Invalid migration manifest"]
    try:
        package = 读取JSON(root / "package.json")
    except (OSError, ValueError, UnicodeError):
        return ["Invalid package.json"]
    if not isinstance(manifest, dict) or type(manifest.get("schemaVersion")) not in (int, float) or manifest["schemaVersion"] != 1 or not isinstance(manifest.get("retiredModules"), list):
        return ["Migration manifest must have schemaVersion 1 and a retiredModules array"]
    errors, ids = [], set()
    try:
        退役导入规则 = []
        for module in manifest["retiredModules"]:
            if not isinstance(module, dict):
                errors.append("Each retired module must be an object")
                continue
            ident = module.get("id")
            if not isinstance(ident, str) or not re.fullmatch(r"[a-z0-9]+(?:-[a-z0-9]+)*", ident) or ident in ids:
                errors.append("Invalid or duplicate retired module id: " + 显示单行值(ident))
                continue
            ids.add(ident)
            if not isinstance(module.get("rustEntrypoint"), str) or not module["rustEntrypoint"].strip():
                errors.append(f"{ident}: rustEntrypoint is required")
            fields = ("legacyPaths", "forbiddenImports", "forbiddenDependencies", "forbiddenPackageEntries")
            invalid = False
            for field in fields:
                if not isinstance(module.get(field), list) or any(not isinstance(v, str) or not v.strip() for v in module[field]):
                    errors.append(f"{ident}: {field} must be an array of non-empty strings")
                    invalid = True
            if invalid:
                continue
            for legacy in module["legacyPaths"]:
                if os.path.isabs(legacy) or re.match(r"^[A-Za-z]:", legacy) or ".." in re.split(r"[\\/]", legacy):
                    errors.append(f"{ident}: unsafe legacy path {显示单行值(legacy)}")
                else:
                    try:
                        (root / legacy).lstat()
                    except FileNotFoundError:
                        continue
                    errors.append(f"{ident}: retired source path still exists: {显示单行值(legacy)}")
            空白与注释模式 = r"(?:(?>[\u0009-\u000d\u0020\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000\ufeff]+)|(?>/\*[\s\S]*?\*/)|(?>//[^\r\n\u2028\u2029]*))*"
            for specifier in module["forbiddenImports"]:
                退役导入规则.append((ident, specifier))
            for dependency in module["forbiddenDependencies"]:
                if any(isinstance(package.get(section), dict) and package[section].get(dependency) for section in ("dependencies", "optionalDependencies", "peerDependencies")):
                    errors.append(f"{ident}: retired production dependency remains: {显示单行值(dependency)}")
            for pointer in module["forbiddenPackageEntries"]:
                if not pointer.startswith("/") or len(pointer) < 2 or any(not s or re.search(r"~(?![01])", s) for s in pointer[1:].split("/")):
                    errors.append(f"{ident}: invalid package entry JSON pointer {显示单行值(pointer)}")
                    continue
                value = package
                for segment in pointer[1:].split("/"):
                    segment = segment.replace("~1", "/").replace("~0", "~")
                    if isinstance(value, dict) and segment in value:
                        value = value[segment]
                    elif isinstance(value, list) and segment.isdigit() and int(segment) < len(value):
                        value = value[int(segment)]
                    else:
                        break
                else:
                    errors.append(f"{ident}: retired package entry remains: {显示单行值(pointer)}")
        if 退役导入规则:
            退役导入模式 = re.compile(r"(?:from" + 空白与注释模式 + r"|import" + 空白与注释模式 + r"(?:\(" + 空白与注释模式 + r")?|require" + 空白与注释模式 + r"\(" + 空白与注释模式 + r"|\.require" + 空白与注释模式 + r"\(" + 空白与注释模式 + r")[\"'`]")
            source_root = root / "src"
            try:
                源码根路径模式 = source_root.stat().st_mode
            except FileNotFoundError:
                try:
                    source_root.lstat()
                except FileNotFoundError:
                    return errors
                raise ValueError("source root is a dangling symlink")
            if not stat.S_ISDIR(源码根路径模式):
                raise ValueError("source root is not a directory")
            待扫描目录 = [source_root]
            while 待扫描目录:
                with os.scandir(待扫描目录.pop()) as 目录项:
                    for 项 in 目录项:
                        if 项.is_dir(follow_symlinks=False):
                            待扫描目录.append(Path(项.path))
                        elif re.search(r"\.(?:[cm]?[jt]sx?)$", 项.name, re.I | re.ASCII) and not 项.name.endswith(".d.ts"):
                            源文件路径 = Path(项.path)
                            filename = 源文件路径.relative_to(root).as_posix()
                            content = 源文件路径.read_text(encoding="utf-8", errors="replace")
                            字符串范围 = None
                            当前范围 = None
                            尚未命中 = set(range(len(退役导入规则)))
                            for 候选 in 导入候选模式.finditer(content):
                                if 字符串范围 is None:
                                    字符串范围 = iter(明确的字符串范围(content))
                                    当前范围 = next(字符串范围, None)
                                起点 = 候选.start()
                                while 当前范围 is not None and 当前范围[1] <= 起点:
                                    当前范围 = next(字符串范围, None)
                                if 当前范围 is not None and 当前范围[0] < 起点 < 当前范围[1]:
                                    continue
                                if content[起点] != "." and 起点 and 是JS标识符组成字符(content[起点 - 1]):
                                    continue
                                匹配 = 退役导入模式.match(content, 起点)
                                if 匹配:
                                    for 索引 in tuple(尚未命中):
                                        if 匹配退役说明符(content, 匹配.end() - 1, 退役导入规则[索引][1]):
                                            尚未命中.remove(索引)
                                if not 尚未命中:
                                    break
                            for 索引, (退役模块标识, 导入说明符) in enumerate(退役导入规则):
                                if 索引 not in 尚未命中:
                                    errors.append(f"{退役模块标识}: retired import {显示单行值(导入说明符)} found in {显示单行值(filename)}")
    except (OSError, ValueError, UnicodeError, TypeError):
        errors.append("Unable to inspect migration manifest or sources")
    return errors


def 读取快照属性(root, file):
    def 读取Git路径(name):
        result = git(root, "rev-parse", "--git-path", name).decode("utf-8").strip()
        return str((root / result).resolve())

    index, objects = 读取Git路径("index"), 读取Git路径("objects")
    object_format = git(root, "rev-parse", "--show-object-format=storage").decode("ascii").strip()
    shared = git(root, "rev-parse", "--shared-index-path").decode("utf-8").strip()
    with tempfile.TemporaryDirectory(prefix="twinny-git-attributes-") as temporary:
        env = {k: v for k, v in os.environ.items() if not k.upper().startswith("GIT_")}
        env.update(GIT_ATTR_NOSYSTEM="1", GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=str(Path(temporary) / "no-global-config"),
                   GIT_INDEX_FILE=index, GIT_OBJECT_DIRECTORY=objects, GIT_TEMPLATE_DIR="")
        if "GIT_ALTERNATE_OBJECT_DIRECTORIES" in os.environ:
            env["GIT_ALTERNATE_OBJECT_DIRECTORIES"] = os.environ["GIT_ALTERNATE_OBJECT_DIRECTORIES"]
        git(root, "init", "--bare", "--template=", "--object-format=" + object_format, "-q", temporary, env=env)
        if shared:
            shutil.copyfile(读取Git路径(Path(shared).name), str(Path(temporary) / Path(shared).name))
        parts = git(root, "--git-dir", temporary, "--work-tree", str(root), "-c", "core.attributesFile=", "check-attr", "--cached", "-z", "text", "--", file, env=env).split(b"\0")
        if len(parts) != 4 or parts[1] != b"text":
            raise ValueError("invalid Git attribute output")
        return parts[2]


def 计算资源摘要(path, kind):
    digest = hashlib.sha256()
    pending = b""
    with path.open("rb") as stream:
        while chunk := stream.read(65536):
            if kind == "text":
                chunk = pending + chunk
                pending = b"\r" if chunk.endswith(b"\r") else b""
                if pending:
                    chunk = chunk[:-1]
                chunk = chunk.replace(b"\r\n", b"\n")
            digest.update(chunk)
        digest.update(pending)
    return digest.hexdigest()


def 检查语言边界(root=ROOT, tracked_files=None):
    try:
        policy = 读取JSON(root / ".github/rust-language-boundary.policy")
        if tracked_files is None:
            raw = git(root, "ls-files", "-z")
            if raw and not raw.endswith(b"\0"):
                raise ValueError("incomplete Git file list")
            tracked_files = [os.fsdecode(p) for p in raw.split(b"\0") if p]
    except (OSError, ValueError, UnicodeError):
        return ["无法读取 Rust 语言边界或 Git 文件清单"]
    if (not isinstance(policy, dict) or type(policy.get("schemaVersion")) not in (int, float) or policy["schemaVersion"] != 1
            or not isinstance(policy.get("frozenLegacy"), dict) or not isinstance(policy.get("allowedFiles"), dict)
            or not isinstance(policy.get("nonCodeResources", {}), dict)):
        return ["Rust 语言边界必须包含 schemaVersion 1、frozenLegacy 和 allowedFiles 对象"]
    files = set(tracked_files)
    errors = []
    frozen, allowed, resources = policy["frozenLegacy"], policy["allowedFiles"], policy.get("nonCodeResources", {})
    for file, digest in frozen.items():
        if not 路径安全(file) or not file.startswith("src/") or not SOURCE.search(file) or not isinstance(digest, str) or not HASH.fullmatch(digest):
            errors.append("无效的存量冻结项：" + 显示单行值(file))
        elif file not in files:
            errors.append("冻结项已删除，请同步移除登记：" + 显示单行值(file))
        if file in allowed:
            errors.append("重复分类：" + 显示单行值(file))
    for file, purpose in allowed.items():
        if not 路径安全(file) or not isinstance(purpose, str) or not purpose.strip():
            errors.append("无效的非 Rust 例外项：" + 显示单行值(file))
        elif file not in files:
            errors.append("例外文件已删除，请同步移除登记：" + 显示单行值(file))
    for file, entry in resources.items():
        if (not 路径安全(file) or PurePosixPath(file).suffix or not isinstance(entry, dict)
                or not isinstance(entry.get("purpose"), str) or not entry["purpose"].strip()
                or entry.get("kind") not in ("text", "binary") or not isinstance(entry.get("sha256"), str)
                or not HASH.fullmatch(entry["sha256"])):
            errors.append("无效的非代码资源项：" + 显示单行值(file))
        elif file not in files:
            errors.append("资源文件已删除，请同步移除登记：" + 显示单行值(file))
        if file in allowed or file in frozen:
            errors.append("重复分类：" + 显示单行值(file))
    for file in files:
        if not 路径安全(file):
            errors.append("无效 Git 文件路径：" + 显示单行值(file))
            continue
        absolute = root / file
        extensionless = not PurePosixPath(file).suffix
        try:
            source = bool(SOURCE.search(file)) or extensionless
            if extensionless and (file in RESOURCES or file in resources):
                if not stat.S_ISREG(absolute.lstat().st_mode):
                    errors.append("非代码资源必须是普通文件：" + 显示单行值(file))
                    continue
                with absolute.open("rb") as stream:
                    source = stream.read(2) == b"#!"
                if not source:
                    entry = resources.get(file, {})
                    kind = entry.get("kind", "text") if isinstance(entry, dict) else "text"
                    if kind == "binary" and 读取快照属性(root, file) != b"unset":
                        errors.append("二进制资源须在 Git 属性中禁用换行转换：" + 显示单行值(file))
                    if 计算资源摘要(absolute, kind) != (entry.get("sha256") if file in resources and isinstance(entry, dict) else RESOURCES.get(file)):
                        errors.append("非代码资源内容已修改，请重新审核登记：" + 显示单行值(file))
            if not source:
                continue
            if not stat.S_ISREG(absolute.lstat().st_mode):
                errors.append("非 Rust 源文件必须是普通文件：" + 显示单行值(file))
            elif file in allowed:
                continue
            elif file not in frozen:
                errors.append("未用 Rust 违规：" + 显示单行值(file) + "（新增非 Rust 代码未登记合法职责）")
            else:
                content = absolute.read_bytes().decode("utf-8", "replace").replace("\r\n", "\n").encode("utf-8")
                if hashlib.sha256(content).hexdigest() != frozen[file]:
                    errors.append("未用 Rust 违规：" + 显示单行值(file) + "（冻结的旧实现已修改；请迁移至 Rust）")
        except (OSError, ValueError, UnicodeError):
            errors.append("无法检查 " + 显示单行值(file))
    return errors


def 解析提交(root, ref):
    return git(root, "rev-parse", "--verify", "--end-of-options", ref + "^{commit}").decode("ascii").strip()


def 读取旧后端快照(root, ref):
    commit = 解析提交(root, ref)
    raw = git(root, "ls-tree", "-r", "-l", "-z", commit, "--", "src")
    if raw and not raw.endswith(b"\0"):
        raise ValueError("incomplete Git tree")
    files = {}
    for record in raw.split(b"\0"):
        if not record:
            continue
        header, separator, path = record.partition(b"\t")
        if not separator:
            raise ValueError("invalid Git tree record")
        if not 是旧后端源码(path):
            continue
        fields = header.split()
        if len(fields) != 4 or fields[1] != b"blob" or not fields[3].isdigit():
            raise ValueError("cannot count backend source " + 显示单行值(path))
        files[path] = (fields[2].decode("ascii"), int(fields[3]))
    return commit, files


def 读取增长例外(root, commit):
    policy = 解析JSON(git(root, "show", commit + ":.github/rust-language-boundary.policy"))
    if not isinstance(policy, dict) or not isinstance(policy.get("approvedBackendGrowth", []), list):
        raise ValueError("旧 Node 后端增长例外须为数组")
    return policy.get("approvedBackendGrowth", [])


def 增长例外键(entry):
    例外键字段值 = [entry.get(key) for key in ("path", "before", "after", "issue", "reason")]
    议题编号 = 例外键字段值[3]
    if type(议题编号) in (int, float) and 0 < 议题编号 <= 9007199254740991 and 议题编号 == int(议题编号):
        例外键字段值[3] = int(议题编号)
    return json.dumps(例外键字段值, ensure_ascii=True, separators=(",", ":"))


def 比较旧后端快照(root, old, new, report=lambda _: None):
    try:
        entries = 读取增长例外(root, new[0])
        previous = {增长例外键(entry) for entry in 读取增长例外(root, old[0]) if isinstance(entry, dict)}
        seen = set()
        for entry in entries:
            if not isinstance(entry, dict):
                raise ValueError("无效的旧 Node 后端增长例外")
            path, before, after = entry.get("path"), entry.get("before"), entry.get("after")
            issue, reason = entry.get("issue"), entry.get("reason")
            if (not 路径安全(path) or not 是旧后端源码(path.encode("utf-8", "surrogateescape")) or path in seen or "before" not in entry
                    or (before is not None and (not isinstance(before, str) or not OID.fullmatch(before)))
                    or not isinstance(after, str) or not OID.fullmatch(after)
                    or type(issue) not in (int, float) or not (0 < issue <= 9007199254740991) or issue != int(issue)
                    or not isinstance(reason, str) or not reason.strip()):
                raise ValueError("无效的旧 Node 后端增长例外")
            seen.add(path)
        fresh = [entry for entry in entries if 增长例外键(entry) not in previous]
        net = approved = 0
        growth = []
        for path in sorted(old[1].keys() | new[1].keys()):
            old_file, new_file = old[1].get(path), new[1].get(path)
            delta = (new_file[1] if new_file else 0) - (old_file[1] if old_file else 0)
            net += delta
            if delta > 0:
                matching = next((entry for entry in fresh if entry["path"].encode("utf-8", "surrogateescape") == path
                                 and entry["before"] == (old_file[0] if old_file else None)
                                 and entry["after"] == new_file[0]), None)
                if matching:
                    approved += delta
                growth.append(显示单行值(path) + f" +{delta} B" + (f"（登记例外 #{matching['issue']}，须核实作者授权）" if matching else ""))
        report(f"旧 Node 生产后端净变化：{net:+d} B（已登记例外 {approved} B）")
        for line in growth:
            report(line)
        if net > approved:
            return [f"未用 Rust 违规：旧 Node 生产后端净增长 {net} B（已登记例外 {approved} B）。请在同一 PR 移除被接管的旧实现；必要阻断修复须经作者授权并登记精确变更。", *growth]
        return []
    except (OSError, ValueError, UnicodeError, TypeError, KeyError):
        return ["无法核验旧 Node 后端增长：例外清单或 Git 对象无效"]


def 检查旧后端增长(root, base, head="HEAD", report=lambda _: None):
    try:
        return 比较旧后端快照(root, 读取旧后端快照(root, base), 读取旧后端快照(root, head), report)
    except (OSError, ValueError, UnicodeError):
        return ["无法核验旧 Node 后端增长：Git 提交或对象无效"]


def 检查旧后端提交范围(root, base, head="HEAD", report=lambda _: None):
    try:
        base_commit, head_commit = 解析提交(root, base), 解析提交(root, head)
        commits = git(root, "rev-list", "--first-parent", "--reverse", base_commit + ".." + head_commit).decode("ascii").splitlines()
        errors = []
        previous = None
        expected_parent = base_commit
        for commit in commits:
            try:
                parent = 解析提交(root, commit + "^1")
                report(f"核验主干边界：{parent}..{commit}")
                if parent != expected_parent:
                    errors.append(f"无法核验旧 Node 后端主干边界：提交 {commit} 的第一父链不连续")
                old = None
                try:
                    old = previous if previous and previous[0] == parent else 读取旧后端快照(root, parent)
                except (OSError, ValueError, UnicodeError):
                    errors.append(f"无法核验旧 Node 后端主干父提交 {parent}")
                current = None
                try:
                    current = 读取旧后端快照(root, commit)
                    previous = current
                except (OSError, ValueError, UnicodeError):
                    previous = None
                    errors.append(f"无法核验旧 Node 后端主干提交 {commit}")
                if old and current:
                    errors.extend(比较旧后端快照(root, old, current, report))
            except (OSError, ValueError, UnicodeError):
                previous = None
                errors.append(f"无法核验旧 Node 后端主干边界 {commit}")
            expected_parent = commit
        if (commits[-1] if commits else base_commit) != head_commit:
            errors.append(f"无法核验旧 Node 后端主干边界：范围未到达请求头 {head_commit}")
        return errors
    except (OSError, ValueError, UnicodeError):
        return ["无法核验旧 Node 后端主干边界：Git 提交或对象无效"]


class GuardArgumentParser(argparse.ArgumentParser):
    def error(self, message):
        raise ValueError(message)


def main(argv=None):
    parser = GuardArgumentParser(add_help=False, allow_abbrev=False)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--backend-base")
    mode.add_argument("--backend-range")
    parser.add_argument("--backend-head")
    try:
        args = parser.parse_args(argv)
        if any(value == "" for value in (args.backend_base, args.backend_range, args.backend_head)):
            raise ValueError("empty argument")
    except ValueError:
        print("无效的迁移检查参数", file=sys.stderr)
        return 1
    errors = 检查迁移守卫() + 检查语言边界()
    if args.backend_range:
        errors.extend(检查旧后端提交范围(ROOT, args.backend_range, args.backend_head or "HEAD", print))
    elif args.backend_base:
        errors.extend(检查旧后端增长(ROOT, args.backend_base, args.backend_head or "HEAD", print))
    elif args.backend_head is not None:
        errors.append("无效的迁移检查参数")
    if errors:
        print("\n".join(errors), file=sys.stderr)
        return 1
    print("Rust 迁移防回归及项目语言边界检查通过。")
    return 0


if __name__ == "__main__":
    sys.exit(main())
