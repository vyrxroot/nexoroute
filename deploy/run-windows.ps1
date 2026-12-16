# NEXOROUTE on Windows (personal PC / laptop / home server)
# Usage:  powershell -ExecutionPolicy Bypass -File deploy\run-windows.ps1
$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot\..

if (-not (Test-Path "nexoroute.json")) {
    Copy-Item "nexoroute.example.json" "nexoroute.json"
    Write-Host "Created nexoroute.json from example — edit your keys, then re-run."
    exit 0
}
if (-not (Test-Path "target\release\nexoroute.exe")) {
    Write-Host "Building release binary (first run takes a few minutes)..."
    cargo build --release --locked
}
Write-Host "NEXOROUTE dashboard: http://127.0.0.1:20128"
& ".\target\release\nexoroute.exe" --config ".\nexoroute.json"
