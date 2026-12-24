#!/usr/bin/env bash
# Builds vide release packages for macOS, Windows and Linux from a macOS (Apple Silicon) host.
#
#   scripts/release.sh            # all platforms
#   scripts/release.sh macos      # one or more of: macos windows linux
#
# Host requirements (Homebrew): rustup, cargo-zigbuild, zig, mpv, ffmpeg, dylibbundler, makensis,
# sevenzip, mingw-w64 (windres, for vide.exe's icon). Windows runtime binaries (libmpv-2.dll, ffmpeg.exe, ffprobe.exe) are downloaded once
# into target/pkg-cache/ from pinned, checksum-verified builds (WIN_* below).
# Each platform also writes dist/vide-<ver>-<platform>-third-party-sources.tar: the corresponding
# source of the bundled GPL binaries. Upload it to the GitHub release next to the packages.
#
# Output: dist/
#   vide-<ver>-macos-arm64.dmg
#   vide-<ver>-windows-x64-setup.exe, vide-<ver>-windows-x64-portable.zip
#   vide_<ver>_amd64.deb, vide-<ver>-linux-x64.tar.gz
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
export PATH="/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:/opt/homebrew/bin:$PATH"

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
DIST="$ROOT/dist"
CACHE="$ROOT/target/pkg-cache"
STAGE="$ROOT/target/pkg-stage"
mkdir -p "$DIST" "$CACHE"

VIDEO_EXTS=(mp4 m4v mov mkv webm avi mpg mpeg ts m2ts mts flv wmv mp3 m4a aac wav flac ogg opus aiff aif alac wma)

log() { printf '\033[1;36m==> %s\033[0m\n' "$*"; }

# ---------------------------------------------------------------- licensing
# Pinned Windows runtime builds. Bump these together with their SHA-256 (GitHub shows it on the
# release asset). Never point at a moving "latest" asset: we must be able to name, and hand out,
# the exact source of every binary we ship. FFmpeg and libmpv come from a pre-release in our own
# repo, because upstream deletes old builds. To bump one, publish a new windows-runtime-<date>
# pre-release holding the unmodified upstream archives, their sources and their build recipes.
WIN_MPV_URL="https://github.com/YotGun/vide/releases/download/windows-runtime-20261210/mpv-dev-x86_64-20261210-git-afd386480c.7z"
WIN_MPV_SHA256="9f7cb0c52e4e1297aa5ab2e33fe59273b81646a8d93b9361042d8d4c875d3af5"
WIN_MPV_COMMIT="afd386480c"                # mpv-player/mpv commit of that build
WIN_MPV_FFMPEG_COMMIT="a08586ab6"  # FFmpeg embedded in libmpv
WIN_FFMPEG_URL="https://github.com/YotGun/vide/releases/download/windows-runtime-20261210/ffmpeg-n9.1-34-g0cad0744d7-win64-gpl-shared-9.1.zip"
WIN_FFMPEG_SHA256="27eb5461e1ac4375b491de664a405882d1fb60186f4ed74f21cb180847379780"
WIN_FFMPEG_COMMIT="0cad0744d7"             # FFmpeg/FFmpeg commit of that build (n9.1-34)
WIN_MPV_RECIPE_COMMIT="75033c1e5b"     # shinchiro/mpv-winbuild-cmake commit that built libmpv
WIN_FFMPEG_RECIPE_COMMIT="572b5a81cf"  # FFmpeg-Builds/FFmpeg-Builds commit that built FFmpeg
WIN_VULKAN_URL="https://vulkan.lunarg.com/sdk/download/1.4.363.0/windows/VulkanRT-X64-1.4.363.0-Components.zip"
WIN_VULKAN_SHA256="a25a927aa8b9f0371048f1861cf88ac3b9bc9b1fb332c42d897c8ab32695769a"

# Download $1 to $2 and refuse anything whose SHA-256 is not $3.
fetch_pinned() { # $1 = url, $2 = output, $3 = sha256
  if [ ! -f "$2" ] || ! echo "$3  $2" | shasum -a 256 -c - >/dev/null 2>&1; then
    curl -fsSL -o "$2" "$1"
  fi
  if ! echo "$3  $2" | shasum -a 256 -c - >/dev/null 2>&1; then
    echo "error: checksum mismatch for $1" >&2; rm -f "$2"; exit 1
  fi
}

