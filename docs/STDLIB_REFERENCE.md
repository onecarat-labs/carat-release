# Carat v0.1 組込み関数・純粋モジュール・例外リファレンス（自動生成）

このファイルは `api/stdlib.json` と `api/errors.json` から `tools/gen-ai-docs.mjs` が生成する。**手で編集しない。**
I/O の API は [`API_REFERENCE.md`](API_REFERENCE.md)、書き方の規則と例は [`CARAT_FOR_AI.md`](CARAT_FOR_AI.md)。

**ここにない関数・メソッド・モジュールは存在しない。**

## 約束

- **params**: Each parameter is [name, type] (required) or [name, type, default]. Parameters listed in `kw_only` can only be passed by keyword. `variadic` names a parameter that takes any number of positional values (built-ins only; user functions cannot declare *args).
- **types**: Type expressions use the annotation syntax of docs/GRAMMAR_EBNF.md: int, float, str, bool, list, dict, None, list[T], dict[str, T], A | B, and `any`. `number` means int | float.
- **defaults**: All defaults are immutable literals.
- **python_alignment**: Where a name exists in Python 3 with the same call shape, the result is the same or the call is an explicit error. Deviations are listed in `differences`.
- **function_values**: Functions and methods are not values: they can only be called directly (`len(x)`, `s.strip()`). Passing `len` or `s.strip` as a value is E_FUNCTION_VALUE.
- **errors**: TypeError for wrong argument types/counts and ValueError for bad values apply everywhere; `raises` lists the additional or notable ones. Results exceeding size limits stop with E_LIMIT_MEMORY (uncatchable).

## 組込み関数

| 呼び出し | 例外 | 補足 |
|---|---|---|
| `print(*values, sep: str = " ", end: str = "\n") -> None` |  | Writes str() of each value to stdout as UTF-8. No file= or flush=. |
| `len(x: str \| list \| dict) -> int` |  | str length is in Unicode code points. |
| `range(start_or_stop: int, stop: int = None, step: int = 1) -> list[int]` | ValueError: step == 0 | range(stop) or range(start, stop[, step]). Evaluates to a list. Only when written directly as the iterable of a `for` statement or comprehension it is iterated lazily without building the list. print(range(3)) prints [0, 1, 2]. |
| `int(x: int \| float \| str \| bool = 0) -> int` | ValueError: str is not a base-10 integer literal (surrounding whitespace, sign and '_' separators allowed); ValueError: float is NaN; OverflowError: outside signed 64-bit or float is infinite | float truncates toward zero. int(True) == 1. No base argument. |
| `float(x: int \| float \| str \| bool = 0) -> float` | ValueError: str is not a float literal | Accepts 'inf', '-inf', 'nan' like Python. |
| `str(x: any = "") -> str` |  | Python-compatible text: str(1.0) == '1.0', str(True) == 'True', str(None) == 'None', str([1, 'a']) == "[1, 'a']". Float formatting is shortest round-trip (Python repr rules). Cyclic containers print '[...]' / '{...}'. |
| `bool(x: any = False) -> bool` |  | Truthiness: False for None, False, 0, 0.0, '', [], {}; True otherwise. |
| `list(x: str \| list \| dict = []) -> list` |  | Shallow copy of a list; code points of a str; keys of a dict. |
| `dict(x: dict \| list = {}) -> dict` | ValueError: a list element is not a 2-item list; TypeError: a key is not str | Shallow copy of a dict, or dict from a list of [key, value] pairs. No keyword-argument form. |
| `abs(x: number) -> number` | OverflowError: abs(-2**63) |  |
| `min(*values) -> any` | ValueError: empty list; TypeError: values not mutually orderable | min(a, b, ...) or min(list). Orderable: numbers with numbers, str with str, list with list (elementwise). bool is not orderable with numbers. No key= (use sorted(..., by=...)[0]). |
| `max(*values) -> any` | ValueError: empty list; TypeError: values not mutually orderable | As min. |
| `sum(items: list, start: number = 0) -> number` | TypeError: a non-number element; OverflowError | Numbers only. |
| `round(x: number, ndigits: int \| None = None) -> number` |  | Round-half-to-even on the decimal representation exactly as Python: round(2.5) == 2, round(0.125, 2) == 0.12. Returns int when ndigits is None, else float (int stays int). |
| `sorted(items: list \| str \| dict, *, by: str \| int \| None = None, reverse: bool = False) -> list` | TypeError: elements not mutually orderable; KeyError / IndexError: `by` missing in an element | Stable. `by` replaces Python's key= (functions are not values): by='field' sorts dicts by that key, by=0 sorts lists by that index. Using key= is E_UNSUPPORTED_SYNTAX with this hint. |
| `reversed(items: list \| str) -> list` |  | Returns a new list (not an iterator). |
| `enumerate(items: list \| str \| dict, start: int = 0) -> list[list]` |  | List of [index, value] two-item lists; lazy when written directly as a `for` iterable. |
| `zip(*lists) -> list[list]` |  | List of lists, truncated to the shortest input; lazy when written directly as a `for` iterable. No strict=. |
| `any(items: list) -> bool` |  |  |
| `all(items: list) -> bool` |  |  |
| `repr(x: any) -> str` |  | Python-compatible literal text; strings quoted and escaped as Python does. |
| `isinstance(x: any, types: type name or list of type names) -> bool` |  | Second argument must be written literally as one of int, float, str, bool, list, dict, None, or a list literal of them, e.g. isinstance(x, [int, float]). isinstance(True, int) is False. |

