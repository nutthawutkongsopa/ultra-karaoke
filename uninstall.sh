#!/usr/bin/env bash
# Ultra Karaoke uninstaller (Linux):
#   curl -fsSL https://raw.githubusercontent.com/ultrakaraoke/ultra-karaoke/master/uninstall.sh | bash
# Undoes install.sh: closes Ultra Karaoke, removes the program, the app-menu entry and the icon.
# Settings (song list, mixer profiles) are kept unless you pass --purge; your songs, SoundFonts
# and playlists are never removed. --dry-run only lists the steps:
#   curl -fsSL https://raw.githubusercontent.com/ultrakaraoke/ultra-karaoke/master/uninstall.sh | bash -s -- --purge
set -euo pipefail

BIN="$HOME/.local/bin/ultra-karaoke"
DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
APPDATA="$DATA/ultra-karaoke"

PURGE=0 DRY=0
for a in "$@"; do
    case "$a" in
        --purge) PURGE=1 ;;
        --dry-run) DRY=1 ;;
        *) printf 'unknown option: %s (use --purge or --dry-run)\n' "$a" >&2; exit 2 ;;
    esac
done

say() { printf '\033[1;36m==>\033[0m %s\n' "$*"; }
# step "what" command...: run it, or with --dry-run only say it.
step() { local what="$1"; shift; if [ "$DRY" = 1 ]; then echo "would: $what"; else say "$what"; "$@"; fi; }

stop() {
    pkill -x ultra-karaoke || true
    for _ in 1 2 3 4 5 6 7 8 9 10; do pgrep -x ultra-karaoke >/dev/null || return 0; sleep 0.5; done
    pkill -9 -x ultra-karaoke || true
}
if pgrep -x ultra-karaoke >/dev/null; then step "Closing Ultra Karaoke" stop; fi

tools=()
for app in ultra-karaoke-utils ultra-karaoke-video; do
    tools+=("$HOME/.local/bin/$app" "$DATA/applications/$app.desktop" "$DATA/icons/hicolor/scalable/apps/$app.svg")
done
for f in "$BIN" "$DATA/applications/ultra-karaoke.desktop" "$DATA/icons/hicolor/scalable/apps/ultra-karaoke.svg" "${tools[@]}"; do
    if [ -e "$f" ]; then step "Removing $f" rm -f "$f"; fi
done
if [ "$DRY" = 0 ]; then
    command -v update-desktop-database >/dev/null && update-desktop-database -q "$DATA/applications" || true
    for k in kbuildsycoca6 kbuildsycoca5; do command -v "$k" >/dev/null && { "$k" >/dev/null 2>&1 || true; break; }; done
    command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$DATA/icons/hicolor" 2>/dev/null || true
fi

# The data folder can also hold the user's own Songs/SoundFont/PlayLists (eXtreme layout): only the
# program's own files go, and only with --purge.
if [ -e "$APPDATA/library.db" ] || [ -d "$APPDATA/icons" ]; then
    if [ "$PURGE" = 1 ]; then
        step "Removing settings in $APPDATA (library.db, icons, scenes)" rm -rf "$APPDATA/library.db" "$APPDATA/icons" "$APPDATA/scenes"
        rmdir "$APPDATA" 2>/dev/null || true
        step "Removing kept YouTube videos" rm -rf "${XDG_CACHE_HOME:-$HOME/.cache}/ultra-karaoke"
    else
        say "Kept your settings in $APPDATA (run with --purge to remove them)"
    fi
fi
if [ -d "$APPDATA" ] && [ "$DRY" = 0 ]; then say "Your songs, SoundFonts and playlists in $APPDATA were not touched"; fi

[ "$DRY" = 1 ] || say "Ultra Karaoke is uninstalled."