# THIRD-PARTY-NOTICES with the exact versions shipped and where their source is.
notices() { # $1 = destination file, $2 = macos | windows | linux
  {
    cat <<EOF
vide $VERSION
https://github.com/YotGun/vide
Copyright (C) YotGun and vide contributors.

vide is free software; you can redistribute it and/or modify it under the terms of the GNU
General Public License as published by the Free Software Foundation; either version 2 of the
License, or (at your option) any later version. See LICENSE.txt for the full text.
vide source for this exact release: https://github.com/YotGun/vide/archive/refs/tags/v$VERSION.tar.gz

Bundled third-party software
----------------------------
EOF
    case "$2" in
      macos)
        cat <<EOF
  - mpv / libmpv $(brew list --versions mpv | awk '{print $2}') (https://mpv.io), GPL-2.0-or-later
  - FFmpeg $(brew list --versions ffmpeg | awk '{print $2}'): ffmpeg, ffprobe and libraries (https://ffmpeg.org),
    built with --enable-gpl, therefore distributed under the GPL
  - Further shared libraries in Contents/Frameworks (codecs, libass, etc.), each under its own
    free-software license; their exact source archives are published with this release
    (vide-$VERSION-macos-third-party-sources.tar), see below.
EOF
        ;;
      windows)
        cat <<EOF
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
EOF
        ;;
      linux)
        echo "  - none: libmpv and FFmpeg are used from your distribution's packages."
        ;;
    esac
    cat <<EOF
  - Inter (https://rsms.me/inter), SIL Open Font License 1.1 (embedded in the vide binary)
  - JetBrains Mono (https://www.jetbrains.com/lp/mono), SIL Open Font License 1.1 (embedded)

Corresponding source / written offer
------------------------------------
The complete corresponding source code of every GPL component shipped in this package is
published next to the binaries on https://github.com/YotGun/vide/releases/tag/v$VERSION .
In addition, for at least three years from the date of this release, YotGun will provide
anyone a complete machine-readable copy of that source code, for no more than the cost of
physically performing the distribution, on request via https://github.com/YotGun/vide/issues .
EOF
  } > "$1"
}

# License texts that must travel with every package.
license_files() { # $1 = destination directory
  cp LICENSE "$1/LICENSE.txt"
  cp resources/fonts/Inter-OFL.txt resources/fonts/JetBrainsMono-OFL.txt "$1/"
}

# Corresponding source of the GPL binaries we bundle, for upload next to the release.
collect_sources() { # $1 = macos | windows
  local out="$STAGE/sources-$1"; rm -rf "$out"; mkdir -p "$out"
  # The source the binaries are built from: the working tree (tracked and new, non-ignored
  # files), not HEAD, so uncommitted changes are included.
  git ls-files -z --cached --others --exclude-standard \
    | while IFS= read -r -d '' file; do if [ -f "$file" ]; then printf '%s\0' "$file"; fi; done \
    | tar --null -T - -czf "$out/vide-$VERSION.tar.gz" -s "|^|vide-$VERSION/|"
  case "$1" in
    macos)
      # Every Homebrew formula that can end up in the bundle: mpv, ffmpeg and their runtime deps.
      python3 scripts/macos_sources.py "$out" "$CACHE/sources"
      ;;
    windows)
      curl -fsSL -o "$out/mpv-$WIN_MPV_COMMIT.tar.gz" "https://github.com/mpv-player/mpv/archive/$WIN_MPV_COMMIT.tar.gz"
      curl -fsSL -o "$out/ffmpeg-$WIN_FFMPEG_COMMIT.tar.gz" "https://github.com/FFmpeg/FFmpeg/archive/$WIN_FFMPEG_COMMIT.tar.gz"
      curl -fsSL -o "$out/ffmpeg-$WIN_MPV_FFMPEG_COMMIT.tar.gz" "https://github.com/FFmpeg/FFmpeg/archive/$WIN_MPV_FFMPEG_COMMIT.tar.gz"
      curl -fsSL -o "$out/mpv-winbuild-cmake-$WIN_MPV_RECIPE_COMMIT.tar.gz" "https://github.com/shinchiro/mpv-winbuild-cmake/archive/$WIN_MPV_RECIPE_COMMIT.tar.gz"
      curl -fsSL -o "$out/FFmpeg-Builds-$WIN_FFMPEG_RECIPE_COMMIT.tar.gz" "https://github.com/FFmpeg-Builds/FFmpeg-Builds/archive/$WIN_FFMPEG_RECIPE_COMMIT.tar.gz"
      ;;
  esac
  tar -C "$STAGE" -cf "$DIST/vide-$VERSION-$1-third-party-sources.tar" "sources-$1"
}