## 型のメソッド

### str

| 呼び出し | 例外 | 補足 |
|---|---|---|
| `str.split(sep: str \| None = None, maxsplit: int = -1) -> list[str]` | ValueError: empty separator |  |
| `str.splitlines() -> list[str]` |  | Splits on \n, \r\n and \r only (Python also splits on other Unicode line boundaries; see differences). |
| `str.join(items: list[str]) -> str` | TypeError: a non-str element |  |
| `str.strip(chars: str \| None = None) -> str` |  |  |
| `str.lstrip(chars: str \| None = None) -> str` |  |  |
| `str.rstrip(chars: str \| None = None) -> str` |  |  |
| `str.replace(old: str, new: str, count: int = -1) -> str` |  |  |
| `str.startswith(prefix: str) -> bool` |  |  |
| `str.endswith(suffix: str) -> bool` |  |  |
| `str.find(sub: str, start: int = 0) -> int` |  | Code point index or -1. |
| `str.count(sub: str) -> int` |  |  |
| `str.lower() -> str` |  |  |
| `str.upper() -> str` |  |  |
| `str.isdigit() -> bool` |  | True only for a non-empty string of ASCII 0-9 (Python also accepts other Unicode digits; see differences). |
| `str.zfill(width: int) -> str` |  |  |
| `str.format(*values) -> str` |  | Supports '{}', '{0}', '{name}' (keyword arguments) with the same format specs as f-strings. No attribute/index access inside fields. |

### list

| 呼び出し | 例外 | 補足 |
|---|---|---|
| `list.append(x: any) -> None` |  |  |
| `list.extend(items: list) -> None` |  |  |
| `list.insert(index: int, x: any) -> None` |  |  |
| `list.pop(index: int = -1) -> any` | IndexError |  |
| `list.remove(x: any) -> None` | ValueError: not present |  |
| `list.index(x: any) -> int` | ValueError: not present |  |
| `list.count(x: any) -> int` |  |  |
| `list.sort(*, by: str \| int \| None = None, reverse: bool = False) -> None` |  | In place, stable; `by` as in sorted(). |
| `list.reverse() -> None` |  |  |
| `list.copy() -> list` |  | Shallow. |
| `list.clear() -> None` |  |  |

### dict

| 呼び出し | 例外 | 補足 |
|---|---|---|
| `dict.get(key: str, default: any = None) -> any` |  |  |
| `dict.keys() -> list[str]` |  | A new list in insertion order (not a view). |
| `dict.values() -> list` |  | A new list in insertion order (not a view). |
| `dict.items() -> list[list]` |  | A new list of [key, value] two-item lists. |
| `dict.pop(key: str, default: any = "<absent>") -> any` | KeyError: key missing and no default given |  |
| `dict.update(other: dict) -> None` |  |  |
| `dict.setdefault(key: str, default: any = None) -> any` |  |  |
| `dict.copy() -> dict` |  | Shallow. |
| `dict.clear() -> None` |  |  |

