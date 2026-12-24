# One-shot production build for Windows PowerShell.
# The SPA must be built BEFORE cargo because staticfiles.rs embeds web/dist.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

Write-Host '==> [1/3] install frontend dependencies'
Push-Location (Join-Path $root 'client')
try {
    npm install --no-audit --no-fund
    if (-not $?) { throw 'npm install failed' }

    Write-Host '==> [2/3] build Vue 3 frontend (typecheck + vite build)'
    npm run build
    if (-not $?) { throw 'npm run build failed' }
} finally {
    Pop-Location
}

Write-Host '==> [3/3] build Rust backend (embeds web/dist)'
Push-Location $root
try {
    cargo build --release
    if (-not $?) { throw 'cargo build failed' }
} finally {
    Pop-Location
}

$bin = Join-Path $root 'target\release\singbox-manager-rs.exe'
Write-Host "==> done: $bin"
