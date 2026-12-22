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

Rust・TypeScript・TSXの構文解析、Product/Module/File/Symbol/Entrypointノード、Contains/Imports/Exposes/DefinedInの関係、ソース位置付きJSON、TUI探索を実装しています。

静的に検出された公開APIやmainは入口の**候補**です。Importsはローカルソースパスを解決できた構文上の依存であり、型解決・正確な呼び出し関係・実行時到達性を保証しません。未解決のimportや構文エラーはモデルに残します。ディレクトリグループは探索用の構造で、意味的な責務の断定ではありません。

LSP/SCIPによる意味解析、Git差分の増分インデックス、実リポジトリでの大規模性能検証は今後の課題です。現時点の鮮度更新は手動の完全再解析です。プレビュー時にソースの変更を検出した場合は、古い行番号で表示・移動せず更新を促します。実装とは別に企画・詳細仕様は `docs/PRD.md` と `docs/MVP.md` を参照してください。