## 純粋モジュール

`import <名前>` で使う。これ以外のモジュール（`os` `sys` `subprocess` `requests` など）は `carat check` が拒否する。

### math

定数: `math.pi`（float）、`math.e`（float）、`math.inf`（float）、`math.nan`（float）

| 呼び出し | 例外 | 補足 |
|---|---|---|
| `math.sqrt(x: number) -> float` | ValueError: x < 0 |  |
| `math.floor(x: number) -> int` | OverflowError; ValueError: NaN |  |
| `math.ceil(x: number) -> int` | OverflowError; ValueError: NaN |  |
| `math.sin(x: number) -> float` |  |  |
| `math.cos(x: number) -> float` |  |  |
| `math.log(x: number, base: number \| None = None) -> float` | ValueError: x <= 0 or invalid base |  |
| `math.exp(x: number) -> float` | OverflowError |  |
| `math.fabs(x: number) -> float` |  |  |
| `math.isnan(x: number) -> bool` |  |  |
| `math.isinf(x: number) -> bool` |  |  |

### json

| 呼び出し | 例外 | 補足 |
|---|---|---|
| `json.loads(text: str) -> any` | ValueError: invalid JSON (E_JSON_DECODE), an integer outside signed 64-bit, NaN/Infinity tokens, or nesting deeper than the value depth limit | object -> dict, array -> list, integer token -> int, other numbers -> float, true/false/null -> True/False/None. Duplicate object keys: last wins (as Python). |
| `json.dumps(value: any, *, indent: int \| None = None, ensure_ascii: bool = True, sort_keys: bool = False) -> str` | ValueError: NaN or infinite float, or a cyclic value | Separators and escaping match Python's json.dumps for the same arguments. |

### time

| 呼び出し | 例外 | 補足 |
|---|---|---|
| `time.time() -> float` |  | Seconds since the Unix epoch. |
| `time.now_iso(tz: str = "utc") -> str` | ValueError: tz not 'utc' or 'local' | '2026-12-08T10:12:15Z' for utc; local uses a numeric offset such as '+09:00'. Second precision. |
| `time.parse_iso(text: str) -> float` | ValueError: not ISO 8601 date-time; a value without offset is rejected rather than guessed | Returns Unix seconds. |
| `time.format(timestamp: number, fmt: str = "%Y-%m-%d %H:%M:%S", tz: str = "local") -> str` | ValueError: unsupported directive | Directives: %Y %m %d %H %M %S %j %a %A %b %B %z %%. Day/month names are English regardless of locale. |

### path

- **notes**: String operations only; never touches the file system and confers no access. Accepts '/' and '\\'; returns '/' separators.

| 呼び出し | 例外 | 補足 |
|---|---|---|
| `path.join(*parts) -> str` | ValueError: a later part is absolute |  |
| `path.basename(p: str) -> str` |  |  |
| `path.dirname(p: str) -> str` |  |  |
| `path.stem(p: str) -> str` |  | basename without its last extension: 'reports/2026-01.csv' -> '2026-01'. |
| `path.extension(p: str) -> str` |  | Last extension including the dot, as written ('.CSV' stays '.CSV'); '' if none. |
| `path.normalize_relative(p: str) -> str` | ValueError: absolute path, drive or UNC prefix, or '..' climbing above the start | Collapses '.', '..' and repeated separators. |

### re

- **notes**: Non-backtracking engine with linear-time matching. Backreferences and look-around are not supported and raise ValueError (E_REGEX_UNSUPPORTED). Inline flags such as (?i) (?m) (?s) are supported; there is no flags argument. Patterns are size-limited. Offsets are code point indices.

- **match_result**:

