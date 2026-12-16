$ErrorActionPreference="Stop"
Set-Location $PSScriptRoot
New-Item -ItemType Directory -Force work,demo/Indonesia | Out-Null
foreach ($shot in @(@(33972057,"01 - Bali",6,9),@(37304012,"02 - Mount Bromo",0,5.95),@(31549240,"03 - Nusa Penida",5,11))) {
    $f="work/indo$($shot[0]).mp4"
    $local = Get-ChildItem -Path "sources/* - $($shot[0]).mp4" -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($local) { $f=$local.FullName }
    if (!(Test-Path $f)) {curl.exe -fsSL "https://www.pexels.com/download/video/$($shot[0])/" -o $f}
    ../runtime/ffmpeg.exe -loglevel error -y -ss $shot[2] -i $f -t $shot[3] -an -vf "fps=60,scale=1920:1080:flags=lanczos,setsar=1,eq=contrast=1.075:saturation=1.13" -c:v libx264 -crf 15 -preset veryfast -g 60 -keyint_min 60 -sc_threshold 0 -pix_fmt yuv420p "demo/Indonesia/$($shot[1]).mp4"
    if ($LASTEXITCODE) {throw "Unable to prepare $f"}
}


