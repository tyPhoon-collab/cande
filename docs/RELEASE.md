# リリース

Cande は [dist](https://axodotdev.github.io/cargo-dist/book/) を使って GitHub Releases に配布し、mise の GitHub backend でインストールする。crates.io、独自インストーラー、Homebrew Tap への公開は当面行わない。

## 配布設定

- 公開先: `tyPhoon-collab/cande`（Cargo.toml の `repository`）
- 対象: macOS arm64、Linux x64、Windows x64
- アーカイブ（Unix: tar.xz、Windows: zip）と SHA-256
- dist の設定は `dist-workspace.toml`、生成した `.github/workflows/release.yml` は直接編集しない
- Rust のバージョンは `mise.toml` と `rust-toolchain.toml` を同期する

## 準備と確認

初回公開前に GitHub リポジトリを用意し、MIT の LICENSE と依存ライブラリのライセンス・通知文を配布物に含めることを確認する。構成の確認・ローカルビルドはリリースやタグ作成なしで実行できる。

```sh
mise install
mise x -- dist generate --mode ci
mise x -- dist plan --tag v0.1.0
mise x -- hk check --all
mise x -- hk run test --all
mise x -- hk run dependency-audit --all

# macOS arm64 ホストでのローカル配布物確認
mise x -- dist build --artifacts local --target aarch64-apple-darwin --tag v0.1.0
```

`target/distrib/` のアーカイブに対してチェックサムを照合し、展開した Cande の初回起動・ソース解析・終了を確認する。

PR では配布物をビルドし、Actions の成果物としてのみアップロードする（Release は公開しない）。各対象でフォーマット、Clippy、Cargo test が通過しない限り配布物の生成を進めない。

## 依存ライセンス通知

`about.toml` の対象と許容ライセンスは dist・cargo-deny と同期する。cargo-about のバージョンは mise で固定し、標準の Handlebars テンプレート `about.hbs` で配布用の通知文を生成する。

```sh
set -o pipefail
mise x github:EmbarkStudios/cargo-about -- cargo about generate --locked --fail about.hbs | tr -d '\r' | sed '${/^$/d;}' > THIRD_PARTY_NOTICES.txt
git diff -- THIRD_PARTY_NOTICES.txt
```

`Cargo.lock` またはライセンス設定の変更時には再生成し、差分をレビューする。ライセンス本文から独立した COPYRIGHT / NOTICE ファイルは `about.hbs` の補足通知に原文を記載する。依存関係の追加・更新時に補足通知と対象バージョンも確認する（自動収集はしない）。

`THIRD_PARTY_NOTICES.txt` は3対象の依存関係の和集合を扱い、すべてのバイナリアーカイブに同梱する。ライセンスファイルが収録されていないクレートは公開元の正確なリビジョンにあるファイルをハッシュで固定して検証するため、再生成にはネットワーク接続が必要な場合がある。変更されたライセンスを推測で補完しない。

Release ワークフローの Linux ビルド前に再生成し、出典のない本文・仮の著作権表記・生成物の差分があれば失敗する。

## リリース

1. Cargo.toml のバージョン、Cargo.lock、リリースノートを確認し、変更をコミットする。
2. 上記の品質ゲートと PR の全対象ビルドを通す。
3. 配布先リポジトリとリリース対象コミットを確認する。
4. 公開すると決めた時点で対応する Git タグを作成して push する。

```sh
git tag -a v0.1.0 -m "v0.1.0"
git push origin v0.1.0
```

タグの push で Release ワークフローが起動する。全対象のビルド・テストが成功すると GitHub Releases に公開される。公開後に実際の配布物、チェックサム、mise でのインストールと起動を確認する。

```sh
mise use -g github:tyPhoon-collab/cande@0.1.0
cande /path/to/project
```
