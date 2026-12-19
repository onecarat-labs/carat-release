//! Functions are not values; call targets; call binding (§2.5, §3.2).

mod common;

use common::*;

const F: &str = "def f(a, b=1):\n    return a\n\n\n";

#[test]
fn function_names_used_as_values() {
    one(&format!("{F}g = f\n"), "E_FUNCTION_VALUE", 5);
    one(&format!("{F}print(f)\n"), "E_FUNCTION_VALUE", 5);
    one(&format!("{F}def g():\n    return f\n"), "E_FUNCTION_VALUE", 6);
    one(&format!("{F}handlers = [f]\n"), "E_FUNCTION_VALUE", 5);
    one(&format!("{F}table = {{\"k\": f}}\n"), "E_FUNCTION_VALUE", 5);
    one(&format!("{F}same = f == 1\n"), "E_FUNCTION_VALUE", 5);
    one(&format!("{F}x = f if True else None\n"), "E_FUNCTION_VALUE", 5);
    one(&format!("{F}print(f\"{{f}}\")\n"), "E_FUNCTION_VALUE", 5);
    one(&format!("{F}f(f)\n"), "E_FUNCTION_VALUE", 5);
    one(&format!("{F}if f:\n    pass\n"), "E_FUNCTION_VALUE", 5);
    // built-ins and type names
    one("counter = len\n", "E_FUNCTION_VALUE", 1);
    assert!(one("convert = [int]\n", "E_FUNCTION_VALUE", 1).hint_en.unwrap().contains("isinstance"));
    one("x = [1]\nprint(sorted(x, by=len))\n", "E_FUNCTION_VALUE", 2);
    // method and module function references
    one("s = \"a\"\nm = s.strip\n", "E_FUNCTION_VALUE", 2);
    one("items = []\nadd = items.append\n", "E_FUNCTION_VALUE", 2);
    one("import math\nprint([math.sqrt])\n", "E_FUNCTION_VALUE", 2);
    one("from math import sqrt\nop = sqrt\n", "E_FUNCTION_VALUE", 2);
}

#[test]
fn only_listed_targets_are_callable() {
    one(&format!("{F}f(1)()\n"), "E_FUNCTION_VALUE", 5);
    one("items = [1]\nitems[0]()\n", "E_FUNCTION_VALUE", 2);
    one("x = 1\nx()\n", "E_FUNCTION_VALUE", 2);
    one("def apply(cb, v):\n    return cb(v)\n", "E_FUNCTION_VALUE", 2);
    one("def g():\n    h = 1\n    return h()\n", "E_FUNCTION_VALUE", 3);
    one("print([c() for c in [1]])\n", "E_FUNCTION_VALUE", 1);
    one("\"text\"()\n", "E_FUNCTION_VALUE", 1);
    one("d = {}\nd[\"k\"](1)\n", "E_FUNCTION_VALUE", 2);
    one("try:\n    pass\nexcept ValueError as e:\n    e()\n", "E_FUNCTION_VALUE", 4);
}

#[test]
fn valid_calls() {
    ok(&format!("{F}print(f(1), f(1, 2), f(a=1), f(1, b=2), f(b=2, a=1))\n"));
    ok("print(len(\"a\"), str(1), int(\"2\"), float(1), bool(0), list(\"ab\"), dict([[\"a\", 1]]))\n");
    ok("print(\"a\", \"b\", sep=\"-\", end=\"\")\nprint()\n");
    ok("print(min(1, 2), max([1, 2]), sum([1, 2]), sum([1.5], 2), round(2.5), round(2.567, 2), abs(-1))\n");
    ok("for i, pair in enumerate(zip([1], [2], [3]), 1):\n    print(i, pair)\nfor n in range(1, 10, 2):\n    print(n)\nprint(range(3))\n");
    ok("rows = [{\"n\": 2}, {\"n\": 1}]\nprint(sorted(rows, by=\"n\", reverse=True), sorted([3, 1]), reversed([1]))\nrows.sort(by=\"n\")\nrows.sort()\n");
    ok("s = \" a,b \"\nprint(s.strip().split(\",\"), s.split(), s.split(\",\", 1), s.replace(\"a\", \"b\", 1), s.find(\"a\", 1), s.zfill(8))\n");
    ok("print(\"{} {name} {0}\".format(1, name=2), \"{a}{b}\".format(a=1, b=2), \"-\".join([\"a\"]))\n");
    ok("d = {\"a\": 1}\nprint(d.get(\"a\"), d.get(\"b\", 0), d.pop(\"a\", None), d.setdefault(\"c\"), d.keys(), d.values(), d.items())\nd.update({\"z\": 1})\nd.clear()\n");
    ok("items = [1]\nitems.append(2)\nitems.extend([3])\nitems.insert(0, 0)\nprint(items.pop(), items.pop(0), items.index(1), items.count(1), items.copy())\nitems.remove(1)\nitems.reverse()\nitems.clear()\n");
    ok("import math\nimport json\nimport time\nimport path\nimport re\nimport csv\nprint(math.log(8, 2), math.log(8), json.dumps([1], indent=2, sort_keys=True), time.now_iso(), time.format(0, \"%Y\"))\nprint(path.join(\"a\"), path.join(\"a\", \"b\", \"c\"), re.sub(\"a\", \"b\", \"c\", 1), csv.parse(\"a;b\", delimiter=\";\"))\n");
    ok("def f(x):\n    return x\n\n\nprint(f(1).strip(), f([1])[0], f(\"a\") + \"b\", len(f([])))\n");
}

