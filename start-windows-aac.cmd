@echo off
setlocal

if exist "%~dp0.tooling\cargo\bin\cargo.exe" (
    set "CARGO_HOME=%~dp0.tooling\cargo"
    set "RUSTUP_HOME=%~dp0.tooling\rustup"
    set "PATH=%~dp0.tooling\cargo\bin;%PATH%"
)

set "CARGO_TARGET_DIR=%~dp0src-tauri\target"
cargo build --release --locked --manifest-path "%~dp0src-tauri\Cargo.toml" --features tauri/custom-protocol
if errorlevel 1 (
    echo Bitstream could not build. 1>&2
    pause
    exit /b 1
)

start "Bitstream" /D "%CARGO_TARGET_DIR%\release" "%CARGO_TARGET_DIR%\release\bitstream-player.exe"
