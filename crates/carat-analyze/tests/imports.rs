//! Import resolution, cycles, forbidden modules and module members (§2.6).

mod common;

use std::collections::HashMap;

use carat_analyze::SourceLoader;
use common::*;

const HELPER: &str = "LIMIT = 3\n\n\ndef double(x: int) -> int:\n    return x * 2\n\n\ndef note(text):\n    return \"* \" + text\n";

#[test]
fn standard_modules_resolve() {
    ok("import math\nimport json, time\nimport path\nimport re\nimport csv\nprint(math.pi, math.sqrt(2.0))\nprint(json.dumps({\"a\": 1}, indent=2))\nprint(time.time(), path.join(\"a\", \"b\"), re.findall(\"a\", \"aa\"), csv.parse(\"a,b\"))\n");
    ok("import math as m\nprint(m.floor(1.5) + 1, m.e)\n");
    ok("from math import sqrt, pi\nfrom json import (loads, dumps as to_json)\nprint(sqrt(pi), loads(\"1\"), to_json([1]))\n");
    ok("import json\nimport json\nprint(json.loads(\"1\"))\n");
}

#[test]
fn python_modules_are_forbidden_with_guidance() {
    let d = one("import os\n", "E_IMPORT_FORBIDDEN", 1);
    assert!(d.hint_en.unwrap().contains("FILE"));
    let d = one("from typing import Optional\n", "E_IMPORT_FORBIDDEN", 1);
    assert!(d.hint_en.unwrap().contains("built in"));
    assert!(d.hint_ja.unwrap().contains("不要"));
    let d = one("import subprocess\n", "E_IMPORT_FORBIDDEN", 1);
    assert!(d.hint_en.unwrap().contains("SKILL.RUN"));
    let d = one("import datetime\n", "E_IMPORT_FORBIDDEN", 1);
    assert!(d.hint_en.unwrap().contains("import time"));
    let d = one("import random\n", "E_IMPORT_FORBIDDEN", 1);
    assert!(d.hint_en.unwrap().contains("not available"));
    for m in ["sys", "pathlib", "shutil", "ctypes", "socket", "importlib", "collections", "itertools", "functools", "threading", "asyncio", "urllib", "requests", "pickle", "sqlite3", "logging", "argparse", "numpy", "pandas"] {
        one(&format!("x = 1\nimport {m}\n"), "E_IMPORT_FORBIDDEN", 2);
    }
    expect("import os, sys\nimport math\n", &[("E_IMPORT_FORBIDDEN", 1), ("E_IMPORT_FORBIDDEN", 1)]);
}

#[test]
fn failed_import_does_not_cascade() {
    one("import numpy as np\nx = np.array([1, 2])\nprint(np.pi, x)\ny = np\n", "E_IMPORT_FORBIDDEN", 1);
    one("from os import getcwd, listdir\nprint(getcwd(), listdir)\n", "E_IMPORT_FORBIDDEN", 1);
    one("import nosuch\nnosuch.run()\nprint(nosuch.VALUE)\n", "E_IMPORT_UNKNOWN", 1);
    one("from nosuch import a\nprint(a(1), a)\n", "E_IMPORT_UNKNOWN", 1);
}

#[test]
fn unknown_modules() {
    let d = one("import nosuch\n", "E_IMPORT_UNKNOWN", 1);
    assert!(d.hint_en.unwrap().contains("nosuch.carat"));
    let d = one("import maths\n", "E_IMPORT_UNKNOWN", 1);
    assert_eq!(d.example.as_deref(), Some("import math"));
    let d = one("x = 1\nfrom jsn import loads\n", "E_IMPORT_UNKNOWN", 2);
    assert_eq!((d.span.column, d.span.end_column), (6, 9));
}

#[test]
fn local_modules() {
    let a = analyze_with("import helper\nprint(helper.double(2), helper.LIMIT, helper.note(\"a\"))\n", &[("helper", HELPER)]);
    assert!(a.diagnostics.is_empty(), "{}", describe(&a));
    let p = a.program.unwrap();
    assert_eq!(p.modules.keys().collect::<Vec<_>>(), ["helper"]);
    assert_eq!(p.modules["helper"].name, "helper");
    assert_eq!(p.modules["helper"].file, "helper.carat");

    let a = analyze_with("from helper import double, LIMIT as MAX\nprint(double(MAX))\n", &[("helper", HELPER)]);
    assert!(a.diagnostics.is_empty(), "{}", describe(&a));
    let a = analyze_with("import helper as h\nprint(h.double(h.LIMIT))\n", &[("helper", HELPER)]);
    assert!(a.diagnostics.is_empty(), "{}", describe(&a));
}

