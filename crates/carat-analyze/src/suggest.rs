//! "Did you mean" suggestions and guidance for Python names Carat lacks.

/// Edit distance (insert / delete / substitute / adjacent transposition) in code points.
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev2: Vec<usize> = vec![0; b.len() + 1];
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut v = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                v = v.min(prev2[j - 2] + 1);
            }
            cur[j] = v;
        }
        prev2 = prev;
        prev = cur;
    }
    prev[b.len()]
}

/// Closest candidate to `name`, if one is close enough. Deterministic:
/// smallest distance, then lexicographic order.
pub fn closest<'c>(name: &str, candidates: impl IntoIterator<Item = &'c str>) -> Option<String> {
    let len = name.chars().count();
    if len > 64 {
        return None;
    }
    let limit = match len {
        0..=2 => 0,
        3..=5 => 1,
        _ => 2,
    };
    let lower = name.to_lowercase();
    let mut best: Option<(usize, &str)> = None;
    for c in candidates {
        if c == name || c.chars().count() > 80 {
            continue;
        }
        let d = if c.to_lowercase() == lower { 0 } else { distance(name, c) };
        if d > limit {
            continue;
        }
        if best.is_none_or(|(bd, bc)| (d, c) < (bd, bc)) {
            best = Some((d, c));
        }
    }
    best.map(|(_, c)| c.to_string())
}

/// Guidance for a name that exists in Python (or another language) but not in Carat.
pub fn foreign_name_hint(name: &str) -> Option<(String, String)> {
    let (ja, en) = match name {
        "true" | "TRUE" => ("`True`と書いてください", "Write `True`"),
        "false" | "FALSE" => ("`False`と書いてください", "Write `False`"),
        "null" | "NULL" | "nil" | "none" | "undefined" => ("`None`と書いてください", "Write `None`"),
        "self" | "cls" => ("Caratにclassはありません。dictと関数で表してください", "Carat has no classes; use dicts and functions"),
        "pow" => ("`a ** b`を使ってください", "Use `a ** b`"),
        "divmod" => ("`a // b`と`a % b`を使ってください", "Use `a // b` and `a % b`"),
        "ord" | "chr" | "hash" | "format" | "bin" | "hex" | "oct" | "slice" | "ascii" => {
            ("Pythonの組込み関数ですが、Carat v0.1にはありません", "A Python built-in that Carat v0.1 does not have")
        }
        "OSError" | "IOError" | "EnvironmentError" | "IsADirectoryError" | "NotADirectoryError" => {
            ("ファイル操作の失敗は`FileError`（または`FileNotFoundError` / `FileExistsError`）です", "File failures are `FileError` (or `FileNotFoundError` / `FileExistsError`)")
        }
        "RuntimeError" | "BaseException" | "NotImplementedError" | "StopIteration" | "SystemExit" | "KeyboardInterrupt" => {
            ("`Exception`を使ってください", "Use `Exception`")
        }
        "UnicodeDecodeError" | "UnicodeEncodeError" | "UnicodeError" | "JSONDecodeError" => {
            ("変換・解析の失敗は`ValueError`です", "Conversion and decoding failures are `ValueError`")
        }
        "LookupError" => ("`KeyError`または`IndexError`を使ってください", "Use `KeyError` or `IndexError`"),
        "ArithmeticError" | "FloatingPointError" => {
            ("`ZeroDivisionError`または`OverflowError`を使ってください", "Use `ZeroDivisionError` or `OverflowError`")
        }
        "ConnectionError" | "ModuleNotFoundError" | "EOFError" | "MemoryError" => {
            ("Caratにない例外型です。`Exception`で受けてください", "Not a Carat exception type; catch `Exception`")
        }
        _ => return None,
    };
    Some((ja.to_string(), en.to_string()))
}

