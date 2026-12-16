param([string]$Picture='work/locked.mp4')
$ErrorActionPreference="Stop"
Set-Location $PSScriptRoot
New-Item -ItemType Directory -Path out -Force | Out-Null
$ffmpeg=(Resolve-Path ../runtime/ffmpeg.exe).Path
$credits=Get-Content credits.txt -Raw
Copy-Item credits.txt out/credits.txt -Force
$master="out/vide-launch-1080p60.mp4"
$short="out/vide-social-1080p60.mp4"
& $ffmpeg -v error -y -i $Picture -i film/assets/score.wav -map 0:v:0 -map 1:a:0 -c:v copy -c:a aac -b:a 256k -ar 48000 -movflags +faststart -metadata "comment=$credits" -metadata 'title=vide | Play. Trim. Done.' $master
if ($LASTEXITCODE) {throw "Master mux failed"}

# Source frame in (inclusive) and frame out (exclusive), at 60 fps.
$edits=@(@(0,120),@(210,300),@(384,444),@(534,594),@(703,823),@(863,923),@(1154,1214),@(1281,1371),@(1380,1500),@(1880,2000))
$frames=($edits | ForEach-Object {$_[1]-$_[0]} | Measure-Object -Sum).Sum
if ($frames -ne 900){throw "Invalid social edit"}
$keep=($edits | ForEach-Object {"between(n,$($_[0]),$($_[1]-1))"}) -join '+'
& $ffmpeg -v error -y -i $Picture -i film/assets/short.wav -map 0:v:0 -map 1:a:0 -vf "select='$keep',setpts=N/(60*TB),fade=t=out:s=888:n=12" -r 60 -pix_fmt yuv420p -c:v libx264 -preset fast -crf 15 -c:a aac -b:a 256k -ar 48000 -movflags +faststart -metadata "comment=$credits" -metadata 'title=vide | Indonesia' $short
if ($LASTEXITCODE) {throw "Social edit failed"}
foreach ($path in $master,$short) {
    & ../runtime/ffprobe.exe -v error -show_entries stream=codec_name,width,height,avg_frame_rate,duration,nb_frames,sample_rate,channels $path
}

