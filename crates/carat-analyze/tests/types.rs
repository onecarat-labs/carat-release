//! Evident type mismatches, W_TYPE_UNKNOWN and constant overflow (§4, §3.3).

mod common;

use carat_core::Severity;
use common::*;

#[test]
fn annotated_variables() {
    one("x: int = \"a\"\n", "E_TYPE_MISMATCH", 1);
    one("x: int = 1.5\n", "E_TYPE_MISMATCH", 1);
    one("x: int = True\n", "E_TYPE_MISMATCH", 1);
    one("x: bool = 1\n", "E_TYPE_MISMATCH", 1);
    one("x: float = \"1.0\"\n", "E_TYPE_MISMATCH", 1);
    let d = one("x: str = None\n", "E_TYPE_MISMATCH", 1);
    assert!(d.hint_en.unwrap().contains("str | None"));
    one("x: int = [1]\n", "E_TYPE_MISMATCH", 1);
    one("x: int = {}\n", "E_TYPE_MISMATCH", 1);
    one("x: list = {}\n", "E_TYPE_MISMATCH", 1);
    one("x: dict[str, int] = [1]\n", "E_TYPE_MISMATCH", 1);
    one("x: list[int] = \"abc\"\n", "E_TYPE_MISMATCH", 1);
    one("x: int | None = \"a\"\n", "E_TYPE_MISMATCH", 1);
    one("x: str = f\"{1}\" + \"a\"\ny: int = f\"{x}\"\n", "E_TYPE_MISMATCH", 2);
    // known return types of built-ins, methods and standard modules
    one("x: str = len(\"a\")\n", "E_TYPE_MISMATCH", 1);
    one("x: int = str(1)\n", "E_TYPE_MISMATCH", 1);
    one("x: str = abs(-1)\n", "E_TYPE_MISMATCH", 1);
    one("x: int = \"a\".upper()\n", "E_TYPE_MISMATCH", 1);
    one("x: dict = \"a b\".split()\n", "E_TYPE_MISMATCH", 1);
    one("import math\nx: str = math.sqrt(2)\n", "E_TYPE_MISMATCH", 2);
    one("import math\nx: int = math.pi\n", "E_TYPE_MISMATCH", 2);
    one("import json\nx: int = json.dumps(1)\n", "E_TYPE_MISMATCH", 2);
    one("x: int = 1 + 2.0\n", "E_TYPE_MISMATCH", 1);
    one("x: int = 4 / 2\n", "E_TYPE_MISMATCH", 1);
    one("x: str = not True\n", "E_TYPE_MISMATCH", 1);
    one("x: int = 1 < 2\n", "E_TYPE_MISMATCH", 1);
    one("x: int = [i for i in [1]]\n", "E_TYPE_MISMATCH", 1);
    one("x: int = \"abc\"[0]\n", "E_TYPE_MISMATCH", 1);
    one("x: int = \"a\" if True else \"b\"\n", "E_TYPE_MISMATCH", 1);
    // inside a function
    one("def f():\n    n: int = \"a\"\n    return n\n", "E_TYPE_MISMATCH", 2);
}

#[test]
fn annotated_variables_that_are_fine_or_unknown() {
    ok("a: int = 1\nb: float = 1\nc: float = 1.5\nd: str = \"a\"\ne: bool = True\nf: str | None = None\ng: int | None = 3\n");
    ok("a: list = [1]\nb: list[int] = []\nc: dict[str, int] = {}\nd: dict = {\"a\": 1}\ne: list[list[str]] = [[\"a\"]]\nf: list[str] = [1]\n");
    ok("a: int = len(\"a\")\nb: float = abs(-1)\nc: int = round(2.5)\nd: str = \"a\".strip()\ne: list = sorted([1])\nf: int = 2 ** 3\ng: float = 2 ** -1\nh: int = 7 // 2\n");
    ok("import json\nimport re\nx: int = json.loads(\"1\")\nm: dict | None = re.search(\"a\", \"a\")\nn: dict = re.search(\"a\", \"a\")\n");
    // unknown: variables, parameters, mixed conditional, API results
    ok("y = \"a\"\na: int = y\nb: int = 1 if y else \"a\"\nc: int = FILE.READ(\"x\")\nd: int = y or 0\ne: int = [1][0]\n");
    ok("def f(v):\n    n: int = v\n    return n\n");
    ok("x: int\nx = 1\nprint(x)\n");
}

