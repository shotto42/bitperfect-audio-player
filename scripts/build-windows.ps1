$ErrorActionPreference = 'Stop'

$cargoFeatures = 'tauri/custom-protocol'
if ($args.Count -eq 1 -and $args[0] -ceq '--aac') {
    $cargoFeatures += ',aac'
} elseif ($args.Count -ne 0) {
    throw 'Usage: build-windows.cmd [--aac]'
}

$root = Split-Path -Parent $PSScriptRoot
$manifest = Join-Path $root 'src-tauri\Cargo.toml'
$minimumRust = [version]((Select-String -LiteralPath $manifest -Pattern '^rust-version = "([^"]+)"$').Matches[0].Groups[1].Value)
$env:CARGO_TARGET_DIR = Join-Path $root 'src-tauri\target'
$installerDirectory = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer'
$vswhere = Join-Path $installerDirectory 'vswhere.exe'
$vcComponent = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64' -or $env:PROCESSOR_ARCHITEW6432 -eq 'ARM64') {
    'Microsoft.VisualStudio.Component.VC.Tools.ARM64'
} else {
    'Microsoft.VisualStudio.Component.VC.Tools.x86.x64'
}

function Install-Package([string]$Id, [string[]]$Options) {
    $winget = Get-Command winget.exe -ErrorAction SilentlyContinue
    if (!$winget) {
        throw "Install or update App Installer from the Microsoft Store to enable WinGet, then rerun the build for $Id."
    }
    Write-Host "Installing $Id..."
    & $winget.Source install --exact --id $Id --source winget @Options
    if ($LASTEXITCODE -ne 0) { throw "WinGet could not install $Id (exit code $LASTEXITCODE)." }
}

function Test-NativeTools {
    if (!(Test-Path -LiteralPath $vswhere)) { return $false }
    $compiler = & $vswhere -latest -products '*' -requires $vcComponent -property installationPath
    $sdk = Get-ItemPropertyValue 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows Kits\Installed Roots' KitsRoot10 -ErrorAction SilentlyContinue
    return ($compiler -and $sdk -and (Test-Path (Join-Path $sdk 'Include\*\um\Windows.h')))
}

function Test-WebView {
    $id = '{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
    $keys = "HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\$id",
            "HKCU:\SOFTWARE\Microsoft\EdgeUpdate\Clients\$id"
    foreach ($key in $keys) {
        $version = Get-ItemPropertyValue -LiteralPath $key -Name pv -ErrorAction SilentlyContinue
        if ($version -and $version -ne '0.0.0.0') { return $true }
    }
    return $false
}

function Test-Rust {
    $rustc = Get-Command rustc.exe -ErrorAction SilentlyContinue
    if (!$rustc -or !(Get-Command cargo.exe -ErrorAction SilentlyContinue)) { return $false }
    $version = & $rustc.Source --version
    return ($LASTEXITCODE -eq 0 -and $version -match '^rustc (\d+\.\d+\.\d+)' -and [version]$Matches[1] -ge $minimumRust)
}

Push-Location -LiteralPath $root
try {
    if (!(Test-NativeTools)) {
        $components = "--add Microsoft.VisualStudio.Workload.VCTools --add $vcComponent --add Microsoft.VisualStudio.Component.Windows11SDK.26100"
        $existing = if (Test-Path -LiteralPath $vswhere) {
            & $vswhere -latest -products Microsoft.VisualStudio.Product.BuildTools -version '[17.0,18.0)' -property installationPath
        }
        if ($existing) {
            Write-Host 'Adding the C++ tools and Windows SDK to Visual Studio Build Tools...'
            $setup = Join-Path $installerDirectory 'setup.exe'
            $process = Start-Process -FilePath $setup -ArgumentList "modify --installPath `"$existing`" --passive --norestart $components" -Wait -PassThru
            if ($process.ExitCode -notin 0, 3010) { throw "Visual Studio Installer failed (exit code $($process.ExitCode))." }
        } else {
            Install-Package 'Microsoft.VisualStudio.2022.BuildTools' @('--override', "--wait --passive --norestart $components")
        }
        if (!(Test-NativeTools)) { throw 'C++ build tools or the Windows SDK are unavailable. Finish setup and rerun the script.' }
    }

    if (!(Test-WebView)) {
        Install-Package 'Microsoft.EdgeWebView2Runtime'
        if (!(Test-WebView)) { throw 'WebView2 setup did not register a runtime. Finish setup and rerun the script.' }
    }

    $localCargo = Join-Path $root '.tooling\cargo'
    if (Test-Path -LiteralPath (Join-Path $localCargo 'bin\cargo.exe')) {
        $env:CARGO_HOME = $localCargo
        $env:RUSTUP_HOME = Join-Path $root '.tooling\rustup'
    }
    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
    $env:PATH = (Join-Path $cargoHome 'bin') + ";$env:PATH"
    if (!(Test-Rust)) {
        if (!(Get-Command rustup.exe -ErrorAction SilentlyContinue)) { Install-Package 'Rustlang.Rustup' }
        if (!(Get-Command rustup.exe -ErrorAction SilentlyContinue)) { throw 'Rustup is unavailable. Reopen the terminal and rerun the script.' }
        rustup toolchain install stable --profile minimal
        if ($LASTEXITCODE -ne 0) { throw 'Rust setup failed.' }
        $env:RUSTUP_TOOLCHAIN = 'stable'
        if (!(Test-Rust)) { throw "Bitstream requires Rust $minimumRust or newer. Put the rustup tools on PATH and retry." }
    }

    cargo build --release --locked --manifest-path $manifest --features $cargoFeatures
    if ($LASTEXITCODE -ne 0) { throw 'Bitstream could not build.' }

    $source = Join-Path $env:CARGO_TARGET_DIR 'release\bitstream-player.exe'
    $output = Join-Path $root 'Bitstream.exe'
    $staged = Join-Path $root ('.Bitstream.exe.' + [guid]::NewGuid().ToString('N'))
    try {
        [IO.File]::Copy($source, $staged)
        if ([IO.File]::Exists($output)) {
            [IO.File]::Replace($staged, $output, [NullString]::Value)
        } else {
            [IO.File]::Move($staged, $output)
        }
    } finally {
        [IO.File]::Delete($staged)
    }
    Write-Host "Built $output"
} finally {
    Pop-Location
}
