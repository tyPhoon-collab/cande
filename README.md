# Cande

**コードベースの全体像を、人間が理解するための読み取り専用TUI。**

AIによって増えたコードも、ソースコードから作る決定論的な地図で俯瞰し、
入口やインターフェースから実装へたどれます。LLM・ネットワークサービスは不要です。

![Cande自身のソースコードを解析したTreemapと選択詳細](docs/images/treemap.png)

## インストール

[GitHub Releases](https://github.com/tyPhoon-collab/cande/releases) のバイナリを mise でインストールできます。

```sh
mise use -g github:tyPhoon-collab/cande@0.1.0
```

macOS (arm64)、Linux (x64)、Windows (x64) に対応しています。
アーカイブは GitHub Releases から直接ダウンロードすることもできます。

## 使い方

```sh
cande .                 # 現在のプロジェクトを探索
cande /path/to/project  # 別のプロジェクトを探索
cande . --json          # モデルを JSON で出力
```

4つのビューでコードを探索できます。

- **Map (`1`)**: モジュールの構造と規模をTreemapで俯瞰。面積はソース行数、色は現在のGit変更割合。
- **Entry (`2`)**: 起動点や公開APIの候補から実装へたどる。
- **IF (`3`)**: MCP、IPC、contextBridgeなどの境界とソース根拠を確認。
- **Changes (`4`)**: 現在のGit差分とインターフェースの重なりを確認。

| 操作 | キー |
| --- | --- |
| 移動 | 矢印 / `hjkl` |
| 開く・掘り下げる | Enter |
| 戻る | Backspace |
| 項目選択 | Tab / Shift+Tab |
| 検索 | `/` |
| 関係グラフ / 詳細 | `g` / `i` |
| 再解析 | `r` |
| ヘルプ / 終了 | `?` / `q` |

開発版ではTreemapをクリックして選択、ダブルクリックして開くこともできます。

## 対応言語

Rust、TypeScript / JavaScript（TSX・JSXを含む）、Python、Swift、Kotlin、Dart、Go。

Candeは構文と明示的な設定から静的な候補を抽出します。
型解決、正確な呼び出し関係、実行時到達性を保証するツールではありません。

## ドキュメント

- [操作ガイド](docs/USAGE.md): 各ビュー、キー操作、ソースプレビュー、グラフの使い方。
- [解析仕様](docs/ANALYSIS.md): 対応言語・フレームワーク、抽出の根拠と制約。
- [開発ガイド](docs/DEVELOPMENT.md): ソースからの起動、品質ゲート、アーキテクチャルール。
- [リリース手順](docs/RELEASE.md) / [変更履歴](CHANGELOG.md)
- [プロダクト構想](docs/PRD.md) / [初期仕様](docs/MVP.md)

## ライセンス

[MIT](LICENSE) / [依存ライブラリのライセンスと著作権表記](THIRD_PARTY_NOTICES.txt)
