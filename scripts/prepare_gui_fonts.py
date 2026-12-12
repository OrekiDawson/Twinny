#!/usr/bin/env python3
"""Stage verified original font resources for the application build."""

import argparse
import hashlib
from http.client import IncompleteRead
import json
import os
from pathlib import Path
import re
import sys
import tempfile
import time
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen
from zipfile import BadZipFile, ZipFile

MANIFEST = Path(__file__).with_name("gui-fonts.json")
CHUNK_SIZE = 1024 * 1024
归档分段字节数 = 8 * CHUNK_SIZE


def 文件符合锁定校验(路径, 预期字节数, 预期摘要):
    if not 路径.is_file() or 路径.stat().st_size != 预期字节数:
        return False
    digest = hashlib.sha256()
    with 路径.open("rb") as source:
        while chunk := source.read(CHUNK_SIZE):
            digest.update(chunk)
    return digest.hexdigest() == 预期摘要


def copy_verified(source, target, size, expected):
    target.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=target.parent, delete=False) as staged:
        temporary = Path(staged.name)
        try:
            digest = hashlib.sha256()
            remaining = size
            while chunk := source.read(min(CHUNK_SIZE, remaining + 1)):
                remaining -= len(chunk)
                if remaining < 0:
                    raise ValueError(f"{target.name} exceeds its locked size")
                staged.write(chunk)
                digest.update(chunk)
            if remaining or digest.hexdigest() != expected:
                raise ValueError(
                    f"Size or SHA-256 mismatch for {target.name} "
                    f"(received {size - remaining} of {size} bytes)"
                )
            staged.close()
            for attempt in range(4):
                try:
                    if not 文件符合锁定校验(target, size, expected):
                        temporary.replace(target)
                    break
                except PermissionError:
                    if attempt == 3:
                        raise
                    # Another Windows build can be hashing the same cache file.
                    time.sleep(0.05 * (attempt + 1))
        finally:
            staged.close()
            temporary.unlink(missing_ok=True)


def 下载校验后的字体(url, 目标路径, 锁定字节数, 预期摘要):
    目标路径.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryFile(dir=目标路径.parent) as partial:
        传输失败 = 0
        网关失败 = 0
        分段 = 锁定字节数 > 2 * 归档分段字节数
        请求上限 = (锁定字节数 + 归档分段字节数 - 1) // 归档分段字节数 + 12 if 分段 else 5
        截止 = time.monotonic() + 360
        for attempt in range(请求上限):
            offset = partial.tell()
            headers = {"Accept-Encoding": "identity"}
            if attempt:
                headers["Cache-Control"] = "no-cache"
            请求末尾 = min(offset + 归档分段字节数, 锁定字节数) - 1
            if 分段:
                headers["Range"] = f"bytes={offset}-{请求末尾}"
            elif offset:
                headers["Range"] = f"bytes={offset}-"
            try:
                with urlopen(Request(url, headers=headers), timeout=45) as download:
                    if download.status == 206:
                        range_header = re.fullmatch(
                            r"bytes (\d+)-(\d+)/(\d+)",
                            download.headers.get("Content-Range", ""),
                        )
                        if not range_header or not (
                            int(range_header[1]) == offset <= int(range_header[2]) < 锁定字节数
                            and int(range_header[3]) == 锁定字节数
                            and (not 分段 or int(range_header[2]) <= 请求末尾)
                        ):
                            partial.seek(0)
                            partial.truncate()
                            raise ValueError(f"Unexpected download range for {目标路径.name}")
                    elif offset:
                        # A server may ignore Range and send the entire archive.
                        partial.seek(0)
                        partial.truncate()
                    上限 = int(range_header[2]) + 1 if download.status == 206 else 锁定字节数
                    while True:
                        try:
                            数据块 = download.read(min(CHUNK_SIZE, 上限 - partial.tell() + 1))
                            截断 = False
                        except IncompleteRead as 错误:
                            数据块 = 错误.partial
                            截断 = True
                        if partial.tell() + len(数据块) > 上限:
                            partial.seek(0)
                            partial.truncate()
                            raise ValueError(f"{目标路径.name} exceeds its advertised byte range")
                        partial.write(数据块)
                        if time.monotonic() >= 截止:
                            raise TimeoutError(f"Download timed out for {目标路径.name}")
                        if 截断 or not 数据块:
                            break
                    if (分段 and download.status == 206 and offset < partial.tell() == 上限
                            and 上限 < 锁定字节数 and attempt + 1 < 请求上限):
                        传输失败 = 网关失败 = 0
                        continue
                if partial.tell() != 锁定字节数:
                    raise ValueError(
                        f"Incomplete download for {目标路径.name} "
                        f"(received {partial.tell()} of {锁定字节数} bytes)"
                    )
                partial.seek(0)
                try:
                    copy_verified(partial, 目标路径, 锁定字节数, 预期摘要)
                except ValueError:
                    partial.seek(0)
                    partial.truncate()
                    raise
                return
            except (URLError, TimeoutError, ConnectionError, ValueError, IncompleteRead) as error:
                if isinstance(error, HTTPError):
                    error.close()
                if isinstance(error, HTTPError) and error.code == 416:
                    partial.seek(0)
                    partial.truncate()
                if isinstance(error, ConnectionError) or isinstance(error, HTTPError) and error.code in (502, 503, 504):
                    网关失败 += 1
                else:
                    传输失败 += 1
                if 传输失败 >= 3 or 网关失败 >= 3 or attempt + 1 >= 请求上限 or time.monotonic() >= 截止:
                    if isinstance(error, IncompleteRead):
                        raise OSError(f"Incomplete download for {目标路径.name}: {error}") from error
                    raise
                print(f"Retrying {目标路径.name}: {error}", file=sys.stderr)
                time.sleep(2 ** min(传输失败 + 网关失败 - 1, 3))


