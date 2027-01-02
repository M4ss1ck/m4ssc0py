#!/bin/bash
# Fails if an AppImage brings its own libwayland-client: ./scripts/check-appimage.sh FILE.AppImage
#
# The graphics driver (Mesa) comes from the user's system and needs a libwayland-client as new as
# itself. With the older one from the build machine inside, the app closes at the start with
# "Could not create default EGL display: EGL_BAD_PARAMETER". Tauri leaves it out since CLI 2.12.

set -Eeuo pipefail

stop() { printf '\033[0;31mStopped:\033[0m %s\n' "$1" >&2; exit 1; }

[ $# = 1 ] && [ -f "$1" ] || stop "give one AppImage file."
FILE=$(realpath "$1")
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

(cd "$WORK" && "$FILE" --appimage-extract >/dev/null) || stop "$FILE could not be unpacked."
[ -n "$(find "$WORK" -name 'libwebkit2gtk-*.so*')" ] || stop "$FILE has no WebKit inside, so this check looked in the wrong place."
FOUND=$(find "$WORK" -name 'libwayland-client.so*' -printf '%P\n')
[ -z "$FOUND" ] || stop "$(basename "$FILE") has its own libwayland-client: $FOUND"
echo "$(basename "$FILE") uses the system's libwayland-client."
