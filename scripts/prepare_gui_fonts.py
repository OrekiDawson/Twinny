#!/usr/bin/env python3
"""Stage verified original font resources for the application build."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import sys
import tempfile
from urllib.error import URLError
from urllib.request import urlopen
from zipfile import BadZipFile, ZipFile

MANIFEST = Path(__file__).with_name("gui-fonts.json")
CHUNK_SIZE = 1024 * 1024


def correct(path, size, expected):
    if not path.is_file() or path.stat().st_size != size:
        return False
    digest = hashlib.sha256()
    with path.open("rb") as source:
        while chunk := source.read(CHUNK_SIZE):
            digest.update(chunk)
    return digest.hexdigest() == expected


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
                raise ValueError(f"Size or SHA-256 mismatch for {target.name}")
            staged.close()
            temporary.replace(target)
        finally:
            staged.close()
            temporary.unlink(missing_ok=True)


def prepare(cache, output, offline, seed):
    manifest = json.loads(MANIFEST.read_text(encoding="utf-8"))
    for source in manifest:
        target = output / source["file"]
        if correct(target, source["bytes"], source["sha256"]):
            continue
        cached = cache / source["archive"]
        size = source.get("archiveBytes", source["bytes"])
        digest = source.get("archiveSha256", source["sha256"])
        seed_file = seed / source["archive"] if seed else None
        if not correct(cached, size, digest):
            if seed_file and seed_file.is_file():
                with seed_file.open("rb") as supplied:
                    copy_verified(supplied, cached, size, digest)
            elif offline:
                raise ValueError(f"Offline build requires verified {cached.name} in {cache}")
            else:
                with urlopen(source["url"], timeout=45) as download:
                    copy_verified(download, cached, size, digest)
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