#[test]
fn key_argument_is_reported_with_by_hint() {
    let d = one("xs = [\"b\", \"a\"]\nprint(sorted(xs, key=len))\n", "E_UNSUPPORTED_SYNTAX", 2);
    assert!(d.hint_en.unwrap().contains("by="));
    assert_eq!(d.example.as_deref(), Some("sorted(items, by=\"name\")"));
    one(&format!("{F}xs = [1]\nxs.sort(key=f)\n"), "E_UNSUPPORTED_SYNTAX", 6);
    one("print(max([1, -2], key=abs))\n", "E_UNSUPPORTED_SYNTAX", 1);
    one("print(min([1, -2], key=abs))\n", "E_UNSUPPORTED_SYNTAX", 1);
    one("def rows():\n    return [[1]]\n\n\nrows().sort(key=len, reverse=True)\n", "E_UNSUPPORTED_SYNTAX", 5);
}

#[test]
fn user_function_binding() {
    let d = one(&format!("{F}f(1, 2, 3)\n"), "E_ARG_BINDING", 5);
    assert!(d.hint_en.unwrap().contains("f(a, b=...)"));
    one(&format!("{F}f()\n"), "E_ARG_BINDING", 5);
    one(&format!("{F}f(b=2)\n"), "E_ARG_BINDING", 5);
    one(&format!("{F}f(1, c=2)\n"), "E_ARG_BINDING", 5);
    let d = one("def g(count=1):\n    return count\n\n\ng(cuont=2)\n", "E_ARG_BINDING", 5);
    assert!(d.message_en.contains("did you mean `count`"));
    one(&format!("{F}f(1, a=2)\n"), "E_ARG_BINDING", 5);
    one(&format!("{F}f(1, b=2, b=3)\n"), "E_ARG_BINDING", 5);
    one("def g():\n    pass\n\n\ng(1)\n", "E_ARG_BINDING", 5);
    // inside another function, before the definition, and recursively
    one("def caller():\n    return later(1, 2)\n\n\ndef later(x):\n    return x\n", "E_ARG_BINDING", 2);
    one("def rec(n):\n    return rec(n, 1)\n", "E_ARG_BINDING", 2);
    // one diagnostic per call
    one(&format!("{F}f(1, 2, 3, c=4, a=5)\n"), "E_ARG_BINDING", 5);
}

#[test]
fn builtin_and_module_binding() {
    one("len()\n", "E_ARG_BINDING", 1);
    one("len(\"a\", \"b\")\n", "E_ARG_BINDING", 1);
    one("print(\"a\", flush=True)\n", "E_ARG_BINDING", 1);
    one("print(\"a\", file=None)\n", "E_ARG_BINDING", 1);
    let d = one("print(sorted([1], \"k\"))\n", "E_ARG_BINDING", 1);
    assert!(d.message_en.contains("`by=`"));
    one("int(\"ff\", 16)\n", "E_ARG_BINDING", 1);
    one("range()\n", "E_ARG_BINDING", 1);
    one("range(1, 2, 3, 4)\n", "E_ARG_BINDING", 1);
    one("x = dict(a=1)\n", "E_ARG_BINDING", 1);
    one("import math\nmath.sqrt()\n", "E_ARG_BINDING", 2);
    one("import math\nmath.sqrt(1, 2)\n", "E_ARG_BINDING", 2);
    one("import json\njson.dumps({}, 2)\n", "E_ARG_BINDING", 2);
    one("import json\njson.dumps({}, indnt=2)\n", "E_ARG_BINDING", 2);
    one("from json import dumps\ndumps()\n", "E_ARG_BINDING", 2);
    one("import re\nre.search(\"a\")\n", "E_ARG_BINDING", 2);
    one("import time\ntime.time(1)\n", "E_ARG_BINDING", 2);
}

