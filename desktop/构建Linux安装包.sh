#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 6 || $# -gt 7 || ( $1 != deb && $1 != appimage ) || ( $# -eq 7 && $7 != --debug ) ]]; then
  printf '%s\n' '用法：bash desktop/构建Linux安装包.sh <deb|appimage> <Codex 归档> <Codex LICENSE> <Codex NOTICE> <Tauri GStreamer LICENSE-MIT> <twinny-agent-link 可执行文件> [--debug]' >&2
  exit 2
fi
if [[ $(uname -s) != Linux || $(uname -m) != x86_64 ]]; then
  printf '%s\n' '此次桌面候选需要 Linux x86_64。' >&2
  exit 2
fi

bundle_target=$1
if [[ ! -f $6 || ! -x $6 ]]; then
  printf '%s\n' '缺少可执行的 Twinny 局域网接收程序。' >&2
  exit 2
fi
desktop_dir=$(cd -- "$(dirname -- "$0")" && pwd -P)
stage_dir=$(mktemp -d -t twinny-linux-bundle.XXXXXXXX)
trap 'rm -rf -- "$stage_dir"' EXIT
archive="$stage_dir/codex.tar.gz"
license="$stage_dir/LICENSE"
notice="$stage_dir/NOTICE"
plugin_license="$stage_dir/Tauri-GStreamer-LICENSE-MIT"
cp --reflink=auto -- "$2" "$archive"
cp -- "$3" "$license"
cp -- "$4" "$notice"
cp -- "$5" "$plugin_license"
receiver="$stage_dir/twinny-agent-link"
install -m 0755 -- "$6" "$receiver"
(
  cd -- "$stage_dir"
  sha256sum --check --status <<'SHA256'
c354d08714521549f1b7f68de00c1eceab1672ef621f421e803ba056a7a51013  codex.tar.gz
d17f227e4df5da1600391338865ce0f3055211760a36688f816941d58232d8dc  LICENSE
9d71575ecfd9a843fc1677b0efb08053c6ba9fd686a0de1a6f5382fd3c220915  NOTICE
9dd42ea92cff2ede5cd477cbfcce051b2d0115c0ac7f368ee88cb545055dff1d  Tauri-GStreamer-LICENSE-MIT
SHA256
) || { printf '%s\n' '受管 Codex 归档或第三方许可证摘要不符。' >&2; exit 1; }

runtime="$stage_dir/runtime"
mkdir -- "$runtime"
# 只选原生 CLI/App Server 及配套程序。语音组件使用独立发行与许可流程。
tar -xzf "$archive" -C "$runtime" -- \
  codex-package.json bin/codex bin/codex-code-mode-host bin/codex-exec-server \
  codex-path/rg codex-resources/bwrap
install -m 0644 -- "$license" "$runtime/LICENSE"
install -m 0644 -- "$notice" "$runtime/NOTICE"
for binary in bin/codex bin/codex-code-mode-host bin/codex-exec-server codex-path/rg codex-resources/bwrap; do
  test -x "$runtime/$binary"
done

bundle_config="$stage_dir/bundle.json"
node -e '
  const [runtime, receiver, twinnyLicense, pluginLicense] = process.argv.slice(1);
  process.stdout.write(JSON.stringify({bundle:{active:true,resources:{
    [runtime]:"runtime/",
    [receiver]:"host-tools/twinny-agent-link",
    [twinnyLicense]:"licenses/Twinny-LICENSE",
    [pluginLicense]:"licenses/Tauri-GStreamer-LICENSE-MIT",
  }}}));
' "$runtime" "$receiver" "$desktop_dir/../LICENSE" "$plugin_license" > "$bundle_config"
cd -- "$desktop_dir"
options=()
if [[ $# -eq 7 ]]; then options+=("$7"); fi
if [[ $bundle_target == appimage ]]; then
  # linuxdeploy 会对静态 PIE 误写 RUNPATH，导致官方 Codex 无法启动。
  # 保留受管运行时的原始字节，其他 ELF 仍交给真实 patchelf 处理。
  cat > "$stage_dir/patchelf" <<'PATCHELF'
#!/usr/bin/env bash
set -euo pipefail
if [[ $# -eq 3 && $1 == --set-rpath ]]; then
  case "$3" in
    *.AppDir/usr/lib/Twinny/runtime/*) exit 0 ;;
  esac
fi
linuxdeploy_dir=$(dirname -- "$(readlink -f -- "/proc/$PPID/exe")")
if [[ -n ${TWINNY_ORIGINAL_PATCHELF:-} ]]; then
  exec "$TWINNY_ORIGINAL_PATCHELF" "$@"
elif [[ -x $linuxdeploy_dir/patchelf ]]; then
  exec "$linuxdeploy_dir/patchelf" "$@"
fi
exec patchelf "$@"
PATCHELF
  chmod 0700 "$stage_dir/patchelf"
  export TWINNY_ORIGINAL_PATCHELF=${PATCHELF:-}
  export PATCHELF="$stage_dir/patchelf" NO_STRIP=1
fi
npm run tauri -- bundle --ci --config "$bundle_config" --bundles "$bundle_target" "${options[@]}"
