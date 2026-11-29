# Run the full checks, then tag and push the tested version.
#
# Usage:
#   powershell -File scripts\release.ps1 -DryRun   Run checks and print the tag commands
#   powershell -File scripts\release.ps1           Run checks, create the tag, and push it
#
# A dry run never creates or pushes a tag and works from a clean checkout.
param(
    [switch]$DryRun,
    [string]$Remote = "origin"
)
$ErrorActionPreference = "Stop"
Set-Location (Split-Path $PSScriptRoot -Parent)

$cargo = Get-Content -LiteralPath "Cargo.toml" -Raw
if ($cargo -notmatch '(?m)^version\s*=\s*"([^"]+)"') {
    Write-Host "Cargo.toml does not declare a package version." -ForegroundColor Red
    exit 1
}
$version = $Matches[1]
$tag = "v$version"

Write-Host "Checking PromiliaEN $tag"
& powershell -NoProfile -File (Join-Path $PSScriptRoot "check.ps1")
if ($LASTEXITCODE -ne 0) {
    Write-Host "Checks failed; no tag was created." -ForegroundColor Red
    exit $LASTEXITCODE
}

$status = git status --porcelain
if ($status) {
    if ($DryRun) {
        Write-Host "Dry run: the working tree has uncommitted changes; a real release requires a clean tree." -ForegroundColor Yellow
    } else {
        Write-Host "The working tree is dirty; commit or stash before releasing." -ForegroundColor Red
        exit 1
    }
}

& git rev-parse -q --verify "refs/tags/$tag" *> $null
if ($LASTEXITCODE -eq 0) {
    Write-Host "Tag $tag already exists." -ForegroundColor Red
    exit 1
}

if ($DryRun) {
    Write-Host "Dry run: checks passed for $tag."
    Write-Host "Would run:"
    Write-Host "  git tag -a $tag -m `"PromiliaEN $tag`""
    Write-Host "  git push $Remote $tag"
    exit 0
}

& git tag -a $tag -m "PromiliaEN $tag"
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
& git push $Remote $tag
exit $LASTEXITCODE
