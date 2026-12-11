#!/bin/sh
set -eu

case "$#:${1-}" in
    0:) build_aac=false ;;
    1:--aac) build_aac=true ;;
    *) printf 'Usage: %s [--aac]\n' "$0" >&2; exit 2 ;;
esac

if [ "$(uname -s)" != Darwin ]; then
    printf '%s\n' 'Run this script on macOS.' >&2
    exit 1
fi

root=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
cd "$root"
export CARGO_TARGET_DIR="$root/src-tauri/target"
manifest=src-tauri/Cargo.toml
minimum_rust=$(sed -n 's/^rust-version = "\([^"]*\)"[[:space:]]*$/\1/p' "$manifest")

# Allow a checkout-local toolchain as well as a system installation.
if [ -x "$root/.tooling/cargo/bin/cargo" ]; then
    export CARGO_HOME="${CARGO_HOME:-$root/.tooling/cargo}"
    export RUSTUP_HOME="${RUSTUP_HOME:-$root/.tooling/rustup}"
fi
PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH:/opt/homebrew/bin:/usr/local/bin"
if ! command -v node >/dev/null 2>&1 || ! command -v npm >/dev/null 2>&1; then
    case $(uname -m) in
        arm64) node_arch=arm64 ;;
        x86_64) node_arch=x64 ;;
    esac
    for node_bin in "$root/.tooling"/node-*-darwin-"$node_arch"/bin; do
        if [ -x "$node_bin/node" ] && [ -x "$node_bin/npm" ]; then
            PATH="$node_bin:$PATH"
            break
        fi
    done
fi
export PATH

if ! xcrun --find clang >/dev/null 2>&1 || ! xcrun --sdk macosx --show-sdk-path >/dev/null 2>&1; then
    printf '%s\n' 'Install the Apple Command Line Tools with xcode-select --install, then rerun build-macos.sh.' >&2
    exit 1
fi
for tool in node npm; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        printf 'Install %s with the Node.js installer or Homebrew and rerun build-macos.sh.\n' "$tool" >&2
        exit 1
    fi
done
if ! command -v cargo >/dev/null 2>&1 || ! rustc --version 2>/dev/null | awk -v minimum="$minimum_rust" '
    $1 == "rustc" {
        split($2, found, "."); split(minimum, required, ".")
        if (found[1] + 0 > required[1] + 0 || (found[1] + 0 == required[1] + 0 && found[2] + 0 >= required[2] + 0)) ok = 1
    }
    END { exit !ok }
'; then
    printf 'Install Rust %s or newer from https://rust-lang.org/install and rerun build-macos.sh.\n' "$minimum_rust" >&2
    exit 1
fi

cargo_target=$(rustc -vV | sed -n 's/^host: //p')
case "$cargo_target" in
    aarch64-apple-darwin|x86_64-apple-darwin) ;;
    *) printf 'Use a macOS Rust toolchain. Found %s.\n' "$cargo_target" >&2; exit 1 ;;
esac

locked_tauri_version=$(node -p 'require("./package-lock.json").packages["node_modules/@tauri-apps/cli"].version')
if [ -x node_modules/.bin/tauri ] &&
    installed_tauri_version=$(node_modules/.bin/tauri --version 2>/dev/null) &&
    [ "$installed_tauri_version" = "tauri-cli $locked_tauri_version" ]; then
    printf 'Using installed Tauri CLI %s.\n' "$locked_tauri_version"
else
    npm ci --include=dev --include=optional --prefer-offline --no-audit --no-fund
fi

if cargo fetch --offline --locked --manifest-path "$manifest" --target "$cargo_target" >/dev/null 2>&1; then
    printf '%s\n' 'Using cached Cargo dependencies.'
    export CARGO_NET_OFFLINE=true
fi

set --
for source in plugins/*.wat; do
    module=${source%.wat}.wasm
    if [ ! -s "$module" ] || [ "$source" -nt "$module" ] ||
        [ src-tauri/examples/compile_plugin.rs -nt "$module" ] ||
        [ "$manifest" -nt "$module" ] || [ src-tauri/Cargo.lock -nt "$module" ]; then
        set -- "$@" "$source"
    fi
done
if [ "$#" -gt 0 ]; then
    cargo run --release --locked --manifest-path "$manifest" --target "$cargo_target" --example compile_plugin -- "$@"
else
    printf '%s\n' 'Using existing Bitstream plugins.'
fi

set -- --target "$cargo_target" --bundles app
if [ "$build_aac" = true ]; then set -- "$@" --features aac; fi
npm run build -- "$@" -- --locked
bundle="$CARGO_TARGET_DIR/$cargo_target/release/bundle/macos/Bitstream.app"
if [ ! -x "$bundle/Contents/MacOS/bitstream-player" ]; then
    printf 'No app bundle was produced at %s.\n' "$bundle" >&2
    exit 1
fi

destination="$root/Bitstream.app"
staged=$(mktemp -d "$root/.Bitstream.app.XXXXXX")
cleanup() {
    if [ -e "$staged/previous.app" ] && [ ! -e "$destination" ]; then
        if ! mv "$staged/previous.app" "$destination"; then
            printf 'The previous app is at %s/previous.app.\n' "$staged" >&2
            return
        fi
    fi
    rm -rf "$staged"
}
trap cleanup 0
trap 'exit 1' HUP INT TERM
ditto "$bundle" "$staged/Bitstream.app"
codesign --verify --strict "$staged/Bitstream.app"
if [ -e "$destination" ] || [ -L "$destination" ]; then
    mv "$destination" "$staged/previous.app"
fi
mv "$staged/Bitstream.app" "$destination"
printf 'Built %s\n' "$destination"
