# Cande

Software Twin の読み取り専用ブラウザ。ソースコードから決定論的なモデルを作り、入口や構造から実装へたどるためのTUIです。

## 起動

```sh
cargo run -- /path/to/project
cargo run -- /path/to/project --json
cargo run -- /path/to/project --entries
cargo test
```

初回はRustの依存関係をダウンロードします。実行時にはLLMやネットワークサービスは不要です。Gitの有無にかかわらずローカルソースを読み取ります。Git ignoreに従い、生成物や大きなファイルを除外します。

## 操作

- `1` / `2` / Tab: 構造 / エントリポイント候補（起動・関数・型・値・モジュールの分類、公開候補はソース単位で展開）
- `j` / `k`, `h` / `l`: 選択と階層移動
- `Enter`: モジュールに入る、またはソースプレビューへ
- `/`: ファジー検索 (上下キーで選択、Enterで移動)
- `d` / `u`: 依存先 / 依存元、`b`: 通常表示
- `e`: 外部エディタでソース位置を開く（EDITOR、VISUAL、viの順）
- `r`: モデルの再構築、`q`: 終了

## 初期実装の範囲

Rust・TypeScript／TSX・JavaScript／JSX・Pythonの構文解析、Product/Module/File/Symbol/Entrypointノード、Contains/Imports/Exposes/DefinedInの関係、ソース位置付きJSON、TUI探索を実装しています。

静的に検出された公開APIやmainは入口の**候補**です。Importsはローカルソースパスを解決できた構文上の依存であり、型解決・正確な呼び出し関係・実行時到達性を保証しません。未解決のimportや構文エラーはモデルに残します。ディレクトリグループは探索用の構造で、意味的な責務の断定ではありません。

LSP/SCIPによる意味解析、Git差分の増分インデックス、実リポジトリでの大規模性能検証は今後の課題です。現時点の鮮度更新は手動の完全再解析です。プレビュー時にソースの変更を検出した場合は、古い行番号で表示・移動せず更新を促します。実装とは別に企画・詳細仕様は `docs/PRD.md` と `docs/MVP.md` を参照してください。

JavaScript/TypeScript は相対ESM importと静的な相対require/import()、宣言・単純なexportを解析します。Python は関数・クラス・モジュール代入、非アンダースコアのトップレベル公開候補、__main__ ガード／__main__.py、絶対・相対importのローカル候補（プロジェクトルート／src）を扱います。Pythonの__all__、実行時sys.path、動的import、JSのバンドラ別alias、CommonJSの複雑な再exportは解決しません。曖昧な解決は推測しません。

確認用サンプル: `cargo run -- examples/polyglot --entries`（Python CLI / JS・JSX）。

## 設定からの起動点

Launch は構文上の入口のほか、共通の発見プロバイダーから構成ファイルに根拠のある入口を優先表示します。対応: package.json の main/bin と単純な node/tsx/ts-node/bun start/dev/serve、electron . の start、Cargo.toml の明示 [[bin]]、pyproject.toml の project.scripts/gui-scripts。設定から解決できない入口も未解決のまま表示します。

TypeScript は同じディレクトリの tsconfig.json の明示 rootDir/outDir から出力パスに対応するソース候補を逆引きします。extends、複雑なビルド設定・bundler、include/exclude の完全な再現、実行時到達性や実際にビルドされた成果物の検証は未対応です。package main はライブラリの入口の場合もあります。ソース位置と構成ファイルのフィールド・行番号（特定できる場合）を記録し、変更検出時は再解析を促します。スクリプトを実行することはありません。