```json
{
  "type": "dict",
  "keys": {
    "match": "str",
    "start": "int",
    "end": "int",
    "groups": "list[str | None]",
    "named": "dict[str, str | None]"
  },
  "notes": "Python returns a Match object; Carat returns this dict or None (see differences)."
}
```

| 呼び出し | 例外 | 補足 |
|---|---|---|
| `re.search(pattern: str, text: str) -> dict \| None` | ValueError: invalid or unsupported pattern |  |
| `re.match(pattern: str, text: str) -> dict \| None` |  | Anchored at the start of text. |
| `re.fullmatch(pattern: str, text: str) -> dict \| None` |  |  |
| `re.findall(pattern: str, text: str) -> list` |  | No group: list of whole matches. One group: list of that group. Several groups: list of lists (Python: tuples). |
| `re.sub(pattern: str, repl: str, text: str, count: int = 0) -> str` |  | repl is a string; \\1 and \\g<name> refer to groups. A function replacement is not available. |
| `re.split(pattern: str, text: str, maxsplit: int = 0) -> list[str]` |  |  |

### csv

- **proposed_new**:

```json
true
```

- **notes**: RFC 4180 style parsing/generation on strings. Combine with FILE.READ / FILE.WRITE. Not Python's csv API: importing reader/writer/DictReader is not available and is reported with this module's functions as the hint.

| 呼び出し | 例外 | 補足 |
|---|---|---|
| `csv.parse(text: str, *, delimiter: str = ",") -> list[list[str]]` | ValueError: unterminated quoted field or text after a closing quote (E_CSV_FORMAT); delimiter not exactly one code point | Handles quoted fields containing delimiters, doubled quotes and line breaks. Accepts LF/CRLF/CR row endings. A trailing empty line is ignored. All fields are str; rows may have different lengths. |
| `csv.parse_dicts(text: str, *, delimiter: str = ",") -> list[dict[str, str]]` | ValueError: empty or duplicate header name, or a row with more fields than the header (E_CSV_FORMAT) | First row is the header. Missing trailing fields become ''. |
| `csv.format(rows: list[list], *, delimiter: str = ",", newline: str = "\n") -> str` |  | Each value is converted with str() (None becomes ''). Fields containing the delimiter, a quote or a line break are quoted. Every row ends with `newline`. |
| `csv.format_dicts(rows: list[dict], fields: list[str], *, delimiter: str = ",", newline: str = "\n") -> str` | KeyError: a row lacks a field | Writes a header row from `fields`, then one row per dict in that order. |

## f-string の書式

- **grammar**: [[fill]align][sign][0][width][,][.precision][type]
- **align**: `<` `>` `^`
- **sign**: `+` `-`
- **type**: `d` `f` `e` `%` `s` `x`
- **notes**: Covers the contract examples :.2f, :>8, :, plus zero padding (:05d) and percent (:.1%). Conversions (!r, !s), nested replacement fields in the spec, '=' debug form and other types are E_UNSUPPORTED_LITERAL.

## Python との違い（標準ライブラリ）

- sorted()/list.sort(): `by=` instead of `key=`; no function arguments anywhere.
- re.search/match/fullmatch return a dict or None, not a Match object; re.findall returns lists instead of tuples; no backreferences/look-around; no flags argument.
- dict.keys()/values()/items(), range/enumerate/zip/reversed return lists, not views or iterators.
- str.isdigit() is ASCII-only; str.splitlines() splits on \n, \r\n, \r only.
- json.loads rejects NaN/Infinity and integers outside 64-bit; json.dumps rejects NaN/Infinity.
- time: only time(), now_iso(), parse_iso(), format(); time.sleep is not available (use RUNTIME.SLEEP).
- path and csv are Carat modules, not os.path / Python csv.
- isinstance(True, int) is False; int(True) is the only bool-to-int bridge.
- min/max have no key=; dict() has no keyword form; int() has no base argument; print() has no file=/flush=.

## 使えない名前

`eval` `exec` `compile` `__import__` `open` `input` `getattr` `setattr` `delattr` `hasattr` `globals` `locals` `vars` `dir` `type` `id` `callable` `iter` `next` `map` `filter` `tuple` `set` `frozenset` `bytes` `bytearray` `memoryview` `object` `super` `classmethod` `staticmethod` `property` `breakpoint` `exit` `quit` `help`

