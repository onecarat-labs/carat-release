# Carat v0.1 API リファレンス（自動生成）

このファイルは `api/catalog.json` から `tools/gen-ai-docs.mjs` が生成する。**手で編集しない。** 契約の正本は `api/catalog.json`。
書き方の規則と例は [`CARAT_FOR_AI.md`](CARAT_FOR_AI.md)、組込み関数・純粋モジュール・例外は [`STDLIB_REFERENCE.md`](STDLIB_REFERENCE.md)。

API は 52 個。名前空間は `FILE` `DIR` `UI` `RUNTIME` `AI` `SKILL` `WINDOW`（予約済み。import・別名・代入・値としての受け渡しはできない）。
**ここにない API は存在しない。** 先送りで未提供: `AI.JUDGE` `RUNTIME.REQUEST` `SERVICE.CALL`。

## 共通の約束

- **call_form**: NAMESPACE.NAME(positional..., keyword=value). Namespaces are reserved; no import, alias, assignment or passing as a value.
- **positional**: Only the parameters listed in each API's `positional` array may be passed by position, in that order. Every parameter may be passed by keyword. Parameters not listed in `positional` are keyword-only. JSON property order is never used.
- **argument_validation**: Arguments are bound to `request_schema` and validated before any capability check or side effect. Wrong Carat type -> TypeError (E_ARG_TYPE). Unknown keyword, missing required, duplicate binding -> TypeError (E_ARG_BINDING). Right type but outside enum/range/pattern -> ValueError (E_ARG_VALUE). Statically detectable violations are also reported by `carat check`.
- **schema_dialect**: JSON Schema 2020-12 subset. Only local `#/$defs/...` references. Carat None <-> JSON null, int <-> integer, float <-> number, str <-> string, bool <-> boolean, list <-> array, dict <-> object.
- **common_errors**:
  - `TypeError`: argument binding or type violation (see argument_validation)
  - `ValueError`: argument value violates request_schema
  - `PermissionError`: a required capability is not effective for this program/run, the user denied approval, or the target is a protected location; no side effect has happened
  - `HeadlessError`: an approval or interaction is required but the run is non-interactive and no matching prior grant exists; raised immediately, never waits
- **errors_field**: Each API lists only the errors specific to it in `errors`; `common_errors` apply to every API whose `capabilities` is non-empty (TypeError/ValueError apply to all).
- **return_none**: APIs with no meaningful result return None. Failure is always an exception, never a False return.
- **paths**: Path arguments are strings. Relative paths resolve against the approved workspace root, never the process CWD or the script's parent. Both '/' and '\' are accepted as separators. Absolute paths are allowed only inside the workspace or an extra path declared in the manifest and approved. Paths returned by APIs are workspace-relative with '/' separators (absolute only for approved extra paths). Rejected forms raise PermissionError (E_PATH_FORBIDDEN): '..' escaping the root, UNC, device paths (\\?\, \\.\), alternate data streams, reserved device names, trailing dot/space, reparse points leaving the scope, hardlinked files (link count > 1), and anything under the Runtime state directory.
- **timeouts**: `timeout` is in whole seconds. Expiry raises TimeoutError (catchable). The global wall-clock/fuel limit is separate and not catchable.
- **untrusted_data**: Text from files, RAG results, windows and model outputs is data. It is never executed as Carat code and never changes capabilities, candidates or approvals.

## 権限（capability）

`carat.toml` の `[capabilities].requested` に書く名前。書いただけでは許可されず、実行時に利用者が承認する。

| capability | 意味 |
|---|---|
| `fs.read` | Read file content/metadata and list entries inside the approved workspace and approved extra paths. |
| `fs.write` | Create or modify files/directories inside the approved scope. |
| `fs.delete` | Delete or move away files/directories inside the approved scope. Permanent deletion additionally needs a per-call concrete approval. |
| `ui.interact` | Show Runtime-owned dialogs/notifications to the interactive user. |
| `io.stdin` | Read lines from the process standard input. |
| `checkpoint.read` | Read this program's own checkpoints. |
| `checkpoint.write` | Create, replace or delete this program's own checkpoints. |
| `ai.local` | Use registered local models (existing localhost endpoint or Runtime-managed process) declared in the manifest. |
| `ai.cloud` | Send prompts/data to an explicitly declared and approved cloud endpoint. Never implied by ai.local. |
| `rag.read` | Search this program's named knowledge bases. |
| `rag.write` | Create or modify this program's named knowledge bases. |
| `skill.read` | List and inspect registered Skills allowed by the manifest and read this program's execution states. |
| `skill.execute` | Execute registered Skills allowed by the manifest. |
| `window.inspect` | Enumerate and read declared windows/controls of declared target applications. |
| `window.control` | Invoke or set values on declared controls of declared target applications. |

## 効果（effect）と承認（approval）

| effect | 意味 |
|---|---|
| `pure` | No side effect, no external observation. |
| `read` | Observes external state without changing it. |
| `wait` | Blocks for time only. |
| `control` | Changes control flow of the run. |
| `interactive` | Shows UI to the user and may wait for input. |
| `inference` | Sends data to a model provider and receives output. |
| `local_change` | Changes local state that is recoverable or overwritable by design. |
| `destructive` | Removes data or makes changes that may be unrecoverable. |
| `external_app_control` | Operates another application's UI through UI Automation. |
| `skill_defined` | Effect is the `side_effect` of the executed Skill manifest (read_only \| local_change \| destructive \| external_send). |

| approval | 意味 |
|---|---|
| `none` | No approval dialog. |
| `capability` | Covered by a once/session/remember grant of the listed capabilities and scope. |
| `concrete_args` | Runtime shows the concrete arguments and asks every time; `remember` does not apply. |

## 一覧

