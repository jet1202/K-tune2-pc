#!/usr/bin/env bash
# Builds target/macos/K-tune.app and K-tune-<version>-macos-<arch>.dmg on a Mac.
#
#   brew install dylibbundler librsvg    # (CI: rsvg-convert from conda-forge, dylibbundler from source)
#   micromamba create -p ~/mpv-conda -c conda-forge mpv     # libmpv for old macOS versions
#   MPV_PREFIX=~/mpv-conda bash scripts/build-macos.sh
#
# Homebrew's mpv works too (no MPV_PREFIX), but Homebrew builds for the macOS it runs on,
# so the app then only runs on that macOS version or newer. conda-forge builds for 10.13
# (Intel) / 11.0 (Apple silicon). MIN_MACOS (default 11.0) is checked.
#
# The app is not signed with a Developer ID and not notarized (only the ad-hoc signature
# Apple silicon needs to run code). After copying it to Applications:
#   xattr -dr com.apple.quarantine /Applications/K-tune.app
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
ARCH=$(uname -m) # arm64 / x86_64
BREW=$(brew --prefix 2>/dev/null || echo /opt/homebrew)
MPV_LIB="${MPV_PREFIX:-$BREW}/lib"
MIN_MACOS="${MIN_MACOS:-11.0}"
OUT=target/macos
APP=$OUT/K-tune.app
NAME=K-tune-$VERSION-macos-$ARCH
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

echo "== K-tune $VERSION ($ARCH)"
rm -rf "$OUT"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Frameworks" "$APP/Contents/Resources"

echo "== cargo build"
MACOSX_DEPLOYMENT_TARGET=11.0 cargo build --release
cp target/release/k-tune "$APP/Contents/MacOS/k-tune"

echo "== libmpv and the libraries it needs"
cp -L "$MPV_LIB/libmpv.2.dylib" "$APP/Contents/Frameworks/"
chmod u+w "$APP/Contents/Frameworks/libmpv.2.dylib"
# Symbols left for dyld to find anywhere ("-undefined dynamic_lookup") abort when called if
# nothing provides them, which only shows on the user's Mac.
if nm -m "$APP/Contents/Frameworks/libmpv.2.dylib" | grep "dynamically looked up"; then
    echo "error: libmpv has unresolved symbols (above)" >&2
    exit 1
fi
# Its own id still names the build path (K-tune dlopens it by full path anyway).
install_name_tool -id @loader_path/libmpv.2.dylib "$APP/Contents/Frameworks/libmpv.2.dylib" 2>/dev/null
# Copies every non-system dependency next to libmpv and points the references there.
dylibbundler -b -of -x "$APP/Contents/Frameworks/libmpv.2.dylib" \
    -d "$APP/Contents/Frameworks" -p @loader_path/ -s "$MPV_LIB" </dev/null >"$TMP/dylibbundler.log" 2>&1 \
    || { tail -40 "$TMP/dylibbundler.log" >&2; exit 1; }
# dylibbundler rewrites every rpath to @loader_path/, but the Swift runtime (@rpath/libswift*)
# lives in /usr/lib/swift on macOS.
for f in "$APP/Contents/Frameworks/"*.dylib; do
    if otool -L "$f" | grep -q '@rpath/libswift'; then
        install_name_tool -add_rpath /usr/lib/swift "$f" 2>/dev/null || true
    fi
done
if otool -L "$APP/Contents/Frameworks/"*.dylib | grep -E "^\s+(${MPV_PREFIX:-$BREW}|$BREW|/usr/local|/opt/homebrew)/"; then
    echo "error: a bundled library still points outside the app" >&2
    exit 1
fi
# The oldest macOS the bundle runs on is the highest minimum among its libraries (Homebrew
# builds them for the macOS of the build machine).
echo "minimum macOS per library:"
for f in "$APP/Contents/MacOS/k-tune" "$APP/Contents/Frameworks/"*.dylib; do
    printf '  %-6s %s\n' "$(otool -l "$f" | awk '/LC_BUILD_VERSION/{b=1} b&&/minos/{print $2; exit}')" "$(basename "$f")"
done | sort -t. -k1,1nr -k2,2nr >"$TMP/minos.txt"
head -8 "$TMP/minos.txt"
NEWEST=$(head -1 "$TMP/minos.txt" | awk '{print $1}')
if [ "$(printf '%s\n%s\n' "$NEWEST" "$MIN_MACOS" | sort -t. -k1,1n -k2,2n | tail -1)" != "$MIN_MACOS" ]; then
    echo "error: the bundle needs macOS $NEWEST, more than MIN_MACOS=$MIN_MACOS" >&2
    exit 1
fi
echo "bundled $(ls "$APP/Contents/Frameworks" | wc -l | tr -d ' ') libraries, $(du -sh "$APP/Contents/Frameworks" | cut -f1)"

