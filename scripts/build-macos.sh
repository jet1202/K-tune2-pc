#!/usr/bin/env bash
# Builds target/macos/K-tune.app and K-tune-<version>-macos-<arch>.dmg on a Mac.
#
#   brew install mpv dylibbundler librsvg
#   bash scripts/build-macos.sh
#
# The app is not signed with a Developer ID and not notarized (only the ad-hoc signature
# Apple silicon needs to run code). After copying it to Applications:
#   xattr -dr com.apple.quarantine /Applications/K-tune.app
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
ARCH=$(uname -m) # arm64 / x86_64
BREW=$(brew --prefix)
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
cp -L "$BREW/lib/libmpv.2.dylib" "$APP/Contents/Frameworks/"
chmod u+w "$APP/Contents/Frameworks/libmpv.2.dylib"
# Its own id still names the Homebrew path (K-tune dlopens it by full path anyway).
install_name_tool -id @loader_path/libmpv.2.dylib "$APP/Contents/Frameworks/libmpv.2.dylib" 2>/dev/null
# Copies every non-system dependency next to libmpv and points the references there.
dylibbundler -b -of -x "$APP/Contents/Frameworks/libmpv.2.dylib" \
    -d "$APP/Contents/Frameworks" -p @loader_path/ -s "$BREW/lib" </dev/null >"$TMP/dylibbundler.log" 2>&1 \
    || { tail -40 "$TMP/dylibbundler.log" >&2; exit 1; }
# dylibbundler rewrites every rpath to @loader_path/, but the Swift runtime (@rpath/libswift*)
# lives in /usr/lib/swift on macOS.
for f in "$APP/Contents/Frameworks/"*.dylib; do
    if otool -L "$f" | grep -q '@rpath/libswift'; then
        install_name_tool -add_rpath /usr/lib/swift "$f" 2>/dev/null || true
    fi
done
if otool -L "$APP/Contents/Frameworks/"*.dylib | grep -E "^\s+($BREW|/usr/local|/opt/homebrew)/"; then
    echo "error: a bundled library still points into Homebrew" >&2
    exit 1
fi
# The oldest macOS the bundle runs on is the highest minimum among its libraries (Homebrew
# builds them for the macOS of the build machine).
echo "minimum macOS per library:"
for f in "$APP/Contents/MacOS/k-tune" "$APP/Contents/Frameworks/"*.dylib; do
    printf '  %-6s %s\n' "$(otool -l "$f" | awk '/LC_BUILD_VERSION/{b=1} b&&/minos/{print $2; exit}')" "$(basename "$f")"
done | sort -t. -k1,1nr -k2,2nr | head -8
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
    <key>LSMinimumSystemVersion</key><string>11.0</string>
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

3. YouTube の処理に Deno が必要です: brew install deno

1. Drag K-tune.app into the Applications folder.
2. This build is not notarized by Apple. Run this once in Terminal
   (otherwise macOS says the app "is damaged and can't be opened"):

     xattr -dr com.apple.quarantine /Applications/K-tune.app

3. Deno is needed for YouTube: brew install deno
EOF
hdiutil create -volname "K-tune $VERSION" -srcfolder "$DMGROOT" -ov -format UDZO "$OUT/$NAME.dmg" >/dev/null
ditto -c -k --keepParent "$APP" "$OUT/$NAME.app.zip"

echo "== done"
ls -lh "$OUT"
shasum -a 256 "$OUT/$NAME.dmg" "$OUT/$NAME.app.zip"
