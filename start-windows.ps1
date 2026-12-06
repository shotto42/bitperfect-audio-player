[CmdletBinding()]
param([switch]$CreateShortcut)

$ErrorActionPreference = 'Stop'
$player = Join-Path $PSScriptRoot 'src-tauri\target\release\bitstream-player.exe'
if (-not (Test-Path -LiteralPath $player -PathType Leaf)) {
    throw 'Build Bitstream first with npm run build -- --no-bundle.'
}

$workingDirectory = Split-Path -LiteralPath $player
if ($CreateShortcut) {
    $icon = Join-Path $PSScriptRoot 'src-tauri\icons\icon.ico'
    if (-not (Test-Path -LiteralPath $icon -PathType Leaf)) {
        throw "Bitstream icon missing at $icon"
    }

    $shortcutPath = Join-Path $PSScriptRoot 'Bitstream.lnk'
    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $shell.CreateShortcut($shortcutPath)
    $shortcut.TargetPath = $player
    $shortcut.WorkingDirectory = $workingDirectory
    $shortcut.IconLocation = "$icon,0"
    $shortcut.Description = 'Bitstream audio player'
    $shortcut.Save()
    Write-Output $shortcutPath
    return
}

Start-Process -FilePath $player -WorkingDirectory $workingDirectory
