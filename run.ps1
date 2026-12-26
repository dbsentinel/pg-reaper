# PG REAPER — executa em modo dev (Rust + Tauri v2, sem Docker, sem CMD)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"

Set-Location $root
npx --yes @tauri-apps/cli@2 dev