#[test]
fn parameter_defaults() {
    one("def f(a: int = \"x\"):\n    return a\n", "E_TYPE_MISMATCH", 1);
    let d = one("def f(name: str = None):\n    return name\n", "E_TYPE_MISMATCH", 1);
    assert!(d.hint_en.unwrap().contains("str | None"));
    one("def f(a: int = 1.5):\n    return a\n", "E_TYPE_MISMATCH", 1);
    one("def f(flag: bool = 0):\n    return flag\n", "E_TYPE_MISMATCH", 1);
    one("def f(a: int = True):\n    return a\n", "E_TYPE_MISMATCH", 1);
    ok("def f(a: int = 1, b: float = 2, c: float = -1.5, d: str = \"x\", e: bool = False, g: str | None = None, h: int | None = -3, i=None):\n    return [a, b, c, d, e, g, h, i]\n");
}

#[test]
fn return_types() {
    one("def f() -> int:\n    return \"x\"\n", "E_TYPE_MISMATCH", 2);
    one("def f() -> str:\n    return 1\n", "E_TYPE_MISMATCH", 2);
    one("def f() -> int:\n    return None\n", "E_TYPE_MISMATCH", 2);
    one("def f(x) -> int:\n    if x:\n        return\n    return 1\n", "E_TYPE_MISMATCH", 3);
    one("def f() -> None:\n    return 1\n", "E_TYPE_MISMATCH", 2);
    one("def f() -> list[str]:\n    return {}\n", "E_TYPE_MISMATCH", 2);
    one("def f() -> bool:\n    return 1\n", "E_TYPE_MISMATCH", 2);
    one("def f() -> int:\n    return True\n", "E_TYPE_MISMATCH", 2);
    one("def f() -> dict:\n    return len(\"a\")\n", "E_TYPE_MISMATCH", 2);
    one("def f(x) -> str:\n    for i in x:\n        if i:\n            return [i]\n    return \"\"\n", "E_TYPE_MISMATCH", 4);
    ok("def a() -> int:\n    return 1\n\n\ndef b() -> float:\n    return 1\n\n\ndef c() -> int | None:\n    return None\n\n\ndef d() -> None:\n    return\n\n\ndef e() -> None:\n    return None\n\n\ndef f(x) -> int:\n    return x\n");
    // falling off the end is not judged (the function may stop the program or raise)
    ok("def find() -> dict:\n    try:\n        return {\"a\": 1}\n    except ValueError:\n        RUNTIME.EXIT(2)\n\n\ndef g() -> int:\n    pass\n");
    // no annotation: nothing to compare with
    ok("def f(x):\n    if x:\n        return 1\n    return \"a\"\n");
}

#[test]
fn arguments_to_annotated_parameters() {
    let def = "def f(n: int, label: str = \"\", ratio: float = 1.0, opt: int | None = None):\n    return n\n\n\n";
    one(&format!("{def}f(\"a\")\n"), "E_TYPE_MISMATCH", 5);
    one(&format!("{def}f(n=\"a\")\n"), "E_TYPE_MISMATCH", 5);
    one(&format!("{def}f(1.0)\n"), "E_TYPE_MISMATCH", 5);
    one(&format!("{def}f(True)\n"), "E_TYPE_MISMATCH", 5);
    one(&format!("{def}f(None)\n"), "E_TYPE_MISMATCH", 5);
    one(&format!("{def}f(1, 2)\n"), "E_TYPE_MISMATCH", 5);
    one(&format!("{def}f(1, ratio=\"x\")\n"), "E_TYPE_MISMATCH", 5);
    one(&format!("{def}f(1, opt=\"x\")\n"), "E_TYPE_MISMATCH", 5);
    one(&format!("{def}f([1])\n"), "E_TYPE_MISMATCH", 5);
    one(&format!("{def}f(len(\"a\"), str(1), 1, \"x\")\n"), "E_TYPE_MISMATCH", 5);
    expect(&format!("{def}f(\"a\", 1)\n"), &[("E_TYPE_MISMATCH", 5), ("E_TYPE_MISMATCH", 5)]);
    ok(&format!("{def}v = \"unknown\"\nprint(f(1), f(1, \"a\", 2, None), f(1, ratio=2.5, opt=3), f(v, v, v, v), f(len(\"a\")), f(-1))\n"));
    // return annotation of the callee is used
    one("def name() -> str:\n    return \"a\"\n\n\nx: int = name()\n", "E_TYPE_MISMATCH", 5);
    one("def name() -> str:\n    return \"a\"\n\n\ndef g(n: int):\n    return n\n\n\ng(name())\n", "E_TYPE_MISMATCH", 9);
    ok("def ratio() -> float:\n    return 1\n\n\nx: float = ratio()\ny: int = ratio()\n");
}

