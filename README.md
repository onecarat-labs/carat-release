# Carat

Carat（カラット）は、Windows 11 で動く独立したプログラミング言語と、その実行環境（Runtime）です。Python に似た読みやすい書き方で、ファイル操作、画面の対話、ローカル AI、登録済みの部品（Skill）、ほかのアプリのウィンドウ操作を扱えます。プログラムが使う権限は宣言が必要で、実行時に利用者が承認した範囲でだけ動きます。

AI にプログラムを書かせ、人が内容と権限を確かめて実行する使い方を想定しています。

> **状態: v0.1 開発版（0.1.0-dev.3）。試用のための先行版です。** 言語と API の仕様は正式に確定する前で、今後変わることがあります。

## できること

- Python 風の文法（`if` / `for` / `while` / `def` / `try`、リスト内包表記、f-string）。Python そのものではなく、Python のライブラリは使えません。
- 52 個の標準 API: `FILE` `DIR` `UI` `RUNTIME` `AI` `SKILL` `WINDOW`
- 権限の宣言（`carat.toml`）と、実行時の承認ダイアログ。承認の一覧と取り消し。
- ローカルの推論エンジン（OpenAI 互換の HTTP を話すもの）を使う AI 機能。モデルやエンジンは自動で取得しません。クラウドへの送信は、明示して承認したときだけです。
- 実行前の静的検査（`carat check`）。AI や開発ツール向けに JSON で結果を出せます。
- Runtime の更新と切り戻し。

## 大事な注意

