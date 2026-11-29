# One-command check for the patcher repo.
# Usage: powershell -File scripts\check.ps1   (from the repo root)
# Checks formatting with rustfmt, then runs the Rust test suite.
$ErrorActionPreference = "Stop"
Set-Location (Split-Path $PSScriptRoot -Parent)

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Host "cargo was not found on PATH. Install Rust with rustfmt (see README-SETUP.md)." -ForegroundColor Red
    exit 1
}

cargo fmt --all -- --check
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

cargo test --locked
exit $LASTEXITCODE