#[test]
fn local_module_members_are_checked() {
    let src = "from helper import triple\n";
    let a = analyze_with(src, &[("helper", HELPER)]);
    expect_in(&a, src, &[("E_NAME_UNDEFINED", 1)]);

    let src = "from helper import doubel\nprint(doubel(1))\n";
    let a = analyze_with(src, &[("helper", HELPER)]);
    expect_in(&a, src, &[("E_NAME_UNDEFINED", 1)]);
    assert_eq!(a.diagnostics[0].example.as_deref(), Some("double"));

    let src = "import helper\nhelper.missing()\nprint(helper.OTHER)\n";
    let a = analyze_with(src, &[("helper", HELPER)]);
    expect_in(&a, src, &[("E_NAME_UNDEFINED", 2), ("E_NAME_UNDEFINED", 3)]);

    let src = "import helper\nhelper.LIMIT()\nf = helper.double\nm = helper\n";
    let a = analyze_with(src, &[("helper", HELPER)]);
    expect_in(&a, src, &[("E_FUNCTION_VALUE", 2), ("E_FUNCTION_VALUE", 3), ("E_FUNCTION_VALUE", 4)]);

    let src = "import helper\nhelper.double()\nhelper.double(1, 2)\nhelper.double(\"a\")\nhelper.double(x=1)\nfrom helper import note\nnote()\n";
    let a = analyze_with(src, &[("helper", HELPER)]);
    expect_in(&a, src, &[("E_ARG_BINDING", 2), ("E_ARG_BINDING", 3), ("E_TYPE_MISMATCH", 4), ("E_ARG_BINDING", 7)]);
}

#[test]
fn names_imported_by_a_module_can_be_reexported() {
    let a = analyze_with(
        "from b import double, LIMIT\nprint(double(LIMIT))\n",
        &[("b", "from helper import double, LIMIT\n"), ("helper", HELPER)],
    );
    assert!(a.diagnostics.is_empty(), "{}", describe(&a));
    assert_eq!(a.program.unwrap().modules.len(), 2);
    // A module imported by another module is not a member of it.
    let src = "import b\nprint(b.helper)\n";
    let a = analyze_with(src, &[("b", "import helper\n"), ("helper", HELPER)]);
    expect_in(&a, src, &[("E_NAME_UNDEFINED", 2)]);
}

#[test]
fn standard_module_members_are_checked() {
    let d = one("from csv import reader\n", "E_NAME_UNDEFINED", 1);
    let hint = d.hint_en.unwrap();
    for f in ["parse", "parse_dicts", "format", "format_dicts"] {
        assert!(hint.contains(f), "{hint}");
    }
    one("from json import load\n", "E_NAME_UNDEFINED", 1);
    one("from re import compile as rx\nrx(\"a\")\n", "E_NAME_UNDEFINED", 1);
    let d = one("import math\nprint(math.sqroot(2))\n", "E_NAME_UNDEFINED", 2);
    assert_eq!(d.example.as_deref(), Some("math.sqrt"));
    let d = one("import time\ntime.sleep(1)\n", "E_NAME_UNDEFINED", 2);
    assert!(d.hint_en.unwrap().contains("RUNTIME.SLEEP"));
    one("import math\nprint(math.tau)\n", "E_NAME_UNDEFINED", 2);
    one("import math as m\nprint(m.pi())\n", "E_FUNCTION_VALUE", 2);
    one("import math\nf = math.sqrt\n", "E_FUNCTION_VALUE", 2);
    one("import math\nx = math\n", "E_FUNCTION_VALUE", 2);
    one("import math\nmath()\n", "E_FUNCTION_VALUE", 2);
    one("from math import pi\nprint(pi())\n", "E_FUNCTION_VALUE", 2);
}

#[test]
fn using_a_standard_module_without_import() {
    let d = one("print(math.sqrt(2.0))\nprint(math.pi)\n", "E_NAME_UNDEFINED", 1);
    assert_eq!(d.example.as_deref(), Some("import math"));
}

#[test]
fn local_file_named_like_a_standard_module() {
    let src = "import json\nprint(json.loads(\"1\"))\n";
    let a = analyze_with(src, &[("json", "def loads(text):\n    return 0\n")]);
    expect_in(&a, src, &[("E_IMPORT_FORBIDDEN", 1)]);
    assert!(a.program.is_none());
}

#[test]
fn local_file_named_like_a_python_module_stays_forbidden() {
    // Acceptance case L05: a local `os.carat` must not make `import os` legitimate.
    let src = "import os\nos.info(\"x\")\n";
    let a = analyze_with(src, &[("os", "def info(text):\n    print(text)\n")]);
    expect_in(&a, src, &[("E_IMPORT_FORBIDDEN", 1)]);
    assert!(a.program.is_none());
}

#[test]
fn cycles_are_reported_once_on_the_closing_import() {
    let src = "import a\n";
    let a = analyze_with(src, &[("a", "x = 1\nimport b\n"), ("b", "import a\ny = a.x\n")]);
    expect_in(&a, src, &[("E_IMPORT_CYCLE", 1)]);
    assert_eq!(a.diagnostics[0].file, "b.carat");
    assert!(a.diagnostics[0].message_en.contains("a → b → a"));
    assert!(a.program.is_none());

    let a = analyze_with(src, &[("a", "import a\n")]);
    expect_in(&a, src, &[("E_IMPORT_CYCLE", 1)]);
    assert_eq!(a.diagnostics[0].file, "a.carat");

    let a = analyze_with(src, &[("a", "import b\n"), ("b", "from c import f\n"), ("c", "\nimport a\ndef f():\n    pass\n")]);
    expect_in(&a, src, &[("E_IMPORT_CYCLE", 2)]);
    assert_eq!(a.diagnostics[0].file, "c.carat");

    // The entry importing itself by file name is loaded as a module that then imports itself.
    let main = "import main\n";
    let a = analyze_with(main, &[("main", main)]);
    expect_in(&a, main, &[("E_IMPORT_CYCLE", 1)]);
}

