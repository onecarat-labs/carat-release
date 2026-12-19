# Carat v0.1 の機械可読な定義

言語と API の定義の正本です。人や AI が読むためのリファレンス（`docs/API_REFERENCE.md`、`docs/STDLIB_REFERENCE.md`）は、ここから生成しています。v0.1 の仕様は正式に確定する前で、変わることがあります。

| ファイル | 内容 |
|---|---|
| `catalog.json` | 標準 API 52 件（FILE 9 / DIR 4 / UI 5 / RUNTIME 9 / AI 15 / SKILL 4 / WINDOW 6）。引数、戻り値、権限、効果、承認、例外 |
| `stdlib.json` | 組込み関数、型のメソッド、純粋モジュール `math` `json` `time` `path` `re` `csv` |
| `errors.json` | 例外の型、エラーコード、診断の JSON 形式、静的検査のコード、既定の上限、JSON Schema のサブセット |
| `cli.json` | `carat.exe` のコマンド、フラグ、終了コード |
| `manifest.schema.json` | プログラムの設定ファイル `carat.toml` のスキーマ |
| `skill_manifest.schema.json` | Skill の設定ファイル `skill.toml` のスキーマ |

各ファイルの `status` が `v0.1_development_preview` の間は、正式に確定する前の定義です。今後変わることがあります。
