# Build both Windows executables and stage them for testing.
#
# Usage:
#   powershell -File scripts/stage.ps1
#   powershell -File scripts/stage.ps1 -Output "D:\Build\PromiliaEN"
#
# The release build is copied to dist/PromiliaEN-Windows-x64 with distinct
# file names: promiliaen.exe is the console front end and PromiliaEN-GUI.exe is
# the desktop app. The folder is a build artifact and stays out of Git.

param(
    [string]$Output = "dist/PromiliaEN-Windows-x64"
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    Write-Host "Building the release binaries..."
    cargo build --release --locked --bins
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release failed"
    }

    New-Item -ItemType Directory -Force -Path $Output | Out-Null
    Copy-Item "target/release/promiliaen.exe" (Join-Path $Output "promiliaen.exe") -Force
    Copy-Item "target/release/PromiliaEN-GUI.exe" (Join-Path $Output "PromiliaEN-GUI.exe") -Force

    $readme = @'
PromiliaEN test build
=====================

PromiliaEN-GUI.exe  Desktop app. Double-click it to choose the game folder and a
                    translation CSV, extract or update a CSV, install the
                    translation, restore the originals, and launch the game.
promiliaen.exe      Console front end. Run "promiliaen.exe --help" for the
                    commands: doctor, extract, update, apply, restore.

The game folder comes from --game-dir "<folder>", then PROMILIAEN_GAME_DIR, then
config/game.local.json. Backups, settings, and staging live under
%LOCALAPPDATA%\PromiliaEN (override the state folder with PROMILIAEN_STATE_DIR
and the settings file with PROMILIAEN_SETTINGS_PATH).

Diagnostics used by the tests:
  PromiliaEN-GUI.exe --self-check [--scale 1.5]
  PROMILIAEN_GUI_SCALE, PROMILIAEN_GUI_SAVE_DIR

This folder is a build artifact. Rebuild it with scripts/stage.ps1.
'@
    Set-Content -Path (Join-Path $Output "README.txt") -Value $readme -Encoding utf8

    Write-Host "Staged:"
    Get-ChildItem $Output | ForEach-Object { Write-Host "  $($_.FullName)" }
} finally {
    Pop-Location
}