- **Carat は、悪意のある任意のコードを閉じ込める OS レベルのサンドボックスではありません。** 制限されるのは、Carat プログラムが Runtime を通して行う操作です。信頼できるプログラムだけを承認してください。
- 実行ファイルにはコード署名がありません。Windows が警告を出すことがあります（[導入手順](docs/INSTALL.md) を参照）。
- 対応するのは Windows 11 x64 だけです。
- **無保証です。利用によって生じた損害について、発行者は責任を負いません。** 詳しくは下の「[免責](#免責)」を読んでください。

## 導入

**[docs/INSTALL.md](docs/INSTALL.md)** に、ダウンロードから最初のプログラムの実行までを順に書いてあります。インストーラーはなく、ZIP を展開するだけです。管理者権限は要りません。

- 配布用の ZIP: **[carat-v0.1-windows-x64.zip](https://github.com/onecarat-labs/carat-release/releases/download/v0.1.0-dev.3/carat-v0.1-windows-x64.zip)**（`v0.1.0-dev.3`、約 3.4 MB）
- Release のページ: [v0.1.0-dev.3](https://github.com/onecarat-labs/carat-release/releases/tag/v0.1.0-dev.3)（[すべての Release](https://github.com/onecarat-labs/carat-release/releases)）

## AI にプログラムを書かせる

AI（Claude などのコーディングエージェント）には、まず **[docs/CARAT_FOR_AI.md](docs/CARAT_FOR_AI.md)** を読ませてください。そこから必要な資料をたどれます。エージェント向けの入口は [AGENTS.md](AGENTS.md) です。

| 資料 | 内容 |
|---|---|
| [docs/CARAT_FOR_AI.md](docs/CARAT_FOR_AI.md) | 書き方の規則、`carat.toml`、作業手順、例 |
| [docs/API_REFERENCE.md](docs/API_REFERENCE.md) | 52 個の API の引数・戻り値・権限・例外 |
| [docs/STDLIB_REFERENCE.md](docs/STDLIB_REFERENCE.md) | 組込み関数、純粋モジュール、例外、エラーコード、上限 |
| [docs/GRAMMAR_EBNF.md](docs/GRAMMAR_EBNF.md) | 文法 |
| [docs/PYTHON_DIFFERENCES.md](docs/PYTHON_DIFFERENCES.md) | Python との違い |
| [docs/THREAT_MODEL.md](docs/THREAT_MODEL.md) | 何を守り、何を守らないか |
| [api/](api/) | 機械可読な定義（API、標準ライブラリ、エラー、コマンド、設定ファイルのスキーマ） |

## 例

- [examples/hello](examples/hello) — モデルなしで動く最小の例（導入の確認に使います）
- [samples/](samples/) — 実用規模の例 5 本（SC01〜SC05）。AI を使うものは、モデルの登録が必要です。

```python
import csv

total = 0
for name in FILE.LIST("reports", pattern="*.csv"):
    rows = csv.parse_dicts(FILE.READ(name, encoding="cp932"))
    for row in rows:
        total += int(row["数量"]) * int(row["単価"])
FILE.WRITE("out/total.txt", f"合計: {total:,}円\n", overwrite=True)
```

## ソースからのビルド

[docs/BUILD.md](docs/BUILD.md) を参照してください。Rust で書かれており、CPython などほかの言語処理系には依存しません。

## リポジトリの構成

| 場所 | 中身 |
|---|---|
| `crates/` | Runtime のソース（Rust） |
| `api/` | 言語・API の定義（JSON） |
| `docs/` | 導入手順、AI 向け資料、文法、リファレンス |
| `examples/`、`samples/` | プログラムの例 |
| `tools/` | 資料と第三者ライセンス表示を生成する道具 |

配布用の ZIP は、このリポジトリの [Releases](https://github.com/onecarat-labs/carat-release/releases) にあります。変更の内容は [CHANGELOG.md](CHANGELOG.md)、不具合の報告や修正の提案については [CONTRIBUTING.md](CONTRIBUTING.md) を見てください。

## ライセンス

[Apache License 2.0](LICENSE) です。著作権者は Onecarat Labs です（[NOTICE](NOTICE)）。

Copyright 2026 Onecarat Labs

実行ファイルに組み込まれている他者のソフトウェアと、そのライセンスの表示は [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt) にあります。配布用の ZIP にも、ライセンス（`LICENSE.txt`）、著作権者の表示（`NOTICE.txt`）、この表示が入っています。

## 免責

Carat は、**現状のまま、無保証で**提供されます。正しく動くこと、特定の目的に合うこと、不具合がないことを含め、明示・黙示を問わず、いかなる保証もしません。

Carat の利用、または利用できなかったことによって生じた損害について、Onecarat Labs と貢献者は、法令で認められる限り、**一切の責任を負いません**。たとえば次のものを含みます。

- ファイルやデータの消失・破損・意図しない上書き
- Carat プログラム、AI、Skill、ウィンドウ操作が行った誤った処理や、その結果
- 業務の中断、逸失利益、第三者との間に生じた問題
- 安全上の欠陥によって生じた被害

Carat を使うかどうか、どのプログラムを承認して実行するかは、利用者が自分の責任で判断してください。大事なデータは、実行の前に控えを取ってください。開発版なので、仕様の変更や不具合があります。

正式な条件は [LICENSE](LICENSE)（Apache License 2.0）の第 7 項（無保証）と第 8 項（責任の制限）です。この節はその要点を日本語で説明したもので、食い違うときは LICENSE が優先します。

## 発行者と連絡先

Onecarat Labs

- Web: https://onecarat.dev
- Email: store@onecarat.dev

安全に関わる問題の報告は [SECURITY.md](SECURITY.md) を見てください。

## English summary

Carat is an independent programming language and runtime for Windows 11 x64, written in Rust. The syntax resembles Python, but it is not Python and cannot use Python libraries. Programs declare the capabilities they need (files, dialogs, local AI, registered Skills, UI Automation of other applications) in `carat.toml`, and the runtime checks them before every side effect and asks the user for approval.

- **Status:** v0.1 development preview. The language and the API may change.
- **Not a sandbox:** Carat is not an OS-level sandbox for arbitrary malicious code. Approve only programs you trust.
- **No warranty:** provided "as is" under the [Apache License 2.0](LICENSE); see sections 7 and 8. Onecarat Labs and contributors accept no liability for damages arising from its use, to the extent permitted by law.
- **Documents:** the documents are in Japanese. Start with [docs/INSTALL.md](docs/INSTALL.md); AI coding agents start with [docs/CARAT_FOR_AI.md](docs/CARAT_FOR_AI.md). Machine-readable definitions are in [api/](api/).
- **Security reports:** see [SECURITY.md](SECURITY.md). Contact: Onecarat Labs, https://onecarat.dev, store@onecarat.dev
