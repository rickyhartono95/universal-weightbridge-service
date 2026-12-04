# Bangun .exe di Windows (butuh Rust stable >= 1.80: https://rustup.rs)
#
#   powershell -ExecutionPolicy Bypass -File build-windows.ps1
#
# Hasil: dist\universal-weightbridge-service_<versi>.exe

$ErrorActionPreference = "Stop"
Set-Location -Path $PSScriptRoot

$Version = (Get-Content -Raw (Join-Path $PSScriptRoot "VERSION")).Trim()
$Out = "dist\universal-weightbridge-service_$Version.exe"

Write-Host "== uji inti =="
cargo test -p weighbridge-core
if ($LASTEXITCODE -ne 0) { throw "uji gagal" }

Write-Host "== bangun .exe =="
cargo build --release -p weightbridge-bridge-app
if ($LASTEXITCODE -ne 0) { throw "build gagal" }

New-Item -ItemType Directory -Force -Path dist | Out-Null
# Satu .exe saja di dist/, selalu dengan nama ber-versi.
Remove-Item dist\*.exe -Force -ErrorAction SilentlyContinue
Copy-Item target\release\WeightbridgeBridge.exe $Out -Force
Copy-Item README.md dist\ -Force
Copy-Item config.example.json dist\ -Force
Copy-Item test-client.html dist\ -Force

Write-Host "== selesai: $Out =="
Get-ChildItem dist | Format-Table Name, Length
