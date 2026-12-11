#!/usr/bin/env bash
# Builds vide release packages for macOS, Windows and Linux from a macOS (Apple Silicon) host.
#
#   scripts/release.sh            # all platforms
#   scripts/release.sh macos      # one or more of: macos windows linux
#
# Host requirements (Homebrew): rustup, cargo-zigbuild, zig, mpv, ffmpeg, dylibbundler, makensis,
# sevenzip. Windows runtime binaries (libmpv-2.dll, ffmpeg.exe, ffprobe.exe) are taken from
# runtime/ if present, otherwise downloaded once into target/pkg-cache/ from the sources the README
# lists (shinchiro/mpv-winbuild-cmake, BtbN/FFmpeg-Builds).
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

VIDEO_EXTS=(mp4 m4v mov mkv webm avi mpg mpeg ts m2ts mts flv wmv)

log() { printf '\033[1;36m==> %s\033[0m\n' "$*"; }

notices() { # $1 = destination file
  cat > "$1" <<EOF
vide $VERSION
https://github.com/YotGun/vide
Licensed under GPL-2.0-or-later.

Bundled third-party software:
  - mpv / libmpv (https://mpv.io), GPL-2.0-or-later
  - FFmpeg: ffmpeg, ffprobe and libraries (https://ffmpeg.org), GPL build, GPL-3.0-or-later
    Source: https://ffmpeg.org/download.html
  - Inter (https://rsms.me/inter), SIL Open Font License 1.1
  - JetBrains Mono (https://www.jetbrains.com/lp/mono), SIL Open Font License 1.1
EOF
}

# ---------------------------------------------------------------- macOS
build_macos() {
  log "macOS: building aarch64-apple-darwin"
  cargo build --release -p vide --target aarch64-apple-darwin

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
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.video</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSHumanReadableCopyright</key><string>GPL-2.0-or-later</string>
  <key>CFBundleDocumentTypes</key><array><dict>
    <key>CFBundleTypeName</key><string>Video</string>
    <key>CFBundleTypeRole</key><string>Viewer</string>
    <key>LSHandlerRank</key><string>Alternate</string>
    <key>CFBundleTypeExtensions</key><array>$exts</array>
    <key>LSItemContentTypes</key><array>
      <string>public.movie</string><string>public.mpeg-4</string><string>com.apple.quicktime-movie</string>
      <string>org.matroska.mkv</string><string>org.webmproject.webm</string><string>public.avi</string>
      <string>public.mpeg</string><string>public.mpeg-2-transport-stream</string>
    </array>
  </dict></array>
</dict></plist>
EOF
  notices "$app/Contents/Resources/THIRD-PARTY-NOTICES.txt"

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
  log "macOS: $dmg"
}

# ---------------------------------------------------------------- Windows
fetch_windows_runtime() {
  local rt="$CACHE/windows"; mkdir -p "$rt"
  for f in libmpv-2.dll ffmpeg.exe ffprobe.exe; do
    [ -f "runtime/$f" ] && cp "runtime/$f" "$rt/$f"
  done
  if [ ! -f "$rt/libmpv-2.dll" ]; then
    log "Windows: downloading libmpv (shinchiro/mpv-winbuild-cmake)"
    local url
    url="$(curl -fsSL https://api.github.com/repos/shinchiro/mpv-winbuild-cmake/releases/latest \
      | grep -o '"browser_download_url": *"[^"]*mpv-dev-x86_64-[0-9][^"]*\.7z"' | grep -v v3 | head -1 | cut -d'"' -f4)"
    curl -fL --sS -o "$CACHE/mpv-dev.7z" "$url"
    7zz e -y -o"$rt" "$CACHE/mpv-dev.7z" libmpv-2.dll >/dev/null
  fi
  if [ ! -f "$rt/ffmpeg.exe" ] || [ ! -f "$rt/ffprobe.exe" ]; then
    # Shared build: ffmpeg.exe and ffprobe.exe share one set of DLLs (about half the size of two
    # static executables).
    log "Windows: downloading FFmpeg (BtbN/FFmpeg-Builds, shared)"
    curl -fL --sS -o "$CACHE/ffmpeg-win64.zip" \
      https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl-shared.zip
    7zz e -y -o"$rt" "$CACHE/ffmpeg-win64.zip" '*/bin/ffmpeg.exe' '*/bin/ffprobe.exe' '*/bin/*.dll' >/dev/null
  fi
}

build_windows() {
  log "Windows: building x86_64-pc-windows-gnu"
  cargo zigbuild --release -p vide --target x86_64-pc-windows-gnu
  fetch_windows_runtime

  local dir="$STAGE/windows/vide"; rm -rf "$STAGE/windows" && mkdir -p "$dir"
  cp target/x86_64-pc-windows-gnu/release/vide.exe "$dir/"
  cp "$CACHE/windows/"*.dll "$CACHE/windows/"{ffmpeg.exe,ffprobe.exe} "$dir/"
  notices "$dir/THIRD-PARTY-NOTICES.txt"

  log "Windows: portable zip"
  local zip="$DIST/vide-$VERSION-windows-x64-portable.zip"; rm -f "$zip"
  (cd "$STAGE/windows" && 7zz a -tzip -mx=9 "$zip" vide >/dev/null)

  log "Windows: NSIS installer"
  # makensis aborts with std::bad_alloc when no locale is set.
  LC_ALL=en_US.UTF-8 makensis -V2 -INPUTCHARSET UTF8 \
    -DVERSION="$VERSION" -DSRCDIR="$dir" -DICON="$ROOT/resources/vide.ico" \
    -DOUTFILE="$DIST/vide-$VERSION-windows-x64-setup.exe" \
    "$ROOT/scripts/windows/vide.nsi"
  log "Windows: done"
}

# ---------------------------------------------------------------- Linux
build_linux() {
  log "Linux: building x86_64-unknown-linux-gnu (glibc 2.31)"
  cargo zigbuild --release -p vide --target x86_64-unknown-linux-gnu.2.31
  local bin="target/x86_64-unknown-linux-gnu/release/vide"

  local mimes=""
  for m in video/mp4 video/x-m4v video/quicktime video/x-matroska video/webm video/x-msvideo \
           video/mpeg video/mp2t video/x-flv video/x-ms-wmv; do mimes+="$m;"; done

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
  notices "$root/usr/share/doc/vide/copyright"
  local size; size="$(du -sk "$root/usr" | cut -f1)"
  cat > "$root/DEBIAN/control" <<EOF
Package: vide
Version: $VERSION
Section: video
Priority: optional
Architecture: amd64
Depends: libmpv2 | libmpv1, ffmpeg, libgl1, libxkbcommon0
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
  notices "$tdir/THIRD-PARTY-NOTICES.txt"
  printf 'Requires system libmpv (libmpv2) and ffmpeg.\n  Debian/Ubuntu: sudo apt install libmpv2 ffmpeg\n  Fedora:        sudo dnf install mpv-libs ffmpeg\n  Arch:          sudo pacman -S mpv ffmpeg\n' > "$tdir/README.txt"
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