# ---------------------------------------------------------------- macOS
# a > b for dotted versions ("26.0" > "15.4").
version_gt() {
  [ "$1" != "$2" ] && [ "$(printf '%s\n%s\n' "$1" "$2" | sort -t. -k1,1n -k2,2n -k3,3n | tail -1)" = "$1" ]
}

# Highest LC_BUILD_VERSION minos (or legacy LC_VERSION_MIN_MACOSX) among a bundle's Mach-O files.
macos_bundle_minos() {
  local app="$1" max="11.0" f v
  for f in "$app"/Contents/MacOS/* "$app"/Contents/Frameworks/*.dylib; do
    [ -f "$f" ] || continue
    v="$( (otool -l "$f" 2>/dev/null || true) | awk '/LC_BUILD_VERSION/{b=1} b&&/minos/{print $2; exit} /LC_VERSION_MIN_MACOSX/{m=1} m&&/version/{print $2; exit}')"
    [ -n "$v" ] && version_gt "$v" "$max" && max="$v"
  done
  echo "$max"
}

build_macos() {
  log "macOS: building aarch64-apple-darwin"
  cargo build --locked --release -p vide --target aarch64-apple-darwin

  local app="$STAGE/macos/vide.app"
  rm -rf "$STAGE/macos" && mkdir -p "$app/Contents/"{MacOS,Frameworks,Resources}
  cp target/aarch64-apple-darwin/release/vide "$app/Contents/MacOS/vide"

  local brew; brew="$(brew --prefix)"
  cp "$brew/opt/mpv/lib/libmpv.2.dylib" "$app/Contents/Frameworks/"
  cp "$brew/opt/ffmpeg/bin/ffmpeg" "$brew/opt/ffmpeg/bin/ffprobe" "$app/Contents/MacOS/"
  chmod u+w "$app/Contents/Frameworks/"* "$app/Contents/MacOS/"*

  log "macOS: bundling dylibs"
  install_name_tool -id "@rpath/libmpv.2.dylib" "$app/Contents/Frameworks/libmpv.2.dylib"
  dylibbundler -of -b -cd \
    -x "$app/Contents/Frameworks/libmpv.2.dylib" \
    -x "$app/Contents/MacOS/ffmpeg" \
    -x "$app/Contents/MacOS/ffprobe" \
    -d "$app/Contents/Frameworks/" \
    -p "@executable_path/../Frameworks/" >/dev/null
  # dylibbundler can add the same LC_RPATH twice; dyld refuses to load such an image.
  for f in "$app"/Contents/Frameworks/*.dylib "$app"/Contents/MacOS/ffmpeg "$app"/Contents/MacOS/ffprobe; do
    otool -l "$f" | awk '/LC_RPATH/{getline; getline; print $2}' | sort | uniq -d | while read -r rp; do
      while [ "$(otool -l "$f" | awk '/LC_RPATH/{getline; getline; print $2}' | grep -cxF "$rp")" -gt 1 ]; do
        install_name_tool -delete_rpath "$rp" "$f" 2>/dev/null
      done
    done
  done

  if otool -L "$app"/Contents/Frameworks/*.dylib "$app"/Contents/MacOS/ff* | grep -q '/opt/homebrew'; then
    echo "error: a bundled binary still references Homebrew" >&2
    otool -L "$app"/Contents/Frameworks/*.dylib "$app"/Contents/MacOS/ff* | grep '/opt/homebrew' >&2
    exit 1
  fi

  # The real minimum macOS is the highest deployment target of anything in the bundle: dyld
  # refuses to load a dylib built for a newer macOS. Homebrew bottles target the build host's
  # macOS, so a bundle from Homebrew only runs on that version or newer. Set MACOS_MIN to the
  # version you promise (e.g. 11.0, with dependencies rebuilt using MACOSX_DEPLOYMENT_TARGET)
  # to fail the build instead of shipping binaries that won't load there.
  local minos
  minos="$(macos_bundle_minos "$app")"
  log "macOS: highest deployment target in the bundle is $minos"
  if [ -n "${MACOS_MIN:-}" ] && version_gt "$minos" "$MACOS_MIN"; then
    echo "error: bundle needs macOS $minos but MACOS_MIN=$MACOS_MIN; binaries above it:" >&2
    for f in "$app"/Contents/MacOS/* "$app"/Contents/Frameworks/*.dylib; do
      [ -f "$f" ] || continue
      local v; v="$( (otool -l "$f" 2>/dev/null || true) | awk '/LC_BUILD_VERSION/{b=1} b&&/minos/{print $2; exit}')"
      [ -n "$v" ] && version_gt "$v" "$MACOS_MIN" && echo "  $v  ${f#"$app"/}" >&2
    done
    exit 1
  fi

  log "macOS: icon and Info.plist"
  local iconset="$STAGE/macos/vide.iconset"; mkdir -p "$iconset"
  for s in 16 32 128 256 512; do
    sips -z $s $s resources/logo.png --out "$iconset/icon_${s}x${s}.png" >/dev/null
    local d=$((s * 2)); [ $d -le 512 ] && sips -z $d $d resources/logo.png --out "$iconset/icon_${s}x${s}@2x.png" >/dev/null
  done
  cp resources/logo.png "$iconset/icon_512x512@2x.png"
  iconutil -c icns "$iconset" -o "$app/Contents/Resources/vide.icns"

  local exts=""; for e in "${VIDEO_EXTS[@]}"; do exts+="<string>$e</string>"; done
  cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>io.github.yotgun.vide</string>
  <key>CFBundleName</key><string>vide</string>
  <key>CFBundleDisplayName</key><string>vide</string>
  <key>CFBundleExecutable</key><string>vide</string>
  <key>CFBundleIconFile</key><string>vide</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>$minos</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.video</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSHumanReadableCopyright</key><string>GPL-2.0-or-later</string>
  <key>CFBundleDocumentTypes</key><array><dict>
    <key>CFBundleTypeName</key><string>Media</string>
    <key>CFBundleTypeRole</key><string>Viewer</string>
    <key>LSHandlerRank</key><string>Alternate</string>
    <key>CFBundleTypeExtensions</key><array>$exts</array>
    <key>LSItemContentTypes</key><array>
      <string>public.audio</string><string>public.movie</string><string>public.mpeg-4</string><string>com.apple.quicktime-movie</string>
      <string>org.matroska.mkv</string><string>org.webmproject.webm</string><string>public.avi</string>
      <string>public.mpeg</string><string>public.mpeg-2-transport-stream</string>
    </array>
  </dict></array>
</dict></plist>
EOF
  notices "$app/Contents/Resources/THIRD-PARTY-NOTICES.txt" macos
  license_files "$app/Contents/Resources"

  log "macOS: ad-hoc signing"
  # Inner code first, then the bundle (install_name_tool invalidates arm64 signatures).
  for f in "$app"/Contents/Frameworks/*.dylib "$app"/Contents/MacOS/ffmpeg "$app"/Contents/MacOS/ffprobe; do
    codesign --force --sign - "$f"
  done
  codesign --force --sign - "$app"
  codesign --verify --deep --strict "$app"

  log "macOS: dmg"
  local dmgroot="$STAGE/macos/dmg"; mkdir -p "$dmgroot"
  cp -R "$app" "$dmgroot/"
  ln -s /Applications "$dmgroot/Applications"
  local dmg="$DIST/vide-$VERSION-macos-arm64.dmg"; rm -f "$dmg"
  hdiutil create -volname "vide $VERSION" -srcfolder "$dmgroot" -fs HFS+ -format UDZO -ov "$dmg" >/dev/null
  collect_sources macos
  log "macOS: $dmg"
}

# ---------------------------------------------------------------- Windows
fetch_windows_runtime() {
  # Extracted files live in a folder named after the pinned archives, so a stale or unpinned
  # binary can never be packaged under notices that describe a different build.
  local rt="$CACHE/windows-${WIN_MPV_SHA256:0:12}-${WIN_FFMPEG_SHA256:0:12}"; mkdir -p "$rt"
  for f in libmpv-2.dll ffmpeg.exe ffprobe.exe; do
    if [ -f "runtime/$f" ]; then
      echo "error: runtime/$f would override the pinned build that THIRD-PARTY-NOTICES describes;" >&2
      echo "       remove it, or update the WIN_* pins and notices for your binary." >&2
      exit 1
    fi
  done
  if [ ! -f "$rt/libmpv-2.dll" ]; then
    log "Windows: downloading pinned libmpv (built by shinchiro/mpv-winbuild-cmake)"
    fetch_pinned "$WIN_MPV_URL" "$CACHE/mpv-dev.7z" "$WIN_MPV_SHA256"
    7zz e -y -o"$rt" "$CACHE/mpv-dev.7z" libmpv-2.dll >/dev/null
  fi
  if [ ! -f "$rt/ffmpeg.exe" ] || [ ! -f "$rt/ffprobe.exe" ]; then
    # Shared build: ffmpeg.exe and ffprobe.exe share one set of DLLs (about half the size of two
    # static executables).
    log "Windows: downloading pinned FFmpeg n9.1 (built by FFmpeg-Builds, shared)"
    fetch_pinned "$WIN_FFMPEG_URL" "$CACHE/ffmpeg-win64.zip" "$WIN_FFMPEG_SHA256"
    7zz e -y -o"$rt" "$CACHE/ffmpeg-win64.zip" '*/bin/ffmpeg.exe' '*/bin/ffprobe.exe' '*/bin/*.dll' >/dev/null
  fi
  fetch_pinned "$WIN_VULKAN_URL" "$CACHE/vulkan.zip" "$WIN_VULKAN_SHA256"
  7zz e -y -o"$rt" "$CACHE/vulkan.zip" '*/x64/vulkan-1.dll' '*/VulkanRT-License.txt' >/dev/null
  WIN_RT="$rt"
}

