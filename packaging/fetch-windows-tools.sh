#!/usr/bin/env bash
# Puts libmpv, ffmpeg and yt-dlp for Windows into <folder>, to be shipped beside the player (CI, `tools` job):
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
