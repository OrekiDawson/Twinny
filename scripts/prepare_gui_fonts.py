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


def 下载校验后的字体(url, target, size, digest):
    target.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryFile(dir=target.parent) as partial:
        for attempt in range(3):
            offset = partial.tell()
            headers = {"Accept-Encoding": "identity"}
            if attempt:
                headers["Cache-Control"] = "no-cache"
            if offset:
                headers["Range"] = f"bytes={offset}-"
            try:
                with urlopen(Request(url, headers=headers), timeout=45) as download:
                    if download.status == 206:
                        range_header = re.fullmatch(
                            r"bytes (\d+)-(\d+)/(\d+)",
                            download.headers.get("Content-Range", ""),
                        )
                        if not range_header or not (
                            int(range_header[1]) == offset <= int(range_header[2]) < size
                            and int(range_header[3]) == size
                        ):
                            partial.seek(0)
                            partial.truncate()
                            raise ValueError(f"Unexpected download range for {target.name}")
                    elif offset:
                        # A server may ignore Range and send the entire archive.
                        partial.seek(0)
                        partial.truncate()
                    while chunk := download.read(min(CHUNK_SIZE, size - partial.tell() + 1)):
                        if partial.tell() + len(chunk) > size:
                            partial.seek(0)
                            partial.truncate()
                            raise ValueError(f"{target.name} exceeds its locked size")
                        partial.write(chunk)
                if partial.tell() != size:
                    raise ValueError(
                        f"Incomplete download for {target.name} "
                        f"(received {partial.tell()} of {size} bytes)"
                    )
                partial.seek(0)
                try:
                    copy_verified(partial, target, size, digest)
                except ValueError:
                    partial.seek(0)
                    partial.truncate()
                    raise
                return
            except (URLError, TimeoutError, ValueError, IncompleteRead) as error:
                if isinstance(error, HTTPError) and error.code == 416:
                    partial.seek(0)
                    partial.truncate()
                if attempt == 2:
                    if isinstance(error, IncompleteRead):
                        raise OSError(f"Incomplete download for {target.name}: {error}") from error
                    raise
                print(f"Retrying {target.name}: {error}", file=sys.stderr)
                time.sleep(2 ** attempt)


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
    default_cache = os.environ.get("TWINNY_FONT_CACHE") or Path.home() / ".cache" / "twinny" / "font-sources"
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
