# 開発ガイド

[READMEに戻る](../README.md) · [リリース手順](RELEASE.md)

## ソースから起動

Rustのバージョンと品質チェック用ツールは `mise.toml` で固定します。
必要なツールがない場合は `mise install` で準備してください。

```sh
cargo run -- /path/to/project
cargo run -- /path/to/project --json
cargo run -- /path/to/project --entries
cargo test
```

初回ビルドにはRustの依存関係の取得が必要です。
実行時のLLMやネットワークサービスは不要です。

## 品質ゲート

```sh
mise x -- hk check --all  # 静的品質ゲート（18ステップ）
mise x -- hk fix --all    # 安全な整形だけ修正し、残りは検出
mise x -- hk run test --all  # Cargo test（静的チェックと分離）
mise x -- hk run dependency-audit --all  # RustSec advisory DBを取得して脆弱性を検査
mise x -- hk install --mise  # このリポジトリにフックを登録（自動実行は pre-commit）
```

静的チェックと pre-commit は同じチェック定義を共有します。
Rustとアーキテクチャのチェックはプロジェクト全体を対象とし、ファイル単位のBuiltinは `hk check --all` では全対象、pre-commitではステージされた対象を検査します。
Rustfmt、Taplo、末尾改行、空白、混在改行だけを自動修正します（Markdownの意図的なハード改行は維持）。
Clippy・アーキテクチャ・秘密情報・依存関係等の検出は自動修正しません。
pre-commit はステージ済み内容と作業ツリーが一致するよう、未ステージの追跡ファイルや未追跡の非ignoreファイルがある場合は整形より先に失敗します。
stashや自動ステージはせず、整形が実際に発生した場合はコミットを止め、差分を確認してステージし直すようにします。
このチェックには POSIX `sh` が必要です。
CIやAIも `hk check --all`、`hk run test --all`、`hk run dependency-audit --all` を共通入口として使用します。

### 標準ルールと依存関係・シークレット

- hk Builtin: 競合マーカー、ファイル名の大文字小文字衝突、巨大ファイル、壊れたシンボリックリンク、実行権限とshebang、秘密鍵、BOM、末尾改行、末尾空白、混在改行。
- Betterleaks: 対象ファイルのみローカルで解析し、検出した値は完全マスク。外部サービスへの実トークン検証をしません。インラインallowコメントも無条件の免除にしません。v1.10.1の `dir` に合わせています。
- Taplo: TOML形式をチェック。
- cargo-deny: 許可された依存元、ワイルドカード禁止、依存ライセンスの暫定許可リスト。
  重複バージョンは警告。
  Advisoryチェックはネットワーク取得が必要なので独立させています。
  Cande自体はMITライセンスです。
  配布はGitHub Releasesを利用し、crates.ioへの公開は行わないため `publish = false` としています。

### アーキテクチャルール

- `model-boundary`: model からファイル・IO・ネットワーク・プロセス、解析/表示アダプタやTUIへの依存を禁止。
- `process-boundary`: 本番ソースのプロセスAPI利用を既存のGit処理（changes.rs）と明示的な外部エディタ起動（tui.rs）に限定。
- `analyzer-read-only`: analyzer 内の代表的なファイル作成・変更・削除APIを禁止。

ルールは構文ベースのガードレールで、任意の別名・マクロ・間接呼び出しまで含めた権限境界やサンドボックスではありません。
正例・負例は `checks/tests` に維持します。
変更時は `ast-grep test --config sgconfig.yml --skip-snapshot-tests` を実行してください。


## リリースと依存ライセンス

配布設定、ライセンス通知の更新、タグ駆動リリースは [リリース手順](RELEASE.md) を参照してください。