#[test]
fn diamond_imports_are_not_cycles() {
    let a = analyze_with(
        "import a\nimport b\nprint(a.f(), b.g())\n",
        &[("a", "import c\ndef f():\n    return c.V\n"), ("b", "import c\nimport a\ndef g():\n    return c.V + a.f()\n"), ("c", "V = 1\n")],
    );
    assert!(a.diagnostics.is_empty(), "{}", describe(&a));
    assert_eq!(a.program.unwrap().modules.len(), 3);
}

#[test]
fn errors_inside_modules_are_reported_with_their_file() {
    let src = "import helper\nhelper.go()\nprint(undefined_here)\n";
    let a = analyze_with(src, &[("helper", "def go():\n    return missing\n")]);
    let got: Vec<_> = a.diagnostics.iter().map(|d| (d.file.as_str(), d.code.as_str(), d.span.line)).collect();
    assert_eq!(got, [("helper.carat", "E_NAME_UNDEFINED", 2), ("main.carat", "E_NAME_UNDEFINED", 3)]);
    assert!(a.program.is_none());

    // A module that does not parse: its syntax errors are reported, uses are not.
    let a = analyze_with("import broken\nbroken.anything(1)\nx = broken.VALUE\n", &[("broken", "def f(:\n")]);
    assert!(!a.diagnostics.is_empty());
    assert!(a.diagnostics.iter().all(|d| d.file == "broken.carat"), "{}", describe(&a));
    assert!(a.program.is_none());
}

#[test]
fn import_names_cannot_take_reserved_meanings() {
    let src = "import helper as json\n";
    let a = analyze_with(src, &[("helper", HELPER)]);
    expect_in(&a, src, &[("E_FORBIDDEN_NAME", 1)]);
    let src = "from helper import double as len\nprint(len(\"a\"))\n";
    let a = analyze_with(src, &[("helper", HELPER)]);
    expect_in(&a, src, &[("E_FORBIDDEN_NAME", 1)]);
    let src = "from helper import double as ValueError\n";
    let a = analyze_with(src, &[("helper", HELPER)]);
    expect_in(&a, src, &[("E_FORBIDDEN_NAME", 1)]);
    let src = "import helper\nimport math as helper\n";
    let a = analyze_with(src, &[("helper", HELPER)]);
    expect_in(&a, src, &[("E_FORBIDDEN_NAME", 2)]);
    let src = "from helper import double\n\n\ndef double(x):\n    return x\n";
    let a = analyze_with(src, &[("helper", HELPER)]);
    expect_in(&a, src, &[("E_SYNTAX", 1)]);
}

/// A loader with a very long import chain, optionally closed into a cycle.
struct Chain {
    len: usize,
    cyclic: bool,
}

impl SourceLoader for Chain {
    fn load(&self, name: &str) -> Option<(String, Vec<u8>)> {
        let i: usize = name.strip_prefix('m')?.parse().ok()?;
        if i >= self.len {
            return None;
        }
        let src = if i + 1 < self.len {
            format!("import m{}\nV = m{}.V\n", i + 1, i + 1)
        } else if self.cyclic {
            "import m0\nV = 1\n".to_string()
        } else {
            "V = 1\n".to_string()
        };
        Some((format!("{name}.carat"), src.into_bytes()))
    }
}

#[test]
fn very_long_import_chains_do_not_overflow_the_stack() {
    let a = analyze_bytes("main.carat", b"import m0\nprint(m0.V)\n", &Chain { len: 3000, cyclic: false });
    assert!(a.diagnostics.is_empty(), "{}", describe(&a));
    assert_eq!(a.program.unwrap().modules.len(), 3000);

    let a = analyze_bytes("main.carat", b"import m0\nprint(m0.V)\n", &Chain { len: 3000, cyclic: true });
    assert_eq!(codes(&a), [("E_IMPORT_CYCLE".to_string(), 1)]);
    assert_eq!(a.diagnostics[0].file, "m2999.carat");
}

#[test]
fn file_labels_use_forward_slashes() {
    let a = analyze_bytes("dir\\main.carat", b"print(nope)\n", &MapLoader(HashMap::new()));
    assert_eq!(a.diagnostics[0].file, "dir/main.carat");
    let a = analyze_bytes("dir\\main.carat", b"print(1)\n", &MapLoader(HashMap::new()));
    assert_eq!(a.program.unwrap().entry.file, "dir/main.carat");
}
