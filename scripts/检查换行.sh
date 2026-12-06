#!/usr/bin/env bash
set -euo pipefail

# 核对 Git 索引与实际工作树，二进制不作换行转换。
git ls-files --eol | awk '
  $1 ~ /^i\/(crlf|mixed)$/ || $2 ~ /^w\/(crlf|mixed)$/ {
    print
    bad = 1
  }
  END { exit (bad ? 1 : 0) }
'
