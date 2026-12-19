# ソースからのビルド

## 必要なもの

- Windows 11 x64
- Rust 1.93 以降（`x86_64-pc-windows-msvc`）と、Visual Studio の C++ ビルドツール
- 依存する crate は `Cargo.lock` で版を固定しています。初回のビルドで crates.io から取得します。

CPython など、ほかの言語処理系は要りません。

## ビルド

```powershell
cargo build --release --locked -p carat-cli -p carat-bootstrap
```

- `target\release\carat.exe` … Runtime 本体
- `target\release\carat-bootstrap.exe` … 導入先で `carat.exe` という名前になる起動役

C ランタイムは実行ファイルに静的リンクされます（`.cargo\config.toml`）。Visual C++ 再頒布可能パッケージは要りません。

## 配布するビルドでのパスの置き換え

Rust のコンパイラーは、ソースファイルのパス（ビルドした PC のフォルダー名やユーザー名を含みます）を実行ファイルに書き込みます。Release の ZIP は、これを固定の名前に置き換えてビルドしています。同じようにするには、次の内容のファイル（例: `remap-paths.toml`）を作り、`cargo build` に `--config remap-paths.toml` を付けます。パスは自分の環境に合わせてください。

```toml
[target.x86_64-pc-windows-msvc]
rustflags = [
  "--remap-path-prefix", "C:\\src\\carat-release=carat",
  "--remap-path-prefix", "C:\\Users\\you\\.cargo=cargo",
  "--remap-path-prefix", "C:\\Users\\you\\.rustup=rustup",
  "--remap-path-prefix", "C:\\Users\\you=home",
]
```

## 配布物の組み立て

配布物は 9 ファイルです（[INSTALL.md](INSTALL.md) の「展開」を参照）。実行ファイルと `runtime` の中身は開発用の道具 `carat-dist` が組み立てます。配布するときは、その隣に次の 4 つを置いてください: `LICENSE`（`LICENSE.txt` という名前で）、`NOTICE`（`NOTICE.txt` という名前で）、`tools/dist-readme.txt`（`README.txt` という名前で）、`THIRD_PARTY_NOTICES.txt`。

`THIRD_PARTY_NOTICES.txt` は `Cargo.lock` から生成されます。依存を変えたら `node tools/gen-third-party-notices.mjs` で作り直してください（`--check` で古くなっていないか確認できます）。

```powershell
cargo build --release --locked -p carat-dist
```

```powershell
target\release\carat-dist.exe runtime-zip --runtime target\release\carat.exe --version 0.1.0-dev.3 --out runtime.zip
```

```powershell
target\release\carat-dist.exe install-tree --bootstrap target\release\carat-bootstrap.exe --runtime-zip runtime.zip --out dist
```

`runtime.zip` は、`carat runtime update` に渡す更新用の ZIP でもあります。

## クレートの構成

| クレート | 役割 |
|---|---|
| `carat-core` | 字句解析、構文解析、AST、診断 |
| `carat-analyze` | 静的検査 |
| `carat-vm` | 評価器、組込み関数、純粋モジュール |
| `carat-schema` | JSON Schema の検証（サブセット、オフライン） |
| `carat-contract` | `api/` の定義の読込みと相互検査 |
| `carat-pkg` | パッケージ（ZIP）の検証 |
| `carat-protect` | 利用者ごとの保護保存（DPAPI） |
| `carat-winbase` `carat-winfs` `carat-winui` `carat-winuia` | Windows 側の層（ファイル、ダイアログ、UI Automation） |
| `carat-cli` | Runtime 本体（コマンド、承認、監査、Skill、AI、更新） |
| `carat-bootstrap` | 起動役 |
| `carat-dist` | 配布物を組み立てる開発用の道具（配布物には入らない） |

## テストについて

この先行版のリポジトリには、ソースと単体テストのコードが入っています。画面つきの試験、適合試験、試験専用の実行ファイルは含めていないため、`cargo test --workspace` の一部はこのリポジトリだけでは実行できません。

## 資料の生成

`docs/API_REFERENCE.md` と `docs/STDLIB_REFERENCE.md` は `api/*.json` から生成します（Node.js）。

```powershell
node tools/gen-ai-docs.mjs
```
