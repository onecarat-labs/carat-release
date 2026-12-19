# PythonとCarat v0.1の差異（公開・診断用）

**基本原則:** Pythonとして意味のあるコードは同じ結果か位置付きの明示エラー。異なる動作を採用する場合は本書に記載し、差異を検出できる場合は`carat check`が説明する。

| 分野 | Python 3 | Carat v0.1 | 検証 |
|---|---|---|---|
| 処理系 | CPython標準ライブラリ/pipを利用可 | Carat独立RuntimeとCarat専用ライブラリのみ | L05 |
| 実行 | `eval`,`exec`,`ctypes`,`subprocess`等 | なし・未登録importは明示拒否 | L05 |
| 数値 | 任意精度整数 | 符号付き64bit、オーバーフローは例外 | L07 |
| bool/整数 | `True+1=2`, `True==1`真 | 算術TypeError、`True==1`偽 | L07 |
| 型注釈 | 通常は実行時に強制されない | 明白な静的型不一致はrun前に拒否。値型は動的 | L03 |
| 辞書 | 任意ハッシュ可能キー | キーはstrのみ | L07 |
| tuple/set/bytes | あり | 利用者可視型にはなし。代替はlist | L07 |
| `range/enumerate/zip` | 遅延iterator等 | v0.1は上限つきlistを返す | L07 |
| `dict.items()` | view + tuple組 | 二要素listのlist | L07 |
| 関数値/lambda | 可 | 関数を値化せず直接呼出しのみ。lambda不可 | L07 |
| クラス/with/decorator/generator/async | 可 | v0.1では明示エラー | L07 |
| kwargs | `*args`,`**kwargs` | v0.1では明示エラー。名前付き引数は可 | L07 |
| 文字列 | Unicodeコードポイント長 | 同じ（UTF-8バイト長ではない） | L06 |
| スクリプトのインデント | 半角タブ可（規則あり） | 半角スペースのみ。全角・タブ専用エラー | L06 |
| 行継続 | `\`可 | 括弧内改行のみ | L07 |
| f-string | 高度な書式も可 | 埋込み式と限定的書式のみ | L07 |
| `is` | 全オブジェクト同一性 | `is None` / `is not None`のみ | L07 |
| `round`, `//`, `%`, float表示 | Pythonの規則 | **Pythonに一致させる**（Rustの既定挙動をそのまま使わない） | L07 |
| 本体コードからのプロセス起動 | 許可可 | 不可。高信頼の登録済みSkillに閉じる | S05 |
| 外部ファイル | OS権限があれば利用可 | workspace + capability承認を要求 | S01 |

`carat check`は未対応構文を`E_UNSUPPORTED_SYNTAX`等で明示し、代替のCaratコード例を提示する。記載がない差異を実装時に見つけた場合、無断で採用せず差異一覧と契約テストに提案する。