build_windows() {
  # crates/vide/build.rs embeds the icon and version info with windres; without it vide.exe
  # gets the generic exe icon in Explorer, the Start menu, the taskbar and file associations.
  if ! command -v x86_64-w64-mingw32-windres >/dev/null; then
    echo "error: x86_64-w64-mingw32-windres not found (brew install mingw-w64)" >&2
    exit 1
  fi
  log "Windows: building x86_64-pc-windows-gnu"
  cargo zigbuild --release -p vide --target x86_64-pc-windows-gnu
  local exe=target/x86_64-pc-windows-gnu/release/vide.exe
  if ! x86_64-w64-mingw32-objdump -h "$exe" | grep -q '\.rsrc'; then
    echo "error: $exe has no resource section (icon was not embedded)" >&2
    exit 1
  fi
  fetch_windows_runtime

  local dir="$STAGE/windows/vide"; rm -rf "$STAGE/windows" && mkdir -p "$dir"
  cp "$exe" "$dir/"
  cp "$WIN_RT/"*.dll "$WIN_RT/"{ffmpeg.exe,ffprobe.exe} "$dir/"
  notices "$dir/THIRD-PARTY-NOTICES.txt" windows
  license_files "$dir"

  cp "$WIN_RT/VulkanRT-License.txt" "$dir/"
  local binary dll imports
  for binary in "$dir/"*.exe "$dir/"*.dll; do
    imports=$(x86_64-w64-mingw32-objdump -p "$binary" | awk '/DLL Name:/ {print tolower($3)}')
    for dll in $imports; do
      case "$dll" in api-ms-win-*) continue ;; esac
      if [ ! -f "$dir/$dll" ] && ! grep -Fxiq "$dll" scripts/windows/system-dlls.txt; then
        echo "error: $binary requires missing $dll" >&2
        exit 1
      fi
    done
  done

  log "Windows: portable zip"
  local zip="$DIST/vide-$VERSION-windows-x64-portable.zip"; rm -f "$zip"
  (cd "$STAGE/windows" && 7zz a -tzip -mx=9 "$zip" vide >/dev/null)

  log "Windows: NSIS installer"
  # makensis aborts with std::bad_alloc when no locale is set.
  LC_ALL=en_US.UTF-8 makensis -V2 -INPUTCHARSET UTF8 \
    -DVERSION="$VERSION" -DSRCDIR="$dir" -DICON="$ROOT/resources/vide.ico" \
    -DOUTFILE="$DIST/vide-$VERSION-windows-x64-setup.exe" \
    "$ROOT/scripts/windows/vide.nsi"
  collect_sources windows
  log "Windows: done"
}

