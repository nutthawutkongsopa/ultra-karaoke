#!/usr/bin/env bash
# Ultra Karaoke installer (Linux x86_64):
#   curl -fsSL https://raw.githubusercontent.com/nutthawutkongsopa/ultra-karaoke/master/install.sh | bash
# Installs the latest release for the current user (no sudo) into ~/.local and starts it.
# Add `-s -- --tools` after `bash` to also install Utils and Video (needs glibc 2.38+ and ffmpeg).
set -euo pipefail

REPO="nutthawutkongsopa/ultra-karaoke"
BIN_DIR="$HOME/.local/bin"
BIN="$BIN_DIR/ultra-karaoke"
DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
ICON="$DATA/icons/hicolor/scalable/apps/ultra-karaoke.svg"

say() { printf '\033[1;36m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33mnote:\033[0m %s\n' "$*"; }
die() { printf '\033[1;31merror:\033[0m %s\n' "$*" >&2; exit 1; }

[ "$(uname -s)" = Linux ] || die "this installer is for Linux; on Windows use install.ps1 (see README)"
[ "$(uname -m)" = x86_64 ] || die "only x86_64 builds are published (this is $(uname -m)); build from source with cargo"
for c in curl tar; do command -v "$c" >/dev/null || die "$c is required"; done

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
url="https://github.com/$REPO/releases/latest/download/ultra-karaoke-linux-x86_64.tar.gz"
say "Downloading $url"
curl -fSL --progress-bar "$url" -o "$tmp/ultra-karaoke.tar.gz"
tar -xzf "$tmp/ultra-karaoke.tar.gz" -C "$tmp"

# A running copy keeps the old binary busy: close it, start the new one after.
if pgrep -x ultra-karaoke >/dev/null; then
    say "Closing the running Ultra Karaoke"
    pkill -x ultra-karaoke || true
    for _ in 1 2 3 4 5 6 7 8 9 10; do pgrep -x ultra-karaoke >/dev/null || break; sleep 0.5; done
fi

say "Installing to $BIN"
install -Dm755 "$tmp/ultra-karaoke" "$BIN"
install -Dm644 "$tmp/ultra-karaoke.svg" "$ICON"
# Absolute icon path: some icon themes resolve a name by dropping its suffix and show a stranger's icon.
sed -e "s|@BIN@|$BIN|" -e "s|^Icon=.*|Icon=$ICON|" "$tmp/ultra-karaoke.desktop" > "$tmp/ultra-karaoke.desktop.out"
install -Dm644 "$tmp/ultra-karaoke.desktop.out" "$DATA/applications/ultra-karaoke.desktop"
command -v update-desktop-database >/dev/null && update-desktop-database -q "$DATA/applications" || true
# KDE matches windows to apps through its own cache; without this the taskbar shows a guessed icon.
for k in kbuildsycoca6 kbuildsycoca5; do command -v "$k" >/dev/null && { "$k" >/dev/null 2>&1 || true; break; }; done
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$DATA/icons/hicolor" 2>/dev/null || true

# Sound goes through ALSA (PipeWire/PulseAudio provide it); Thai lyrics need a Thai font.
ldconfig -p 2>/dev/null | grep 'libasound.so.2' >/dev/null || warn "libasound2 not found: install it (e.g. sudo apt install libasound2t64) or there is no sound"
ldconfig -p 2>/dev/null | grep 'libmpv\.so' >/dev/null || warn "libmpv not found: install it for MP3 and video songs (e.g. sudo apt install libmpv2)"
if command -v fc-list >/dev/null && [ -z "$(fc-list :lang=th family 2>/dev/null | head -n1)" ]; then
    warn "no Thai font found: install one (e.g. sudo apt install fonts-noto-core or fonts-thai-tlwg) for Thai lyrics"
fi

if [ "${1:-}" = --tools ]; then
    glibc="$(getconf GNU_LIBC_VERSION | awk '{print $2}')"
    [ "$(printf '2.38\n%s\n' "$glibc" | sort -V | head -n1)" = 2.38 ] || die "Utils and Video need glibc 2.38 or newer (this system has $glibc); the player is installed"
    say "Downloading Utils and Video"
    curl -fSL --progress-bar "https://github.com/$REPO/releases/latest/download/ultra-karaoke-tools-linux-x86_64.tar.gz" -o "$tmp/tools.tar.gz"
    tar -xzf "$tmp/tools.tar.gz" -C "$tmp"
    for app in ultra-karaoke-utils ultra-karaoke-video; do
        icon="$DATA/icons/hicolor/scalable/apps/$app.svg"
        install -Dm755 "$tmp/$app" "$BIN_DIR/$app"
        install -Dm644 "$tmp/$app.svg" "$icon"
        sed -e "s|@BIN@|$BIN_DIR/$app|" -e "s|^Icon=.*|Icon=$icon|" "$tmp/$app.desktop" > "$tmp/$app.desktop.out"
        install -Dm644 "$tmp/$app.desktop.out" "$DATA/applications/$app.desktop"
    done
    command -v update-desktop-database >/dev/null && update-desktop-database -q "$DATA/applications" || true
    for k in kbuildsycoca6 kbuildsycoca5; do command -v "$k" >/dev/null && { "$k" >/dev/null 2>&1 || true; break; }; done
    command -v ffmpeg >/dev/null || warn "ffmpeg not found: Utils and Video need it (e.g. sudo apt install ffmpeg)"
fi

say "Starting Ultra Karaoke"
setsid "$BIN" >/dev/null 2>&1 < /dev/null &
say "Done. Ultra Karaoke is in your app menu. Press F12 in the program to add your song folders and SoundFont."
case ":$PATH:" in *":$BIN_DIR:"*) ;; *) say "Note: $BIN_DIR isn't on your PATH; run it as $BIN" ;; esac
