# Windows counterpart of scripts/release.sh: builds the same vide release packages from a Windows
# (x64) host, with the same pinned runtime, notices, license files and source archives.
#
#   .\scripts\release.ps1                 # windows
#   .\scripts\release.ps1 windows linux   # one or more of: windows linux
#   .\scripts\release.ps1 windows-stage   # only the runnable folder; build.ps1 does this
#
# macOS packages need macOS tools (codesign, hdiutil, iconutil, dylibbundler): run release.sh there.
#
# Host requirements: rustup (x86_64-pc-windows-msvc) with the Visual Studio C++ build tools and
# Windows SDK (rc.exe, for vide.exe's icon), curl and tar (built into Windows 10+).
# windows-stage needs nothing else and runs in Windows PowerShell 5.1. On Windows 10, whose tar
# cannot open .7z, it also needs 7-Zip or NanaZip (7z / 7zz).
# Packages need PowerShell 7.4+, git, 7-Zip or NanaZip, and NSIS (makensis; winget install NSIS.NSIS).
# Linux packages additionally need: cargo-zigbuild, zig, rustup target x86_64-unknown-linux-gnu.
# Windows runtime binaries (libmpv-2.dll, ffmpeg.exe, ffprobe.exe) are downloaded once into
# target/pkg-cache/ from pinned, checksum-verified builds (WIN_* below).
# Each platform also writes dist/vide-<ver>-<platform>-third-party-sources.tar: the corresponding
# source of the bundled GPL binaries. Upload it to the GitHub release next to the packages.
#
# Output: dist/
#   vide-<ver>-windows-x64-setup.exe, vide-<ver>-windows-x64-portable.zip
#   vide_<ver>_amd64.deb, vide-<ver>-linux-x64.tar.gz
#
# Keep in step with release.sh: the pins, notices text and package layout must match.
param(
    [Parameter(Position = 0, ValueFromRemainingArguments = $true)]
    [ValidateSet('macos', 'windows', 'windows-stage', 'linux')]
    [string[]]$Targets = @('windows')
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

$Root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Set-Location $Root
[Environment]::CurrentDirectory = $Root   # .NET file APIs resolve relative paths against this

$Version = ((Get-Content Cargo.toml) | Where-Object { $_ -match '^version = "(.*)"' } |
    Select-Object -First 1) -replace '^version = "(.*)"', '$1'
$Dist = Join-Path $Root 'dist'
$Cache = Join-Path $Root 'target/pkg-cache'
$Stage = Join-Path $Root 'target/pkg-stage'
New-Item -ItemType Directory -Force $Dist, $Cache | Out-Null

function Write-Log([string]$Message) { Write-Host "==> $Message" -ForegroundColor Cyan }
function Stop-Release([string]$Message) { Write-Host "error: $Message" -ForegroundColor Red; exit 1 }

# Text files are written with LF endings and no BOM, byte-for-byte what release.sh writes.
function Write-TextFile([string]$Path, [string]$Text) {
    [IO.File]::WriteAllText($Path, ($Text -replace "`r`n", "`n"), [Text.UTF8Encoding]::new($false))
}

function Find-Tool([string[]]$Names, [string[]]$Fallbacks = @()) {
    foreach ($n in $Names) {
        $c = Get-Command $n -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($c) { return $c.Source }
    }
    foreach ($f in $Fallbacks) { if (Test-Path $f) { return $f } }
    return $null
}

# Git's tar takes C: for a host name, so always use the one that comes with Windows.
$Tar = Join-Path $env:SystemRoot 'System32\tar.exe'

function Assert-PowerShell7 {
    if ($PSVersionTable.PSVersion -lt [version]'7.4') {
        Stop-Release 'packages need PowerShell 7.4 or later (winget install Microsoft.PowerShell, then run this with pwsh)'
    }
}

function Get-SevenZip {
    $z = Find-Tool @('7zz', '7z') @("$env:ProgramFiles\7-Zip\7z.exe", "${env:ProgramFiles(x86)}\7-Zip\7z.exe")
    if (-not $z) { Stop-Release '7-Zip not found (winget install 7zip.7zip)' }
    return $z
}

# ---------------------------------------------------------------- licensing
# Pinned Windows runtime builds. Bump these together with their SHA-256 (GitHub shows it on the
# release asset). Never point at a moving "latest" asset: we must be able to name, and hand out,
# the exact source of every binary we ship. FFmpeg and libmpv come from a pre-release in our own
# repo, because upstream deletes old builds. To bump one, publish a new windows-runtime-<date>
# pre-release holding the unmodified upstream archives, their sources and their build recipes.
$WIN_MPV_URL = 'https://github.com/YotGun/vide/releases/download/windows-runtime-20261210/mpv-dev-x86_64-20261210-git-afd386480c.7z'
$WIN_MPV_SHA256 = '9f7cb0c52e4e1297aa5ab2e33fe59273b81646a8d93b9361042d8d4c875d3af5'
$WIN_MPV_COMMIT = 'afd386480c'                # mpv-player/mpv commit of that build
$WIN_MPV_FFMPEG_COMMIT = 'a08586ab6'  # FFmpeg embedded in libmpv
$WIN_FFMPEG_URL = 'https://github.com/YotGun/vide/releases/download/windows-runtime-20261210/ffmpeg-n9.1-34-g0cad0744d7-win64-gpl-shared-9.1.zip'
$WIN_FFMPEG_SHA256 = '27eb5461e1ac4375b491de664a405882d1fb60186f4ed74f21cb180847379780'
$WIN_FFMPEG_COMMIT = '0cad0744d7'             # FFmpeg/FFmpeg commit of that build (n9.1-34)
$WIN_MPV_RECIPE_COMMIT = '75033c1e5b'     # shinchiro/mpv-winbuild-cmake commit that built libmpv
$WIN_FFMPEG_RECIPE_COMMIT = '572b5a81cf'  # FFmpeg-Builds/FFmpeg-Builds commit that built FFmpeg
$WIN_VULKAN_URL = "https://vulkan.lunarg.com/sdk/download/1.4.363.0/windows/VulkanRT-X64-1.4.363.0-Components.zip"
$WIN_VULKAN_SHA256 = "a25a927aa8b9f0371048f1861cf88ac3b9bc9b1fb332c42d897c8ab32695769a"

function Test-Sha256([string]$Path, [string]$Sha256) {
    (Test-Path $Path) -and ((Get-FileHash -Algorithm SHA256 $Path).Hash -eq $Sha256.ToUpperInvariant())
}

# Download $Url to $Out and refuse anything whose SHA-256 is not $Sha256.
function Get-Pinned([string]$Url, [string]$Out, [string]$Sha256) {
    if (-not (Test-Sha256 $Out $Sha256)) { curl.exe -fsSL -o $Out $Url }
    if (-not (Test-Sha256 $Out $Sha256)) {
        Remove-Item -Force -ErrorAction SilentlyContinue $Out
        Stop-Release "checksum mismatch for $Url"
    }
}

# Extract the files matching $Patterns to $Dest without their folders, $Depth levels deep.
function Expand-Files([string]$Archive, [string]$Dest, [int]$Depth, [string[]]$Patterns) {
    # A tar that cannot read the archive is no error here.
    $ErrorActionPreference = 'Continue'
    $PSNativeCommandUseErrorActionPreference = $false
    & $Tar -xf $Archive -C $Dest --strip-components $Depth @Patterns 2>$null
    if ($LASTEXITCODE) {
        & (Get-SevenZip) e -y "-o$Dest" $Archive @Patterns | Out-Null
        if ($LASTEXITCODE) { Stop-Release "could not extract $Archive" }
    }
}

# THIRD-PARTY-NOTICES with the exact versions shipped and where their source is.
function Write-Notices([string]$Path, [string]$Platform) {
    $text = @"
vide $Version
https://github.com/YotGun/vide
Copyright (C) YotGun and vide contributors.

vide is free software; you can redistribute it and/or modify it under the terms of the GNU
General Public License as published by the Free Software Foundation; either version 2 of the
License, or (at your option) any later version. See LICENSE.txt for the full text.
vide source for this exact release: https://github.com/YotGun/vide/archive/refs/tags/v$Version.tar.gz

Bundled third-party software
----------------------------

"@
    switch ($Platform) {
        'windows' {
            $text += @"
  - vulkan-1.dll: LunarG Vulkan Loader 1.4.363.0 (x64), see VulkanRT-License.txt.
    (binary: $WIN_VULKAN_URL, sha256 $WIN_VULKAN_SHA256)
  - libmpv-2.dll: mpv commit $WIN_MPV_COMMIT (https://github.com/mpv-player/mpv/commit/$WIN_MPV_COMMIT),
    GPL-2.0-or-later, built by https://github.com/shinchiro/mpv-winbuild-cmake (recipe $WIN_MPV_RECIPE_COMMIT)
    (binary: $WIN_MPV_URL, sha256 $WIN_MPV_SHA256)
    Includes FFmpeg N-129782-g$WIN_MPV_FFMPEG_COMMIT for playback.
  - ffmpeg.exe, ffprobe.exe and av*/sw*.dll: FFmpeg n9.1 commit $WIN_FFMPEG_COMMIT
    (https://github.com/FFmpeg/FFmpeg/commit/$WIN_FFMPEG_COMMIT), GPL build,
    built by https://github.com/FFmpeg-Builds/FFmpeg-Builds (recipe $WIN_FFMPEG_RECIPE_COMMIT)
    (binary: $WIN_FFMPEG_URL, sha256 $WIN_FFMPEG_SHA256)
  - The libraries statically linked into those builds are listed in the build recipes above;
    the mpv and FFmpeg source archives and both recipes are published with this release.

"@
        }
        'linux' {
            $text += "  - none: libmpv and FFmpeg are used from your distribution's packages.`n"
        }
    }
    $text += @"
  - Inter (https://rsms.me/inter), SIL Open Font License 1.1 (embedded in the vide binary)
  - JetBrains Mono (https://www.jetbrains.com/lp/mono), SIL Open Font License 1.1 (embedded)

Corresponding source / written offer
------------------------------------
The complete corresponding source code of every GPL component shipped in this package is
published next to the binaries on https://github.com/YotGun/vide/releases/tag/v$Version .
In addition, for at least three years from the date of this release, YotGun will provide
anyone a complete machine-readable copy of that source code, for no more than the cost of
physically performing the distribution, on request via https://github.com/YotGun/vide/issues .

"@
    Write-TextFile $Path $text
}

# License texts that must travel with every package.
function Copy-LicenseFiles([string]$Dest) {
    Copy-Item LICENSE (Join-Path $Dest 'LICENSE.txt')
    Copy-Item resources/fonts/Inter-OFL.txt, resources/fonts/JetBrainsMono-OFL.txt $Dest
}

# Corresponding source of the GPL binaries we bundle, for upload next to the release.
function Save-Sources([string]$Platform) {
    $out = Join-Path $Stage "sources-$Platform"
    if (Test-Path $out) { Remove-Item -Recurse -Force $out }
    New-Item -ItemType Directory -Force $out | Out-Null
    # The source the binaries are built from: the working tree (tracked and new, non-ignored
    # files), not HEAD, so uncommitted changes are included.
    # Windows' bsdtar has no -s (path rename), so the archive is written with .NET instead. Git's
    # executable bit is kept, and text files git stores with LF but checked out as CRLF
    # (core.autocrlf) go in with LF, so the archive matches one made on macOS.
    $enc = [Console]::OutputEncoding; [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
    try {
        $modes = @{}
        foreach ($l in ((git ls-files -s -z) -join '') -split "`0") {
            if ($l -match '^(\d+) \S+ \d+\t(.+)$') { $modes[$Matches[2]] = $Matches[1] }
        }
        $files = ((git ls-files -z --eol --cached --others --exclude-standard) -join '') -split "`0" | Where-Object { $_ }
    } finally { [Console]::OutputEncoding = $enc }
    $entries = foreach ($l in $files) {
        if ($l -notmatch '^i/(\S*)\s+w/(\S*)\s+attr/[^\t]*\t(.+)$') { continue }
        $path = $Matches[3]
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { continue } # deleted in working tree
        $entry = @{ Name = "vide-$Version/$path"; Path = (Join-Path $Root $path)
            Mode = $(if ($modes[$path] -eq '100755') { 755 } else { 644 }) }
        if ($Matches[2] -eq 'crlf' -and $Matches[1] -ne 'crlf') {
            $entry.Bytes = [Text.Encoding]::UTF8.GetBytes(([IO.File]::ReadAllText($entry.Path) -replace "`r`n", "`n"))
        }
        $entry
    }
    Write-RootTarGz (Join-Path $out "vide-$Version.tar.gz") @($entries)
    if ($Platform -eq 'windows') {
        curl.exe -fsSL -o (Join-Path $out "mpv-$WIN_MPV_COMMIT.tar.gz") "https://github.com/mpv-player/mpv/archive/$WIN_MPV_COMMIT.tar.gz"
        curl.exe -fsSL -o (Join-Path $out "ffmpeg-$WIN_FFMPEG_COMMIT.tar.gz") "https://github.com/FFmpeg/FFmpeg/archive/$WIN_FFMPEG_COMMIT.tar.gz"
        curl.exe -fsSL -o (Join-Path $out "ffmpeg-$WIN_MPV_FFMPEG_COMMIT.tar.gz") "https://github.com/FFmpeg/FFmpeg/archive/$WIN_MPV_FFMPEG_COMMIT.tar.gz"
        curl.exe -fsSL -o (Join-Path $out "mpv-winbuild-cmake-$WIN_MPV_RECIPE_COMMIT.tar.gz") "https://github.com/shinchiro/mpv-winbuild-cmake/archive/$WIN_MPV_RECIPE_COMMIT.tar.gz"
        curl.exe -fsSL -o (Join-Path $out "FFmpeg-Builds-$WIN_FFMPEG_RECIPE_COMMIT.tar.gz") "https://github.com/FFmpeg-Builds/FFmpeg-Builds/archive/$WIN_FFMPEG_RECIPE_COMMIT.tar.gz"
    }
    & $Tar -C $Stage -cf (Join-Path $Dist "vide-$Version-$Platform-third-party-sources.tar") "sources-$Platform"
}

# ---------------------------------------------------------------- macOS
function Build-Macos {
    Stop-Release 'macOS packages need macOS (codesign, hdiutil, iconutil, dylibbundler): run scripts/release.sh macos on a Mac'
}

# ---------------------------------------------------------------- Windows
# Names of the DLLs a PE file imports, read from its import directory.
function Get-PeImports([string]$Path) {
    $b = [IO.File]::ReadAllBytes($Path)
    $pe = [BitConverter]::ToInt32($b, 0x3C)
    $nsec = [BitConverter]::ToUInt16($b, $pe + 6)
    $optSize = [BitConverter]::ToUInt16($b, $pe + 20)
    $opt = $pe + 24
    $dirs = $opt + $(if ([BitConverter]::ToUInt16($b, $opt) -eq 0x20B) { 112 } else { 96 })
    $sections = for ($i = 0; $i -lt $nsec; $i++) {
        $s = $opt + $optSize + 40 * $i
        [pscustomobject]@{
            Name = [Text.Encoding]::ASCII.GetString($b, $s, 8).TrimEnd([char]0)
            Va   = [BitConverter]::ToUInt32($b, $s + 12)
            Size = [BitConverter]::ToUInt32($b, $s + 16)
            Raw  = [BitConverter]::ToUInt32($b, $s + 20)
        }
    }
    $toOffset = {
        param($rva)
        $sec = $sections | Where-Object { $rva -ge $_.Va -and $rva -lt $_.Va + [Math]::Max($_.Size, 1) } | Select-Object -First 1
        $rva - $sec.Va + $sec.Raw
    }
    $imports = @()
    $impRva = [BitConverter]::ToUInt32($b, $dirs + 8)
    if ($impRva) {
        $d = & $toOffset $impRva
        while ([BitConverter]::ToUInt32($b, $d + 12)) {
            $n = & $toOffset ([BitConverter]::ToUInt32($b, $d + 12)); $e = $n
            while ($b[$e]) { $e++ }
            $imports += [Text.Encoding]::ASCII.GetString($b, $n, $e - $n)
            $d += 20
        }
    }
    [pscustomobject]@{ Sections = $sections.Name; Imports = $imports }
}

function Get-WindowsRuntime {
    # Only verified archives feed the clean staging directory. Never ship local runtime/
    # overrides or stale DLLs left in a cache by an interrupted extraction.
    $rt = Join-Path $Stage 'windows/vide'
    New-Item -ItemType Directory -Force $rt | Out-Null
    Get-Pinned $WIN_VULKAN_URL "$Cache/vulkan.zip" $WIN_VULKAN_SHA256
    Expand-Files "$Cache/vulkan.zip" $rt 2 '*/x64/vulkan-1.dll'
    Expand-Files "$Cache/vulkan.zip" $rt 1 '*/VulkanRT-License.txt'
    Get-Pinned $WIN_MPV_URL "$Cache/mpv-dev.7z" $WIN_MPV_SHA256
    Get-Pinned $WIN_FFMPEG_URL "$Cache/ffmpeg-win64.zip" $WIN_FFMPEG_SHA256
    Expand-Files "$Cache/mpv-dev.7z" $rt 0 'libmpv-2.dll'
    Expand-Files "$Cache/ffmpeg-win64.zip" $rt 2 '*/bin/ffmpeg.exe', '*/bin/ffprobe.exe', '*/bin/*.dll'
    foreach ($tool in 'ffmpeg', 'ffprobe') {
        $banner = (& "$rt/$tool.exe" -version)[0]
        if ($banner -notlike "$tool version *-g$WIN_FFMPEG_COMMIT-*") {
            Stop-Release "Unexpected $tool build in the Windows bundle: $banner"
        }
    }
    return $rt
}

function Test-WindowsBundle([string]$Dir) {
    # The build machine may have extra runtimes in System32 or PATH.
    $system = Get-Content "$Root/scripts/windows/system-dlls.txt"
    $files = Get-ChildItem -LiteralPath $Dir -File
    foreach ($required in 'vide.exe','libmpv-2.dll','vulkan-1.dll','VulkanRT-License.txt','ffmpeg.exe','ffprobe.exe') {
        if ($required -notin $files.Name) { throw "Missing Windows bundle file: $required" }
    }
    foreach ($file in $files | Where-Object Extension -In '.dll','.exe') {
        foreach ($dll in (Get-PeImports $file.FullName).Imports) {
            if ($dll -like 'api-ms-win-*' -or $dll -in $system -or $dll -in $files.Name) { continue }
            throw "$($file.Name) requires $dll, which is missing from the Windows bundle"
        }
    }
}

function New-WindowsStage {
    if (-not (Find-Tool @('cargo'))) {
        Stop-Release 'cargo not found (winget install Rustlang.Rustup, then open a new terminal)'
    }

    # release.sh cross-builds x86_64-pc-windows-gnu, which needs no Visual C++ runtime. The native
    # equivalent is MSVC with the C runtime linked statically (+crt-static), so vide.exe still
    # runs on a clean Windows without the VC++ redistributable. With an explicit --target,
    # RUSTFLAGS does not reach build scripts, and the build gets its own target/ folder.
    $target = 'x86_64-pc-windows-msvc'
    Write-Log "Windows: building $target (static CRT)"
    $oldFlags = $env:RUSTFLAGS
    try {
        $env:RUSTFLAGS = (@($oldFlags, '-C target-feature=+crt-static') | Where-Object { $_ }) -join ' '
        $PSNativeCommandUseErrorActionPreference = $false
        cargo build --release --locked -p vide --target $target
        if ($LASTEXITCODE) {
            Stop-Release ("the build failed. If link.exe or rc.exe is missing, install the Visual Studio C++ " +
                "Build Tools with 'Desktop development with C++'; if the target is, run: rustup target add $target")
        }
    } finally {
        $PSNativeCommandUseErrorActionPreference = $true
        $env:RUSTFLAGS = $oldFlags
    }
    $exe = "target/$target/release/vide.exe"

    # crates/vide/build.rs embeds the icon and version info; without it vide.exe gets the generic
    # exe icon in Explorer, the Start menu, the taskbar and file associations.
    if ((Get-Item $exe).VersionInfo.ProductVersion -ne $Version) {
        Stop-Release "vide.exe version does not match $Version"
    }
    $pe = Get-PeImports $exe
    if ($pe.Sections -notcontains '.rsrc') { Stop-Release "$exe has no resource section (icon was not embedded)" }
    $vc = $pe.Imports | Where-Object { $_ -match '^(vcruntime|msvcp|api-ms-win-crt-)' }
    if ($vc) { Stop-Release "$exe depends on the Visual C++ runtime ($($vc -join ', ')); it must be linked statically" }
    if (Test-Path "$Stage/windows") { Remove-Item -Recurse -Force "$Stage/windows" }
    $dir = Get-WindowsRuntime
    Copy-Item $exe $dir
    Write-Notices (Join-Path $dir 'THIRD-PARTY-NOTICES.txt') windows
    Copy-LicenseFiles $dir

    Test-WindowsBundle $dir
}

function Build-Windows {
    Assert-PowerShell7
    $makensis = Find-Tool @('makensis') @("${env:ProgramFiles(x86)}\NSIS\makensis.exe", "$env:ProgramFiles\NSIS\makensis.exe")
    if (-not $makensis) { Stop-Release 'makensis not found (winget install NSIS.NSIS)' }
    New-WindowsStage
    $dir = Join-Path $Stage 'windows/vide'
    Write-Log 'Windows: portable zip'
    $zip = Join-Path $Dist "vide-$Version-windows-x64-portable.zip"
    Remove-Item -Force -ErrorAction SilentlyContinue $zip
    Push-Location "$Stage/windows"
    try { & (Get-SevenZip) a -tzip -mx=9 $zip vide | Out-Null } finally { Pop-Location }

    Write-Log 'Windows: NSIS installer'
    & $makensis -V2 -INPUTCHARSET UTF8 `
        "-DVERSION=$Version" "-DSRCDIR=$dir" "-DICON=$Root\resources\vide.ico" `
        "-DOUTFILE=$Dist\vide-$Version-windows-x64-setup.exe" `
        "$Root\scripts\windows\vide.nsi"
    Save-Sources windows
    Write-Log 'Windows: done'
}

# ---------------------------------------------------------------- Linux
# Write a gzipped tar of $Entries (@{ Name; Path or Bytes; Mode } or @{ Name; Dir }) owned by root.
# Windows files carry no Unix permissions, so modes are set explicitly (.NET TarWriter).
function Write-RootTarGz([string]$Out, [object[]]$Entries) {
    $fs = [IO.File]::Create($Out)
    try {
        $gz = [IO.Compression.GZipStream]::new($fs, [IO.Compression.CompressionLevel]::Optimal)
        $tw = [System.Formats.Tar.TarWriter]::new($gz, [System.Formats.Tar.TarEntryFormat]::Gnu, $false)
        try {
            foreach ($e in $Entries) {
                $type = if ($e.Dir) { [System.Formats.Tar.TarEntryType]::Directory } else { [System.Formats.Tar.TarEntryType]::RegularFile }
                $entry = [System.Formats.Tar.GnuTarEntry]::new($type, $e.Name)
                $entry.Uid = 0; $entry.Gid = 0; $entry.UserName = 'root'; $entry.GroupName = 'root'
                $entry.Mode = [IO.UnixFileMode]$(if ($e.Dir -or $e.Mode -eq 755) { 493 } else { 420 }) # 0755 / 0644
                $entry.ModificationTime = [DateTimeOffset]::UtcNow
                if ($e.Bytes) { $entry.DataStream = [IO.MemoryStream]::new([byte[]]$e.Bytes) }
                elseif (-not $e.Dir) { $entry.DataStream = [IO.File]::OpenRead($e.Path) }
                try { $tw.WriteEntry($entry) } finally { if ($entry.DataStream) { $entry.DataStream.Dispose() } }
            }
        } finally { $tw.Dispose(); $gz.Dispose() }
    } finally { $fs.Dispose() }
}

# Tar entries for everything under $Dir, named $Prefix/<relative path>; files in $Executables get 0755.
function Get-TreeEntries([string]$Dir, [string]$Prefix, [string[]]$Executables = @()) {
    $base = (Resolve-Path $Dir).Path.TrimEnd('\') + '\'
    $items = Get-ChildItem -Recurse -Force $Dir | Sort-Object FullName
    @{ Name = "$Prefix/"; Dir = $true }
    foreach ($i in $items) {
        $rel = $i.FullName.Substring($base.Length) -replace '\\', '/'
        $name = if ($Prefix -eq '.') { "./$rel" } else { "$Prefix/$rel" }
        if ($i.PSIsContainer) { @{ Name = "$name/"; Dir = $true } }
        else { @{ Name = $name; Path = $i.FullName; Mode = $(if ($Executables -contains $rel) { 755 } else { 644 }) } }
    }
}

function Build-Linux {
    Assert-PowerShell7
    if (-not (Find-Tool @('cargo-zigbuild'))) { Stop-Release 'cargo-zigbuild not found (cargo install cargo-zigbuild)' }
    if (-not (Find-Tool @('zig'))) { Stop-Release 'zig not found (winget install zig.zig)' }
    if ((rustup target list --installed) -notcontains 'x86_64-unknown-linux-gnu') {
        Stop-Release 'rustup target x86_64-unknown-linux-gnu missing (rustup target add x86_64-unknown-linux-gnu)'
    }
    Write-Log 'Linux: building x86_64-unknown-linux-gnu (glibc 2.31)'
    cargo zigbuild --release -p vide --target x86_64-unknown-linux-gnu.2.31
    $bin = 'target/x86_64-unknown-linux-gnu/release/vide'

    $mimes = (@('video/mp4', 'video/x-m4v', 'video/quicktime', 'video/x-matroska', 'video/webm', 'video/x-msvideo',
            'video/mpeg', 'video/mp2t', 'video/x-flv', 'video/x-ms-wmv',
            'audio/mpeg', 'audio/mp4', 'audio/aac', 'audio/x-wav', 'audio/flac', 'audio/ogg',
            'audio/opus', 'audio/x-aiff', 'audio/x-ms-wma') | ForEach-Object { "$_;" }) -join ''

    $root = Join-Path $Stage 'linux/deb'
    if (Test-Path "$Stage/linux") { Remove-Item -Recurse -Force "$Stage/linux" }
    foreach ($d in 'DEBIAN', 'usr/bin', 'usr/share/applications', 'usr/share/icons/hicolor/512x512/apps', 'usr/share/doc/vide') {
        New-Item -ItemType Directory -Force (Join-Path $root $d) | Out-Null
    }
    Copy-Item $bin "$root/usr/bin/vide"
    Copy-Item resources/logo.png "$root/usr/share/icons/hicolor/512x512/apps/vide.png"
    Write-TextFile "$root/usr/share/applications/vide.desktop" @"
[Desktop Entry]
Type=Application
Name=vide
GenericName=Media Viewer
Comment=Fast media viewer with frame-exact trimming
Exec=vide %F
Icon=vide
Terminal=false
Categories=AudioVideo;Video;Player;
MimeType=$mimes

"@
    $copyright = "$root/usr/share/doc/vide/copyright"
    Write-Notices $copyright linux
    [IO.File]::AppendAllText($copyright, ([IO.File]::ReadAllText("$Root/LICENSE") -replace "`r`n", "`n"))
    # du -sk: total size in KiB, each file rounded up to a 4 KiB block.
    $size = 0
    Get-ChildItem -Recurse -Force "$root/usr" | ForEach-Object { $size += 4 * [Math]::Ceiling($(if ($_.PSIsContainer) { 4096 } else { [Math]::Max($_.Length, 1) }) / 4096) }
    $size += 4
    Write-TextFile "$root/DEBIAN/control" @"
Package: vide
Version: $Version
Section: video
Priority: optional
Architecture: amd64
Depends: libmpv2, ffmpeg (>= 5.1), libgl1, libxkbcommon0
Installed-Size: $size
Maintainer: YotGun <https://github.com/YotGun/vide>
Homepage: https://github.com/YotGun/vide
Description: Fast media viewer with frame-exact video trimming
 vide is a native Rust media viewer built on libmpv with lossless,
 frame-exact trimming powered by FFmpeg.

"@
    Write-Log 'Linux: .deb'
    Build-Deb $root (Join-Path $Dist "vide_${Version}_amd64.deb")

    Write-Log 'Linux: tar.gz'
    $tname = "vide-$Version-linux-x64"
    $tdir = Join-Path $Stage "linux/$tname"
    New-Item -ItemType Directory -Force $tdir | Out-Null
    Copy-Item $bin "$tdir/vide"
    Copy-Item "$root/usr/share/applications/vide.desktop", resources/logo.png $tdir
    Write-Notices "$tdir/THIRD-PARTY-NOTICES.txt" linux
    Copy-LicenseFiles $tdir
    Write-TextFile "$tdir/README.txt" ("Requires system libmpv (libmpv2) and FFmpeg 5.1 or newer.`n" +
        "  Debian/Ubuntu: sudo apt install libmpv2 ffmpeg`n" +
        "  Fedora:        sudo dnf install mpv-libs ffmpeg`n" +
        "  Arch:          sudo pacman -S mpv ffmpeg`n")
    Write-RootTarGz (Join-Path $Dist "$tname.tar.gz") @(Get-TreeEntries $tdir $tname @('vide'))
    Write-Log 'Linux: done'
}

# A .deb is an ar archive of debian-binary, control.tar.gz, data.tar.gz (no dpkg needed).
function Build-Deb([string]$Root, [string]$Out) {
    $tmp = Join-Path $Stage "linux/deb-tmp"
    New-Item -ItemType Directory -Force $tmp | Out-Null
    Write-TextFile "$tmp/debian-binary" "2.0`n"
    Write-RootTarGz "$tmp/control.tar.gz" @(Get-TreeEntries "$Root/DEBIAN" '.')
    Write-RootTarGz "$tmp/data.tar.gz" @(Get-TreeEntries "$Root/usr" './usr' @('bin/vide'))
    Remove-Item -Force -ErrorAction SilentlyContinue $Out
    # Plain ar format (no symbol table, short names), as dpkg expects.
    $fs = [IO.File]::Create($Out)
    try {
        $w = { param([byte[]]$bytes) $fs.Write($bytes, 0, $bytes.Length) }
        & $w ([Text.Encoding]::ASCII.GetBytes("!<arch>`n"))
        $now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
        foreach ($p in "$tmp/debian-binary", "$tmp/control.tar.gz", "$tmp/data.tar.gz") {
            $bytes = [IO.File]::ReadAllBytes($p)
            $hdr = '{0,-16}{1,-12}{2,-6}{3,-6}{4,-8}{5,-10}`' -f (Split-Path -Leaf $p), $now, 0, 0, '100644', $bytes.Length
            & $w ([Text.Encoding]::ASCII.GetBytes("$hdr`n"))
            & $w $bytes
            if ($bytes.Length % 2) { & $w ([byte[]]@(10)) }
        }
    } finally { $fs.Dispose() }
    Remove-Item -Recurse -Force $tmp
}

foreach ($t in $Targets) {
    switch ($t) {
        'macos' { Build-Macos }
        'windows' { Build-Windows }
        'windows-stage' { New-WindowsStage }
        'linux' { Build-Linux }
    }
}
if (-not ($Targets -ne 'windows-stage')) { exit 0 }
Write-Log "Packages in ${Dist}:"
Get-ChildItem $Dist -File | Where-Object Name -Match 'vide' | Format-Table Name, @{ n = 'Size'; e = { '{0:N1} MB' -f ($_.Length / 1MB) } } -AutoSize
