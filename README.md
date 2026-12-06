# K-tune

軽量・省メモリな非公式 YouTube Music デスクトップクライアント（Windows / Linux）。
**Rust + Slint + libmpv** で構成し、WebView は使いません。

- YouTube Music アカウントでログイン（ブラウザから取り込み / Cookie 貼り付け）
- ライブラリのプレイリスト・高く評価した曲の表示と再生、曲の検索
- 次の曲のストリームを先読みし、曲間の待ち時間をほぼなくす（ギャップレス）
- ウィンドウの形に合わせてレイアウトを切り替え
  - 横長：サイドバー＋曲リスト＋下部プレイヤーバー（幅 900px 未満でコンパクト表示）
  - 縦長（高さ ≥ 幅×1.2、または幅 560px 未満）：スマホ風の画面（ミニプレイヤー → タップで大きなジャケットのフルプレイヤー）

メモリ使用量の目安（Windows、Private Bytes）：起動直後 約22MB、553曲のプレイリストを表示して再生中 約45MB。

## 必要なもの

| 用途 | Windows | Linux |
|---|---|---|
| ビルド | Rust (MSVC) + Visual Studio Build Tools | Rust, `pkg-config`, `libfontconfig-dev`, `libxkbcommon-dev` など |
| 再生 | `libmpv-2.dll`（`lib/` に配置） | `libmpv2`（パッケージマネージャーで導入） |
| ストリーム解決 | yt-dlp（`lib/yt-dlp/` の onedir 版を推奨） | `yt-dlp`（PATH 上） |
| yt-dlp の JS 実行 | Deno（`winget install DenoLand.Deno`） | Deno |

Windows では次のスクリプトで `lib/` にまとめて取得できます。

```powershell
powershell -ExecutionPolicy Bypass -File scripts\setup-windows.ps1
```

> yt-dlp は単一 exe 版だと起動のたびに自己展開するため、URL の解決に約 8 秒かかります。onedir 版なら約 3 秒です。

## ビルド・実行

```powershell
cargo run --release
```

配布するときは `k-tune.exe` と同じ場所に `lib/`（`libmpv-2.dll` と `yt-dlp/`）を置きます。
探索順は、exe と同じ場所 → `exe/lib` →（デバッグビルドのみ）リポジトリの `lib/` → OS の既定パスです。

## ログイン

1. **ブラウザから取り込む**：yt-dlp の `--cookies-from-browser` を使います。Firefox なら確実に動きます。Chrome / Edge は App-Bound Encryption により失敗することがあります。
2. **Cookie を貼り付け**：ブラウザで music.youtube.com を開き、F12 → ネットワーク → `browse` リクエスト → リクエストヘッダーの `cookie` の値を貼り付けます。cookies.txt（Netscape 形式）も使えます。

保存されるのは youtube.com ドメインの Cookie だけです。保存先は `%APPDATA%\K-tune\cookies.txt`（Linux は `~/.config/K-tune/cookies.txt`、権限 600）。
ログアウトするとファイルを削除します。**このファイルはアカウントへのアクセス権そのものなので、他人に渡さないでください。**

## 構成

```
src/main.rs      UI 状態・再生キュー・mpv イベント処理
src/ytm.rs       InnerTube (WEB_REMIX) クライアント：アカウント・ライブラリ・プレイリスト・検索
src/auth.rs      Cookie の解析/保存、SAPISIDHASH 用の値
src/resolver.rs  yt-dlp で videoId → 直接ストリーム URL（先読み・キャッシュ）
src/mpv.rs       libmpv を実行時に読み込む最小バインディング（インポートライブラリ不要）
src/thumbs.rs    サムネイル取得・縮小（表示中の行のみ、最大 300 枚を保持）
src/worker.rs    API スレッド、ログイン処理
ui/app.slint     UI（横長／縦長の 2 レイアウト）
```

再生の流れ：アプリ側でキューを持ち、mpv のプレイリストには「現在の曲」と「解決済みの次の曲」だけを入れます。
mpv の ytdl_hook は使いません。省メモリのため、Slint は既定でソフトウェアレンダラーを使います（`SLINT_BACKEND` で変更可能）。

## 開発

```powershell
cargo test                      # ユニットテスト
cargo test -- --ignored         # 実ネットワークを使うテスト（検索・プレイリスト・yt-dlp→mpv 再生）
$env:KTUNE_DEMO=1; cargo run    # デバッグビルド限定：ログインを飛ばし、公開プレイリストで UI と再生を確認
```

## ダウンロード（Windows）

[Releases](https://github.com/jet1202/K-tune2-pc/releases) から `K-tune-<version>-windows-x64.zip` を取得して展開し、`k-tune.exe` を実行します。
libmpv と yt-dlp は同梱しています。Deno だけは別途インストールしてください（`winget install DenoLand.Deno`）。

## ライセンス

K-tune は MIT License です。同梱しているライブラリ（libmpv、yt-dlp、Slint）のライセンスは [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) を参照してください。

UI は [Slint](https://slint.dev) で作っています（Slint Royalty-free License）。

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-dark.svg)](https://slint.dev)

## 注意

非公式クライアントであり、YouTube / Google とは関係ありません。YouTube の仕様変更で動かなくなることがあります（yt-dlp はこまめに更新してください）。
利用は YouTube の利用規約を理解したうえで、自己責任でお願いします。
