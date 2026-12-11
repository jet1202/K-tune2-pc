# リリースノート

`main` にマージすると GitHub Actions（`.github/workflows/release.yml`）が Windows / macOS / Linux 版をビルドし、
`Cargo.toml` の version のリリース `v<version>` を公開します（同じ version のリリースがすでにあるときは公開しません）。

リリースノートを書くときは、このフォルダに `v<version>.md`（例: `v0.11.0.md`）を置いてください。
ないときはコミットから自動で作ります。どちらの場合も、末尾にインストール手順（`.github/release-install.md`）が付きます。

version に `-`（例: `0.11.0-beta.1`）が含まれるときはプレリリースになります。
