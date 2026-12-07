# K-tune

軽量・省メモリな非公式 YouTube Music デスクトップクライアント（Windows / Linux）。
**Rust + Slint + libmpv** で構成し、WebView は使いません。

- YouTube Music アカウントでログイン（ブラウザから取り込み / Cookie 貼り付け）、複数アカウントの追加・切り替え（右上にアカウントのアイコンを表示）
- 左メニュー：ホーム（おすすめ）／検索／ライブラリ、その下に最近再生したプレイリスト（ピン留めしたものが先頭）。左上の ☰ でアイコンだけの表示に折りたためます
- プレイリスト：再生・シャッフル再生・ピン留め、︙メニューから「次に再生」「再生キューに追加」「再生キューに追加（シャッフル）」
- 曲ごとの︙メニュー：次に再生／再生キューに追加／ダウンロード／曲の情報
- 曲をクリックすると、その曲と一覧の続きで再生キューを作り直して再生
- 再生中の画面（プレイヤーバーをクリック）：ジャケット・タイトル・アーティスト、詳細、歌詞、再生デバイスの切り替え、右側に再生キュー・歌詞・コメント・詳細
  - 詳細：曲の情報、歌詞の提供元、ストリームの形式（コーデック・ビットレート）、音量の正規化（曲のラウドネスと補正量）、一定化の強さ、イコライザーなど
- 再生キュー：ドラッグで並び替え、削除、重複の削除、シャッフル、すべて削除、1 曲リピート、キュー終了後の動作（停止／キューを繰り返す／おすすめの曲を続けて再生）。自動で追加されたおすすめの曲は仕切りの下に表示
- 設定（右上のアカウントボタン → 設定）
  - 曲ごとの音量をそろえる（ノーマライズ。YouTube Music のラウドネス値を使うため、ログイン時のみ）
  - 曲の中の音量を一定にする（強さをスライダーで調整）
  - 音質（高／標準／低）、モノラル再生、再生デバイス、10 バンドのイコライザー
- ミニプレイヤー（ピクチャーインピクチャー）：プレイヤーバーのボタンで、常に手前に表示される小さなウィンドウを開きます。正方形に近い大きさにするとジャケットを大きく表示します
- Discord に再生中の曲を表示（Rich Presence。設定でオフにできます）
- Windows：× で閉じると通知領域（トレイ）に格納され、再生を続けます。トレイアイコンの右クリックで再生操作・ミニプレイヤー・終了
- 次の曲のストリームを先読みし、曲間の待ち時間をほぼなくす（ギャップレス）
- ウィンドウの形に合わせてレイアウトを切り替え
  - 横長：サイドバー＋ページ＋下部プレイヤーバー（幅 900px 未満でコンパクト表示）
  - 縦長（高さ ≥ 幅×1.2、または幅 560px 未満）：スマホ風の画面（下部ナビ、ミニプレイヤー → フルプレイヤー。下部の「詳細」「コメント」「再生デバイス」「歌詞」「再生キュー」）

メモリ使用量の目安（Windows、Private Bytes）：起動直後 約30MB、再生中 約50〜55MB。

ダウンロードした曲は `ミュージック\K-tune` に元の形式（m4a / webm）のまま保存します。コメントは yt-dlp で取得するため、表示まで数秒かかります。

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

保存されるのは youtube.com ドメインの Cookie だけです。保存先はアカウントごとに `%APPDATA%\K-tune\accounts\<id>.txt`（Linux は `~/.config/K-tune/accounts/<id>.txt`、権限 600）。
ログアウト／アカウントの削除でファイルを削除します。**この Cookie ファイルはアカウントへのアクセス権そのものなので、他人に渡さないでください。**
設定と最近再生したプレイリストは同じフォルダの `state.json` に保存します。

## 構成

```
src/main.rs      UI 状態・再生キュー・音声設定（mpv の af / volume-gain）・mpv イベント処理
src/ytm.rs       InnerTube (WEB_REMIX) クライアント：アカウント・ライブラリ・ホーム・プレイリスト・検索・ラジオ・歌詞・ラウドネス
src/auth.rs      Cookie の解析/保存、SAPISIDHASH 用の値
src/store.rs     アカウント一覧・設定・最近再生/ピン留めの保存
src/resolver.rs  yt-dlp で videoId → 直接ストリーム URL（先読み・キャッシュ）
src/mpv.rs       libmpv を実行時に読み込む最小バインディング（インポートライブラリ不要）
src/thumbs.rs    サムネイル取得・縮小（表示中の行のみ、最大 300 枚を保持）
src/worker.rs    API スレッド、ログイン処理、コメント取得・ダウンロード（yt-dlp）
src/presence.rs  Discord Rich Presence（ローカル IPC、専用スレッド）
src/tray.rs      Windows の通知領域アイコン
ui/app.slint     UI（横長／縦長の 2 レイアウト、ミニプレイヤー）
assets/          アイコン（icon.svg から icon.png / icon.ico / tray.png を生成）
```

再生の流れ：アプリ側でキューを持ち、mpv のプレイリストには「現在の曲」と「解決済みの次の曲」だけを入れます。
mpv の ytdl_hook は使いません。省メモリのため、Slint は既定でソフトウェアレンダラーを使います（`SLINT_BACKEND` で変更可能）。

## 開発

```powershell
cargo test                      # ユニットテスト
cargo test -- --ignored         # 実ネットワークを使うテスト（検索・プレイリスト・ホーム・ラジオ・歌詞・yt-dlp→mpv 再生と音声フィルター）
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