# ---------------------------------------------------------------- Linux
build_linux() {
  log "Linux: building x86_64-unknown-linux-gnu (glibc 2.31)"
  cargo zigbuild --locked --release -p vide --target x86_64-unknown-linux-gnu.2.31
  local bin="target/x86_64-unknown-linux-gnu/release/vide"

  local mimes=""
  for m in video/mp4 video/x-m4v video/quicktime video/x-matroska video/webm video/x-msvideo \
           video/mpeg video/mp2t video/x-flv video/x-ms-wmv \
           audio/mpeg audio/mp4 audio/aac audio/x-wav audio/flac audio/ogg audio/opus audio/x-aiff audio/x-ms-wma; do mimes+="$m;"; done

  local root="$STAGE/linux/deb"; rm -rf "$STAGE/linux" && mkdir -p "$root"/{DEBIAN,usr/bin,usr/share/applications,usr/share/icons/hicolor/512x512/apps,usr/share/doc/vide}
  install -m755 "$bin" "$root/usr/bin/vide"
  cp resources/logo.png "$root/usr/share/icons/hicolor/512x512/apps/vide.png"
  cat > "$root/usr/share/applications/vide.desktop" <<EOF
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
EOF
  notices "$root/usr/share/doc/vide/copyright" linux
  cat LICENSE >> "$root/usr/share/doc/vide/copyright"
  local size; size="$(du -sk "$root/usr" | cut -f1)"
  cat > "$root/DEBIAN/control" <<EOF
Package: vide
Version: $VERSION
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
EOF
  log "Linux: .deb"
  build_deb "$root" "$DIST/vide_${VERSION}_amd64.deb"

  log "Linux: tar.gz"
  local tdir="$STAGE/linux/vide-$VERSION-linux-x64"; mkdir -p "$tdir"
  install -m755 "$bin" "$tdir/vide"
  cp "$root/usr/share/applications/vide.desktop" resources/logo.png "$tdir/"
  notices "$tdir/THIRD-PARTY-NOTICES.txt" linux
  license_files "$tdir"
  printf 'Requires system libmpv (libmpv2) and FFmpeg 5.1 or newer.\n  Debian/Ubuntu: sudo apt install libmpv2 ffmpeg\n  Fedora:        sudo dnf install mpv-libs ffmpeg\n  Arch:          sudo pacman -S mpv ffmpeg\n' > "$tdir/README.txt"
  tar -C "$STAGE/linux" -czf "$DIST/vide-$VERSION-linux-x64.tar.gz" "vide-$VERSION-linux-x64"
  log "Linux: done"
}