def prepare(cache, output, offline, seed):
    manifest = json.loads(MANIFEST.read_text(encoding="utf-8"))
    for source in manifest:
        target = output / source["file"]
        cached = cache / source["archive"]
        size = source.get("archiveBytes", source["bytes"])
        digest = source.get("archiveSha256", source["sha256"])
        seed_file = seed / source["archive"] if seed else None
        target_valid = 文件符合锁定校验(target, source["bytes"], source["sha256"])
        if target_valid and not (seed_file and seed_file.is_file()):
            continue
        if not 文件符合锁定校验(cached, size, digest):
            if seed_file and seed_file.is_file():
                with seed_file.open("rb") as supplied:
                    copy_verified(supplied, cached, size, digest)
            elif offline:
                raise ValueError(f"Offline build requires verified {cached.name} in {cache}")
            else:
                下载校验后的字体(source["url"], cached, size, digest)
        if target_valid:
            continue
        if member := source.get("member"):
            with ZipFile(cached) as archive:
                # Some official ZIPs use the system code page for non-ASCII
                # directory names. The locked ASCII basename is unambiguous.
                entries = [name for name in archive.namelist()
                           if not name.startswith("__MACOSX/") and name.rsplit("/", 1)[-1] == member]
                if len(entries) != 1:
                    raise ValueError(f"{cached.name} must contain exactly one {member}")
                with archive.open(entries[0]) as data:
                    copy_verified(data, target, source["bytes"], source["sha256"])
        else:
            with cached.open("rb") as data:
                copy_verified(data, target, source["bytes"], source["sha256"])
    print(f"Verified {len(manifest)} bundled font and license resources")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True, help="Application build resource directory")
    default_cache = (os.environ.get("TWINNY_FONT_CACHE") or os.environ.get("FONT_SOURCE_CACHE")
                     or Path.home() / ".cache" / "twinny" / "font-sources")
    parser.add_argument("--cache", type=Path, default=default_cache, help="Verified download cache")
    parser.add_argument("--seed", type=Path, help="Import downloaded archives using the locked hashes")
    parser.add_argument("--offline", action="store_true", default=os.environ.get("TWINNY_FONT_OFFLINE") == "1")
    args = parser.parse_args()
    try:
        prepare(args.cache, args.out, args.offline, args.seed)
    except (OSError, ValueError, BadZipFile, KeyError, URLError) as error:
        print(f"Bundled fonts: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
