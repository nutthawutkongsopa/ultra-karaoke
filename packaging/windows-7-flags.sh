#!/usr/bin/env bash
# Prints the RUSTFLAGS line that makes the Windows build run on Windows 7 too (CI, before cargo):
#   packaging/windows-7-flags.sh >> "$GITHUB_ENV"
# YY-Thunks (MIT) looks the newer Windows functions up at run time and stands in for the missing ones.
# DirectML and Direct3D 12 are not on Windows 7: loaded when first used, not at the start.
set -euo pipefail
dir="$(mktemp -d)"
curl -fsSL --retry 3 https://github.com/Chuyu-Team/YY-Thunks/releases/download/v1.2.3/YY-Thunks-Objs.zip -o "$dir/yy.zip"
echo "4dc68ec8784e0afed7284e4393aec672873608161c3a5ae52faf618875d95b81 *$dir/yy.zip" | sha256sum -c - >&2
(cd "$dir" && 7z x -y yy.zip objs/x64/YY_Thunks_for_Win7.obj > /dev/null)
obj="$dir/objs/x64/YY_Thunks_for_Win7.obj"
if command -v cygpath > /dev/null; then obj="$(cygpath -m "$obj")"; fi
echo "RUSTFLAGS=-Clink-arg=$obj -Clink-arg=delayimp.lib -Clink-arg=/DELAYLOAD:DirectML.dll -Clink-arg=/DELAYLOAD:d3d12.dll"