# A .deb is an ar archive of debian-binary, control.tar.gz, data.tar.gz (no dpkg needed).
build_deb() { # $1 = staged root, $2 = output
  local root="$1" out="$2" tmp; tmp="$(mktemp -d)"
  echo "2.0" > "$tmp/debian-binary"
  (cd "$root/DEBIAN" && COPYFILE_DISABLE=1 tar --uid 0 --gid 0 --uname root --gname root -czf "$tmp/control.tar.gz" .)
  (cd "$root" && COPYFILE_DISABLE=1 tar --uid 0 --gid 0 --uname root --gname root --exclude ./DEBIAN -czf "$tmp/data.tar.gz" ./usr)
  rm -f "$out"
  # BSD ar (macOS) writes a symbol table and long-name format dpkg rejects; write plain ar.
  python3 - "$out" "$tmp/debian-binary" "$tmp/control.tar.gz" "$tmp/data.tar.gz" <<'PY'
import os, sys, time
out, *files = sys.argv[1:]
with open(out, "wb") as f:
    f.write(b"!<arch>\n")
    for p in files:
        data = open(p, "rb").read()
        name = os.path.basename(p).encode()
        f.write(b"%-16s%-12d%-6d%-6d%-8s%-10d`\n" % (name, int(time.time()), 0, 0, b"100644", len(data)))
        f.write(data + (b"\n" if len(data) % 2 else b""))
PY
  rm -rf "$tmp"
}

targets=("$@"); [ ${#targets[@]} -eq 0 ] && targets=(macos windows linux)
for t in "${targets[@]}"; do "build_$t"; done
log "Packages in $DIST:"; ls -lh "$DIST" | grep -E 'vide' || true
