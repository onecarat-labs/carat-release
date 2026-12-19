# 導入手順（Carat v0.1 開発版）

ZIP を展開するだけで使えます。インストーラーはありません。管理者権限、追加のソフト、ネットワーク接続（ダウンロード後）は要りません。

- 対象: Windows 11 x64
- 配布物: [`carat-v0.1-windows-x64.zip`](https://github.com/onecarat-labs/carat-release/releases/download/v0.1.0-dev.3/carat-v0.1-windows-x64.zip)（約 3.4 MB。Release [`v0.1.0-dev.3`](https://github.com/onecarat-labs/carat-release/releases/tag/v0.1.0-dev.3) に付いているもの）
- SHA-256: `59c226c9db62dceb9bd56ae69d4888d79a556b23297151fb08dbd7aeb9ca46e9`

> **無保証です。** Carat は現状のまま提供され、利用によって生じた損害（データの消失や誤った処理の結果を含む）について、発行者は責任を負いません。詳しくは [README の「免責」](../README.md#免責) と、ZIP に入っている `LICENSE.txt` を読んでください。

以下のコマンドは PowerShell で実行します。

## 1. ダウンロード

次のリンクから `carat-v0.1-windows-x64.zip` をダウンロードします。

- **[carat-v0.1-windows-x64.zip をダウンロード](https://github.com/onecarat-labs/carat-release/releases/download/v0.1.0-dev.3/carat-v0.1-windows-x64.zip)**

同じファイルは、[Release `v0.1.0-dev.3` のページ](https://github.com/onecarat-labs/carat-release/releases/tag/v0.1.0-dev.3) の Assets にもあります。

あわせて、例のプログラムを使うために、[リポジトリ一式の ZIP](https://github.com/onecarat-labs/carat-release/archive/refs/heads/main.zip)（リポジトリのページの **Code → Download ZIP** と同じもの）もダウンロードして展開しておきます（`git clone` でも構いません）。以下では、展開した場所を `C:\carat-repo` と書きます。

## 2. ファイルの確認

ダウンロードした ZIP が配布元のものと同じかを確かめます。表示された値が、上の SHA-256 と一致することを確認してください。

```powershell
Get-FileHash "$env:USERPROFILE\Downloads\carat-v0.1-windows-x64.zip" -Algorithm SHA256
```

## 3. 展開

自分のユーザーフォルダーの中に展開します。`C:\Program Files` のような、書き込みに管理者権限が要る場所には置かないでください（更新ができません）。

```powershell
Unblock-File "$env:USERPROFILE\Downloads\carat-v0.1-windows-x64.zip"
```

```powershell
Expand-Archive "$env:USERPROFILE\Downloads\carat-v0.1-windows-x64.zip" -DestinationPath "$env:USERPROFILE\Carat"
```

`Unblock-File` は、インターネットから取得した印を外します。実行ファイルにコード署名がないため、これを省くと Windows が「WindowsによってPCが保護されました」と表示することがあります。

展開後は、次の 9 ファイルだけがあります。

```text
Carat\carat.exe                      … 起動するのはこれ
Carat\README.txt                     … 説明と免責（日本語）
Carat\LICENSE.txt                    … Carat のライセンス（Apache License 2.0）
Carat\NOTICE.txt                     … 著作権者の表示
Carat\THIRD_PARTY_NOTICES.txt        … Carat に組み込まれている他者のソフトウェアのライセンス表示
Carat\runtime\selection.json
Carat\runtime\a\carat.exe            … Runtime 本体
Carat\runtime\a\carat-runtime.toml
Carat\runtime\a\runtime.json
```

## 4. 起動の確認

```powershell
& "$env:USERPROFILE\Carat\carat.exe" --version
```

版（0.1.0-dev.3）が表示されます。

```powershell
& "$env:USERPROFILE\Carat\carat.exe" doctor
```

Runtime の版、Windows の版、保存先の状態が表示されます。何もダウンロードしません。

```powershell
& "$env:USERPROFILE\Carat\carat.exe" runtime status
```

現在使っている Runtime（slot a）が表示されます。

毎回フルパスを書くのが面倒なら、この PowerShell の間だけ使える短い名前を付けます。以下の手順ではこの `carat` を使います。

```powershell
Set-Alias carat "$env:USERPROFILE\Carat\carat.exe"
```

## 5. 最初のプログラム

`examples\hello` は、モデルなしで動く小さな例です。`input\memo.txt` を読み、行数を `output\result.txt` に書きます。

まず検査します。何も実行されず、何も許可されません。

```powershell
carat check C:\carat-repo\examples\hello
```

次に実行します。

```powershell
carat run C:\carat-repo\examples\hello
```

初回は **承認ダイアログ** が出ます。プログラムの ID、フォルダー、求めている権限（ファイルの読み書き）が表示されるので、内容を確かめて許可します。「拒否」を選ぶと何も行われず、終了コード 108 で終わります。

許可すると `完了` と表示され、`C:\carat-repo\examples\hello\output\result.txt` ができます。

「今後も許可」を選んだ場合は、次からダイアログなしで実行できます。承認の一覧と取り消しは次のとおりです。

```powershell
carat approve list
```

```powershell
carat approve revoke --all
```

## 6. AI を使う（任意）

AI の機能（`AI.*`）は、PC にある推論エンジンとモデルを**自分で登録**して使います。Carat はモデルやエンジンをダウンロードしません。

必要なもの:

- OpenAI 互換の HTTP を話す推論エンジンの実行ファイル（例: llama.cpp の `llama-server.exe`）
- モデルのファイル（GGUF 形式など、そのエンジンが読めるもの）

登録の例（パスと ID は自分の環境に合わせます）:

```powershell
carat ai register-process --id local-llama --exe C:\llm\llama-server.exe --model-file C:\llm\models\model.gguf --model my-chat-model --device cpu --json-schema --arg -m --arg "{model_file}" --arg --port --arg "{port}" --arg --host --arg 127.0.0.1
```

承認ダイアログに実行ファイルとモデルのファイルが表示されるので、確かめて許可します。登録したものは次で確認できます。

```powershell
carat ai list
```

`samples\SC01`〜`SC05` の `carat.toml` には仮のモデル ID（`sample-chat-main` など）が書いてあります。登録した ID（上の例では `my-chat-model`）に書き換えてから実行してください。Carat は実行のたびにエンジンを起動し、終わると停止します。

登録の解除:

```powershell
carat ai unregister local-llama
```

## 7. 更新と切り戻し

新しい版の更新用 ZIP が配布されたら、次で更新します。内容を検証し、承認ダイアログで確認したうえで切り替えます。新しい版が起動できなければ、自動で元の版に戻ります。

```powershell
carat runtime update <更新用のZIP>
```

前の版に戻す:

```powershell
carat runtime rollback
```

## 8. 取り除く

1. `%USERPROFILE%\Carat` フォルダーを削除します。
2. 承認、監査の記録、登録などの保存先 `%LOCALAPPDATA%\Carat` も不要なら削除します。

レジストリやほかの場所には何も書き込みません。

## うまくいかないとき

| 症状 | 対処 |
|---|---|
| 「WindowsによってPCが保護されました」と出る | 展開前に `Unblock-File` を実行したか確認する。展開後なら `Get-ChildItem "$env:USERPROFILE\Carat" -Recurse \| Unblock-File` |
| 終了コード 101 | 静的検査のエラー。表示された行と説明を見て直す |
| 終了コード 102 | `carat.toml` の誤り、またはフォルダーが未承認 |
| 終了コード 103 | `--headless` で実行したが、必要な承認がない。一度 `--headless` なしで実行して承認する |
| 終了コード 108 | 承認ダイアログで拒否した、または閉じた |
| 終了コード 109 | ファイルの検証に失敗（ZIP の破損など） |

終了コードの一覧は `api/cli.json` にあります。

## 試用の結果を伝えるとき

次の出力があると、状況が分かります。

```powershell
carat --version
```

```powershell
carat doctor --format json
```

```powershell
carat runtime status --format json
```
