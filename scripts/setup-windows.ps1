# Downloads the runtime dependencies into ./lib :
#   lib/libmpv-2.dll   (shinchiro mpv-winbuild-cmake, "mpv-dev" build)
#   lib/yt-dlp/        (official yt-dlp "onedir" build - starts ~10x faster than yt-dlp.exe)
# Deno (used by yt-dlp for YouTube) must be installed separately: winget install DenoLand.Deno
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$lib = Join-Path $root "lib"
$tmp = Join-Path ([IO.Path]::GetTempPath()) ("ktune-setup-" + [Guid]::NewGuid())
New-Item -ItemType Directory -Force $lib, $tmp | Out-Null

try {
    Write-Host "libmpv ..."
    $rel = Invoke-RestMethod "https://api.github.com/repos/shinchiro/mpv-winbuild-cmake/releases/latest"
    $asset = $rel.assets | Where-Object { $_.name -like "mpv-dev-x86_64-2*.7z" } | Select-Object -First 1
    Invoke-WebRequest $asset.browser_download_url -OutFile "$tmp\mpv-dev.7z"
    tar -xf "$tmp\mpv-dev.7z" -C $tmp   # Windows 11 bsdtar reads .7z
    Copy-Item "$tmp\libmpv-2.dll" $lib -Force

    Write-Host "yt-dlp (onedir) ..."
    $rel = Invoke-RestMethod "https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest"
    $asset = $rel.assets | Where-Object { $_.name -eq "yt-dlp_win.zip" }
    Invoke-WebRequest $asset.browser_download_url -OutFile "$tmp\yt-dlp_win.zip"
    if (Test-Path "$lib\yt-dlp") { Remove-Item "$lib\yt-dlp" -Recurse -Force }
    Expand-Archive "$tmp\yt-dlp_win.zip" -DestinationPath "$lib\yt-dlp"

    if (-not (Get-Command deno -ErrorAction SilentlyContinue)) {
        Write-Warning "Deno が見つかりません。'winget install DenoLand.Deno' でインストールしてください。"
    }
    Write-Host "完了: $lib"
}
finally {
    Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
}
