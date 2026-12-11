
## インストール / Install

### Windows (x64)
1. Deno をインストール / Install Deno: `winget install DenoLand.Deno`（yt-dlp が YouTube の処理に使用 / used by yt-dlp）
2. どちらかを選択 / Choose one:
   - **インストーラー / Installer**: `K-tune-{version}-windows-x64.msi` を実行。管理者権限は不要で、スタートメニューに登録されます。アンインストールは「設定」→「アプリ」から / Run it; no administrator rights needed, adds a Start menu entry. Uninstall from Settings → Apps
   - **ポータブル版 / Portable**: `K-tune-{version}-windows-x64.zip` を展開し、`K-tune\k-tune.exe` を実行 / Extract the zip and run `K-tune\k-tune.exe`

署名していないため、初回は SmartScreen の警告が出ることがあります（「詳細情報」→「実行」）/ The installer is not signed, so SmartScreen may warn the first time (More info → Run anyway).

### macOS 12 以降 / macOS 12 or later
1. Apple シリコンは `K-tune-{version}-macos-arm64.dmg`、Intel は `K-tune-{version}-macos-x86_64.dmg` / `arm64` for Apple silicon, `x86_64` for Intel
2. dmg を開き、K-tune を「アプリケーション」にドラッグ / Open the dmg and drag K-tune to Applications
3. 署名・公証していないため、ターミナルで一度だけ次を実行 / The app is not signed or notarized; run once in Terminal:
   `xattr -dr com.apple.quarantine /Applications/K-tune.app`

libmpv・yt-dlp・Deno は同梱しています / libmpv, yt-dlp and Deno are bundled.

### Linux (x86_64)
1. libmpv と Deno をインストール / Install libmpv and Deno
   - Debian 12+ / Ubuntu 24.04+: `sudo apt install libmpv2`
   - Fedora: `sudo dnf install mpv-libs`
   - Arch: `sudo pacman -S mpv`
   - Deno: `curl -fsSL https://deno.land/install.sh | sh`
2. `tar -xzf K-tune-{version}-linux-x86_64.tar.gz`
3. `K-tune/k-tune` を実行 / Run it（yt-dlp は同梱 / yt-dlp is bundled）

以前のバージョンのログイン情報・設定はそのまま引き継がれます / Logins and settings from earlier versions are kept.
