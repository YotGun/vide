# Builds vide for Windows x64 with everything it needs to run, in target\pkg-stage\windows\vide.
# Works in the Windows PowerShell that comes with Windows:
#
#   powershell -ExecutionPolicy Bypass -File scripts\build.ps1
#
# Needs Rust (winget install Rustlang.Rustup) and the Visual Studio C++ Build Tools with the
# "Desktop development with C++" workload. libmpv and FFmpeg are downloaded and verified.
# For the installer and the portable ZIP, see release.ps1.
$ErrorActionPreference = 'Stop'

$global:LASTEXITCODE = 0
& "$PSScriptRoot/release.ps1" windows-stage
if ($LASTEXITCODE) { exit $LASTEXITCODE }

$exe = Join-Path (Split-Path -Parent $PSScriptRoot) 'target\pkg-stage\windows\vide\vide.exe'
Write-Host "Ready: $exe" -ForegroundColor Green