/// Guidance for a member of a Carat standard module that only exists in the
/// Python module of the same name.
pub fn foreign_member_hint(module: &str, name: &str) -> Option<(&'static str, &'static str)> {
    Some(match (module, name) {
        ("time", "sleep") => ("待機は`RUNTIME.SLEEP(秒)`を使ってください", "Use `RUNTIME.SLEEP(seconds)` to wait"),
        ("time", "strftime" | "localtime" | "gmtime") => ("`time.format(timestamp, fmt)`を使ってください", "Use `time.format(timestamp, fmt)`"),
        ("time", "now" | "monotonic" | "perf_counter") => ("`time.time()`を使ってください", "Use `time.time()`"),
        ("json", "load" | "dump") => (
            "ファイルは`FILE.READ` / `FILE.WRITE`で読み書きし、`json.loads` / `json.dumps`と組み合わせてください",
            "Read/write the file with `FILE.READ` / `FILE.WRITE` and combine with `json.loads` / `json.dumps`",
        ),
        ("csv", "reader" | "DictReader" | "writer" | "DictWriter") => (
            "Pythonのcsv APIではありません。`csv.parse(text)` / `csv.parse_dicts(text)` / `csv.format(rows)`を`FILE.READ` / `FILE.WRITE`と組み合わせてください",
            "Not Python's csv API. Combine `csv.parse(text)` / `csv.parse_dicts(text)` / `csv.format(rows)` with `FILE.READ` / `FILE.WRITE`",
        ),
        ("re", "compile") => ("パターン文字列を`re.search(pattern, text)`などへ直接渡してください", "Pass the pattern string directly to `re.search(pattern, text)` etc."),
        ("re", "finditer") => ("`re.findall(pattern, text)`を使ってください", "Use `re.findall(pattern, text)`"),
        ("path", "exists" | "isfile" | "isdir") => ("`FILE.EXISTS` / `DIR.EXISTS`を使ってください", "Use `FILE.EXISTS` / `DIR.EXISTS`"),
        ("path", "splitext") => ("`path.stem(p)`と`path.extension(p)`を使ってください", "Use `path.stem(p)` and `path.extension(p)`"),
        ("math", "pow") => ("`a ** b`を使ってください", "Use `a ** b`"),
        _ => return None,
    })
}