Using any of these names as a function is E_FORBIDDEN_NAME / E_UNSUPPORTED_SYNTAX with a Carat alternative where one exists (open -> FILE.READ/WRITE, input -> RUNTIME.STDIN or UI.ASK, exit -> RUNTIME.EXIT, tuple/set -> list, map/filter -> list comprehension).

## 例外

- **コードの形式**: `^E_[A-Z][A-Z0-9]*(_[A-Z0-9]+)*$` — Codes are stable English identifiers. Messages are provided in Japanese and English; programs and tests must match on `code`, never on message text. Warnings use the same shape with prefix W_.
- **user_raise**: `raise ValueError("message")` — only the exception type names in `exceptions` may be raised, called with zero or one str argument. User-raised errors get code E_USER.
- **attributes**: e.code and e.message are str. str(e) is the message. Extra attributes listed per type are read-only and may be None.

| 例外 | 親 | 追加の属性 | 説明 |
|---|---|---|---|
| `Exception` | — | `code` `message` | Base of all catchable errors. `except Exception` catches every type below and nothing uncatchable. |
| `TypeError` | `Exception` |  | Operation or argument applied to a value of the wrong type, including bool/int mixing and API argument binding errors. |
| `ValueError` | `Exception` |  | Right type, unacceptable value (conversion failure, schema range/enum violation, decode/encode failure). |
| `KeyError` | `Exception` |  | dict key not present. |
| `IndexError` | `Exception` |  | list/str index out of range. |
| `NameError` | `Exception` |  | Variable read before assignment at run time (names that can never be bound are rejected by `carat check`). |
| `AttributeError` | `Exception` |  | Unknown method or attribute on a value at run time. |
| `ZeroDivisionError` | `Exception` |  | Division or modulo by zero. |
| `OverflowError` | `Exception` |  | int result outside signed 64-bit, or float conversion to int out of range. |
| `RecursionError` | `Exception` |  | Call depth exceeded the catchable recursion limit (below the uncatchable hard limit). |
| `AssertionError` | `Exception` |  | `assert` condition was falsy. |
| `ImportError` | `Exception` |  | Module failed while executing its top level at first import (unknown/forbidden/circular imports are rejected before run by `carat check`). |
| `FileError` | `Exception` |  | File-system failure not covered by a subtype. |
| `FileNotFoundError` | `FileError` |  | Path (or required parent) does not exist or has the wrong kind. |
| `FileExistsError` | `FileError` |  | Target exists and overwriting was not requested. |
| `PermissionError` | `Exception` | `code` `message` `job_index` | Capability not effective, approval denied, or protected target. Guarantees that the refused operation had no side effect. `job_index` is the job of AI.PARALLEL that caused the refusal when one job can be named, otherwise None. |
| `TimeoutError` | `Exception` | `code` `message` `job_index` | A single operation's own timeout expired. `job_index` is the job of AI.PARALLEL whose own time limit ended; None outside AI.PARALLEL and when the time limit of the whole call ended. |
| `CancelledError` | `Exception` |  | The user cancelled a dialog or an operation. |
| `HeadlessError` | `Exception` |  | Interaction or approval required but unavailable. |
| `ModelError` | `Exception` | `code` `message` `model` `job_index` | AI provider/model/output failure. `job_index` is None outside AI.PARALLEL. |
| `SkillError` | `Exception` | `code` `message` `skill_id` `execution_id` `state` | Skill could not be started or did not succeed. state is one of not_started \| failed \| cancelled \| unknown. execution_id is None for not_started, except E_SKILL_OPERATION_EXISTS where it names the existing execution of the same operation. `unknown` must never be retried automatically. |
| `CheckpointError` | `Exception` | `code` `message` `key` `saved_version` | Checkpoint missing, expired, corrupt or incompatible. |
| `WindowError` | `Exception` | `code` `message` | Target window or control is gone or cannot perform the operation. |

### 捕まえられない停止

