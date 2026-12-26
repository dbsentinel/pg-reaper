# PG REAPER — gera pg-reaper.exe release e instalador Windows NSIS (Rust + Tauri v2)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"

Set-Location $root
npx --yes @tauri-apps/cli@2 build --bundles nsis

Write-Host ""
Write-Host "Artefatos gerados:" -ForegroundColor Green
Write-Host "  Portatil:   $root\src-tauri\target\release\pg-reaper.exe"
Write-Host "  Instalador: $root\src-tauri\target\release\bundle\nsis\"
