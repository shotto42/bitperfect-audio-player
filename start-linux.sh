#!/bin/sh
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
player="$root/src-tauri/target/release/bitstream-player"

if [ ! -x "$player" ]; then
    printf '%s\n' 'Build Bitstream first with npm run build -- --no-bundle.' >&2
    exit 1
fi

if [ "$#" -eq 0 ]; then
    exec "$player"
fi
if [ "$#" -ne 1 ] || [ "$1" != "--create-shortcut" ]; then
    printf '%s\n' 'Usage: sh start-linux.sh [--create-shortcut]' >&2
    exit 2
fi

icon="$root/src-tauri/icons/icon.png"
if [ ! -f "$icon" ]; then
    printf 'Bitstream icon missing at %s\n' "$icon" >&2
    exit 1
fi

launcher="$root/Bitstream.desktop"
# Escape the quoted Exec argument, then escape backslashes for desktop entry values.
script_value=$(printf '%s' "$root/start-linux.sh" | sed 's/[\\"`$]/\\&/g; s/%/%%/g; s/\\/\\\\/g')
icon_value=$(printf '%s' "$icon" | sed 's/\\/\\\\/g')
cat > "$launcher" <<EOF
[Desktop Entry]
Type=Application
Name=Bitstream
Exec=sh "$script_value"
Icon=$icon_value
Terminal=false
Categories=AudioVideo;Audio;Player;
EOF
chmod +x "$launcher"
printf '%s\n' "$launcher"
