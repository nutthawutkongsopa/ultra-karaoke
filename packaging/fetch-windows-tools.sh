#!/usr/bin/env bash
# Puts libmpv, ffmpeg, yt-dlp and the Visual C++ runtime for Windows into <folder>, to be shipped beside the
# player (CI, `tools` job). <folder>/win7 gets what Windows 7 and 8 need instead; the setup picks by system.
#   packaging/fetch-windows-tools.sh target/release
set -euo pipefail
out="$1"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
# the Windows runner has 7z but no unzip; run inside $tmp, so no path needs translating
extract() { (cd "$tmp" && 7z x -y "$@" > /dev/null); }
get() { curl -fsSL --retry 3 "$1" -o "$2"; }
# pinned <url> <file> <sha256>
pinned() { get "$1" "$tmp/$2" && (cd "$tmp" && echo "$3 *$2" | sha256sum -c -); }

FFMPEG=9.1
dir="ffmpeg-$FFMPEG-essentials_build"
pinned "https://github.com/GyanD/codexffmpeg/releases/download/$FFMPEG/$dir.zip" ffmpeg.zip \
    b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd
extract ffmpeg.zip "$dir/bin/ffmpeg.exe" "$dir/LICENSE" "$dir/README.txt"
cp "$tmp/$dir/bin/ffmpeg.exe" "$out/ffmpeg.exe"
# GPL (libmpv too): the license and where the source is go with it
cp "$tmp/$dir/LICENSE" "$out/ffmpeg-LICENSE.txt"
cp "$tmp/$dir/README.txt" "$out/ffmpeg-README.txt"

# From SourceForge: the project's GitHub releases are deleted after two months. Not an LGPL build: those
# lack rubberband, which changes the key.
pinned "https://downloads.sourceforge.net/project/mpv-player-windows/libmpv/mpv-dev-x86_64-20261108-git-55d3feb45c.7z" mpv.7z \
    7c147cb7ceaba717414e782ef4398de728f679db6e86daaa8aeb175670cb7994
extract mpv.7z libmpv-2.dll
cp "$tmp/libmpv-2.dll" "$out/"

# libmpv does not load without it, and only graphics drivers bring it
VULKAN=1.4.370.0
pinned "https://sdk.lunarg.com/sdk/download/$VULKAN/windows/vulkan-runtime-components.zip" vulkan.zip \
    c6da9e9a9cd77302e93fa4d1c5e1bbe7587abad80108d5dbebebe0d9ee9dd82f
dir="VulkanRT-X64-$VULKAN-Components"
extract vulkan.zip "$dir/x64/vulkan-1.dll" "$dir/VulkanRT-License.txt"
cp "$tmp/$dir/x64/vulkan-1.dll" "$out/"
cp "$tmp/$dir/VulkanRT-License.txt" "$out/vulkan-LICENSE.txt"

# always the latest: YouTube stops working with old ones
url=https://github.com/yt-dlp/yt-dlp/releases/latest/download
get "$url/yt-dlp.exe" "$tmp/yt-dlp.exe"
get "$url/SHA2-256SUMS" "$tmp/sums"
(cd "$tmp" && grep -E ' \*?yt-dlp\.exe$' sums | sha256sum -c -)
cp "$tmp/yt-dlp.exe" "$out/yt-dlp.exe"

# a fresh Windows has no Visual C++ runtime. The one of VS 2022: 14.50 and later dropped Windows 7
crt="$(ls -d "/c/Program Files/Microsoft Visual Studio/2022"/*/VC/Redist/MSVC/14.4*/x64/Microsoft.VC143.CRT | sort -V | tail -1)"
cp "$crt"/{vcruntime140,vcruntime140_1,msvcp140,msvcp140_1}.dll "$out/"

# --- Windows 7 and 8 ---
mkdir -p "$out/win7"
# newer builds need Windows 10
pinned "https://downloads.sourceforge.net/project/mpv-player-windows/libmpv/mpv-dev-x86_64-20230716-git-cab5448.7z" mpv7.7z \
    57c8c6a56da0f604e72447a8efa8f0ef13a21b8d093deac32aceefab2087b284
extract mpv7.7z -ompv7 libmpv-2.dll
cp "$tmp/mpv7/libmpv-2.dll" "$out/win7/"
# the fork that keeps building yt-dlp for Windows 7
url=https://github.com/nicolaasjan/yt-dlp/releases/latest/download
get "$url/yt-dlp_win7.exe" "$tmp/yt-dlp_win7.exe"
get "$url/SHA2-256SUMS" "$tmp/sums7"
(cd "$tmp" && grep -E ' \*?yt-dlp_win7\.exe$' sums7 | sha256sum -c -)
cp "$tmp/yt-dlp_win7.exe" "$out/win7/yt-dlp.exe"
# the C runtime, a part of Windows since 10
ucrt="$(ls -d "/c/Program Files (x86)/Windows Kits/10/Redist"/10.*/ucrt/DLLs/x64 | sort -V | tail -1)"
cp "$ucrt"/*.dll "$out/win7/"
# dashes, not slashes: Git Bash would turn those into paths. Rust's own lld: link.exe looks for the forwarded functions
rustc --crate-type cdylib --target x86_64-pc-windows-msvc -Cpanic=abort -Clinker=rust-lld -Clinker-flavor=lld-link -o "$out/win7/combase.dll" \
    -Clink-args="-NOENTRY -NODEFAULTLIB -EXPORT:CoTaskMemAlloc=ole32.CoTaskMemAlloc -EXPORT:CoTaskMemFree=ole32.CoTaskMemFree -EXPORT:CoCreateFreeThreadedMarshaler=ole32.CoCreateFreeThreadedMarshaler" \
    "$(dirname "$0")/combase.rs"
rm -f "$out/win7"/combase.{pdb,dll.lib,dll.exp,lib,exp}
