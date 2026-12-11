# Builds vide in release mode and packages a standalone portable ZIP under dist/.
param(
    [string]$Version = "0.2.0"
)

$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $RepoRoot
try {
    $RequiredBins = @("libmpv-2.dll", "ffmpeg.exe", "ffprobe.exe")
    foreach ($bin in $RequiredBins) {
        $binPath = Join-Path $RepoRoot "runtime\$bin"
        if (-not (Test-Path $binPath)) {
            throw "Missing required runtime binary: $binPath. See README.md for download links."
        }
    }

    Write-Host "Building vide (release)..." -ForegroundColor Cyan
    cargo build --workspace --release
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release failed."
    }

    $StageName = "vide-v$Version-windows-x64-portable"
    $DistDir   = Join-Path $RepoRoot "dist"
    $StageDir  = Join-Path $DistDir $StageName
    $ZipPath   = Join-Path $DistDir "$StageName.zip"

    if (Test-Path $StageDir) { Remove-Item -Recurse -Force $StageDir }
    if (Test-Path $ZipPath)  { Remove-Item -Force $ZipPath }
    New-Item -ItemType Directory -Path $StageDir | Out-Null

    Copy-Item (Join-Path $RepoRoot "target\release\vide.exe") -Destination $StageDir
    foreach ($bin in $RequiredBins) {
        Copy-Item (Join-Path $RepoRoot "runtime\$bin") -Destination $StageDir
    }
    if (Test-Path (Join-Path $RepoRoot "README.md")) {
        Copy-Item (Join-Path $RepoRoot "README.md") -Destination $StageDir
    }
    if (Test-Path (Join-Path $RepoRoot "LICENSE")) {
        Copy-Item (Join-Path $RepoRoot "LICENSE") -Destination $StageDir
    }

    Write-Host "Compressing $ZipPath..." -ForegroundColor Cyan
    Compress-Archive -Path "$StageDir\*" -DestinationPath $ZipPath -CompressionLevel Optimal
    Remove-Item -Recurse -Force $StageDir

    $SizeMB = [math]::Round((Get-Item $ZipPath).Length / 1MB, 1)
    Write-Host "Created portable package: $ZipPath ($SizeMB MB)" -ForegroundColor Green
}
finally {
    Pop-Location
}
