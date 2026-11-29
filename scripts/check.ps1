# One-command check for the patcher repo.
# Usage: powershell -File scripts\check.ps1   (from the repo root)
# Creates .venv on first run, installs requirements, runs the full test suite.
$ErrorActionPreference = "Stop"
Set-Location (Split-Path $PSScriptRoot -Parent)

if (-not (Test-Path ".venv")) {
    python -m venv .venv
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}
& .venv\Scripts\python -m pip install -q -r requirements.txt
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

& .venv\Scripts\python -m pytest -q
exit $LASTEXITCODE