| API | 概要 | 権限 |
|---|---|---|
| [`FILE.READ`](#fileread) | テキストファイルを読み込み文字列で返す。 | `fs.read` |
| [`FILE.WRITE`](#filewrite) | テキストをファイルへ書き込む（既定で上書き、原子的置換）。 | `fs.write` |
| [`FILE.APPEND`](#fileappend) | テキストをファイル末尾へ追記する（無ければ作成）。 | `fs.write` |
| [`FILE.EXISTS`](#fileexists) | 通常ファイルが存在するかを返す。 | `fs.read` |
| [`FILE.LIST`](#filelist) | ディレクトリ内のファイルをパターンで一覧する（ファイルのみ）。 | `fs.read` |
| [`FILE.MOVE`](#filemove) | ファイルを移動/改名する（既定で上書きしない）。 | `fs.read` `fs.write` `fs.delete` |
| [`FILE.COPY`](#filecopy) | ファイルを複製する（既定で上書きしない）。 | `fs.read` `fs.write` |
| [`FILE.DELETE`](#filedelete) | ファイルを削除する（既定はごみ箱へ）。 | `fs.delete` |
| [`FILE.STAT`](#filestat) | ファイルまたはディレクトリの情報を返す。 | `fs.read` |
| [`DIR.CREATE`](#dircreate) | ディレクトリを作成する（中間ディレクトリも作成）。 | `fs.write` |
| [`DIR.EXISTS`](#direxists) | ディレクトリが存在するかを返す。 | `fs.read` |
| [`DIR.LIST`](#dirlist) | 直下のサブディレクトリを一覧する（ディレクトリのみ）。 | `fs.read` |
| [`DIR.DELETE`](#dirdelete) | ディレクトリを削除する（既定はごみ箱へ）。 | `fs.delete` |
| [`UI.MESSAGE`](#uimessage) | メッセージを表示し、利用者が閉じるまで待つ。 | `ui.interact` |
| [`UI.ASK`](#uiask) | 利用者に1行のテキスト入力を求める。 | `ui.interact` |
| [`UI.CONFIRM`](#uiconfirm) | 利用者に はい/いいえ を確認する。 | `ui.interact` |
| [`UI.SELECT`](#uiselect) | 選択肢から1つを選ばせる。 | `ui.interact` |
| [`UI.NOTIFY`](#uinotify) | 待たずに通知（トースト）を表示する。 | `ui.interact` |
| [`RUNTIME.INFO`](#runtimeinfo) | Runtimeと実行中プログラムの情報を返す。 | なし |
| [`RUNTIME.CAPABILITIES`](#runtimecapabilities) | 現在有効な権限名の一覧を返す。 | なし |
| [`RUNTIME.SLEEP`](#runtimesleep) | 指定秒数だけ待つ。 | なし |
| [`RUNTIME.ARGS`](#runtimeargs) | プログラムへ渡されたコマンドライン引数を返す。 | なし |
| [`RUNTIME.STDIN`](#runtimestdin) | 標準入力から1行読む。 | `io.stdin` |
| [`RUNTIME.EXIT`](#runtimeexit) | プログラムを終了コード付きで終了する。 | なし |
| [`RUNTIME.CHECKPOINT_SAVE`](#runtimecheckpoint_save) | 明示した値をチェックポイントとして暗号化保存する。 | `checkpoint.write` |
| [`RUNTIME.CHECKPOINT_LOAD`](#runtimecheckpoint_load) | 保存済みチェックポイントを読み出す。 | `checkpoint.read` |
| [`RUNTIME.CHECKPOINT_DELETE`](#runtimecheckpoint_delete) | チェックポイントを削除する。 | `checkpoint.write` |
| [`AI.ASK`](#aiask) | モデルに質問し、テキストの回答を得る。 | `ai.local` |
| [`AI.CHAT`](#aichat) | 役割付きメッセージ列から次の応答を生成する。 | `ai.local` |
| [`AI.CHOOSE`](#aichoose) | 選択肢の中から1つをモデルに選ばせる。 | `ai.local` |
| [`AI.EXTRACT`](#aiextract) | テキストからJSON Schemaに合う構造化データを抽出する。 | `ai.local` |
| [`AI.SCORE`](#aiscore) | テキストを基準に沿って数値で評価する。 | `ai.local` |
| [`AI.SUMMARIZE`](#aisummarize) | テキストを要約する。 | `ai.local` |
| [`AI.EMBED`](#aiembed) | テキストの埋め込みベクトルを得る。 | `ai.local` |
| [`AI.KNOWLEDGE`](#aiknowledge) | ファイルを名前付き知識ベースへ取り込む/更新する/除去する。 | `rag.write` `fs.read` |
| [`AI.SEARCH`](#aisearch) | 知識ベースを検索し、出典付きの一致を返す。 | `rag.read` `fs.read` |
| [`AI.MODELS`](#aimodels) | このプログラムが使える登録済みモデルを一覧する。 | `ai.local` |
| [`AI.MODEL`](#aimodel) | 現在選択中のモデルの情報を返す。 | `ai.local` |
| [`AI.USE_MODEL`](#aiuse_model) | この実行で以降に使う既定モデルを切り替える。 | `ai.local` |
| [`AI.LAST_SETTINGS`](#ailast_settings) | 直前の推論で実際に使われた設定を返す。 | なし |
| [`AI.PARALLEL`](#aiparallel) | 複数の推論ジョブを並行実行し、入力順で結果を返す。 | `ai.local` |
| [`AI.USE`](#aiuse) | 依頼文から、指定した候補Skillの中でAIに1つ選ばせ、検証・承認のうえ実行する。 | `ai.local` `skill.execute` |
| [`SKILL.LIST`](#skilllist) | このプログラムが利用できる登録済みSkillを一覧する。 | `skill.read` |
| [`SKILL.INFO`](#skillinfo) | Skillの入出力Schemaや副作用分類を返す。 | `skill.read` |
| [`SKILL.RUN`](#skillrun) | 登録済みSkillを1回だけ実行し、成功時の結果を返す。 | `skill.execute` |
| [`SKILL.STATUS`](#skillstatus) | 実行IDからSkill実行の状態を照会する（再実行はしない）。 | `skill.read` |
| [`WINDOW.LIST`](#windowlist) | 宣言済みの対象アプリの、現在開いているウィンドウを一覧する。 | `window.inspect` |
| [`WINDOW.FIND`](#windowfind) | 宣言済み対象のウィンドウを1つ見つけ、以降の操作に使うIDを返す。 | `window.inspect` |
| [`WINDOW.CONTROLS`](#windowcontrols) | ウィンドウ内の、宣言済みで操作可能なコントロールを一覧する。 | `window.inspect` |
| [`WINDOW.CLICK`](#windowclick) | 宣言済みコントロールを押す（UIオートメーションの呼び出し）。 | `window.control` |
| [`WINDOW.INPUT`](#windowinput) | 宣言済みの入力欄に値を設定する。 | `window.control` |
| [`WINDOW.READ`](#windowread) | 宣言済みコントロールの表示テキスト/値を読む。 | `window.inspect` |

## FILE

### FILE.READ

テキストファイルを読み込み文字列で返す。

```text
FILE.READ(path, *, encoding="utf-8", newline="normalize") -> str
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `path` | 位置1（キーワードも可） | str | 必須 | minLength 1, maxLength 1024, 共通の型 `path` |
| `encoding` | キーワードのみ | "utf-8" \| "utf-8-sig" \| "cp932" | `"utf-8"` | 共通の型 `encoding` |
| `newline` | キーワードのみ | "normalize" \| "keep" | `"normalize"` | 共通の型 `read_newline` |

- **戻り値**: `str`
- **権限**: `fs.read`
- **効果 / 承認**: `read` / `capability`
- **動作**: Decodes the whole file. encoding='utf-8' rejects a BOM-less invalid sequence and strips nothing; 'utf-8-sig' strips one leading BOM if present; 'cp932' decodes Windows-31J. newline='normalize' converts CRLF and lone CR to LF; 'keep' returns bytes' line endings unchanged. The final target is re-validated by handle immediately before reading. Files larger than the effective read limit (default 64 MiB) are refused.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `FileNotFoundError`: path does not exist or is a directory
  - `ValueError`: content is not valid in the given encoding (E_DECODE)
  - `FileError`: file exceeds the read limit (E_FILE_TOO_LARGE), sharing violation or other I/O failure (E_IO)

### FILE.WRITE

テキストをファイルへ書き込む（既定で上書き、原子的置換）。

```text
FILE.WRITE(path, content, *, encoding="utf-8", newline="lf", overwrite=True) -> None
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `path` | 位置1（キーワードも可） | str | 必須 | minLength 1, maxLength 1024, 共通の型 `path` |
| `content` | 位置2（キーワードも可） | str | 必須 |  |
| `encoding` | キーワードのみ | "utf-8" \| "utf-8-sig" \| "cp932" | `"utf-8"` | 共通の型 `encoding` |
| `newline` | キーワードのみ | "lf" \| "crlf" \| "keep" | `"lf"` | 共通の型 `write_newline` |
| `overwrite` | キーワードのみ | bool | `True` |  |

- **戻り値**: `None`
- **権限**: `fs.write`
- **効果 / 承認**: `local_change` / `capability`
- **動作**: Writes to a temporary file in the same directory, flushes, then atomically replaces the target. The parent directory must exist. newline='lf' writes '\n' as LF, 'crlf' writes every '\n' as CRLF (existing '\r\n' is not doubled), 'keep' writes content unchanged. 'utf-8-sig' writes a BOM. On any failure the previous file content is intact. overwrite=False refuses an existing target.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `FileExistsError`: overwrite=False and the target exists
  - `FileNotFoundError`: parent directory does not exist
  - `ValueError`: content cannot be encoded in the given encoding (E_ENCODE)
  - `FileError`: atomic replace is not possible on this volume (E_ATOMIC_UNSUPPORTED), target is a directory, sharing violation or other I/O failure (E_IO)

### FILE.APPEND

テキストをファイル末尾へ追記する（無ければ作成）。

```text
FILE.APPEND(path, content, *, encoding="utf-8", newline="lf") -> None
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `path` | 位置1（キーワードも可） | str | 必須 | minLength 1, maxLength 1024, 共通の型 `path` |
| `content` | 位置2（キーワードも可） | str | 必須 |  |
| `encoding` | キーワードのみ | "utf-8" \| "utf-8-sig" \| "cp932" | `"utf-8"` | 共通の型 `encoding` |
| `newline` | キーワードのみ | "lf" \| "crlf" \| "keep" | `"lf"` | 共通の型 `write_newline` |

- **戻り値**: `None`
- **権限**: `fs.write`
- **効果 / 承認**: `local_change` / `capability`
- **動作**: Appends under an exclusive lock after re-validating the target. Creates the file if missing (no BOM is added when appending to an existing file; 'utf-8-sig' adds a BOM only when creating). Not atomic for the whole file: a crash may leave a partial append.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `FileNotFoundError`: parent directory does not exist
  - `ValueError`: content cannot be encoded (E_ENCODE)
  - `FileError`: target is a directory, lock/sharing violation or other I/O failure (E_IO)

### FILE.EXISTS

通常ファイルが存在するかを返す。

```text
FILE.EXISTS(path) -> bool
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `path` | 位置1（キーワードも可） | str | 必須 | minLength 1, maxLength 1024, 共通の型 `path` |

- **戻り値**: `bool`
- **権限**: `fs.read`
- **効果 / 承認**: `read` / `capability`
- **動作**: True only when the path is an existing regular file inside the approved scope. A directory or a missing path returns False. A path outside the approved scope raises PermissionError instead of returning False, so existence outside the scope is never revealed.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `FileError`: I/O failure while probing (E_IO)

### FILE.LIST

ディレクトリ内のファイルをパターンで一覧する（ファイルのみ）。

```text
FILE.LIST(path, *, pattern="*", recursive=False) -> list[str]
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `path` | 位置1（キーワードも可） | str | 必須 | minLength 1, maxLength 1024, 共通の型 `path` |
| `pattern` | キーワードのみ | str | `"*"` | minLength 1, maxLength 200 |
| `recursive` | キーワードのみ | bool | `False` |  |

- **戻り値**: `list[str]`
- **権限**: `fs.read`
- **効果 / 承認**: `read` / `capability`
- **動作**: Returns regular files (never directories) under `path` whose file name matches the glob `pattern` ('*', '?', '[...]'; case-insensitive; the pattern must not contain a path separator). Results are workspace-relative paths with '/', sorted by Unicode code point of the lower-cased path. recursive=True descends into subdirectories but never follows reparse points. More entries than the effective list limit (default 10000) raises FileError (E_LIST_TOO_LARGE). Directories are listed by DIR.LIST.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `FileNotFoundError`: path does not exist or is not a directory
  - `FileError`: result exceeds the list limit (E_LIST_TOO_LARGE) or I/O failure (E_IO)

### FILE.MOVE

ファイルを移動/改名する（既定で上書きしない）。

```text
FILE.MOVE(src, dst, *, overwrite=False) -> None
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `src` | 位置1（キーワードも可） | str | 必須 | minLength 1, maxLength 1024, 共通の型 `path` |
| `dst` | 位置2（キーワードも可） | str | 必須 | minLength 1, maxLength 1024, 共通の型 `path` |
| `overwrite` | キーワードのみ | bool | `False` |  |

- **戻り値**: `None`
- **権限**: `fs.read`, `fs.write`, `fs.delete`
- **効果 / 承認**: `local_change` / `capability`
- **動作**: Moves one regular file. Requires read+delete on src and write on dst. `dst` is the full destination file path, not a directory. overwrite=True replaces an existing destination file atomically when both are on the same volume; a cross-volume move is copy+verify+delete and is refused with overwrite=True when atomic replace is impossible. The parent directory of dst must exist.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `FileNotFoundError`: src does not exist or dst's parent directory does not exist
  - `FileExistsError`: dst exists and overwrite=False
  - `FileError`: src or dst is a directory, sharing violation, or other I/O failure (E_IO)

### FILE.COPY

ファイルを複製する（既定で上書きしない）。

```text
FILE.COPY(src, dst, *, overwrite=False) -> None
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `src` | 位置1（キーワードも可） | str | 必須 | minLength 1, maxLength 1024, 共通の型 `path` |
| `dst` | 位置2（キーワードも可） | str | 必須 | minLength 1, maxLength 1024, 共通の型 `path` |
| `overwrite` | キーワードのみ | bool | `False` |  |

- **戻り値**: `None`
- **権限**: `fs.read`, `fs.write`
- **効果 / 承認**: `local_change` / `capability`
- **動作**: Copies one regular file byte-for-byte (no decoding). Requires read on src and write on dst. `dst` is the full destination file path. Written through a temporary file and atomically moved into place.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `FileNotFoundError`: src does not exist or dst's parent directory does not exist
  - `FileExistsError`: dst exists and overwrite=False
  - `FileError`: src or dst is a directory, or I/O failure (E_IO)

### FILE.DELETE

ファイルを削除する（既定はごみ箱へ）。

```text
FILE.DELETE(path, *, permanent=False) -> None
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `path` | 位置1（キーワードも可） | str | 必須 | minLength 1, maxLength 1024, 共通の型 `path` |
| `permanent` | キーワードのみ | bool | `False` |  |

- **戻り値**: `None`
- **権限**: `fs.delete`
- **効果 / 承認**: `destructive` / `capability`
- **承認の格上げ**: permanent=True always requires `concrete_args` approval showing the resolved absolute path.
- **動作**: Default sends the file to the Windows Recycle Bin. If the Recycle Bin is unavailable for that volume the call fails with FileError (E_RECYCLE_UNAVAILABLE); it never falls back to permanent deletion. permanent=True deletes without the Recycle Bin after a per-call concrete approval.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `FileNotFoundError`: path does not exist
  - `FileError`: path is a directory (use DIR.DELETE), Recycle Bin unavailable (E_RECYCLE_UNAVAILABLE), or I/O failure (E_IO)
  - `CancelledError`: the user dismissed the concrete-args approval dialog for permanent=True without choosing (deny raises PermissionError)

### FILE.STAT

ファイルまたはディレクトリの情報を返す。

```text
FILE.STAT(path) -> dict
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `path` | 位置1（キーワードも可） | str | 必須 | minLength 1, maxLength 1024, 共通の型 `path` |

- **戻り値**: `dict`
  - `path`: str
  - `is_file`: bool
  - `is_dir`: bool
  - `size`: int — Bytes; 0 for directories. / minimum 0
  - `modified_utc`: str — ISO 8601 UTC, e.g. 2026-12-08T10:12:15Z
  - `created_utc`: str
  - `readonly`: bool
- **権限**: `fs.read`
- **効果 / 承認**: `read` / `capability`
- **動作**: Metadata of a file or directory without following reparse points out of the scope.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `FileNotFoundError`: path does not exist
  - `FileError`: I/O failure (E_IO)

## DIR

### DIR.CREATE

ディレクトリを作成する（中間ディレクトリも作成）。

```text
DIR.CREATE(path, *, exist_ok=True) -> None
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `path` | 位置1（キーワードも可） | str | 必須 | minLength 1, maxLength 1024, 共通の型 `path` |
| `exist_ok` | キーワードのみ | bool | `True` |  |

- **戻り値**: `None`
- **権限**: `fs.write`
- **効果 / 承認**: `local_change` / `capability`
- **動作**: Creates the directory and any missing parents inside the approved scope. exist_ok=False refuses an existing directory.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `FileExistsError`: a directory exists and exist_ok=False, or a file exists at the path
  - `FileError`: I/O failure (E_IO)

### DIR.EXISTS

ディレクトリが存在するかを返す。

```text
DIR.EXISTS(path) -> bool
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `path` | 位置1（キーワードも可） | str | 必須 | minLength 1, maxLength 1024, 共通の型 `path` |

- **戻り値**: `bool`
- **権限**: `fs.read`
- **効果 / 承認**: `read` / `capability`
- **動作**: True only when the path is an existing directory inside the approved scope; a file or missing path returns False; outside the scope raises PermissionError.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `FileError`: I/O failure while probing (E_IO)

### DIR.LIST

直下のサブディレクトリを一覧する（ディレクトリのみ）。

```text
DIR.LIST(path) -> list[str]
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `path` | 位置1（キーワードも可） | str | 必須 | minLength 1, maxLength 1024, 共通の型 `path` |

- **戻り値**: `list[str]`
- **権限**: `fs.read`
- **効果 / 承認**: `read` / `capability`
- **動作**: Returns immediate child directories of `path` (never files; reparse-point directories leaving the scope are omitted) as workspace-relative paths with '/', sorted like FILE.LIST. Files are listed by FILE.LIST.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `FileNotFoundError`: path does not exist or is not a directory
  - `FileError`: result exceeds the list limit (E_LIST_TOO_LARGE) or I/O failure (E_IO)

### DIR.DELETE

ディレクトリを削除する（既定はごみ箱へ）。

```text
DIR.DELETE(path, *, recursive=False, permanent=False) -> None
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `path` | 位置1（キーワードも可） | str | 必須 | minLength 1, maxLength 1024, 共通の型 `path` |
| `recursive` | キーワードのみ | bool | `False` |  |
| `permanent` | キーワードのみ | bool | `False` |  |

- **戻り値**: `None`
- **権限**: `fs.delete`
- **効果 / 承認**: `destructive` / `capability`
- **承認の格上げ**: recursive=True or permanent=True always requires `concrete_args` approval showing the resolved path and (for recursive) the file and directory counts.
- **動作**: Default removes an empty directory to the Recycle Bin. recursive=True sends the directory with all contents to the Recycle Bin as one restorable item. permanent=True deletes without the Recycle Bin. The workspace root itself cannot be deleted. Never falls back from Recycle Bin to permanent deletion.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `FileNotFoundError`: path does not exist or is not a directory
  - `FileError`: directory not empty and recursive=False (E_DIR_NOT_EMPTY), Recycle Bin unavailable (E_RECYCLE_UNAVAILABLE), or I/O failure (E_IO)
  - `CancelledError`: the concrete-args approval dialog was dismissed without choosing

## UI

### UI.MESSAGE

メッセージを表示し、利用者が閉じるまで待つ。

```text
UI.MESSAGE(text, *, title="Carat", timeout=300) -> None
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `text` | 位置1（キーワードも可） | str | 必須 | maxLength 4000 |
| `title` | キーワードのみ | str | `"Carat"` | maxLength 120, 共通の型 `title` |
| `timeout` | キーワードのみ | int | `300` | minimum 1, maximum 86400, 共通の型 `timeout` |

- **戻り値**: `None`
- **権限**: `ui.interact`
- **効果 / 承認**: `interactive` / `capability`
- **動作**: Shows a Runtime-owned information dialog marked as a program message (program id shown; visually distinct from Runtime approval dialogs) and returns when the user closes it by OK or the close button.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `TimeoutError`: not closed within `timeout` seconds; the dialog is dismissed

### UI.ASK

利用者に1行のテキスト入力を求める。

```text
UI.ASK(question, *, default="", title="Carat", timeout=300) -> str
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `question` | 位置1（キーワードも可） | str | 必須 | minLength 1, maxLength 2000 |
| `default` | キーワードのみ | str | `""` | maxLength 2000 |
| `title` | キーワードのみ | str | `"Carat"` | maxLength 120, 共通の型 `title` |
| `timeout` | キーワードのみ | int | `300` | minimum 1, maximum 86400, 共通の型 `timeout` |

- **戻り値**: `str`
- **権限**: `ui.interact`
- **効果 / 承認**: `interactive` / `capability`
- **動作**: Returns the text entered when the user presses OK (may be empty). `default` is only the initial text of the input box; it is never returned on cancel or timeout.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `CancelledError`: the user pressed Cancel or closed the dialog
  - `TimeoutError`: no answer within `timeout` seconds

### UI.CONFIRM

利用者に はい/いいえ を確認する。

```text
UI.CONFIRM(question, *, default=False, title="Carat", timeout=300) -> bool
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `question` | 位置1（キーワードも可） | str | 必須 | minLength 1, maxLength 2000 |
| `default` | キーワードのみ | bool | `False` |  |
| `title` | キーワードのみ | str | `"Carat"` | maxLength 120, 共通の型 `title` |
| `timeout` | キーワードのみ | int | `300` | minimum 1, maximum 86400, 共通の型 `timeout` |

- **戻り値**: `bool`
- **権限**: `ui.interact`
- **効果 / 承認**: `interactive` / `capability`
- **動作**: True for Yes, False for No. `default` only selects which button has initial focus; it is never returned on timeout or close. This is a program question, not a Runtime security approval, and grants nothing.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `CancelledError`: the user closed the dialog without choosing
  - `TimeoutError`: no answer within `timeout` seconds

### UI.SELECT

選択肢から1つを選ばせる。

```text
UI.SELECT(question, options, *, title="Carat", timeout=300) -> str
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `question` | 位置1（キーワードも可） | str | 必須 | minLength 1, maxLength 2000 |
| `options` | 位置2（キーワードも可） | list[str] | 必須 | minItems 1, maxItems 100, uniqueItems |
| `title` | キーワードのみ | str | `"Carat"` | maxLength 120, 共通の型 `title` |
| `timeout` | キーワードのみ | int | `300` | minimum 1, maximum 86400, 共通の型 `timeout` |

- **戻り値**: `str`
- **権限**: `ui.interact`
- **効果 / 承認**: `interactive` / `capability`
- **動作**: Returns exactly one of `options` (the string itself). Nothing is preselected.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `CancelledError`: the user pressed Cancel or closed the dialog
  - `TimeoutError`: no answer within `timeout` seconds

### UI.NOTIFY

待たずに通知（トースト）を表示する。

```text
UI.NOTIFY(text, *, title="Carat") -> None
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `text` | 位置1（キーワードも可） | str | 必須 | minLength 1, maxLength 500 |
| `title` | キーワードのみ | str | `"Carat"` | maxLength 120, 共通の型 `title` |

- **戻り値**: `None`
- **権限**: `ui.interact`
- **効果 / 承認**: `interactive` / `capability`
- **動作**: Queues a Windows notification attributed to Carat and returns without waiting. Returning None means the notification was accepted by Windows, not that the user saw it. The notification has no action buttons.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `HeadlessError`: no interactive desktop session, or Windows refused the notification (notifications disabled) (E_NOTIFY_UNAVAILABLE)

## RUNTIME

### RUNTIME.INFO

Runtimeと実行中プログラムの情報を返す。

```text
RUNTIME.INFO() -> dict
```

引数なし。

- **戻り値**: `dict`
  - `language_version`: "0.1"
  - `runtime_version`: str
  - `os`: "windows"
  - `os_build`: str
  - `arch`: "x86_64"
  - `program_id`: str | None — null for a standalone script without manifest.
  - `program_version`: str | None
  - `run_id`: str
  - `interactive`: bool
  - `dev_mode`: bool — Read-only; cannot be changed from Carat.
- **権限**: 不要
- **効果 / 承認**: `pure` / `none`
- **動作**: No user name, host name, environment variables, absolute paths or secrets are exposed.

### RUNTIME.CAPABILITIES

現在有効な権限名の一覧を返す。

```text
RUNTIME.CAPABILITIES() -> list[str]
```

引数なし。

- **戻り値**: `list[str]`
- **権限**: 不要
- **効果 / 承認**: `pure` / `none`
- **動作**: Sorted capability names that are currently effective (manifest request ∩ user grant ∩ admin ceiling ∩ run conditions) without a new prompt. Capabilities that would still need an approval dialog are not listed. Calling it grants nothing.

### RUNTIME.SLEEP

指定秒数だけ待つ。

```text
RUNTIME.SLEEP(seconds) -> None
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `seconds` | 位置1（キーワードも可） | float | 必須 | minimum 0, maximum 86400 |

- **戻り値**: `None`
- **権限**: 不要
- **効果 / 承認**: `wait` / `none`
- **動作**: Waits without consuming instruction fuel; the time counts against the global wall-clock limit, whose expiry stops the run uncatchably.

### RUNTIME.ARGS

プログラムへ渡されたコマンドライン引数を返す。

```text
RUNTIME.ARGS() -> list[str]
```

引数なし。

- **戻り値**: `list[str]`
- **権限**: 不要
- **効果 / 承認**: `pure` / `none`
- **動作**: Arguments after `--` in `carat run <target> -- a b`, in order. The entry path and Runtime flags are not included. No environment variables.

### RUNTIME.STDIN

標準入力から1行読む。

```text
RUNTIME.STDIN(prompt="") -> str
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `prompt` | 位置1（キーワードも可） | str | `""` | maxLength 1000 |

- **戻り値**: `str`
- **権限**: `io.stdin`
- **効果 / 承認**: `read` / `capability`
- **動作**: Writes `prompt` to stdout (no newline), then reads one line (UTF-8, at most 1 MiB) and returns it without the trailing line ending. Standard input is program data only and is never treated as an approval.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `HeadlessError`: stdin is closed or at end of input before a line is read (E_STDIN_EOF)
  - `ValueError`: the line is not valid UTF-8 (E_DECODE) or exceeds 1 MiB

### RUNTIME.EXIT

プログラムを終了コード付きで終了する。

```text
RUNTIME.EXIT(code=0) -> never
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `code` | 位置1（キーワードも可） | int | `0` | minimum 0, maximum 99 |

- **戻り値**: `never`
- **権限**: 不要
- **効果 / 承認**: `control` / `none`
- **動作**: Ends the program; the process exit code is `code`. Codes 100–255 are reserved for the Runtime (api/cli.json). It cannot be caught by `except`. Pending `finally` blocks run while unwinding, under the remaining fuel/deadline.

### RUNTIME.CHECKPOINT_SAVE

明示した値をチェックポイントとして暗号化保存する。

```text
RUNTIME.CHECKPOINT_SAVE(key, data, *, ttl_seconds=<必須>, version=<必須>) -> None
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `key` | 位置1（キーワードも可） | str | 必須 | pattern `^[A-Za-z0-9][A-Za-z0-9_.-]{0,63}$`, 共通の型 `checkpoint_key` |
| `data` | 位置2（キーワードも可） | dict | 必須 | JSON-compatible dict (no NaN/Infinity, no cycles); serialized size at most 1 MiB. |
| `ttl_seconds` | キーワードのみ | int | 必須 | minimum 1, maximum 2592000 |
| `version` | キーワードのみ | str | 必須 | minLength 1, maxLength 32 |

- **戻り値**: `None`
- **権限**: `checkpoint.write`
- **効果 / 承認**: `local_change` / `capability`
- **動作**: Stores only `data`, encrypted with DPAPI (current user) in the Runtime state area, bound to program id, key and `version`. Replaces any existing checkpoint with the same key atomically. Not available to standalone scripts without a program id.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `ValueError`: data is not JSON-compatible or exceeds 1 MiB (E_CHECKPOINT_DATA)
  - `CheckpointError`: no program identity (E_CHECKPOINT_NO_IDENTITY), per-program quota exceeded (E_CHECKPOINT_QUOTA), or storage failure (E_CHECKPOINT_IO)

### RUNTIME.CHECKPOINT_LOAD

保存済みチェックポイントを読み出す。

```text
RUNTIME.CHECKPOINT_LOAD(key, *, version=<必須>, default=…) -> dict | None
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `key` | 位置1（キーワードも可） | str | 必須 | pattern `^[A-Za-z0-9][A-Za-z0-9_.-]{0,63}$`, 共通の型 `checkpoint_key` |
| `version` | キーワードのみ | str | 必須 | minLength 1, maxLength 32 |
| `default` | キーワードのみ | dict \| None | 省略可 | Optional. When the keyword is present (even as None) it is returned if the checkpoint does not exist or has expired. When absent those cases raise CheckpointError. |

- **戻り値**: `dict | None`
- **権限**: `checkpoint.read`
- **効果 / 承認**: `read` / `capability`
- **動作**: Returns the saved dict only if program identity, key and `version` match, the TTL has not expired and the DPAPI blob verifies. Not found / expired -> `default` if given, else CheckpointError. Corrupt, version mismatch and identity mismatch always raise CheckpointError and are never replaced by `default`. An expired checkpoint is deleted on detection.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `CheckpointError`: E_CHECKPOINT_NOT_FOUND / E_CHECKPOINT_EXPIRED (only when `default` is absent), E_CHECKPOINT_VERSION (saved under a different version; e.saved_version is set), E_CHECKPOINT_CORRUPT, E_CHECKPOINT_IDENTITY, E_CHECKPOINT_IO

### RUNTIME.CHECKPOINT_DELETE

チェックポイントを削除する。

```text
RUNTIME.CHECKPOINT_DELETE(key) -> bool
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `key` | 位置1（キーワードも可） | str | 必須 | pattern `^[A-Za-z0-9][A-Za-z0-9_.-]{0,63}$`, 共通の型 `checkpoint_key` |

- **戻り値**: `bool`
- **権限**: `checkpoint.write`
- **効果 / 承認**: `local_change` / `capability`
- **動作**: Deletes this program's checkpoint with the key regardless of its version or validity. Returns True if one existed, False if none existed.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `CheckpointError`: no program identity (E_CHECKPOINT_NO_IDENTITY) or storage failure (E_CHECKPOINT_IO)

## AI

### AI.ASK

モデルに質問し、テキストの回答を得る。

```text
AI.ASK(prompt, *, context="", model=None, timeout=180, cache=False, tuning="auto", options={}) -> str
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `prompt` | 位置1（キーワードも可） | str | 必須 | minLength 1 |
| `context` | キーワードのみ | str | `""` |  |
| `model` | キーワードのみ | str \| None | `None` | minLength 1, maxLength 200, 共通の型 `ai_model` |
| `timeout` | キーワードのみ | int | `180` | minimum 1, maximum 86400, 共通の型 `timeout` |
| `cache` | キーワードのみ | bool | `False` |  |
| `tuning` | キーワードのみ | "auto" \| "off" | `"auto"` | 共通の型 `ai_tuning` |
| `options` | キーワードのみ | dict | `{}` | 共通の型 `ai_options` |

- **戻り値**: `str`
- **権限**: `ai.local`
  - 条件つき: `ai.cloud` — the resolved model's location is cloud
- **効果 / 承認**: `inference` / `capability`
- **動作**: `prompt` is the instruction; `context` is reference material passed in a delimited data section and treated as untrusted. model=None uses the run's current model (AI.USE_MODEL or manifest default). Values in `options` are explicit and always win; with tuning='auto' the remaining parameters are estimated by the AI pre-inference path and, if that is unavailable or fails, filled by deterministic rule defaults; tuning='off' skips estimation and uses rule defaults only. cache=True may return a memoized result for an identical (api, model, all arguments, resolved parameters) within this run; disk caching needs `[ai] disk_cache = true` in the manifest in addition. The answer is never executed. No fallback to another model, device or provider.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `PermissionError`: the resolved model is a cloud model and carat.toml does not declare its host together with this model under [ai].cloud (E_AI_CLOUD_NOT_DECLARED); capability ai.cloud not requested, forbidden by policy, or the destination not approved (the general permission errors; HeadlessError E_APPROVAL_REQUIRED in a headless run). In every case nothing is sent and no connection is made
  - `ModelError`: no model selected (E_AI_NO_MODEL), model not registered/declared (E_AI_MODEL_UNKNOWN), provider unreachable or failed (E_AI_PROVIDER), input exceeds the model context (E_AI_CONTEXT_OVERFLOW), empty or unusable output (E_AI_OUTPUT_INVALID)
  - `TimeoutError`: inference not finished within `timeout`; the request is cancelled

### AI.CHAT

役割付きメッセージ列から次の応答を生成する。

```text
AI.CHAT(messages, *, model=None, timeout=180, cache=False, tuning="auto", options={}) -> str
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `messages` | 位置1（キーワードも可） | list[dict] | 必須 | minItems 1, maxItems 200 |
| `model` | キーワードのみ | str \| None | `None` | minLength 1, maxLength 200, 共通の型 `ai_model` |
| `timeout` | キーワードのみ | int | `180` | minimum 1, maximum 86400, 共通の型 `timeout` |
| `cache` | キーワードのみ | bool | `False` |  |
| `tuning` | キーワードのみ | "auto" \| "off" | `"auto"` | 共通の型 `ai_tuning` |
| `options` | キーワードのみ | dict | `{}` | 共通の型 `ai_options` |

- **戻り値**: `str`
- **権限**: `ai.local`
  - 条件つき: `ai.cloud` — the resolved model's location is cloud
- **効果 / 承認**: `inference` / `capability`
- **動作**: Returns the assistant's next message text. The last message must have role 'user'; at most one 'system' message and only at index 0. The Runtime keeps no conversation state: the program appends to its own list. Parameter and cache rules as AI.ASK.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `PermissionError`: the resolved model is a cloud model and carat.toml does not declare its host together with this model under [ai].cloud (E_AI_CLOUD_NOT_DECLARED); capability ai.cloud not requested, forbidden by policy, or the destination not approved (the general permission errors; HeadlessError E_APPROVAL_REQUIRED in a headless run). In every case nothing is sent and no connection is made
  - `ValueError`: role order rule violated (E_ARG_VALUE)
  - `ModelError`: as AI.ASK
  - `TimeoutError`: inference not finished within `timeout`

### AI.CHOOSE

選択肢の中から1つをモデルに選ばせる。

```text
AI.CHOOSE(prompt, options, *, model=None, timeout=180, cache=False, tuning="auto", options_ai={}) -> str
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `prompt` | 位置1（キーワードも可） | str | 必須 | minLength 1 |
| `options` | 位置2（キーワードも可） | list[str] | 必須 | minItems 2, maxItems 50, uniqueItems |
| `model` | キーワードのみ | str \| None | `None` | minLength 1, maxLength 200, 共通の型 `ai_model` |
| `timeout` | キーワードのみ | int | `180` | minimum 1, maximum 86400, 共通の型 `timeout` |
| `cache` | キーワードのみ | bool | `False` |  |
| `tuning` | キーワードのみ | "auto" \| "off" | `"auto"` | 共通の型 `ai_tuning` |
| `options_ai` | キーワードのみ | dict | `{}` | 共通の型 `ai_options` |

- **戻り値**: `str`
- **権限**: `ai.local`
  - 条件つき: `ai.cloud` — the resolved model's location is cloud
- **効果 / 承認**: `inference` / `capability`
- **動作**: Returns exactly one element of `options` (identical string). Uses constrained generation when the provider supports it; the result is always checked for membership, with at most one repair retry on the same model. Because `options` is the list of choices, inference parameters are passed as `options_ai` in this API only.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `PermissionError`: the resolved model is a cloud model and carat.toml does not declare its host together with this model under [ai].cloud (E_AI_CLOUD_NOT_DECLARED); capability ai.cloud not requested, forbidden by policy, or the destination not approved (the general permission errors; HeadlessError E_APPROVAL_REQUIRED in a headless run). In every case nothing is sent and no connection is made
  - `ModelError`: as AI.ASK, or output is not a member of `options` after one repair retry (E_AI_OUTPUT_INVALID)
  - `TimeoutError`: inference not finished within `timeout`

### AI.EXTRACT

テキストからJSON Schemaに合う構造化データを抽出する。

```text
AI.EXTRACT(text, schema, *, model=None, timeout=180, cache=False, tuning="auto", options={}) -> dict
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `text` | 位置1（キーワードも可） | str | 必須 | minLength 1 |
| `schema` | 位置2（キーワードも可） | dict | 必須 | 共通の型 `user_json_schema` / User-supplied JSON Schema restricted to the subset in api/errors.json#json_schema_subset. Root must be type object. `$ref` to anything but a local `#/$defs/` is rejected with ValueError (E_SCHEMA_UNSUPPORTED); remote retrieval is impossible. |
| `model` | キーワードのみ | str \| None | `None` | minLength 1, maxLength 200, 共通の型 `ai_model` |
| `timeout` | キーワードのみ | int | `180` | minimum 1, maximum 86400, 共通の型 `timeout` |
| `cache` | キーワードのみ | bool | `False` |  |
| `tuning` | キーワードのみ | "auto" \| "off" | `"auto"` | 共通の型 `ai_tuning` |
| `options` | キーワードのみ | dict | `{}` | 共通の型 `ai_options` |

- **戻り値**: `dict`
- **権限**: `ai.local`
  - 条件つき: `ai.cloud` — the resolved model's location is cloud
- **効果 / 承認**: `inference` / `capability`
- **動作**: Returns a dict that validates against `schema`. The schema is checked against the supported subset before any inference. Constrained generation is used when available; the output is always validated, with at most one repair retry on the same model. `text` is untrusted data.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `PermissionError`: the resolved model is a cloud model and carat.toml does not declare its host together with this model under [ai].cloud (E_AI_CLOUD_NOT_DECLARED); capability ai.cloud not requested, forbidden by policy, or the destination not approved (the general permission errors; HeadlessError E_APPROVAL_REQUIRED in a headless run). In every case nothing is sent and no connection is made
  - `ValueError`: schema uses an unsupported keyword, a non-local $ref, or root type is not object (E_SCHEMA_UNSUPPORTED)
  - `ModelError`: as AI.ASK, or output fails schema validation after one repair retry (E_AI_OUTPUT_INVALID)
  - `TimeoutError`: inference not finished within `timeout`

### AI.SCORE

テキストを基準に沿って数値で評価する。

```text
AI.SCORE(text, criterion, *, minimum=0, maximum=1, model=None, timeout=180, cache=False, tuning="auto", options={}) -> float
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `text` | 位置1（キーワードも可） | str | 必須 | minLength 1 |
| `criterion` | 位置2（キーワードも可） | str | 必須 | minLength 1, maxLength 2000 |
| `minimum` | キーワードのみ | float | `0` |  |
| `maximum` | キーワードのみ | float | `1` |  |
| `model` | キーワードのみ | str \| None | `None` | minLength 1, maxLength 200, 共通の型 `ai_model` |
| `timeout` | キーワードのみ | int | `180` | minimum 1, maximum 86400, 共通の型 `timeout` |
| `cache` | キーワードのみ | bool | `False` |  |
| `tuning` | キーワードのみ | "auto" \| "off" | `"auto"` | 共通の型 `ai_tuning` |
| `options` | キーワードのみ | dict | `{}` | 共通の型 `ai_options` |

- **戻り値**: `float`
- **権限**: `ai.local`
  - 条件つき: `ai.cloud` — the resolved model's location is cloud
- **効果 / 承認**: `inference` / `capability`
- **動作**: Returns a finite float s with minimum <= s <= maximum (always float, even for integral bounds). Requires minimum < maximum. Out-of-range or non-numeric output gets one repair retry, then fails; the value is never clamped silently.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `PermissionError`: the resolved model is a cloud model and carat.toml does not declare its host together with this model under [ai].cloud (E_AI_CLOUD_NOT_DECLARED); capability ai.cloud not requested, forbidden by policy, or the destination not approved (the general permission errors; HeadlessError E_APPROVAL_REQUIRED in a headless run). In every case nothing is sent and no connection is made
  - `ValueError`: minimum >= maximum or a bound is not finite
  - `ModelError`: as AI.ASK, or output not a number within range after one repair retry (E_AI_OUTPUT_INVALID)
  - `TimeoutError`: inference not finished within `timeout`

### AI.SUMMARIZE

テキストを要約する。

```text
AI.SUMMARIZE(text, *, max_chars=2000, instruction="", model=None, timeout=180, cache=False, tuning="auto", options={}) -> str
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `text` | 位置1（キーワードも可） | str | 必須 | minLength 1 |
| `max_chars` | キーワードのみ | int | `2000` | minimum 20, maximum 20000 |
| `instruction` | キーワードのみ | str | `""` | maxLength 2000 |
| `model` | キーワードのみ | str \| None | `None` | minLength 1, maxLength 200, 共通の型 `ai_model` |
| `timeout` | キーワードのみ | int | `180` | minimum 1, maximum 86400, 共通の型 `timeout` |
| `cache` | キーワードのみ | bool | `False` |  |
| `tuning` | キーワードのみ | "auto" \| "off" | `"auto"` | 共通の型 `ai_tuning` |
| `options` | キーワードのみ | dict | `{}` | 共通の型 `ai_options` |

- **戻り値**: `str`
- **権限**: `ai.local`
  - 条件つき: `ai.cloud` — the resolved model's location is cloud
- **効果 / 承認**: `inference` / `capability`
- **動作**: Returns a summary whose length is at most `max_chars` code points, in the language of `text` unless `instruction` says otherwise. `instruction` is trusted program guidance (focus, style); `text` is untrusted data. A too-long output gets one repair retry, then fails; it is never truncated silently. Text longer than the model context raises ModelError (E_AI_CONTEXT_OVERFLOW); the program is expected to split it.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `PermissionError`: the resolved model is a cloud model and carat.toml does not declare its host together with this model under [ai].cloud (E_AI_CLOUD_NOT_DECLARED); capability ai.cloud not requested, forbidden by policy, or the destination not approved (the general permission errors; HeadlessError E_APPROVAL_REQUIRED in a headless run). In every case nothing is sent and no connection is made
  - `ModelError`: as AI.ASK, or output longer than max_chars after one repair retry (E_AI_OUTPUT_INVALID)
  - `TimeoutError`: inference not finished within `timeout`

### AI.EMBED

テキストの埋め込みベクトルを得る。

```text
AI.EMBED(text, *, model=None, timeout=180, cache=False) -> list[float]
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `text` | 位置1（キーワードも可） | str | 必須 | minLength 1 |
| `model` | キーワードのみ | str \| None | `None` | minLength 1, maxLength 200, 共通の型 `ai_model` |
| `timeout` | キーワードのみ | int | `180` | minimum 1, maximum 86400, 共通の型 `timeout` |
| `cache` | キーワードのみ | bool | `False` |  |

- **戻り値**: `list[float]`
- **権限**: `ai.local`
  - 条件つき: `ai.cloud` — the resolved model's location is cloud
- **効果 / 承認**: `inference` / `capability`
- **動作**: Returns the embedding as a list of finite floats whose length is the model's dimension. model=None uses the manifest's default embedding model, not the chat model. A model without embedding capability is an error; no n-gram or other substitute is returned.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `PermissionError`: the resolved model is a cloud model and carat.toml does not declare its host together with this model under [ai].cloud (E_AI_CLOUD_NOT_DECLARED); capability ai.cloud not requested, forbidden by policy, or the destination not approved (the general permission errors; HeadlessError E_APPROVAL_REQUIRED in a headless run). In every case nothing is sent and no connection is made
  - `ModelError`: no embedding model configured (E_AI_NO_MODEL), model lacks embedding capability (E_AI_UNSUPPORTED), provider failure (E_AI_PROVIDER), non-finite output (E_AI_OUTPUT_INVALID)
  - `TimeoutError`: not finished within `timeout`

### AI.KNOWLEDGE

ファイルを名前付き知識ベースへ取り込む/更新する/除去する。

```text
AI.KNOWLEDGE(paths, *, kb="default", mode="add", method="embedding", timeout=600) -> dict
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `paths` | 位置1（キーワードも可） | list[str] | 必須 | minItems 1, maxItems 1000, uniqueItems |
| `kb` | キーワードのみ | str | `"default"` | pattern `^[a-z0-9][a-z0-9_-]{0,31}$`, 共通の型 `kb_name` |
| `mode` | キーワードのみ | "add" \| "replace" \| "remove" | `"add"` |  |
| `method` | キーワードのみ | "embedding" \| "ngram" | `"embedding"` |  |
| `timeout` | キーワードのみ | int | `600` | minimum 1, maximum 86400, 共通の型 `timeout` |

- **戻り値**: `dict`
  - `kb`: str
  - `mode`: str
  - `method`: "embedding" | "ngram"
  - `indexed`: int — Files indexed or re-indexed by this call. / minimum 0
  - `chunks`: int — minimum 0
  - `removed`: int — Files removed from the KB by this call. / minimum 0
  - `skipped`: list[dict]
    - `path`: str
    - `reason`: "unchanged" | "unsupported_type" | "empty" | "too_large"
- **権限**: `rag.write`, `fs.read`
  - 条件つき: `ai.local` — method is 'embedding' (plus ai.cloud if the embedding model is cloud)
- **効果 / 承認**: `local_change` / `capability`
- **動作**: Each path is a file (.txt, .md, .csv, .json; UTF-8 or UTF-8 with BOM) the program may read. The KB is private to this program id and is created on first use; its name must be declared under [rag] in the manifest. A KB has exactly one method: 'add' and 'remove' with a `method` different from the KB's raise ValueError; 'ngram' is Japanese-aware character n-gram keyword search and is never substituted for 'embedding' implicitly. mode='add' indexes new files and re-indexes files whose content hash changed; 'replace' rebuilds the KB from scratch so that it contains exactly `paths` indexed with the given `method` (the only way to change a KB's method; the old index stays in effect until the new one is complete); 'remove' drops the listed files from the KB (the files themselves are untouched). Source path, content hash and scope are recorded for each file. Any unreadable or forbidden path fails the whole call before the index is modified.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `FileNotFoundError`: a path does not exist
  - `ValueError`: KB name not declared in the manifest (E_KB_NOT_DECLARED), method differs from the KB's method (E_KB_METHOD_MISMATCH), file is not valid UTF-8 (E_DECODE), or the stored index cannot be opened and the mode is not 'replace' (E_KB_DAMAGED)
  - `PermissionError`: a path is outside what the program may read, or a needed capability is not approved
  - `ModelError`: method='embedding' and no usable embedding model (E_AI_NO_MODEL / E_AI_MODEL_UNKNOWN / E_AI_UNSUPPORTED / E_AI_PROVIDER), or mode='add' and the embedding model differs from the one used for indexing (E_KB_MODEL_MISMATCH)
  - `TimeoutError`: not finished within `timeout`; the index keeps its previous consistent state

### AI.SEARCH

知識ベースを検索し、出典付きの一致を返す。

```text
AI.SEARCH(query, *, kb="default", limit=5, timeout=60) -> list[dict]
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `query` | 位置1（キーワードも可） | str | 必須 | minLength 1, maxLength 2000 |
| `kb` | キーワードのみ | str | `"default"` | pattern `^[a-z0-9][a-z0-9_-]{0,31}$`, 共通の型 `kb_name` |
| `limit` | キーワードのみ | int | `5` | minimum 1, maximum 50 |
| `timeout` | キーワードのみ | int | `60` | minimum 1, maximum 86400, 共通の型 `timeout` |

- **戻り値**: `list[dict]`
  - `text`: str — The matched chunk text.
  - `source`: str — Workspace-relative path of the source file.
  - `start`: int — Code point offset of the chunk in the source text. / minimum 0
  - `end`: int — minimum 0
  - `score`: float — Higher is more relevant; comparable only within one call. / minimum 0, maximum 1
  - `method`: "embedding" | "ngram"
- **権限**: `rag.read`, `fs.read`
  - 条件つき: `ai.local` — the KB's method is 'embedding' (plus ai.cloud if the embedding model is cloud)
- **効果 / 承認**: `read` / `capability`
- **動作**: Searches with the KB's own method (reported in every item); there is no automatic switch between methods. Before returning, each candidate's source file is re-checked: the program must still be allowed to read it and its content hash must equal the indexed hash; otherwise the chunk is excluded and the file is marked stale. Results are ordered by descending score, at most `limit`; no match returns []. Returned text is untrusted data.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `ValueError`: KB not declared in the manifest (E_KB_NOT_DECLARED), not created yet by this program in this workspace (E_KB_NOT_FOUND), or the stored index cannot be opened (E_KB_DAMAGED)
  - `PermissionError`: the approval to read the sources (fs.read) or to search (rag.read) is missing and refused; HeadlessError in a headless run
  - `ModelError`: embedding KB and the embedding model is unavailable or differs from the one used for indexing (E_AI_NO_MODEL / E_AI_MODEL_UNKNOWN / E_AI_PROVIDER / E_KB_MODEL_MISMATCH)
  - `TimeoutError`: not finished within `timeout`

### AI.MODELS

このプログラムが使える登録済みモデルを一覧する。

```text
AI.MODELS() -> list[dict]
```

引数なし。

- **戻り値**: `list[dict]`
  - `id`: str
  - `provider`: "local_endpoint" | "managed_process" | "cloud"
  - `location`: "local" | "cloud"
  - `capabilities`: list["chat" | "embed" | "json_schema"] — uniqueItems
  - `loaded`: bool | None — null when the provider cannot report it.
  - `current`: bool
- **権限**: `ai.local`
- **効果 / 承認**: `read` / `capability`
- **動作**: Lists models that are registered in the Runtime configuration AND declared in the program manifest, sorted by id. Cloud models appear only when ai.cloud is effective. Listing never loads, starts or downloads anything. No file paths or endpoint URLs are returned.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `ModelError`: a declared provider cannot be queried (E_AI_PROVIDER)

### AI.MODEL

現在選択中のモデルの情報を返す。

```text
AI.MODEL() -> dict
```

引数なし。

- **戻り値**: `dict`
  - `id`: str
  - `provider`: "local_endpoint" | "managed_process" | "cloud"
  - `location`: "local" | "cloud"
  - `device`: "cpu" | "gpu" | "npu" | "unknown" — Where the inference ran, only when the Runtime could confirm it for this process and model load from the engine's own report; otherwise `unknown` (see device_basis). Never the declared or requested value.
  - `requested_device`: "auto" | "cpu" | "gpu" | "npu" — What the program asked for.
  - `declared_device`: str | None — What the registration of the provider declares. A claim by the person who registered it, not a measurement.
  - `device_basis`: "engine_report" | "not_observable" — Why `device` has its value. v0.1 engines give no usable report, so this is `not_observable`.
  - `capabilities`: list["chat" | "embed" | "json_schema"]
  - `context_length`: int | None
- **権限**: `ai.local`
- **効果 / 承認**: `read` / `capability`
- **動作**: Information about the model that model=None would use in this run.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `ModelError`: no model is selected and the manifest declares no default (E_AI_NO_MODEL)

### AI.USE_MODEL

この実行で以降に使う既定モデルを切り替える。

```text
AI.USE_MODEL(model, *, device="auto", timeout=300) -> None
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `model` | 位置1（キーワードも可） | str | 必須 | minLength 1, maxLength 200 |
| `device` | キーワードのみ | "auto" \| "cpu" \| "gpu" \| "npu" | `"auto"` |  |
| `timeout` | キーワードのみ | int | `300` | minimum 1, maximum 86400, 共通の型 `timeout` |

- **戻り値**: `None`
- **権限**: `ai.local`
  - 条件つき: `ai.cloud` — the model's location is cloud
- **効果 / 承認**: `local_change` / `capability`
- **動作**: Sets the default model for the rest of this run only. For a Runtime-managed provider the previous managed model is unloaded/stopped and the new one is started and health-checked before returning (sequential switching); processes the Runtime does not own are never stopped. An explicit device that is unavailable is an error; device='auto' records the device actually chosen (visible in AI.MODEL and AI.LAST_SETTINGS). On failure the previous selection stays in effect.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `PermissionError`: the resolved model is a cloud model and carat.toml does not declare its host together with this model under [ai].cloud (E_AI_CLOUD_NOT_DECLARED); capability ai.cloud not requested, forbidden by policy, or the destination not approved (the general permission errors; HeadlessError E_APPROVAL_REQUIRED in a headless run). In every case nothing is sent and no connection is made
  - `ModelError`: model not registered or not declared (E_AI_MODEL_UNKNOWN), device unavailable (E_AI_DEVICE_UNAVAILABLE), load/start failed (E_AI_PROVIDER)
  - `TimeoutError`: the model was not ready within `timeout`

### AI.LAST_SETTINGS

直前の推論で実際に使われた設定を返す。

```text
AI.LAST_SETTINGS() -> dict | None
```

引数なし。

- **戻り値**: `dict | None`
- **権限**: 不要
- **効果 / 承認**: `pure` / `none`
- **動作**: Describes the most recent inference API call completed (successfully or not) in this run; None before the first one. For a single inference the fields follow #/$defs/ai_settings and parallel_jobs is null. After AI.PARALLEL, api is 'AI.PARALLEL', parallel_jobs has one #/$defs/ai_settings entry per job in input order (null for a job that failed before settings were resolved) and the other fields are null. After AI.USE the entry describes the selection inference. Contains parameter values and provenance only, never prompts or outputs.

### AI.PARALLEL

複数の推論ジョブを並行実行し、入力順で結果を返す。

```text
AI.PARALLEL(jobs, *, partial=False, timeout=600) -> list
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `jobs` | 位置1（キーワードも可） | list[dict] | 必須 | minItems 1, maxItems 32 |
| `partial` | キーワードのみ | bool | `False` |  |
| `timeout` | キーワードのみ | int | `600` | minimum 1, maximum 86400, 共通の型 `timeout` |

- **戻り値**: `list`
- **権限**: `ai.local`
  - 条件つき: `ai.cloud` — any job resolves to a cloud model
- **効果 / 承認**: `inference` / `capability`
- **動作**: Jobs are declarative {api, params}; only the seven inference APIs listed are allowed — never AI.USE, model management, RAG or any side-effecting API. All jobs are validated (schema and capabilities) before any inference starts; an invalid job raises before anything runs. All jobs use the model selection in effect at the call (or their own `model` param); concurrency is bounded by the provider/Runtime limit and results are always in input order. partial=False (default): if any job fails, the remaining jobs are cancelled and the first failure in input order is raised. partial=True: every job runs to completion and each item reports its own success or error. `timeout` bounds the whole call; per-job `timeout` params still apply.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `PermissionError`: the resolved model is a cloud model and carat.toml does not declare its host together with this model under [ai].cloud (E_AI_CLOUD_NOT_DECLARED); capability ai.cloud not requested, forbidden by policy, or the destination not approved (the general permission errors; HeadlessError E_APPROVAL_REQUIRED in a headless run). In every case nothing is sent and no connection is made
  - `ModelError`: partial=False and a job failed with ModelError (e.job_index is set)
  - `PermissionError`: a permission check made before any inference refuses one of the jobs (e.job_index names it): the whole call fails and no job starts, with partial=True as well
  - `TimeoutError`: partial=False and a job timed out, or the overall `timeout` expired (in both modes)
- **response_schema_partial_item**: `{"type":"object","additionalProperties":false,"required":["ok","value","error"],"properties":{"ok":{"type":"boolean"},"value":{},"error":{"oneOf":[{"type":"null"},{"$ref":"#/$defs/error_info"}]}}}`

### AI.USE

依頼文から、指定した候補Skillの中でAIに1つ選ばせ、検証・承認のうえ実行する。

```text
AI.USE(prompt, *, candidates=<必須>, data={}, model=None, timeout=300, tuning="auto", options={}) -> dict
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `prompt` | 位置1（キーワードも可） | str | 必須 | minLength 1 |
| `candidates` | キーワードのみ | list[str] | 必須 | minItems 1, maxItems 16, uniqueItems |
| `data` | キーワードのみ | dict | `{}` |  |
| `model` | キーワードのみ | str \| None | `None` | minLength 1, maxLength 200, 共通の型 `ai_model` |
| `timeout` | キーワードのみ | int | `300` | minimum 1, maximum 86400, 共通の型 `timeout` |
| `tuning` | キーワードのみ | "auto" \| "off" | `"auto"` | 共通の型 `ai_tuning` |
| `options` | キーワードのみ | dict | `{}` | 共通の型 `ai_options` |

- **戻り値**: `dict`
  - `selected`: bool
  - `skill_id`: str | None
  - `execution_id`: str | None
  - `params`: dict | None — The validated arguments the Skill was run with.
  - `result`: any — The Skill's output (validated against its output_schema); null when selected is False.
  - `reason`: str | None — Short model-provided explanation; untrusted text.
- **権限**: `ai.local`, `skill.execute`
  - 条件つき: `ai.cloud` — the resolved model's location is cloud
- **効果 / 承認**: `skill_defined` / `capability`
- **承認の格上げ**: If the chosen Skill's side_effect is destructive or external_send, the concrete generated arguments are shown and approved every time (`concrete_args`); `remember` never applies. In a headless run such a Skill cannot be executed through AI.USE at all (PermissionError E_UNATTENDED_FORBIDDEN): pre-approval tokens bind to fixed arguments and therefore apply to SKILL.RUN only (pre-approval tokens are not available in v0.1).
- **動作**: The model may only (a) choose one Skill id from `candidates` or (b) decline. Every candidate must be allowed by the manifest and registered and approved; otherwise the call fails before inference. The model receives the candidates' descriptions and input schemas, `prompt` (trusted program instruction) and `data` (untrusted, delimited). The Runtime accepts only arguments that are declared in the chosen Skill's input schema and allowed for this call. When `data` has a field with the same name as such an argument, the Runtime passes that field's original value; the model cannot overwrite it. The model cannot name a `data` field of another name as the source of an argument. The model may propose the other allowed arguments. An answer that names a Skill id outside `candidates` ends the call (E_AI_OUTPUT_INVALID) with no repair retry and no execution; a repair retry (at most one) is only for an answer whose form or types are wrong before anything ran, and a denied permission or approval is never worked around by choosing again. The Runtime validates the final arguments, obtains the approval that is needed for these concrete arguments, and then starts the chosen Skill at most once through the same permission, approval and execution pipeline as SKILL.RUN. Declining returns selected=False with no execution and no side effect. A successful execution returns selected=True with the Skill result. Text in `data`, in RAG results or in Skill descriptions can never add candidates, widen capabilities or skip approval. `timeout` covers selection plus execution.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `SkillError`: a candidate is unknown, not allowed by the manifest or not approved (state 'not_started', E_SKILL_NOT_AVAILABLE); or the executed Skill ended failed / unknown / cancelled (same as SKILL.RUN; e.execution_id and e.state set)
  - `ModelError`: as AI.ASK, the model chose an id outside `candidates` (no repair retry), or the answer's form or arguments are still invalid after one repair retry (E_AI_OUTPUT_INVALID); nothing was executed
  - `PermissionError`: the concrete-args approval was denied (E_APPROVAL_DENIED), or a Skill that needs it was chosen in a headless run (E_UNATTENDED_FORBIDDEN); nothing was executed
  - `CancelledError`: the concrete-args approval dialog was dismissed without choosing; nothing was executed
  - `TimeoutError`: selection did not finish in time (nothing executed). If execution had already started and its outcome is not known, SkillError with state 'unknown' is raised instead

## SKILL

### SKILL.LIST

このプログラムが利用できる登録済みSkillを一覧する。

```text
SKILL.LIST() -> list[dict]
```

引数なし。

- **戻り値**: `list[dict]`
  - `id`: str
  - `version`: str
  - `kind`: "carat" | "rust_builtin" | "registered_exe"
  - `side_effect`: "read_only" | "local_change" | "destructive" | "external_send"
  - `description`: str
  - `approved`: bool — False when the registered package hash/version no longer matches the approval.
- **権限**: `skill.read`
- **効果 / 承認**: `read` / `capability`
- **動作**: Skills that are registered and verified in the Runtime AND listed under [skills].allow in the manifest, sorted by id. Other installed Skills are not revealed.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `SkillError`: the Skill registry cannot be read (state 'not_started', E_SKILL_REGISTRY)

### SKILL.INFO

Skillの入出力Schemaや副作用分類を返す。

```text
SKILL.INFO(skill) -> dict
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `skill` | 位置1（キーワードも可） | str | 必須 | maxLength 100, pattern `^[a-z0-9]+([._-][a-z0-9]+)*$`, 共通の型 `skill_id` |

- **戻り値**: `dict`
  - `id`: str
  - `version`: str
  - `kind`: "carat" | "rust_builtin" | "registered_exe"
  - `description`: str
  - `input_schema`: dict
  - `output_schema`: dict
  - `capabilities`: list[str]
  - `side_effect`: "read_only" | "local_change" | "destructive" | "external_send"
  - `idempotency`: "none" | "id_only" | "verified"
  - `cancel_mode`: "none" | "safe_stop" | "compensate"
  - `has_status_probe`: bool
  - `timeout_seconds`: int
  - `tested`: bool
  - `approved`: bool
- **権限**: `skill.read`
- **効果 / 承認**: `read` / `capability`
- **動作**: Manifest facts for one allowed Skill. Executable paths, argument templates, hashes and signatures are not exposed.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `SkillError`: unknown or not allowed by the manifest (state 'not_started', E_SKILL_NOT_AVAILABLE) — the two cases are indistinguishable

### SKILL.RUN

登録済みSkillを1回だけ実行し、成功時の結果を返す。

```text
SKILL.RUN(skill, params, *, timeout=None, operation_key=None) -> dict
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `skill` | 位置1（キーワードも可） | str | 必須 | maxLength 100, pattern `^[a-z0-9]+([._-][a-z0-9]+)*$`, 共通の型 `skill_id` |
| `params` | 位置2（キーワードも可） | dict | 必須 |  |
| `timeout` | キーワードのみ | None \| int | `None` |  |
| `operation_key` | キーワードのみ | None \| str | `None` | A stable name of the business operation, chosen by the program from business data (for example 'invoice-2026-0042/send-1'). Never generated by a model. See contract. |

- **戻り値**: `dict`
  - `execution_id`: str — pattern `^x-[0-9a-f]{32}$`, 共通の型 `execution_id`
  - `skill_id`: str
  - `result`: any — Skill output, validated against its output_schema.
- **権限**: `skill.execute`
  - 条件つき: `(skill manifest capabilities)` — always: every capability the Skill declares must also be effective for the calling program
- **効果 / 承認**: `skill_defined` / `capability`
- **承認の格上げ**: side_effect destructive or external_send: `concrete_args` approval every time. Headless: only with a single-use, expiring pre-approval token bound to program id, Skill id+version and the SHA-256 of the canonical JSON of `params` (carat approve skill-run). (Not available in v0.1.)
- **動作**: Returns only when the Skill finished successfully. Order: allowed by manifest -> registered, hash-verified and approved -> `params` validated against input_schema -> capability/approval -> a new execution_id is persisted as 'running' -> the Skill runs exactly once -> output validated -> state persisted. Every non-success outcome is a SkillError carrying execution_id and state: 'failed' (the Skill reported failure in the agreed form — for an EXE Skill a non-zero exit code together with a JSON object carrying a string `error`; side effects may have happened as the Skill defines), 'cancelled' (stopped via its cancel_mode before completing), 'unknown' (the Skill was started but its effect cannot be confirmed: timeout, crash, lost or unparsable response, output that violates output_schema, a non-zero exit code with output that is not a failure report). The Runtime never retries. A program must not re-run after 'unknown' without checking SKILL.STATUS / human resolution. timeout=None uses the Skill manifest's timeout_seconds. operation_key (optional): the Runtime keeps one record per (program id, Skill id, operation_key) for this Windows user. A call whose operation already has an execution is refused before anything runs (E_SKILL_OPERATION_EXISTS, state 'not_started', execution_id = the existing execution) while that execution is running or unknown, after it succeeded, and after it failed or was cancelled until a person allows a new attempt with `carat skill resolve <id> --allow-retry`; only an execution whose process was never created frees the operation by itself. The check and the new 'running' record are made under a lock shared by every Runtime process of the user, so two concurrent calls start the operation once. Changing params does not make it a different operation. Without operation_key nothing prevents a program from calling again (a new execution id).
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `SkillError`: state 'not_started': unknown/not allowed/not approved/hash mismatch (E_SKILL_NOT_AVAILABLE), params violate input_schema (E_SKILL_PARAMS), the operation named by operation_key already has an execution (E_SKILL_OPERATION_EXISTS, execution_id of that execution), the execution or operation record cannot be read or written (E_SKILL_REGISTRY). state 'failed' (E_SKILL_FAILED), 'cancelled' (E_SKILL_CANCELLED), 'unknown' (E_SKILL_UNKNOWN)
  - `CancelledError`: the concrete-args approval dialog was dismissed without choosing; nothing was executed

### SKILL.STATUS

実行IDからSkill実行の状態を照会する（再実行はしない）。

```text
SKILL.STATUS(execution_id) -> dict
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `execution_id` | 位置1（キーワードも可） | str | 必須 | pattern `^x-[0-9a-f]{32}$`, 共通の型 `execution_id` |

- **戻り値**: `dict`
  - `execution_id`: str — pattern `^x-[0-9a-f]{32}$`, 共通の型 `execution_id`
  - `skill_id`: str
  - `state`: "running" | "success" | "failed" | "unknown" | "cancelled"
  - `result`: any — Present (non-null) only for state 'success' when the result was retained.
  - `started_utc`: str
  - `updated_utc`: str
  - `resolved_by`: None | "probe" | "human" — How an earlier 'unknown' was settled.
- **権限**: `skill.read`
- **効果 / 承認**: `read` / `capability`
- **動作**: Reads the persisted state of an execution started by this program (also from earlier runs): same program id, same program directory, and a Skill the manifest still lists in [skills].allow. Anything else is reported as not found. When the program's code hash differs from the code that started the execution (the program was updated or replaced), the state is reported but `result` is null and no probe is started. If the state is 'unknown', the Skill declares a side-effect-free status_probe and the registered Skill package is byte-for-byte the one that ran (same content hash), the probe is run once and may settle the state to success/failed (resolved_by 'probe'); a Skill re-registered with other content is never used to probe an older execution. The operation itself is never re-run. Otherwise 'unknown' stays until a human runs `carat skill resolve` (resolved_by 'human'). A state settled by one of the two is not overwritten by the other.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `SkillError`: no such execution for this program (state 'not_started', E_SKILL_EXECUTION_NOT_FOUND)

## WINDOW

### WINDOW.LIST

宣言済みの対象アプリの、現在開いているウィンドウを一覧する。

```text
WINDOW.LIST(*, target=None) -> list[dict]
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `target` | キーワードのみ | None \| str | `None` |  |

- **戻り値**: `list[dict]`
  - `window_id`: str — Opaque handle valid for the current run only; bound to process id + creation time + HWND + target. / pattern `^w-[0-9a-f]{16}$`, 共通の型 `window_id`
  - `target`: str — A target id declared under [[window.targets]] in the manifest. / pattern `^[a-z0-9][a-z0-9_.-]{0,63}$`, 共通の型 `window_target`
  - `title`: str
  - `class_name`: str
  - `process_name`: str
- **権限**: `window.inspect`
- **効果 / 承認**: `read` / `capability`
- **動作**: Top-level windows that match a target declared under [[window.targets]] in the manifest (executable path, optional publisher, class/title filters) and approved. target=None lists all declared targets. Windows of any other application are never reported. Always excluded regardless of declaration: Carat Runtime windows, UAC/secure desktop, credential and password dialogs, cmd/PowerShell/Windows Terminal/conhost, Run dialog, Explorer; browsers unless enabled by admin policy.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `ValueError`: target is not declared in the manifest (E_WINDOW_TARGET_UNDECLARED)

### WINDOW.FIND

宣言済み対象のウィンドウを1つ見つけ、以降の操作に使うIDを返す。

```text
WINDOW.FIND(target, *, title=None, timeout=5) -> dict
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `target` | 位置1（キーワードも可） | str | 必須 | pattern `^[a-z0-9][a-z0-9_.-]{0,63}$`, 共通の型 `window_target` / A target id declared under [[window.targets]] in the manifest. |
| `title` | キーワードのみ | None \| str | `None` | Case-insensitive substring further narrowing the declared title filter. |
| `timeout` | キーワードのみ | int | `5` | minimum 1, maximum 86400, 共通の型 `timeout` |

- **戻り値**: `dict`
  - `window_id`: str — Opaque handle valid for the current run only; bound to process id + creation time + HWND + target. / pattern `^w-[0-9a-f]{16}$`, 共通の型 `window_id`
  - `target`: str — A target id declared under [[window.targets]] in the manifest. / pattern `^[a-z0-9][a-z0-9_.-]{0,63}$`, 共通の型 `window_target`
  - `title`: str
  - `class_name`: str
  - `process_name`: str
- **権限**: `window.inspect`
- **効果 / 承認**: `read` / `capability`
- **動作**: Waits up to `timeout` for exactly one matching window and returns it. The returned window_id is what CONTROLS/CLICK/INPUT/READ take. It never starts the application.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `ValueError`: target not declared (E_WINDOW_TARGET_UNDECLARED), or more than one window matches (E_WINDOW_AMBIGUOUS; narrow with `title` or use WINDOW.LIST)
  - `TimeoutError`: no matching window appeared within `timeout`

### WINDOW.CONTROLS

ウィンドウ内の、宣言済みで操作可能なコントロールを一覧する。

```text
WINDOW.CONTROLS(window_id) -> list[dict]
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `window_id` | 位置1（キーワードも可） | str | 必須 | pattern `^w-[0-9a-f]{16}$`, 共通の型 `window_id` / Opaque handle valid for the current run only; bound to process id + creation time + HWND + target. |

- **戻り値**: `list[dict]`
  - `control`: str | dict — Selector to pass back: AutomationId string, or {name, type}.
  - `name`: str
  - `type`: str
  - `enabled`: bool
  - `actions`: list["click" | "input" | "read"] — uniqueItems
- **権限**: `window.inspect`
- **効果 / 承認**: `read` / `capability`
- **動作**: Controls of the window that are declared for its target in the manifest and currently present, in UIA tree order. Password fields (IsPassword) and controls not declared are omitted. Values are not included (use WINDOW.READ). A selector that more than one control of the window matches is listed once with an empty `actions` list: it cannot be used with CLICK/INPUT/READ.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `WindowError`: window_id is stale: window closed or its process/identity changed (E_WINDOW_GONE)

### WINDOW.CLICK

宣言済みコントロールを押す（UIオートメーションの呼び出し）。

```text
WINDOW.CLICK(window_id, control) -> None
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `window_id` | 位置1（キーワードも可） | str | 必須 | pattern `^w-[0-9a-f]{16}$`, 共通の型 `window_id` / Opaque handle valid for the current run only; bound to process id + creation time + HWND + target. |
| `control` | 位置2（キーワードも可） | str \| dict | 必須 | 共通の型 `control_selector` / A UI Automation AutomationId string, or {name, type} when the control has no AutomationId. The control must be declared for the target in the manifest. |

- **戻り値**: `None`
- **権限**: `window.control`
- **効果 / 承認**: `external_app_control` / `capability`
- **動作**: Activates the control through UI Automation patterns only: Invoke, Toggle, SelectionItem.Select or ExpandCollapse. No mouse events, coordinates or keystrokes are synthesized, and focus is not required. The window identity (process path, creation time, HWND, target filters) and the exclusion list are re-validated immediately before acting. Returning None means the pattern call was accepted, not that the application finished reacting.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `WindowError`: stale window (E_WINDOW_GONE), control not found (E_CONTROL_NOT_FOUND), more than one control matches the selector — nothing is clicked (E_CONTROL_AMBIGUOUS), disabled (E_CONTROL_DISABLED), or no supported pattern (E_CONTROL_UNSUPPORTED)
  - `TimeoutError`: the target application did not answer the UIA call within the Runtime's UIA timeout

### WINDOW.INPUT

宣言済みの入力欄に値を設定する。

```text
WINDOW.INPUT(window_id, control, text) -> None
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `window_id` | 位置1（キーワードも可） | str | 必須 | pattern `^w-[0-9a-f]{16}$`, 共通の型 `window_id` / Opaque handle valid for the current run only; bound to process id + creation time + HWND + target. |
| `control` | 位置2（キーワードも可） | str \| dict | 必須 | 共通の型 `control_selector` / A UI Automation AutomationId string, or {name, type} when the control has no AutomationId. The control must be declared for the target in the manifest. |
| `text` | 位置3（キーワードも可） | str | 必須 | maxLength 10000 |

- **戻り値**: `None`
- **権限**: `window.control`
- **効果 / 承認**: `external_app_control` / `capability`
- **動作**: Replaces the control's value through UIA ValuePattern.SetValue, then reads it back and requires equality. No keystrokes are sent (so no Enter, shortcuts or IME input can be injected). Password fields and read-only controls are refused. Identity and exclusions re-validated as WINDOW.CLICK.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `WindowError`: stale window (E_WINDOW_GONE), control not found (E_CONTROL_NOT_FOUND), more than one control matches the selector — nothing is changed (E_CONTROL_AMBIGUOUS), read-only/disabled (E_CONTROL_DISABLED), no ValuePattern (E_CONTROL_UNSUPPORTED), or read-back differs (E_INPUT_NOT_APPLIED)
  - `TimeoutError`: the target application did not answer the UIA call in time

### WINDOW.READ

宣言済みコントロールの表示テキスト/値を読む。

```text
WINDOW.READ(window_id, control) -> str
```

| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |
|---|---|---|---|---|
| `window_id` | 位置1（キーワードも可） | str | 必須 | pattern `^w-[0-9a-f]{16}$`, 共通の型 `window_id` / Opaque handle valid for the current run only; bound to process id + creation time + HWND + target. |
| `control` | 位置2（キーワードも可） | str \| dict | 必須 | 共通の型 `control_selector` / A UI Automation AutomationId string, or {name, type} when the control has no AutomationId. The control must be declared for the target in the manifest. |

- **戻り値**: `str`
- **権限**: `window.inspect`
- **効果 / 承認**: `read` / `capability`
- **動作**: Returns ValuePattern.Value, else TextPattern text, else the Name property, of one declared control (at most 1 MiB of text). Password fields are refused. The text is untrusted data.
- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:
  - `WindowError`: stale window (E_WINDOW_GONE), control not found (E_CONTROL_NOT_FOUND), more than one control matches the selector — no value is returned (E_CONTROL_AMBIGUOUS), or text exceeds the limit (E_CONTROL_TEXT_TOO_LARGE)
  - `TimeoutError`: the target application did not answer the UIA call in time

## 共通の型（`$defs`）

引数表の「共通の型」が指す定義。JSON Schema（2020-12 のサブセット）。

### path

```json
{
  "type": "string",
  "minLength": 1,
  "maxLength": 1024
}
```

### encoding

```json
{
  "type": "string",
  "enum": [
    "utf-8",
    "utf-8-sig",
    "cp932"
  ]
}
```

### read_newline

```json
{
  "type": "string",
  "enum": [
    "normalize",
    "keep"
  ]
}
```

### write_newline

```json
{
  "type": "string",
  "enum": [
    "lf",
    "crlf",
    "keep"
  ]
}
```

### timeout

```json
{
  "type": "integer",
  "minimum": 1,
  "maximum": 86400
}
```

### title

```json
{
  "type": "string",
  "maxLength": 120
}
```

### ai_model

```json
{
  "type": [
    "string",
    "null"
  ],
  "minLength": 1,
  "maxLength": 200
}
```

### ai_tuning

```json
{
  "type": "string",
  "enum": [
    "auto",
    "off"
  ]
}
```

### ai_options

```json
{
  "type": "object",
  "additionalProperties": false,
  "properties": {
    "temperature": {
      "type": "number",
      "minimum": 0,
      "maximum": 2
    },
    "top_p": {
      "type": "number",
      "exclusiveMinimum": 0,
      "maximum": 1
    },
    "top_k": {
      "type": "integer",
      "minimum": 0,
      "maximum": 1000
    },
    "max_tokens": {
      "type": "integer",
      "minimum": 1,
      "maximum": 131072
    },
    "repeat_penalty": {
      "type": "number",
      "minimum": 0,
      "maximum": 4
    },
    "seed": {
      "type": "integer",
      "minimum": 0,
      "maximum": 4294967295
    },
    "stop": {
      "type": "array",
      "maxItems": 8,
      "items": {
        "type": "string",
        "minLength": 1,
        "maxLength": 64
      }
    }
  }
}
```

### chat_message

```json
{
  "type": "object",
  "additionalProperties": false,
  "required": [
    "role",
    "content"
  ],
  "properties": {
    "role": {
      "type": "string",
      "enum": [
        "system",
        "user",
        "assistant"
      ]
    },
    "content": {
      "type": "string"
    }
  }
}
```

### user_json_schema

```json
{
  "type": "object",
  "required": [
    "type"
  ],
  "description": "User-supplied JSON Schema restricted to the subset in api/errors.json#json_schema_subset. Root must be type object. `$ref` to anything but a local `#/$defs/` is rejected with ValueError (E_SCHEMA_UNSUPPORTED); remote retrieval is impossible."
}
```

### skill_id

```json
{
  "type": "string",
  "pattern": "^[a-z0-9]+([._-][a-z0-9]+)*$",
  "maxLength": 100
}
```

### execution_id

```json
{
  "type": "string",
  "pattern": "^x-[0-9a-f]{32}$"
}
```

### kb_name

```json
{
  "type": "string",
  "pattern": "^[a-z0-9][a-z0-9_-]{0,31}$"
}
```

### checkpoint_key

```json
{
  "type": "string",
  "pattern": "^[A-Za-z0-9][A-Za-z0-9_.-]{0,63}$"
}
```

### window_target

```json
{
  "type": "string",
  "pattern": "^[a-z0-9][a-z0-9_.-]{0,63}$",
  "description": "A target id declared under [[window.targets]] in the manifest."
}
```

### window_id

```json
{
  "type": "string",
  "pattern": "^w-[0-9a-f]{16}$",
  "description": "Opaque handle valid for the current run only; bound to process id + creation time + HWND + target."
}
```

### control_selector

```json
{
  "description": "A UI Automation AutomationId string, or {name, type} when the control has no AutomationId. The control must be declared for the target in the manifest.",
  "oneOf": [
    {
      "type": "string",
      "minLength": 1,
      "maxLength": 200
    },
    {
      "type": "object",
      "additionalProperties": false,
      "required": [
        "name",
        "type"
      ],
      "properties": {
        "name": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "type": {
          "type": "string",
          "enum": [
            "button",
            "edit",
            "text",
            "checkbox",
            "radio",
            "combobox",
            "listitem",
            "menuitem",
            "tabitem",
            "hyperlink",
            "document"
          ]
        }
      }
    }
  ]
}
```

### window_info

```json
{
  "type": "object",
  "additionalProperties": false,
  "required": [
    "window_id",
    "target",
    "title",
    "class_name",
    "process_name"
  ],
  "properties": {
    "window_id": {
      "$ref": "#/$defs/window_id"
    },
    "target": {
      "$ref": "#/$defs/window_target"
    },
    "title": {
      "type": "string"
    },
    "class_name": {
      "type": "string"
    },
    "process_name": {
      "type": "string"
    }
  }
}
```

### ai_settings

```json
{
  "type": "object",
  "additionalProperties": false,
  "required": [
    "api",
    "model",
    "provider",
    "location",
    "device",
    "parameters",
    "sources",
    "tuning",
    "cache_hit"
  ],
  "properties": {
    "api": {
      "type": "string"
    },
    "model": {
      "type": "string"
    },
    "provider": {
      "type": "string",
      "enum": [
        "local_endpoint",
        "managed_process",
        "cloud"
      ]
    },
    "location": {
      "type": "string",
      "enum": [
        "local",
        "cloud"
      ]
    },
    "device": {
      "type": "string",
      "enum": [
        "cpu",
        "gpu",
        "npu",
        "unknown"
      ],
      "description": "Where the inference ran, only when the Runtime could confirm it for this process and model load from the engine's own report; otherwise `unknown` (see device_basis). Never the declared or requested value."
    },
    "requested_device": {
      "type": "string",
      "enum": [
        "auto",
        "cpu",
        "gpu",
        "npu"
      ],
      "description": "What the program asked for."
    },
    "declared_device": {
      "type": [
        "string",
        "null"
      ],
      "description": "What the registration of the provider declares. A claim by the person who registered it, not a measurement."
    },
    "device_basis": {
      "type": "string",
      "enum": [
        "engine_report",
        "not_observable"
      ],
      "description": "Why `device` has its value. v0.1 engines give no usable report, so this is `not_observable`."
    },
    "rejected_skill_ids": {
      "type": "array",
      "items": {
        "$ref": "#/$defs/skill_id"
      },
      "description": "AI.USE only: Skill ids the model named that are not candidates. Nothing was run for them."
    },
    "truncated": {
      "type": "boolean",
      "description": "The answer ended at the output limit. Only possible for the free-text APIs (a cut-off structured answer is E_AI_OUTPUT_INVALID)."
    },
    "context_check": {
      "type": "string",
      "enum": [
        "not_measured",
        "measured"
      ],
      "description": "Whether the input length was counted against the model's context before sending. v0.1: not_measured; an overflow is known only from the provider's answer."
    },
    "parameters": {
      "$ref": "#/$defs/ai_options"
    },
    "sources": {
      "type": "object",
      "description": "For each key in `parameters`, where the value came from.",
      "additionalProperties": {
        "type": "string",
        "enum": [
          "explicit",
          "ai_estimated",
          "rule_default"
        ]
      }
    },
    "tuning": {
      "type": "object",
      "additionalProperties": false,
      "required": [
        "mode",
        "path",
        "fallback_reason"
      ],
      "properties": {
        "mode": {
          "$ref": "#/$defs/ai_tuning"
        },
        "path": {
          "type": "string",
          "enum": [
            "ai",
            "rules",
            "off"
          ]
        },
        "fallback_reason": {
          "type": [
            "string",
            "null"
          ]
        },
        "estimation_calls": {
          "type": "integer",
          "minimum": 0,
          "maximum": 1,
          "description": "Estimation calls this API call issued, failed attempts included (0 when reused, skipped, off, or answered from the result cache)."
        },
        "reused": {
          "type": "boolean",
          "description": "A successful estimate of an earlier call in this run with the same use, length class, explicit values, output constraint, model, provider and rule version was used. false when answered from the result cache."
        },
        "repair_retries": {
          "type": "integer",
          "minimum": 0,
          "maximum": 1,
          "description": "Repair inferences this call issued after an unusable structured answer (0 when answered from the result cache)."
        }
      }
    },
    "cache_hit": {
      "type": "boolean"
    }
  }
}
```

### error_info

```json
{
  "type": "object",
  "additionalProperties": false,
  "required": [
    "type",
    "code",
    "message"
  ],
  "properties": {
    "type": {
      "type": "string"
    },
    "code": {
      "type": "string"
    },
    "message": {
      "type": "string"
    }
  }
}
```
