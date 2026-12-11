#!/usr/bin/env bash
# Packages target/release/k-tune as target/linux/K-tune-<version>-linux-x86_64.tar.gz
# with the yt-dlp "onedir" build in lib/yt-dlp/. libmpv (libmpv.so.2) and Deno are not
# bundled: install them with the distribution's package manager / deno.land.
#   cargo build --release && bash scripts/package-linux.sh
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
ARCH=$(uname -m)
OUT=target/linux
NAME=K-tune-$VERSION-linux-$ARCH
STAGE=$OUT/K-tune
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

rm -rf "$OUT"
mkdir -p "$STAGE/lib/yt-dlp"
cp target/release/k-tune README.md LICENSE THIRD-PARTY-NOTICES.md "$STAGE/"
cp assets/icon.png "$STAGE/k-tune.png"

YT="$STAGE/lib/yt-dlp"
if curl -fsSL -o "$TMP/yt-dlp.zip" https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_linux.zip; then
    mkdir "$TMP/yt-dlp"
    unzip -q "$TMP/yt-dlp.zip" -d "$TMP/yt-dlp"
    EXE=$(find "$TMP/yt-dlp" -type f -name 'yt-dlp_linux' | head -1)
    [ -n "$EXE" ] || { echo "error: yt-dlp_linux not found in the zip" >&2; exit 1; }
    cp -R "$(dirname "$EXE")"/. "$YT/"
    mv "$YT/yt-dlp_linux" "$YT/yt-dlp"
else
    curl -fsSL -o "$YT/yt-dlp" https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_linux
fi
chmod +x "$YT/yt-dlp" "$STAGE/k-tune"
echo "yt-dlp $("$YT/yt-dlp" --version)"

tar -C "$OUT" -czf "$OUT/$NAME.tar.gz" K-tune
sha256sum "$OUT/$NAME.tar.gz"