/// Python standard / third-party module names and the Carat alternative.
/// `None` means the name is not a known Python module.
pub fn python_module_hint(name: &str) -> Option<(&'static str, &'static str)> {
    const NO_ALTERNATIVE: (&str, &str) = (
        "Carat v0.1に対応する機能はありません。Caratの標準モジュールは math json time path re csv です",
        "Carat v0.1 has no equivalent. The Carat standard modules are math json time path re csv",
    );
    Some(match name {
        "typing" | "typing_extensions" | "__future__" | "annotations" => (
            "型注釈は組込みです。importは不要で、`int | None`や`list[str]`をそのまま書けます",
            "Type annotations are built in; no import is needed. Write `int | None`, `list[str]` directly",
        ),
        "os" | "pathlib" | "shutil" | "glob" | "tempfile" | "io" | "fnmatch" | "stat" => (
            "ファイル操作は`FILE` / `DIR`のAPI、パス文字列の操作は`import path`を使ってください",
            "Use the `FILE` / `DIR` APIs for file operations and `import path` for path strings",
        ),
        "sys" => (
            "引数は`RUNTIME.ARGS()`、終了は`RUNTIME.EXIT(code)`、標準入力は`RUNTIME.STDIN()`です",
            "Use `RUNTIME.ARGS()`, `RUNTIME.EXIT(code)` and `RUNTIME.STDIN()`",
        ),
        "argparse" | "getopt" | "optparse" | "click" => ("引数は`RUNTIME.ARGS()`で受け取ります", "Read arguments with `RUNTIME.ARGS()`"),
        "datetime" | "calendar" | "zoneinfo" | "dateutil" | "pytz" => (
            "日時は`import time`（`time.time()` `time.now_iso()` `time.parse_iso()` `time.format()`）を使ってください",
            "Use `import time` (`time.time()`, `time.now_iso()`, `time.parse_iso()`, `time.format()`)",
        ),
        "subprocess" | "multiprocessing" | "pty" | "shlex" | "sh" => (
            "プロセスの起動はできません。登録済みSkillを`SKILL.RUN`で実行してください",
            "Processes cannot be launched. Run a registered Skill with `SKILL.RUN`",
        ),
        "random" | "secrets" => ("乱数はCarat v0.1では利用できません", "Random numbers are not available in Carat v0.1"),
        "threading" | "asyncio" | "concurrent" | "queue" | "sched" => (
            "処理は逐次に書きます。推論の並列実行は`AI.PARALLEL`です",
            "Write sequential code. Parallel inference is `AI.PARALLEL`",
        ),
        "socket" | "urllib" | "urllib2" | "urllib3" | "requests" | "http" | "httpx" | "aiohttp" | "ssl" | "ftplib"
        | "smtplib" | "imaplib" | "poplib" | "email" | "websocket" | "websockets" | "paramiko" | "xmlrpc" => (
            "Carat v0.1のプログラムからネットワーク通信はできません",
            "Carat v0.1 programs cannot perform network communication",
        ),
        "ctypes" | "cffi" | "importlib" | "imp" | "pkgutil" | "runpy" | "code" | "codeop" | "ast" | "dis" | "inspect"
        | "builtins" | "gc" | "types" | "site" | "zipimport" | "pip" | "setuptools" | "pkg_resources" => (
            "ネイティブコードの呼び出し・動的なimportや実行はできません",
            "Native calls and dynamic import/execution are not available",
        ),
        "pickle" | "cPickle" | "marshal" | "shelve" | "dill" | "joblib" => (
            "データの保存は`json.dumps`と`FILE.WRITE`、途中結果は`RUNTIME.CHECKPOINT_SAVE`を使ってください",
            "Store data with `json.dumps` and `FILE.WRITE`; use `RUNTIME.CHECKPOINT_SAVE` for intermediate state",
        ),
        "logging" | "warnings" | "traceback" | "pprint" => ("出力は`print`を使ってください", "Use `print` for output"),
        "collections" | "itertools" | "functools" | "operator" | "heapq" | "bisect" | "array" | "enum" | "dataclasses"
        | "abc" | "copy" | "string" | "textwrap" | "contextlib" | "statistics" | "decimal" | "fractions" | "numbers" => (
            "list・dict・組込み関数・リスト内包表記で書いてください（関数を値として渡すことはできません）",
            "Use lists, dicts, built-in functions and list comprehensions (functions cannot be passed as values)",
        ),
        "tkinter" | "Tkinter" | "PyQt5" | "PyQt6" | "PySide2" | "PySide6" | "wx" | "easygui" => (
            "画面表示は`UI.MESSAGE` `UI.ASK` `UI.CONFIRM` `UI.SELECT` `UI.NOTIFY`を使ってください",
            "Use `UI.MESSAGE`, `UI.ASK`, `UI.CONFIRM`, `UI.SELECT`, `UI.NOTIFY`",
        ),
        "pyautogui" | "pywinauto" | "win32gui" | "win32api" | "win32con" | "win32com" | "pythoncom" | "keyboard" | "mouse"
        | "pynput" | "uiautomation" | "comtypes" => (
            "ウィンドウ操作は、許可した対象に対する`WINDOW`のAPIを使ってください",
            "Use the `WINDOW` APIs on declared targets for window automation",
        ),
        "openai" | "anthropic" | "transformers" | "torch" | "tensorflow" | "keras" | "langchain" | "llama_cpp" | "ollama"
        | "sentence_transformers" | "huggingface_hub" | "tiktoken" => (
            "AI機能は`AI.ASK` `AI.SUMMARIZE` `AI.EXTRACT` `AI.SEARCH`などのAPIを使ってください",
            "Use the `AI` APIs such as `AI.ASK`, `AI.SUMMARIZE`, `AI.EXTRACT`, `AI.SEARCH`",
        ),
        "sqlite3" | "numpy" | "pandas" | "scipy" | "matplotlib" | "sklearn" | "PIL" | "cv2" | "yaml" | "toml" | "tomllib"
        | "xml" | "html" | "base64" | "binascii" | "hashlib" | "hmac" | "uuid" | "struct" | "platform" | "getpass"
        | "signal" | "select" | "selectors" | "zipfile" | "tarfile" | "gzip" | "zlib" | "bz2" | "lzma" | "configparser"
        | "locale" | "gettext" | "codecs" | "unicodedata" | "unittest" | "pytest" | "doctest" | "pdb" | "timeit"
        | "winreg" | "msvcrt" | "winsound" | "selenium" | "bs4" | "lxml" | "flask" | "django" | "fastapi" | "pydantic"
        | "openpyxl" | "xlrd" | "docx" | "psutil" | "mmap" | "atexit" | "weakref" | "difflib" | "webbrowser" | "cmath"
        | "dbm" | "resource" | "curses" | "readline" | "venv" | "six" | "attr" | "attrs" | "tqdm" | "dotenv" | "boto3"
        | "redis" | "pymongo" | "psycopg2" | "mysql" | "sqlalchemy" | "jinja2" | "markdown" | "chardet" | "simplejson"
        | "ujson" | "orjson" | "regex" => NO_ALTERNATIVE,
        _ => return None,
    })
}
