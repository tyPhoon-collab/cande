# Cande

AIが書いたコードの全体像を、人間が理解するための読み取り専用TUIです。
Software Twin としてソースコードから決定論的なモデルを作り、構造や入口から実装へたどれます。

![Cande自身のソースコードを解析したTreemapと選択詳細](docs/images/treemap.png)

## インストール

GitHub Releases のバイナリを mise で取得できます。

```sh
mise use -g github:tyPhoon-collab/cande@0.1.0
cande /path/to/project
```

[GitHub Releases](https://github.com/tyPhoon-collab/cande/releases) からアーカイブを直接ダウンロードすることもできます。

## 起動（ソースから）

```sh
cargo run -- /path/to/project
cargo run -- /path/to/project --json
cargo run -- /path/to/project --entries
cargo test
```

初回はRustの依存関係をダウンロードします。実行時にはLLMやネットワークサービスは不要です。Gitの有無にかかわらずローカルソースを読み取ります。Git ignoreに従い、生成物や大きなファイルを除外します。

## 操作

構造ビューの俯瞰は階層的Treemapを表示します。面積は解析したソースの物理行数（空ファイルは1行相当、コメント・空行も含む）、色はHEADから現在への現行側追加・変更行の比率です。黄色ほど変更割合が高く、0%は濃い青緑、Git情報なし・鮮度不明は灰色。削除のみ・未解析ファイルは現行面積や変更色に含めません。精密な値は選択詳細に表示します。端末上の面積は丸められ、極小タイルが省略されても選択・探索できます。重要度や実行時影響の推定ではありません。`hjkl` / 矢印キーは実際の矩形の上下左右へ移動、`Tab / Shift+Tab` は規模順（省略された小さな矩形も選択可）、Enterで階層を掘り下げ、Backspaceで戻る、`1` でルート、`r` で再解析・Git情報更新。IF・Entrypoints・変更レンズは既存キーで開けます。

- `1` / `2` / `3` / `4`（`[ / ]` で前後へ）: 構造 / エントリポイント候補（起動・関数・型・値・モジュールの分類、公開候補はソース単位で展開）/ インターフェース / 変更レンズ
- `hjkl` / 矢印キー: 画面内の上下左右移動（リストは項目とペイン、地図は矩形）
- `Enter`: 選択対象を開く・掘り下げる
- Treemap（開発版）: 左クリックでタイルを選択、ダブルクリックで開く（マウス対応端末のみ）。
- Backspace: 一つ前の探索位置・階層・詳細に戻る。Esc: 検索・ヘルプ・詳細を閉じる
- Tab / Shift+Tab: 現在のビュー内で次・前の項目を選択（末尾・先頭で循環）。Treemapでは小さなタイルも選択可
- PageUp / PageDown: 表示領域1ページ分の項目移動・ソーススクロール。Home / End: 先頭・末尾
- `?` / F1: 操作ヘルプ。Escで閉じる
画面上部は全ビュー共通のパンくず・番号付きビュー切替、中央は現在の探索対象、詳細はインスペクターです。俯瞰では地図・一覧を優先し、ソース探索では約2/3の幅をプレビューに割り当てます。関係グラフでは高さが十分なら上にグラフ、下に全幅のソース根拠を表示し、低く広い端末では左右に配置します。狭い端末では自動的に1ペインになり、`i` で詳細と地図・リストを切り替えます。広い端末では `i` で詳細を隠す／戻す。リストから Enter で探索し、ソースにフォーカスすると全幅で表示します。

- `/`: ファジー検索（上下キー、Tab / Shift+Tab、Ctrl+N / Ctrl+Pで選択、Enterで移動、Escでキャンセル）
- `d` / `u`: 依存先 / 依存元、`b`: 通常表示
- `e`: 外部エディタでソース位置を開く（EDITOR、VISUAL、viの順）
- `r`: モデルの再構築、`q` / Ctrl+C: 終了

## 初期実装の範囲

Rust・TypeScript／TSX・JavaScript／JSX・Python・Swift・Kotlin（.kt/.kts）・Dart・Goの構文解析、Product/Module/File/Symbol/Entrypointノード、Contains/Imports/Exposes/DefinedInの関係、ソース位置付きJSON、TUI探索を実装しています。

静的に検出された公開APIやmainは入口の**候補**です。Importsはローカルソースパスを解決できた構文上の依存であり、型解決・正確な呼び出し関係・実行時到達性を保証しません。未解決のimportや構文エラーはモデルに残します。ディレクトリグループは探索用の構造で、意味的な責務の断定ではありません。

LSP/SCIPによる意味解析、Git差分の増分インデックス、実リポジトリでの大規模性能検証は今後の課題です。現時点の鮮度更新は手動の完全再解析です。プレビュー時にソースの変更を検出した場合は、古い行番号で表示・移動せず更新を促します。実装とは別に企画・詳細仕様は `docs/PRD.md` と `docs/MVP.md` を参照してください。

JavaScript/TypeScript は相対ESM importと静的な相対require/import()、宣言・単純なexportを解析します。Python は関数・クラス・モジュール代入、非アンダースコアのトップレベル公開候補、__main__ ガード／__main__.py、絶対・相対importのローカル候補（プロジェクトルート／src）を扱います。Pythonの__all__、実行時sys.path、動的import、JSのバンドラ別alias、CommonJSの複雑な再exportは解決しません。曖昧な解決は推測しません。

Swiftは型・拡張・関数・プロパティ等、明示public/openの入口候補、`@main` 型と慣例の `main.swift` を抽出。importは対象モジュールのビルド構成が不明なため未解決表示。Kotlinは型・関数・プロパティ等とトップレベルpublic/既定public、`fun main` の起動候補を抽出。完全修飾名で一意に一致するトップレベル宣言への明示importのみ静的リンク（別名importも対応、ワイルドカードや曖昧な宣言は未解決）。SwiftPM/Xcode/Gradleのターゲット全体、型や実行時到達性の解決は未対応です。

確認用サンプル: `cargo run -- examples/polyglot --entries`（Python CLI / JS・JSX）。

Dart は Tree-sitter のタグクエリで型・関数・メソッド・変数などを抽出し、公開トップレベル宣言と main を入口候補として扱います。相対URI、明示的で一意なローカル pubspec.yaml の package 名に基づく package URI、export/part のリテラル参照のみを静的に解決します。条件付きURI、外部パッケージ、曖昧なパッケージ名は未解決。Flutter は明示 SDK import と main 内の直接 runApp 呼び出しを構文候補とし、ルート引数・明示 child 引数にある一意なローカルクラス候補へ辿れます。実際のWidgetツリー・画面遷移・型解決・実行時到達性は未対応で、SDKやpub getの実行は不要です。

Go は Tree-sitter によりトップレベルの関数・メソッド・型・定数・変数を抽出し、公開名と package main の引数・戻り値のない func main を Entry 候補として扱います。go.mod の明示 module パスと同一モジュール内の一意なローカル package ディレクトリに基づいて import を結びます。複数ファイルを持つ package もディレクトリ単位で参照し、個別ファイルへの推測はしません。外部、標準ライブラリ、異なるモジュール、曖昧な package は未解決です。go.work、replace、build tags、実行時到達性の解決は行わず、Go SDK の実行は不要です。

## 設定からの起動点

Launch は構文上の入口のほか、共通の発見プロバイダーから構成ファイルに根拠のある入口を優先表示します。対応: package.json の main/bin と単純な node/tsx/ts-node/bun start/dev/serve、electron . の start、Cargo.toml の明示 [[bin]]、pyproject.toml の project.scripts/gui-scripts。設定から解決できない入口も未解決のまま表示します。 AndroidManifest.xml の同一 intent-filter に明示された MAIN と LAUNCHER（activity/activity-alias）も対象。完全修飾名、または明示した namespace（単純な Kotlin Gradle DSL のリテラル・旧 manifest package）を使い、同じソースセット内の一意な Kotlin クラスだけを結びつけます。名前空間、変数、型が曖昧な場合は宣言を表示するだけです。Manifest はマージ前のソース宣言であり、実際のビルドバリアント・有効状態は未検証です。

TypeScript は同じディレクトリの tsconfig.json の明示 rootDir/outDir から出力パスに対応するソース候補を逆引きします。extends、複雑なビルド設定・bundler、include/exclude の完全な再現、実行時到達性や実際にビルドされた成果物の検証は未対応です。package main はライブラリの入口の場合もあります。ソース位置と構成ファイルのフィールド・行番号（特定できる場合）を記録し、変更検出時は再解析を促します。スクリプトを実行することはありません。

## Interfaces (試作)

`3` / `--interfaces` で外部・プロセス境界の構文上のインターフェースを探索できます。

- Rust rmcp: `#[tool]` の名前・説明・関数シグネチャ、同一ファイルの入力構造体候補。実際の tools/list / JSON Schema は未検証。
- Electron IPC: named import された ipcMain/ipcRenderer の呼び出し、webContents.send の構文候補。文字列・単純なconst・相対import／明示re-exportされたexport const・連結・テンプレート・条件分岐の静的値から、パッケージと方向別にチャンネルを照合。解決不能・複数値は候補と明示。
- contextBridge: 公開オブジェクトのプロパティ、および直接参照された型の宣言位置。keyofマップを直接参照する単純なジェネリック関数型は入力／結果の宣言を辿ります。任意の型解決・実行時検証・呼び出しグラフは未対応。テストパスのIPCは別候補に分類します。

各インターフェース下のソース位置を選択すると定義・送受信・型根拠を確認できます。フレームワーク固有の抽出は共通レコードに集約し、静的に特定できない関係は断定しません。

## ソースプレビュー

Tree-sitterのハイライトクエリでRust、TypeScript/TSX、JavaScript/JSX、Python、Swift、Kotlin、Dart、Goを配色します。選択したソース範囲は左端の目印と行番号で強調し、前後3行の文脈も表示します。解析時のソースリビジョンで鮮度を確認し、ハイライト結果は現在のファイル単位でキャッシュします。非対応言語はプレーン表示。

## Local import graph（試作）

`g` で選択中のソースモジュールを中心に、直接の依存元と依存先を左右に表示します。`--graph` で起動すると、静的importの接続数が最も多いモジュールから開始します。

- `h/l` 列の移動、`j/k` 項目選択、`Enter` ディレクトリグループの展開・折り畳み／モジュールを新しい中心にする。
- Backspaceで一つ前の中心へ戻る（履歴がなければ元の表示へ）。中心でEnterを押すと全幅ソース。ソース表示中はPageUp/PageDownで実際の1画面分をスクロールし、Home/Endで先頭・末尾へ。グラフの列内ではページ単位で項目移動。グループ選択時はパス全体、モジュール選択時はソース根拠を表示。
- `g` / Escで元の表示へ戻る。`r` で再解析して元の表示へ戻る。

グループはソースディレクトリ単位であり、意味上の責務や実行時の呼び出し関係は断定しません。直接の静的importだけを表示し、高次数ノードも折り畳んだ状態から探索できます。

## Interface map（試作）

インターフェースまたはその根拠を選択し `g` を押すと、同一IFに属する使用箇所（caller/sender/candidate）とその他の根拠（handler/listener、型宣言等）を左右に表示します。変更レンズから開いた場合は現行Git hunkと重なる根拠を `EDIT`、重なりが確認されていない同一IFの根拠を `LINK` と表示します。LINKは無変更や実行時の影響を保証しません。

`h/l` で列移動、`j/k` で根拠選択、Enterで選択根拠の全幅ソースを開き、Backspace/Escで戻る。インスペクターでも正確な行を確認。PageUp/PageDownで項目移動またはソースのページスクロール、`e` でエディタ、`m` でその根拠のモジュールの静的importグラフへ。グラフで `g` / Esc を押すとIFマップへ戻ります。表示の線は同一IFの静的根拠の所属を表し、呼び出し方向や実行時到達性の証明ではありません。

## Change lens (試作)

`4` / `--changes` で HEAD と現在の作業ツリー（ステージ済み・未ステージ・未追跡）の差分から、現行のインターフェース根拠と変更行が重なる候補を表示します。Gitは読み取りのみ。選択時は最初に重なる範囲とその文脈を表示し、`3` で全IFを確認できます。`r` でスナップショットを更新します。

現行側への行の重なりであり、契約変更や呼び出し影響を証明するものではありません。削除されたIF、削除のみの行、未解析ファイル、間接的依存による影響は検出できません。解析後にソースが変わった場合は除外し、件数を表示します。次の段階は旧版・新版の構造比較（追加・削除・シグネチャ変更）です。

リリース手順は [docs/RELEASE.md](docs/RELEASE.md) を参照してください。

## 品質ゲート（開発者向け）

`mise.toml` で Rust / hk / ast-grep / Betterleaks / cargo-deny / Taplo のバージョンを固定します。必要なツールがまだない環境では事前に `mise install` で準備してください。

```sh
mise x -- hk check --all  # 静的品質ゲート（18ステップ）
mise x -- hk fix --all    # 安全な整形だけ修正し、残りは検出
mise x -- hk run test --all  # Cargo test（静的チェックと分離）
mise x -- hk run dependency-audit --all  # RustSec advisory DBを取得して脆弱性を検査
mise x -- hk install --mise  # このリポジトリにフックを登録（自動実行は pre-commit）
```

静的チェックと pre-commit は同じチェック定義を共有します。Rustとアーキテクチャのチェックはプロジェクト全体を対象とし、ファイル単位のBuiltinは `hk check --all` では全対象、pre-commitではステージされた対象を検査します。Rustfmt、Taplo、末尾改行、空白、混在改行だけを自動修正します（Markdownの意図的なハード改行は維持）。Clippy・アーキテクチャ・秘密情報・依存関係等の検出は自動修正しません。pre-commit はステージ済み内容と作業ツリーが一致するよう、未ステージの追跡ファイルや未追跡の非ignoreファイルがある場合は整形より先に失敗します。stashや自動ステージはせず、整形が実際に発生した場合はコミットを止め、差分を確認してステージし直すようにします。このチェックには POSIX `sh` が必要です。CIやAIも `hk check --all`、`hk run test --all`、`hk run dependency-audit --all` を共通入口として使用します。

### 標準ルールと依存関係・シークレット

- hk Builtin: 競合マーカー、ファイル名の大文字小文字衝突、巨大ファイル、壊れたシンボリックリンク、実行権限とshebang、秘密鍵、BOM、末尾改行、末尾空白、混在改行。
- Betterleaks: 対象ファイルのみローカルで解析し、検出した値は完全マスク。外部サービスへの実トークン検証をしません。インラインallowコメントも無条件の免除にしません。v1.10.1の `dir` に合わせています。
- Taplo: TOML形式をチェック。
- cargo-deny: 許可された依存元、ワイルドカード禁止、依存ライセンスの暫定許可リスト。重複バージョンは警告。Advisoryチェックはネットワーク取得が必要なので独立させています。Cande自体はライセンス未選定のため `publish = false` とし、公開前に見直します。
- hk 2.15.0に `check_portable_filenames` Builtinは含まれません。現時点ではcase-conflictを使用します。

### アーキテクチャルール

- `model-boundary`: model からファイル・IO・ネットワーク・プロセス、解析/表示アダプタやTUIへの依存を禁止。
- `process-boundary`: 本番ソースのプロセスAPI利用を既存のGit処理（changes.rs）と明示的な外部エディタ起動（tui.rs）に限定。
- `analyzer-read-only`: analyzer 内の代表的なファイル作成・変更・削除APIを禁止。

ルールは構文ベースのガードレールで、任意の別名・マクロ・間接呼び出しまで含めた権限境界やサンドボックスではありません。正例・負例は `checks/tests` に維持します。変更時は `ast-grep test --config sgconfig.yml --skip-snapshot-tests` を実行してください。

## ライセンス

[MIT](LICENSE)

依存ライブラリのライセンスと著作権表記: [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt)
