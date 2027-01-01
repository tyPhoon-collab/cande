# 解析仕様

[READMEに戻る](../README.md) · [操作ガイド](USAGE.md)

Candeはソースの構文解析と構成ファイルを根拠に、言語非依存のモデルを生成します。
実行時にLLMやネットワークサービスは不要です。
Git ignoreに従い、ビルド成果物などの既知の対象外ディレクトリを除外します。
2,000,000バイトを超えるソースは警告付きで除外します。
生成されたソース全般を自動判別して除外する機能ではありません。

## 対応言語とモデル

Rust・TypeScript／TSX・JavaScript／JSX・Python・Swift・Kotlin（.kt/.kts）・Dart・Goの構文解析、Product/Module/File/Symbol/Entrypointノード、Contains/Imports/Exposes/DefinedInの関係、ソース位置付きJSON、TUI探索を実装しています。

静的に検出された公開APIやmainは入口の**候補**です。
Importsはローカルソースパスを解決できた構文上の依存であり、型解決・正確な呼び出し関係・実行時到達性を保証しません。
未解決のimportや構文エラーはモデルに残します。
ディレクトリグループは探索用の構造で、意味的な責務の断定ではありません。

LSP/SCIPによる意味解析、Git差分の増分インデックス、実リポジトリでの大規模性能検証は今後の課題です。
現時点の鮮度更新は手動の完全再解析です。
プレビュー時にソースの変更を検出した場合は、古い行番号で表示・移動せず更新を促します。
実装とは別に企画・詳細仕様は [PRD](PRD.md) と [MVP](MVP.md) を参照してください。

JavaScript/TypeScript は相対ESM importと静的な相対require/import()、宣言・単純なexportを解析します。
Python は関数・クラス・モジュール代入、非アンダースコアのトップレベル公開候補、__main__ ガード／__main__.py、絶対・相対importのローカル候補（プロジェクトルート／src）を扱います。
Pythonの__all__、実行時sys.path、動的import、JSのバンドラ別alias、CommonJSの複雑な再exportは解決しません。
曖昧な解決は推測しません。

Swiftは型・拡張・関数・プロパティ等、明示public/openの入口候補、`@main` 型と慣例の `main.swift` を抽出。
importは対象モジュールのビルド構成が不明なため未解決表示。
Kotlinは型・関数・プロパティ等とトップレベルpublic/既定public、`fun main` の起動候補を抽出。
完全修飾名で一意に一致するトップレベル宣言への明示importのみ静的リンク（別名importも対応、ワイルドカードや曖昧な宣言は未解決）。
SwiftPM/Xcode/Gradleのターゲット全体、型や実行時到達性の解決は未対応です。

確認用サンプル: リポジトリルートで `cargo run -- examples/polyglot --entries`（Python CLI / JS・JSX）。

Dart は Tree-sitter のタグクエリで型・関数・メソッド・変数などを抽出し、公開トップレベル宣言と main を入口候補として扱います。
相対URI、明示的で一意なローカル pubspec.yaml の package 名に基づく package URI、export/part のリテラル参照のみを静的に解決します。
条件付きURI、外部パッケージ、曖昧なパッケージ名は未解決。
Flutter は明示 SDK import と main 内の直接 runApp 呼び出しを構文候補とし、ルート引数・明示 child 引数にある一意なローカルクラス候補へ辿れます。
実際のWidgetツリー・画面遷移・型解決・実行時到達性は未対応で、SDKやpub getの実行は不要です。

Go は Tree-sitter によりトップレベルの関数・メソッド・型・定数・変数を抽出し、公開名と package main の引数・戻り値のない func main を Entry 候補として扱います。
go.mod の明示 module パスと同一モジュール内の一意なローカル package ディレクトリに基づいて import を結びます。
複数ファイルを持つ package もディレクトリ単位で参照し、個別ファイルへの推測はしません。
外部、標準ライブラリ、異なるモジュール、曖昧な package は未解決です。
go.work、replace、build tags、実行時到達性の解決は行わず、Go SDK の実行は不要です。

## 設定からの起動点

Launch は構文上の入口のほか、共通の発見プロバイダーから構成ファイルに根拠のある入口を優先表示します。
対応: package.json の main/bin と単純な node/tsx/ts-node/bun start/dev/serve、electron . の start、Cargo.toml の明示 [[bin]]、pyproject.toml の project.scripts/gui-scripts。
設定から解決できない入口も未解決のまま表示します。
 AndroidManifest.xml の同一 intent-filter に明示された MAIN と LAUNCHER（activity/activity-alias）も対象。
完全修飾名、または明示した namespace（単純な Kotlin Gradle DSL のリテラル・旧 manifest package）を使い、同じソースセット内の一意な Kotlin クラスだけを結びつけます。
名前空間、変数、型が曖昧な場合は宣言を表示するだけです。
Manifest はマージ前のソース宣言であり、実際のビルドバリアント・有効状態は未検証です。

TypeScript は同じディレクトリの tsconfig.json の明示 rootDir/outDir から出力パスに対応するソース候補を逆引きします。
extends、複雑なビルド設定・bundler、include/exclude の完全な再現、実行時到達性や実際にビルドされた成果物の検証は未対応です。
package main はライブラリの入口の場合もあります。
ソース位置と構成ファイルのフィールド・行番号（特定できる場合）を記録し、変更検出時は再解析を促します。
スクリプトを実行することはありません。

## Interfaces

`3` / `--interfaces` で外部・プロセス境界の構文上のインターフェースを探索できます。

- Rust rmcp: `#[tool]` の名前・説明・関数シグネチャ、同一ファイルの入力構造体候補。実際の tools/list / JSON Schema は未検証。
- Electron IPC: named import された ipcMain/ipcRenderer の呼び出し、webContents.send の構文候補。
  文字列・単純なconst・相対import／明示re-exportされたexport const・連結・テンプレート・条件分岐の静的値から、パッケージと方向別にチャンネルを照合。
  解決不能・複数値は候補と明示。
- contextBridge: 公開オブジェクトのプロパティ、および直接参照された型の宣言位置。
  keyofマップを直接参照する単純なジェネリック関数型は入力／結果の宣言を辿ります。
  任意の型解決・実行時検証・呼び出しグラフは未対応。
  テストパスのIPCは別候補に分類します。

各インターフェース下のソース位置を選択すると定義・送受信・型根拠を確認できます。フレームワーク固有の抽出は共通レコードに集約し、静的に特定できない関係は断定しません。
