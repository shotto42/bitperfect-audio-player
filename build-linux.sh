#!/bin/sh
set -eu

if [ "$(uname -s)" != Linux ]; then
    printf '%s\n' 'Run this script on Linux.' >&2
    exit 1
fi

root=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
cd "$root"
export CARGO_TARGET_DIR="$root/src-tauri/target"
manifest=src-tauri/Cargo.toml
minimum_rust=$(sed -n 's/^rust-version = "\([^"]*\)"[[:space:]]*$/\1/p' "$manifest")
PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
export PATH

have_linux_tool() {
    tool_path=$(command -v "$1") || return 1
    # WSL can inherit the Windows npm shim before Linux npm is installed.
    case "${WSL_INTEROP:-}:$tool_path" in
        ?*:/mnt/[a-zA-Z]/*) return 1 ;;
    esac
}

package_installed() {
    [ "$(dpkg-query -W -f='${db:Status-Status}' "$1" 2>/dev/null)" = installed ]
}

apt_as_root() {
    if [ "$(id -u)" = 0 ]; then
        apt-get "$@"
    else
        sudo apt-get "$@"
    fi
}

if [ -r /etc/debian_version ] && command -v apt-get >/dev/null 2>&1; then
    set --
    for package in build-essential pkg-config file libwebkit2gtk-4.1-dev libgtk-3-dev \
        libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev libasound2-dev; do
        if ! package_installed "$package"; then set -- "$@" "$package"; fi
    done
    for tool in curl node npm; do
        if ! have_linux_tool "$tool"; then
            case "$tool" in node) set -- "$@" nodejs ;; *) set -- "$@" "$tool" ;; esac
        fi
    done
    fuse_installed=false
    if package_installed libfuse2 || package_installed libfuse2t64; then fuse_installed=true; fi
    if [ "$#" -gt 0 ] || [ "$fuse_installed" = false ]; then
        printf '%s\n' 'Installing missing build or AppImage dependencies...'
        apt_as_root update
        if [ "$fuse_installed" = false ]; then
            if apt-cache show libfuse2t64 2>/dev/null | grep -q '^Package: libfuse2t64$'; then
                set -- "$@" libfuse2t64
            else
                set -- "$@" libfuse2
            fi
        fi
        apt_as_root install "$@"
    fi
fi

for tool in node npm pkg-config; do
    if ! have_linux_tool "$tool"; then
        printf 'Install %s and rerun build-linux.sh. See the README for prerequisites.\n' "$tool" >&2
        exit 1
    fi
done
if ! pkg-config --exists webkit2gtk-4.1 gtk+-3.0 alsa; then
    printf '%s\n' 'Install the WebKitGTK 4.1, GTK 3 and ALSA development packages. See the README.' >&2
    exit 1
fi

rust_is_current() {
    have_linux_tool cargo &&
        rustc --version 2>/dev/null | awk -v minimum="$minimum_rust" '
            $1 == "rustc" {
                split($2, found, "."); split(minimum, required, ".")
                if (found[1] + 0 > required[1] + 0 || (found[1] + 0 == required[1] + 0 && found[2] + 0 >= required[2] + 0)) ok = 1
            }
            END { exit !ok }
        '
}

staged=$(mktemp "$root/.Bitstream.AppImage.XXXXXX")
rustup_installer=
trap 'rm -f -- "$staged"; if [ -n "$rustup_installer" ]; then rm -f -- "$rustup_installer"; fi' 0
trap 'exit 1' HUP INT TERM
if ! rust_is_current; then
    if ! have_linux_tool rustup; then
        if ! have_linux_tool curl; then
            printf 'Install Rust %s or newer from https://rust-lang.org/install and rerun this script.\n' "$minimum_rust" >&2
            exit 1
        fi
        rustup_installer=$(mktemp)
        curl --proto '=https' --tlsv1.2 -fsS https://sh.rustup.rs -o "$rustup_installer"
        sh "$rustup_installer" -y --profile minimal --default-toolchain stable --no-modify-path
    else
        rustup toolchain install stable --profile minimal
    fi
    export RUSTUP_TOOLCHAIN=stable
    if ! rust_is_current; then
        printf 'Bitstream requires Rust %s or newer. Put the rustup tools on PATH and rerun the script.\n' "$minimum_rust" >&2
        exit 1
    fi
fi

npm ci --include=dev --no-audit --no-fund
APPIMAGE_EXTRACT_AND_RUN=1 npm run build -- --bundles appimage -- --locked

image=
for candidate in "$CARGO_TARGET_DIR/release/bundle/appimage/"*.AppImage; do
    if [ -f "$candidate" ] && [ "$candidate" -nt "$staged" ]; then
        if [ -n "$image" ]; then
            printf '%s\n' 'The build produced multiple AppImages. Expected one native AppImage.' >&2
            exit 1
        fi
        image=$candidate
    fi
done
if [ -z "$image" ]; then
    printf '%s\n' 'No new AppImage was found in src-tauri/target/release/bundle/appimage.' >&2
    exit 1
fi

install -m 755 -- "$image" "$staged"
mv -fT -- "$staged" "$root/Bitstream.AppImage"
printf 'Built %s\n' "$root/Bitstream.AppImage"
