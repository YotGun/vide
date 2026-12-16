param([string]$Output='work/locked.mp4', [double]$From=0, [double]$To=35, [int]$Workers=5)
$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot
New-Item -ItemType Directory -Path work -Force | Out-Null
$env:HYPERFRAMES_FFMPEG_PATH = (Resolve-Path ../runtime/ffmpeg.exe).Path
$env:HYPERFRAMES_FFPROBE_PATH = (Resolve-Path ../runtime/ffprobe.exe).Path
$env:HYPERFRAMES_TELEMETRY_DISABLED = "1"
$env:PATH=(Resolve-Path ../runtime).Path+";"+$env:PATH
./node_modules/.bin/hyperframes.cmd render film --fps 60 --no-browser-gpu --workers $Workers --quality high --crf 14 --start $From --end $To --output (Join-Path $PSScriptRoot $Output)
if ($LASTEXITCODE) {throw "HyperFrames failed"}