- `E_LIMIT_FUEL`: Instruction fuel exhausted.
- `E_LIMIT_DEADLINE`: Global wall-clock deadline of the run exceeded.
- `E_LIMIT_MEMORY`: Estimated memory or single-value size limit exceeded.
- `E_LIMIT_DEPTH`: Hard call/nesting depth limit exceeded (above the catchable RecursionError threshold).
- `E_INTERNAL`: Runtime internal error; reported as a Runtime bug.
- `exit`: RUNTIME.EXIT is not an error but also cannot be caught; `finally` blocks run while unwinding.
- `rule`: Uncatchable stops bypass every `except`. `finally` blocks are not guaranteed to run. The Runtime itself still terminates managed child processes and persists Skill states.

### 実行時のエラーコード（Skill・パッケージ・ウィンドウ）

note: Codes the Runtime raises for Skills, packages and windows. Codes of other areas are listed per API in catalog.json.

**SkillError**

- `E_SKILL_NOT_AVAILABLE`: not_started: unknown, not in [skills].allow, not approved, hash mismatch, untested without development mode, or signer no longer trusted. The cases are indistinguishable to the program.
- `E_SKILL_PARAMS`: not_started: params violate input_schema, or an argv placeholder has no scalar value.
- `E_SKILL_OPERATION_EXISTS`: not_started: the operation named by operation_key already has an execution (execution_id names it).
- `E_SKILL_REGISTRY`: not_started: the Skill registry, an execution record or an operation record cannot be read or written.
- `E_SKILL_EXECUTION_NOT_FOUND`: SKILL.STATUS: no such execution for this program.
- `E_SKILL_FAILED`: failed.
- `E_SKILL_CANCELLED`: cancelled.
- `E_SKILL_UNKNOWN`: unknown: never retry automatically.

**PermissionError**

- `E_SKILL_ARGS_NOT_DISPLAYABLE`: The arguments of a destructive/external_send/untested Skill cannot be shown in full in the approval dialog (more than 30 values or a value over 280 characters).
- `E_SKILL_CAPABILITY_UNDECLARED`: A Carat Skill called an API whose capability its manifest does not declare.
- `E_SKILL_API_FORBIDDEN`: A Carat Skill called an API outside FILE/DIR/UI/WINDOW.
- `E_CONTROL_UNDECLARED`: The control or the action is not declared for the target.
- `E_CONTROL_PASSWORD`: Password controls are never read or written.
- `E_WINDOW_TARGET_UNDECLARED`: The target id is not declared in the manifest.

**WindowError**

- `E_WINDOW_GONE`: The window id was never issued, or the window/process identity changed.
- `E_CONTROL_NOT_FOUND`: No control matches the selector.
- `E_CONTROL_AMBIGUOUS`: More than one control matches the selector; nothing was read or changed.
- `E_CONTROL_DISABLED`: The control is disabled or read-only.
- `E_CONTROL_UNSUPPORTED`: The control supports none of the allowed UIA patterns.
- `E_CONTROL_TEXT_TOO_LARGE`: The text exceeds the limit.
- `E_INPUT_NOT_APPLIED`: The value read back differs from the value set.
- `E_WINDOW_UIA_FAILED`: A UI Automation call failed.
- `E_WINDOW_UIA_UNAVAILABLE`: UI Automation is not available.
- `E_WINDOW_INTERNAL`: Runtime-internal window error.

**ValueError**

- `E_WINDOW_AMBIGUOUS`: WINDOW.FIND: more than one window matches.

**manifest_load_exit_102**

- `E_WINDOW_TARGET_FORBIDDEN`: The declared target is on the exclusion list (shells, script hosts, credential UI, browsers unless a protected administrator policy allows them).
- `E_WINDOW_TARGET_INVALID`: The target declaration is malformed or duplicated.
- `E_WINDOW_PUBLISHER_UNVERIFIED`: The declared publisher cannot be verified.

**cli_skill_register_exit_109**

