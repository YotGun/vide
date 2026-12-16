param([string]$Take="take04")
$ErrorActionPreference="Stop"
Set-Location $PSScriptRoot
$exe = (Resolve-Path work/app/target/release/vide-take.exe).Path
$env:Path = (Resolve-Path ../runtime).Path+";"+$env:Path
New-Item -ItemType Directory raw -Force | Out-Null
$dir=(New-Item -ItemType Directory "raw/$Take").FullName
$clip=(Resolve-Path 'demo/Indonesia/01 - Bali.mp4').Path
$p=Start-Process -FilePath $exe -WorkingDirectory $dir -ArgumentList ('"'+$clip+'"') -PassThru
Start-Sleep -Milliseconds 2350
if ($p.HasExited){throw "Capture build exited $($p.ExitCode)"}
$encoder=Start-Process -FilePath (Resolve-Path ../runtime/ffmpeg.exe) -WorkingDirectory $dir -WindowStyle Hidden -ArgumentList @('-hide_banner','-loglevel','warning','-filter_complex','gfxcapture=window_exe=^vide-take.exe$:capture_cursor=0:max_framerate=60,hwdownload,format=bgra,crop=trunc(iw/2)*2:trunc(ih/2)*2,fps=60,format=yuv420p','-an','-c:v','libx264','-crf','13','-preset','ultrafast','-t','26','capture.mp4') -RedirectStandardError "$dir/capture.log" -PassThru
Start-Sleep -Milliseconds 1250
New-Item "$dir/go" -ItemType File | Out-Null
if (!$encoder.WaitForExit(33000)) {throw "Capture timed out"}
Get-Content "$dir/capture.log" -Tail 12
Get-Content "$dir/log.txt" -Tail 18
Get-ChildItem $dir | Select-Object Name,Length
if (Test-Path "$dir/capture.mp4") {ffprobe -v error -show_entries stream=width,height,r_frame_rate,nb_frames "$dir/capture.mp4"}