#[test]
fn method_binding() {
    one("print(\"a,b\".split(\",\", 1, 2))\n", "E_ARG_BINDING", 1);
    one("items = []\nitems.append()\n", "E_ARG_BINDING", 2);
    one("items = []\nitems.append(1, 2)\n", "E_ARG_BINDING", 2);
    one("s = \"a\"\nprint(s.replace(\"a\"))\n", "E_ARG_BINDING", 2);
    one("s = \"a\"\nprint(s.upper(1))\n", "E_ARG_BINDING", 2);
    one("d = {}\nd.update()\n", "E_ARG_BINDING", 2);
    one("d = {}\nprint(d.get())\n", "E_ARG_BINDING", 2);
    one("xs = [1]\nxs.sort(\"k\")\n", "E_ARG_BINDING", 2);
    // `pop`, `count`, `copy`, `clear` exist on several types: not bound when the receiver is unknown
    ok("def f(x):\n    return [x.pop(), x.pop(\"k\", 1), x.count(\"a\"), x.copy()]\n");
    one("print([1].pop(1, 2))\n", "E_ARG_BINDING", 1);
}

#[test]
fn unknown_methods() {
    let d = one("s = \"a\"\nprint(s.uper())\n", "E_NAME_UNDEFINED", 2);
    assert_eq!(d.example.as_deref(), Some(".upper(...)"));
    one("d = {}\nfor k, v in d.iteritems():\n    pass\n", "E_NAME_UNDEFINED", 2);
    one("print(\"abc\".append(\"d\"))\n", "E_NAME_UNDEFINED", 1);
    one("print([1].keys())\n", "E_NAME_UNDEFINED", 1);
    one("print(len(\"a\").strip())\n", "E_NAME_UNDEFINED", 1);
    one("print(\"a\".length)\n", "E_NAME_UNDEFINED", 1);
    // unknown receiver, attribute that is no method: left to run time
    ok("def f(row, e):\n    return [row.name, e.code, e.message, e.state]\n");
}

#[test]
fn isinstance_second_argument() {
    ok("def f(x):\n    return [isinstance(x, int), isinstance(x, [int, float]), isinstance(x, None), isinstance(x, [str, None, list, dict, bool])]\n");
    one("def f(x):\n    return isinstance(x, \"int\")\n", "E_ARG_TYPE", 2);
    one("def f(x):\n    return isinstance(x, ValueError)\n", "E_ARG_TYPE", 2);
    one("def f(x, t):\n    return isinstance(x, t)\n", "E_ARG_TYPE", 2);
    one("def f(x):\n    return isinstance(x, [int, len])\n", "E_ARG_TYPE", 2);
    one("def f(x):\n    return isinstance(x, [])\n", "E_ARG_TYPE", 2);
    one("def f(x):\n    return isinstance(x)\n", "E_ARG_BINDING", 2);
    one("def f(x):\n    return isinstance(x, int, float)\n", "E_ARG_BINDING", 2);
}

#[test]
fn literal_arguments_of_builtins() {
    one("print(len(5))\n", "E_ARG_TYPE", 1);
    one("print(abs(\"a\"))\n", "E_ARG_TYPE", 1);
    one("print(abs(True))\n", "E_ARG_TYPE", 1);
    one("print(sum(\"abc\"))\n", "E_ARG_TYPE", 1);
    one("print(int(None))\n", "E_ARG_TYPE", 1);
    one("import math\nprint(math.sqrt(\"4\"))\n", "E_ARG_TYPE", 2);
    one("import json\nprint(json.loads(1))\n", "E_ARG_TYPE", 2);
    one("print(\",\".join(\"abc\"))\n", "E_ARG_TYPE", 1);
    one("print(\"a\".split(1))\n", "E_ARG_TYPE", 1);
    one("print(sorted([1], reverse=1))\n", "E_ARG_TYPE", 1);
    one("print(range(1.5))\n", "E_ARG_TYPE", 1);
    ok("print(int(\"5\"), int(1.5), int(True), float(\"1\"), str(None), bool([]), round(1.5, None), \"a\".split(None))\n");
}

#[test]
fn reserved_namespace_calls_are_left_alone() {
    ok("text = FILE.READ(\"a.txt\", encoding=\"utf-8\")\nn: int = RUNTIME.ARGS()\nAI.NO_SUCH_API(1, 2, x=3)\nprint(text.strip(), n + 1, FILE.READ(\"b\").splitlines())\n");
    // arguments are still ordinary expressions
    one("def f():\n    pass\n\n\nUI.MESSAGE(f)\n", "E_FUNCTION_VALUE", 5);
}