- `E_SKILL_MANIFEST`: skill.toml violates the schema, or a Carat Skill uses an API it does not declare.
- `E_SKILL_EXE_HASH`: The executable does not match exe.sha256.
- `E_SKILL_UNTESTED`: tested = false and development mode is not enabled by a protected administrator policy.

**cli_package_verify_exit_109**

- `E_PKG_FORMAT`: Not a ZIP the Runtime reads (including ZIP64 and multi-disk).
- `E_PKG_ENCRYPTED`: Encrypted entry.
- `E_PKG_METHOD`: Compression other than stored/deflate.
- `E_PKG_CRC`: CRC mismatch.
- `E_PKG_OVERLAP`: Entries share bytes of the archive.
- `E_PKG_DUPLICATE`: Duplicate entry name.
- `E_PKG_CASE_COLLISION`: Names differ only by case or normalization.
- `E_PKG_PATH`: Absolute path, drive, '..' or a backslash.
- `E_PKG_NAME`: Name Windows cannot store faithfully.
- `E_PKG_RESERVED_NAME`: Reserved device name.
- `E_PKG_ADS`: Alternate data stream syntax.
- `E_PKG_LINK`: Symbolic link or reparse point.
- `E_PKG_SIZE`: Entry count, depth, file size or total size over the limit.
- `E_PKG_RATIO`: Compression ratio over the limit.
- `E_PKG_READ`: The package cannot be read.
- `E_PKG_MANIFEST`: Missing or invalid skill.toml / carat.toml / carat-package.json.
- `E_PKG_KIND`: Not a Skill package.
- `E_PKG_HASH_MISSING`: A ZIP without the declared content hash.
- `E_PKG_HASH_MISMATCH`: Content differs from the declared hash.
- `E_PKG_SIGNATURE_REQUIRED`: The administrator policy requires a signature.
- `E_PKG_SIGNATURE_INVALID`: The signature does not verify.
- `E_PKG_SIGNER_UNTRUSTED`: The signer is not in a protected administrator policy.

### 静的検査（`carat check`）のコード

- `E_SYNTAX`: Not parseable as Carat.
- `E_INDENT_TAB`: Tab used for indentation.
- `E_INDENT_FULLWIDTH`: Full-width space used for indentation.
- `E_INDENT`: Inconsistent indentation.
- `E_FULLWIDTH_SYMBOL`: Full-width punctuation/quote where an ASCII one is required.
- `E_UNSUPPORTED_SYNTAX`: Valid Python that Carat v0.1 does not support (class, lambda, with, tuple, ...); includes a replacement example.
- `E_UNSUPPORTED_LITERAL`: Octal/binary/complex/bytes literal or unsupported f-string format.
- `E_IDENT_NFKC_COLLISION`: Two identifiers are equal after NFKC normalization.
- `E_FORBIDDEN_NAME`: eval, exec, compile, __import__, open, input, getattr, setattr, globals, locals and similar names are not available.
- `E_RESERVED_NAMESPACE`: A reserved namespace was assigned, aliased, imported, passed or used as a value.
- `E_UNKNOWN_API`: NAMESPACE.NAME is not in the API catalog (deferred APIs are reported with their deferred status).
- `E_ARG_BINDING`: Wrong positional count, unknown keyword, missing required or duplicate argument.
- `E_ARG_TYPE`: Literal argument or annotated value of the wrong type.
- `E_ARG_VALUE`: Literal argument outside enum/range/pattern.
- `E_IMPORT_UNKNOWN`: Module is neither a Carat pure standard module nor resolvable in the workspace.
- `E_IMPORT_FORBIDDEN`: Python standard/third-party module (os, sys, subprocess, ctypes, typing, ...).
- `E_IMPORT_CYCLE`: Circular import.
- `E_NAME_UNDEFINED`: Name is never bound in any reachable scope.
- `E_TYPE_MISMATCH`: Annotation and value/use are evidently incompatible.
- `E_FUNCTION_VALUE`: A function was used as a value (assigned, passed, returned, stored).
- `E_GLOBAL_REQUIRED`: Assignment to a module variable inside a function without `global`.
- `E_CONST_OVERFLOW`: Constant expression exceeds signed 64-bit.
- `E_CAPABILITY_UNDECLARED`: The program uses an API whose capability is not requested in carat.toml.
- `E_MANIFEST`: carat.toml violates api/manifest.schema.json.
- `W_TYPE_UNKNOWN`: A type could not be inferred; checked at run time only.
- `W_UNUSED_CAPABILITY`: A requested capability is not used by any reachable API call.

