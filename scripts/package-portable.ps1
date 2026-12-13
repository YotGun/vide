# Builds vide in release mode and packages a standalone portable ZIP under dist/.
param(
    [string]$Version = "0.2.1"
)

$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $RepoRoot
try {
    & "$PSScriptRoot/release.ps1" windows-stage
    $StageDir = Join-Path $RepoRoot "target/pkg-stage/windows/vide"
    $ZipPath = Join-Path $RepoRoot "dist/vide-v$Version-windows-x64-portable.zip"
    Compress-Archive -Path "$StageDir/*" -DestinationPath $ZipPath -CompressionLevel Optimal -Force
    $SizeMB = [math]::Round((Get-Item $ZipPath).Length / 1MB, 1)
    Write-Host "Created portable package: $ZipPath ($SizeMB MB)" -ForegroundColor Green
}
finally {
    Pop-Location
}