#[test]
fn dict_keys_and_subscripts() {
    one("d = {1: \"a\"}\n", "E_TYPE_MISMATCH", 1);
    one("d = {\"a\": 1, None: 2}\n", "E_TYPE_MISMATCH", 1);
    one("d = {True: 1}\n", "E_TYPE_MISMATCH", 1);
    one("d = {1.5: 1}\n", "E_TYPE_MISMATCH", 1);
    one("d = {len(\"a\"): 1}\n", "E_TYPE_MISMATCH", 1);
    one("print({\"a\": 1}[0])\n", "E_TYPE_MISMATCH", 1);
    one("print(\"abc\"[\"x\"])\n", "E_TYPE_MISMATCH", 1);
    one("print([1, 2][\"0\"])\n", "E_TYPE_MISMATCH", 1);
    one("print(len(\"a\")[0])\n", "E_TYPE_MISMATCH", 1);
    one("print(\"abc\"[\"a\":])\n", "E_TYPE_MISMATCH", 1);
    one("print({\"a\": 1}[0:1])\n", "E_TYPE_MISMATCH", 1);
    ok("k = \"a\"\nd = {\"a\": 1, k: 2, k + \"b\": 3, f\"{k}\": 4, str(1): 5}\nprint(d[k], d[\"a\"], [1, 2][0], [1, 2][-1], \"abc\"[1], \"abc\"[1:], [1][::2], d[k][0], k[0][0])\n");
}

#[test]
fn operators_with_incompatible_operands() {
    let d = one("x = \"a\" + 1\n", "E_TYPE_MISMATCH", 1);
    assert!(d.hint_en.unwrap().contains("str("));
    one("x = 1 + \"a\"\n", "E_TYPE_MISMATCH", 1);
    let d = one("x = True + 1\n", "E_TYPE_MISMATCH", 1);
    assert!(d.hint_en.unwrap().contains("int(True)"));
    one("x = -True\n", "E_TYPE_MISMATCH", 1);
    one("x = -\"a\"\n", "E_TYPE_MISMATCH", 1);
    one("x = [1] + 1\n", "E_TYPE_MISMATCH", 1);
    one("x = [1] + \"a\"\n", "E_TYPE_MISMATCH", 1);
    one("x = None + 1\n", "E_TYPE_MISMATCH", 1);
    one("x = \"a\" - \"b\"\n", "E_TYPE_MISMATCH", 1);
    one("x = \"a\" * 1.5\n", "E_TYPE_MISMATCH", 1);
    one("x = {} + {}\n", "E_TYPE_MISMATCH", 1);
    one("x = \"total: \" + len(\"a\")\n", "E_TYPE_MISMATCH", 1);
    one("def f(v):\n    return v + 1 + True\n", "E_TYPE_MISMATCH", 2);
    one("def f(v):\n    return \"n=\" + (v + 1) * 2 + len(v)\n", "E_TYPE_MISMATCH", 2);
    one("x = 1 < \"a\"\n", "E_TYPE_MISMATCH", 1);
    one("x = True < 2\n", "E_TYPE_MISMATCH", 1);
    one("x = 0 < 1 < \"a\"\n", "E_TYPE_MISMATCH", 1);
    one("x = [1] >= 1\n", "E_TYPE_MISMATCH", 1);
    one("x = 1 in 5\n", "E_TYPE_MISMATCH", 1);
    // one diagnostic for a chain
    one("x = \"a\" + 1 + 2 + \"b\"\n", "E_TYPE_MISMATCH", 1);
}

#[test]
fn operators_that_are_valid_or_unknown() {
    ok("v = FILE.READ(\"x\")\na = \"a\" + \"b\"\nb = 1 + 2.5\nc = \"ab\" * 3\nd = [0] * 3\ne = [1] + [2]\nf = \"a\" + str(1)\ng = v + 1\nh = v + \"a\"\ni = -v\nj = 1 < 2.5\nk = \"a\" < \"b\"\nl = [1] < [2]\nm = True == 1\nn = None == 0\no = 1 in [1]\np = \"a\" in \"abc\"\nq = \"k\" in {}\nr = v < 1\ns = not v\nt = (v or 1) + 1\nu = 3 * \"ab\"\n");
    ok("def f(a, b):\n    return [a + b, a - b, a * b, a / b, a // b, a % b, a ** b, -a, +b, a < b, a in b, a[b], a[b:], a.x]\n");
}