### 診断の JSON 形式（`--format json`）

Shape of each item printed by `carat check --format json` and of run-time error reports with `carat run --format json`.

```json
{
  "item": {
    "type": "object",
    "additionalProperties": false,
    "required": [
      "severity",
      "code",
      "message_ja",
      "message_en",
      "file",
      "line",
      "column",
      "end_line",
      "end_column"
    ],
    "properties": {
      "severity": {
        "type": "string",
        "enum": [
          "error",
          "warning"
        ]
      },
      "code": {
        "type": "string"
      },
      "message_ja": {
        "type": "string"
      },
      "message_en": {
        "type": "string"
      },
      "file": {
        "type": "string",
        "description": "Path as given on the command line, '/' separators."
      },
      "line": {
        "type": "integer",
        "minimum": 1
      },
      "column": {
        "type": "integer",
        "minimum": 1,
        "description": "1-based, counted in Unicode code points."
      },
      "end_line": {
        "type": "integer",
        "minimum": 1
      },
      "end_column": {
        "type": "integer",
        "minimum": 1
      },
      "hint_ja": {
        "type": "string"
      },
      "hint_en": {
        "type": "string"
      },
      "example": {
        "type": "string",
        "description": "Suggested replacement Carat code, when one exists."
      }
    }
  },
  "envelope": {
    "type": "object",
    "additionalProperties": false,
    "required": [
      "tool",
      "command",
      "language_version",
      "ok",
      "diagnostics"
    ],
    "properties": {
      "tool": {
        "const": "carat"
      },
      "command": {
        "type": "string"
      },
      "language_version": {
        "const": "0.1"
      },
      "ok": {
        "type": "boolean",
        "description": "true when there is no diagnostic of severity error."
      },
      "stage": {
        "type": "string",
        "description": "Which checks this build actually performed. Present while the tool is incomplete so that a clean result is never mistaken for a full static check."
      },
      "diagnostics": {
        "type": "array"
      }
    }
  }
}
```

## 既定の上限

- `note`: Default values; the effective value is the strictest of admin ceiling, user setting, manifest [limits] and CLI flags.
- `fuel_instructions`: 2000000000
- `wall_clock_seconds`: 3600
- `interaction_wait_seconds`: 1800
- `recursion_depth_catchable`: 1000
- `recursion_depth_hard`: 2000
- `nesting_depth_values`: 200
- `max_str_code_points`: 67108864
- `max_list_items`: 10000000
- `max_dict_items`: 10000000
- `max_total_memory_bytes`: 2147483648
- `file_read_bytes`: 67108864
- `list_entries`: 10000

## JSON Schema のサブセット

- **applies_to**:
  - AI.EXTRACT schema
  - Skill input_schema / output_schema
- **supported_keywords**:
  - type
  - properties
  - required
  - additionalProperties
  - items
  - minItems
  - maxItems
  - uniqueItems
  - enum
  - const
  - minimum
  - maximum
  - exclusiveMinimum
  - exclusiveMaximum
  - minLength
  - maxLength
  - pattern
  - description
  - title
  - default
  - $defs
  - $ref
- **rules**:
  - `type` is one of object, array, string, integer, number, boolean, null, or an array of these.
  - `$ref` must start with '#/$defs/'. Any other reference, `$id`, `$anchor`, `$dynamicRef` or `$schema` pointing elsewhere is rejected with E_SCHEMA_UNSUPPORTED. The validator is built without any remote retrieval capability.
  - `pattern` uses the same non-backtracking regular expression dialect as the `re` module.
  - Unknown keywords are rejected, not ignored (oneOf/anyOf/allOf/not/if/format/patternProperties are not supported in v0.1).
  - Maximum nesting depth 16, maximum serialized schema size 64 KiB.