echo "== yt-dlp"
YT="$APP/Contents/Resources/yt-dlp"
mkdir -p "$YT"
if curl -fsSL -o "$TMP/yt-dlp.zip" https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_macos.zip; then
    # "onedir" build: starts much faster than the single-file one.
    mkdir "$TMP/yt-dlp"
    unzip -q "$TMP/yt-dlp.zip" -d "$TMP/yt-dlp"
    EXE=$(find "$TMP/yt-dlp" -type f -name 'yt-dlp_macos' | head -1)
    [ -n "$EXE" ] || { echo "error: yt-dlp_macos not found in the zip" >&2; exit 1; }
    cp -R "$(dirname "$EXE")"/. "$YT/"
    mv "$YT/yt-dlp_macos" "$YT/yt-dlp"
else
    curl -fsSL -o "$YT/yt-dlp" https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_macos
fi
chmod +x "$YT/yt-dlp"
echo "yt-dlp $("$YT/yt-dlp" --version)"

echo "== Deno (JavaScript for yt-dlp; K-tune puts this folder on its PATH)"
DENO="$APP/Contents/Resources/deno"
DENO_ARCH=$([ "$ARCH" = arm64 ] && echo aarch64 || echo x86_64)
mkdir -p "$DENO"
curl -fsSL -o "$TMP/deno.zip" "https://github.com/denoland/deno/releases/latest/download/deno-$DENO_ARCH-apple-darwin.zip"
unzip -q "$TMP/deno.zip" -d "$DENO"
chmod +x "$DENO/deno"
"$DENO/deno" --version | head -1
curl -fsSL -o "$DENO/LICENSE.md" https://raw.githubusercontent.com/denoland/deno/main/LICENSE.md
DENO_MIN=$(otool -l "$DENO/deno" | awk '/LC_BUILD_VERSION/{b=1} b&&/minos/{print $2; exit}')
echo "Deno needs macOS $DENO_MIN"
if [ "$(printf '%s\n%s\n' "$DENO_MIN" "$MIN_MACOS" | sort -t. -k1,1n -k2,2n | tail -1)" != "$MIN_MACOS" ]; then
    echo "error: Deno needs macOS $DENO_MIN, more than MIN_MACOS=$MIN_MACOS" >&2
    exit 1
fi

echo "== icon"
ICONSET="$TMP/icon.iconset"
mkdir "$ICONSET"
rsvg-convert -w 1024 -h 1024 assets/icon.svg -o "$TMP/icon.png"
for s in 16 32 128 256 512; do
    sips -z $s $s "$TMP/icon.png" --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
    sips -z $((s * 2)) $((s * 2)) "$TMP/icon.png" --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/icon.icns"

echo "== Info.plist"
cat >"$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>K-tune</string>
    <key>CFBundleDisplayName</key><string>K-tune</string>
    <key>CFBundleIdentifier</key><string>io.github.virtual-ict-lab.k-tune</string>
    <key>CFBundleExecutable</key><string>k-tune</string>
    <key>CFBundleIconFile</key><string>icon</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$VERSION</string>
    <key>CFBundleVersion</key><string>$VERSION</string>
    <key>LSMinimumSystemVersion</key><string>$MIN_MACOS</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.music</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSHumanReadableCopyright</key><string>GPL-3.0</string>
</dict>
</plist>
EOF
cp README.md LICENSE THIRD-PARTY-NOTICES.md "$APP/Contents/Resources/"

echo "== ad-hoc signature"
find "$APP/Contents/Frameworks" -name '*.dylib' -exec codesign --force --sign - {} \;
codesign --force --deep --sign - "$APP"
codesign --verify --verbose "$APP"

echo "== dmg"
DMGROOT="$TMP/dmg"
mkdir "$DMGROOT"
cp -R "$APP" "$DMGROOT/"
ln -s /Applications "$DMGROOT/Applications"
cat >"$DMGROOT/はじめにお読みください - Read me first.txt" <<'EOF'
K-tune for macOS

1. K-tune.app を Applications フォルダにドラッグします。
2. この版は Apple の公証を受けていないため、ターミナルで次を一度実行してください
   （実行しないと「壊れているため開けません」と表示されます）:

     xattr -dr com.apple.quarantine /Applications/K-tune.app

YouTube の処理に使う Deno はアプリに同梱しています（別途インストール不要）。

1. Drag K-tune.app into the Applications folder.
2. This build is not notarized by Apple. Run this once in Terminal
   (otherwise macOS says the app "is damaged and can't be opened"):

     xattr -dr com.apple.quarantine /Applications/K-tune.app

Deno (needed for YouTube) is included in the app; no separate install.
EOF
hdiutil create -volname "K-tune $VERSION" -srcfolder "$DMGROOT" -ov -format UDZO "$OUT/$NAME.dmg" >/dev/null
ditto -c -k --keepParent "$APP" "$OUT/$NAME.app.zip"

echo "== done"
ls -lh "$OUT"
shasum -a 256 "$OUT/$NAME.dmg" "$OUT/$NAME.app.zip"