#[test]
fn iteration_over_non_iterables() {
    let d = one("for i in 5:\n    print(i)\n", "E_TYPE_MISMATCH", 1);
    assert!(d.hint_en.unwrap().contains("range(n)"));
    one("for i in None:\n    print(i)\n", "E_TYPE_MISMATCH", 1);
    one("x = [c for c in len(\"abc\")]\n", "E_TYPE_MISMATCH", 1);
    ok("for c in \"abc\":\n    print(c)\nfor k in {\"a\": 1}:\n    print(k)\nfor i in range(3):\n    print(i)\n");
}

#[test]
fn type_unknown_warning_is_narrow() {
    let src = "def load():\n    return 1\n\n\ncount: int = load()\n";
    let a = check(src);
    expect_in(&a, src, &[("W_TYPE_UNKNOWN", 5)]);
    assert_eq!(a.diagnostics[0].severity, Severity::Warning);
    assert!(a.diagnostics[0].hint_en.as_ref().unwrap().contains("-> int"));
    assert!(a.program.is_some(), "a warning does not block the program");

    let src = "import helper\nfrom helper import load\na: int = helper.load()\nb: str = load()\n";
    let a = analyze_with(src, &[("helper", "def load():\n    return 1\n")]);
    expect_in(&a, src, &[("W_TYPE_UNKNOWN", 3), ("W_TYPE_UNKNOWN", 4)]);

    // no warning: annotated callee, unannotated target, other unknown values
    ok("def load() -> int:\n    return 1\n\n\ndef raw():\n    return 1\n\n\na: int = load()\nb = raw()\nc: int = b\nd: int = raw() + 1\ne: list = [raw()]\n");
    ok("import json\nx: int = json.loads(\"1\")\ny: str = FILE.READ(\"a\")\n");
}

#[test]
fn constant_overflow() {
    let d = one("x = 2 ** 63\n", "E_CONST_OVERFLOW", 1);
    assert_eq!((d.span.column, d.span.end_column), (5, 12));
    one("x = 9223372036854775807 + 1\n", "E_CONST_OVERFLOW", 1);
    one("x = -9223372036854775808 - 1\n", "E_CONST_OVERFLOW", 1);
    one("x = 4611686018427387904 * 2\n", "E_CONST_OVERFLOW", 1);
    one("x = 2 ** 62 * 2\n", "E_CONST_OVERFLOW", 1);
    one("x = 10 ** 19\n", "E_CONST_OVERFLOW", 1);
    one("x = 3 ** 1000000000000\n", "E_CONST_OVERFLOW", 1);
    one("x = -(-9223372036854775808)\n", "E_CONST_OVERFLOW", 1);
    one("x = -9223372036854775808 // -1\n", "E_CONST_OVERFLOW", 1);
    one("x = 2 ** 2 ** 6\n", "E_CONST_OVERFLOW", 1);
    // `-2 ** 63` is `-(2 ** 63)`: the power overflows before the minus applies
    one("x = -2 ** 63\n", "E_CONST_OVERFLOW", 1);
    // reported once, at the innermost overflowing operation
    let d = one("x = (2 ** 63) + 1 - 5\n", "E_CONST_OVERFLOW", 1);
    assert_eq!((d.span.column, d.span.end_column), (5, 14));
    one("def f(v):\n    return v + 2 ** 64\n", "E_CONST_OVERFLOW", 2);
    one("print([1, 2][2 ** 70])\n", "E_CONST_OVERFLOW", 1);
}

#[test]
fn constants_in_range_and_run_time_errors() {
    ok("a = 2 ** 62\nb = 2 ** 62 - 1 + 2 ** 62\nc = -9223372036854775808\nd = 9223372036854775807\ne = (-2) ** 63\nf = 10 ** 18\ng = 0 ** 1000000000000\nh = 1 ** 99999999999\ni = (-1) ** 99999999999\nj = -9223372036854775807 - 1\nk = 9223372036854775807 // -1\nl = -7 // 2 * 3 % 5\n");
    // division by zero is a run-time ZeroDivisionError, not a static error
    ok("a = 1 // 0\nb = 1 % 0\nc = 1 / 0\nd = 0 ** -1\ne = 2 ** -1\n");
    // float arithmetic is not folded
    ok("a = 2.0 ** 63\nb = 9223372036854775807 + 1.0\nc = 1e308 * 10\n");
    // not constant: nothing to say
    ok("def f(n):\n    return n ** 63 + 9223372036854775807\n");
}

#[test]
fn folded_values_keep_their_type() {
    // `2 ** 62 - 2 ** 62` style expressions fold to int exactly
    ok("x: int = 2 ** 10\ny: int = -7 // 2\nz: float = 2 ** 10\n");
    one("x: str = 2 ** 10\n", "E_TYPE_MISMATCH", 1);
}
