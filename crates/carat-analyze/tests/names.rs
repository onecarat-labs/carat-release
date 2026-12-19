//! Name resolution, redefinition, `global` and exception names (§1.4, §2.4, §2.6, §5).

mod common;

use common::*;

// ----- undefined names ---------------------------------------------------------

#[test]
fn undefined_names_are_rejected() {
    one("print(x)\n", "E_NAME_UNDEFINED", 1);
    one("def f():\n    return y\n", "E_NAME_UNDEFINED", 2);
    one("x = 1\ny = x + z\n", "E_NAME_UNDEFINED", 2);
    one("items = []\nitems.append(value)\n", "E_NAME_UNDEFINED", 2);
    one("d = {}\nd[key] = 1\n", "E_NAME_UNDEFINED", 2);
    one("print(f\"{count} items\")\n", "E_NAME_UNDEFINED", 1);
    one("for i in rows:\n    print(i)\n", "E_NAME_UNDEFINED", 1);
    one("undefined_function(1)\n", "E_NAME_UNDEFINED", 1);
    one("x = 1\nx += step\n", "E_NAME_UNDEFINED", 2);
    one("assert ready, \"not ready\"\n", "E_NAME_UNDEFINED", 1);
    one("d = {}\ndel d[k]\n", "E_NAME_UNDEFINED", 2);
    one("print(FILE.READ(file_name))\n", "E_NAME_UNDEFINED", 1);
}

#[test]
fn scopes_do_not_leak() {
    // comprehension variable
    one("xs = [i * 2 for i in [1, 2]]\nprint(i)\n", "E_NAME_UNDEFINED", 2);
    // function local read at module level
    one("def f():\n    a = 1\n    return a\n\n\nprint(a)\n", "E_NAME_UNDEFINED", 6);
    // local of another function
    one("def f():\n    a = 1\n    return a\n\n\ndef g():\n    return a\n", "E_NAME_UNDEFINED", 7);
    // parameter of another function
    one("def f(n):\n    return n\n\n\nprint(n)\n", "E_NAME_UNDEFINED", 5);
    // a declaration without a value does not bind
    one("x: int\nprint(x)\n", "E_NAME_UNDEFINED", 2);
    // comprehension variable of an inner comprehension
    one("m = [[j for j in [1]] for i in [1] if j]\n", "E_NAME_UNDEFINED", 1);
}

#[test]
fn undefined_name_hints() {
    let d = one("total = 1\nprint(totl)\n", "E_NAME_UNDEFINED", 2);
    assert_eq!(d.example.as_deref(), Some("total"));
    assert_eq!((d.span.column, d.span.end_column), (7, 11));
    let d = one("x = true\n", "E_NAME_UNDEFINED", 1);
    assert!(d.hint_en.unwrap().contains("`True`"));
    let d = one("x = null\n", "E_NAME_UNDEFINED", 1);
    assert!(d.hint_en.unwrap().contains("`None`"));
    let d = one("def area(width):\n    return widht * 2\n", "E_NAME_UNDEFINED", 2);
    assert_eq!(d.example.as_deref(), Some("width"));
    let d = one("print(lenn([1]))\n", "E_NAME_UNDEFINED", 1);
    assert_eq!(d.example.as_deref(), Some("len"));
    let d = one("x = 1\nprint(completely_different)\n", "E_NAME_UNDEFINED", 2);
    assert!(d.hint_en.is_none());
}

#[test]
fn one_diagnostic_per_undefined_name() {
    one("print(zz)\nprint(zz + 1)\n\n\ndef f():\n    return zz\n", "E_NAME_UNDEFINED", 1);
    expect("print(aa, bb)\n", &[("E_NAME_UNDEFINED", 1), ("E_NAME_UNDEFINED", 1)]);
}

#[test]
fn forbidden_name_read_as_a_value() {
    one("x = [eval]\n", "E_FORBIDDEN_NAME", 1);
}

#[test]
fn names_bound_on_some_path_are_accepted() {
    // only one branch binds: a run-time NameError at worst, not a static error
    ok("flag = len(\"a\") > 0\nif flag:\n    value = 1\nprint(value)\n");
    ok("for i in []:\n    last = i\nprint(last, i)\n");
    ok("while False:\n    w = 1\nprint(w)\n");
    ok("try:\n    t = int(\"1\")\nexcept ValueError as e:\n    print(e.message)\nelse:\n    u = 1\nfinally:\n    v = 1\nprint(t, u, v)\n");
    // `e` after the except block is unbound at run time, but bound on some path
    ok("try:\n    x = 1\nexcept ValueError as e:\n    x = 2\nprint(e)\n");
    ok("def f(flag):\n    if flag:\n        r = 1\n    return r\n\n\nprint(f(True))\n");
    ok("def f():\n    try:\n        return 1\n    except Exception as e:\n        pass\n    return e\n");
    // use before assignment in the same scope
    ok("def f():\n    print(later)\n    later = 1\n");
    ok("print(soon)\nsoon = 1\n");
}

#[test]
fn forward_references_and_recursion() {
    ok("def fact(n: int) -> int:\n    if n <= 1:\n        return 1\n    return n * fact(n - 1)\n\n\nprint(fact(5))\n");
    ok("def is_even(n):\n    if n == 0:\n        return True\n    return is_odd(n - 1)\n\n\ndef is_odd(n):\n    if n == 0:\n        return False\n    return is_even(n - 1)\n\n\nprint(is_even(10))\n");
    // function defined after its first use at module level
    ok("print(later(1))\n\n\ndef later(x):\n    return x\n");
    // module variable assigned after the function that reads it
    ok("def show():\n    print(TITLE, count)\n\n\nTITLE = \"t\"\ncount = 0\nshow()\n");
}

#[test]
fn scoping_rules_that_look_suspicious_but_are_valid() {
    // a parameter shadows a module variable
    ok("name = \"module\"\n\n\ndef greet(name):\n    name = name.strip()\n    return \"hi \" + name\n\n\nprint(greet(name))\n");
    // the same local name in two functions
    ok("def f():\n    tmp = 1\n    return tmp\n\n\ndef g():\n    tmp = \"a\"\n    return tmp\n\n\nprint(f(), g())\n");
    // comprehension variables: same name as a module variable, in a function, nested, unpacked
    ok("i = 10\nsquares = [i * i for i in range(3)]\nprint(i, squares)\n");
    ok("row = 1\n\n\ndef f(rows):\n    return [row for row in rows if row]\n\n\nprint(f([row]))\n");
    ok("d = {\"a\": 1}\npairs = [k + str(v) for k, v in d.items()]\nnested = [[y for y in x] for x in [[1]]]\nouter = 2\nscaled = [x * outer for x in [1]]\nprint(pairs, nested, scaled)\n");
    ok("print(__name__ == \"__main__\")\nif __name__ == \"__main__\":\n    print(\"entry\")\n");
    ok("a, b = 1, 2\na, b = b, a\n[c, d] = [a, b]\nx = y = 0\nx += a\nprint(a, b, c, d, x, y)\n");
    ok("for index, item in enumerate([\"a\"]):\n    print(index, item)\nprint(index, item)\n");
    // loop variable and `except` name in a function while the module uses the same names
    ok("for line in [\"a\"]:\n    print(line)\n\n\ndef f(lines):\n    for line in lines:\n        print(line)\n");
    ok("try:\n    x = 1\nexcept ValueError as e:\n    print(e)\n\n\ndef f():\n    try:\n        return 1\n    except TypeError as e:\n        return e.message\n");
    // a local may have the name of a module function (it shadows it)
    ok("def total(items):\n    return sum(items)\n\n\ndef report(total):\n    return total + 1\n\n\nprint(report(total([1])))\n");
}

#[test]
fn ordinary_names_that_are_standard_modules_elsewhere() {
    // not imported in this file: plain variables
    ok("path = \"a/b\"\ntime = 3\nre = \"x\"\njson = \"{}\"\ncsv = \"a,b\"\nmath = 1\nprint(path, time, re, json, csv, math)\n");
    ok("def load(path, time=0):\n    return [path, time]\n\n\nprint(load(\"a\"))\n");
    // imported under another name: the plain name stays free
    ok("import path as p\npath = p.join(\"a\", \"b\")\nprint(path)\n");
    ok("from path import join\npath = join(\"a\", \"b\")\nprint(path)\n");
}

// ----- redefinition ----------------------------------------------------------------

#[test]
fn builtins_and_exception_types_cannot_be_redefined() {
    let d = one("len = 3\n", "E_FORBIDDEN_NAME", 1);
    assert_eq!(d.example.as_deref(), Some("length"));
    one("def f(sum):\n    return sum\n", "E_FORBIDDEN_NAME", 1);
    one("for max in [1]:\n    print(max)\n", "E_FORBIDDEN_NAME", 1);
    one("def print():\n    pass\n", "E_FORBIDDEN_NAME", 1);
    one("x = [abs for abs in [1]]\n", "E_FORBIDDEN_NAME", 1);
    one("a, range = 1, 2\n", "E_FORBIDDEN_NAME", 1);
    one("min: int = 0\n", "E_FORBIDDEN_NAME", 1);
    one("round += 1\n", "E_FORBIDDEN_NAME", 1);
    one("ValueError = 1\n", "E_FORBIDDEN_NAME", 1);
    one("def Exception():\n    pass\n", "E_FORBIDDEN_NAME", 1);
    one("try:\n    pass\nexcept ValueError as KeyError:\n    pass\n", "E_FORBIDDEN_NAME", 3);
    one("def f():\n    global sorted\n    sorted = 1\n", "E_FORBIDDEN_NAME", 3);
}

#[test]
fn redefinition_is_reported_once_and_does_not_cascade() {
    one("sum = 0\nsum = sum + 1\nsum += 2\nprint(sum)\nprint(sum([1]))\n", "E_FORBIDDEN_NAME", 1);
    one("def f(max, items):\n    max = max + 1\n    return max(items)\n", "E_FORBIDDEN_NAME", 1);
    // each scope reports once
    expect("def f(all):\n    return all\n\n\ndef g(all):\n    return all\n", &[("E_FORBIDDEN_NAME", 1), ("E_FORBIDDEN_NAME", 5)]);
}

#[test]
fn imported_module_names_cannot_be_rebound() {
    let d = one("import json\njson = \"{}\"\n", "E_FORBIDDEN_NAME", 2);
    assert_eq!(d.example.as_deref(), Some("json_text"));
    one("import path\n\n\ndef f(path):\n    return path\n", "E_FORBIDDEN_NAME", 4);
    one("import time\nfor time in [1]:\n    print(time)\n", "E_FORBIDDEN_NAME", 2);
    one("import re\n\n\ndef re():\n    pass\n", "E_FORBIDDEN_NAME", 4);
    one("import math as m\nm = 1\n", "E_FORBIDDEN_NAME", 2);
    one("import csv\nrows = [csv for csv in [1]]\n", "E_FORBIDDEN_NAME", 2);
    one("import json\n\n\ndef f():\n    json = 1\n    return json\n", "E_FORBIDDEN_NAME", 5);
}

#[test]
fn function_and_variable_cannot_share_a_name() {
    one("def f():\n    pass\n\n\nf = 1\n", "E_SYNTAX", 5);
    one("f = 1\n\n\ndef f():\n    pass\n", "E_SYNTAX", 1);
    one("def f():\n    pass\n\n\nfor f in [1]:\n    pass\n", "E_SYNTAX", 5);
    one("def f():\n    pass\n\n\ndef g():\n    global f\n    f = 1\n", "E_SYNTAX", 7);
    one("from math import sqrt\nsqrt = 2\n", "E_SYNTAX", 2);
    // no cascade when the name is then called
    one("def f():\n    pass\n\n\nf = 1\nf()\n", "E_SYNTAX", 5);
}

// ----- global ------------------------------------------------------------------------

#[test]
fn assignment_to_module_variable_requires_global() {
    let d = one("count = 0\n\n\ndef inc():\n    count = count + 1\n", "E_GLOBAL_REQUIRED", 5);
    assert_eq!(d.example.as_deref(), Some("global count"));
    one("count = 0\n\n\ndef inc():\n    count += 1\n", "E_GLOBAL_REQUIRED", 5);
    one("limit = 0\n\n\ndef f():\n    limit: int = 5\n    return limit\n", "E_GLOBAL_REQUIRED", 5);
    one("a = 0\nb = 0\n\n\ndef f():\n    x, b = 1, 2\n    return x\n", "E_GLOBAL_REQUIRED", 6);
    // the module variable may be defined after the function
    one("def reset():\n    state = {}\n\n\nstate = {\"n\": 1}\n", "E_GLOBAL_REQUIRED", 2);
    // bound only inside a block at module level
    one("if len(\"a\") > 0:\n    mode = \"x\"\n\n\ndef f():\n    mode = \"y\"\n", "E_GLOBAL_REQUIRED", 6);
    // module loop variable
    one("for row in [1]:\n    pass\n\n\ndef f():\n    row = 2\n    return row\n", "E_GLOBAL_REQUIRED", 6);
    // a variable created through `global` in another function
    one("def init():\n    global cache\n    cache = {}\n\n\ndef clear():\n    cache = {}\n", "E_GLOBAL_REQUIRED", 7);
    // reported once per function and name
    one("n = 0\n\n\ndef f():\n    n = 1\n    n = 2\n    n += 3\n", "E_GLOBAL_REQUIRED", 5);
    expect("n = 0\n\n\ndef f():\n    n = 1\n\n\ndef g():\n    n = 2\n", &[("E_GLOBAL_REQUIRED", 5), ("E_GLOBAL_REQUIRED", 9)]);
}

#[test]
fn imported_variable_requires_global_too() {
    let src = "from config import LIMIT\n\n\ndef f():\n    LIMIT = 2\n";
    let a = analyze_with(src, &[("config", "LIMIT = 1\n")]);
    expect_in(&a, src, &[("E_GLOBAL_REQUIRED", 5)]);
}

#[test]
fn global_declaration_allows_assignment() {
    ok("count = 0\n\n\ndef inc():\n    global count\n    count += 1\n    return count\n\n\nprint(inc())\n");
    ok("a = 0\nb = 0\n\n\ndef swap():\n    global a, b\n    a, b = b, a\n");
    // a module variable that only a function creates
    ok("def init():\n    global counter\n    counter = 0\n\n\ninit()\nprint(counter)\n");
    ok("def init():\n    global cache\n    cache = {}\n\n\ndef get(k):\n    return cache.get(k)\n");
    // reading and mutating in place need no declaration
    ok("data = {}\nitems = []\nTOTAL = 3\n\n\ndef f():\n    data[\"k\"] = TOTAL\n    items.append(1)\n    del data[\"k\"]\n    return len(items)\n");
}

#[test]
fn global_edge_cases() {
    // declared global but bound nowhere: the read is undefined
    one("def f():\n    global g\n    return g\n", "E_NAME_UNDEFINED", 3);
    one("def f(p):\n    global p\n    p = 1\n", "E_SYNTAX", 2);
}

// ----- exceptions ------------------------------------------------------------------------

#[test]
fn unknown_exception_types() {
    one("try:\n    pass\nexcept Foo:\n    pass\n", "E_NAME_UNDEFINED", 3);
    one("try:\n    pass\nexcept (ValueError, Bar) as e:\n    pass\n", "E_NAME_UNDEFINED", 3);
    one("raise Foo(\"x\")\n", "E_NAME_UNDEFINED", 1);
    one("raise Foo\n", "E_NAME_UNDEFINED", 1);
    let d = one("try:\n    pass\nexcept OSError:\n    pass\n", "E_NAME_UNDEFINED", 3);
    assert!(d.hint_en.unwrap().contains("FileError"));
    let d = one("try:\n    pass\nexcept ValueErr:\n    pass\n", "E_NAME_UNDEFINED", 3);
    assert_eq!(d.example.as_deref(), Some("except ValueError:"));
    let d = one("try:\n    pass\nexcept MyVerySpecialProblem:\n    pass\n", "E_NAME_UNDEFINED", 3);
    assert!(d.hint_en.unwrap().contains("CheckpointError"));
    // a variable is not an exception type
    one("kind = 1\ntry:\n    pass\nexcept kind:\n    pass\n", "E_NAME_UNDEFINED", 4);
}

#[test]
fn known_exception_types() {
    ok("try:\n    x = int(\"a\")\nexcept (ValueError, TypeError) as e:\n    print(e.code, e.message, str(e))\nexcept FileNotFoundError:\n    pass\nexcept SkillError as e:\n    print(e.state, e.execution_id, e.skill_id)\nexcept ModelError as e:\n    print(e.model, e.job_index)\nexcept CheckpointError as e:\n    print(e.key, e.saved_version)\nexcept Exception as e:\n    print(e)\n");
    ok("def check(n):\n    if n < 0:\n        raise ValueError(\"negative\")\n    if n == 0:\n        raise ValueError\n    if n == 1:\n        raise KeyError()\n    raise TypeError(f\"bad {n}\")\n");
    ok("e = ValueError(\"x\")\nraise e\n");
    ok("def f(n):\n    msg = \"m\" + str(n)\n    raise ValueError(msg)\n");
}

#[test]
fn bare_raise_only_inside_except() {
    one("raise\n", "E_SYNTAX", 1);
    one("def f():\n    raise\n", "E_SYNTAX", 2);
    one("try:\n    raise\nexcept ValueError:\n    pass\n", "E_SYNTAX", 2);
    one("try:\n    pass\nexcept ValueError:\n    pass\nelse:\n    raise\n", "E_SYNTAX", 6);
    one("try:\n    pass\nfinally:\n    raise\n", "E_SYNTAX", 4);
    ok("try:\n    x = 1\nexcept ValueError:\n    raise\n");
    ok("def f():\n    try:\n        return 1\n    except ValueError as e:\n        if e.code == \"E_USER\":\n            for i in [1]:\n                raise\n        try:\n            pass\n        finally:\n            raise\n");
}

#[test]
fn exception_constructor_arguments() {
    one("raise ValueError(\"a\", \"b\")\n", "E_ARG_BINDING", 1);
    one("raise ValueError(message=\"a\")\n", "E_ARG_BINDING", 1);
    one("e = KeyError(\"a\", 1)\n", "E_ARG_BINDING", 1);
    one("raise ValueError(1)\n", "E_TYPE_MISMATCH", 1);
    one("raise TypeError([\"a\"])\n", "E_TYPE_MISMATCH", 1);
    one("raise ValueError(None)\n", "E_TYPE_MISMATCH", 1);
    one("raise \"something went wrong\"\n", "E_TYPE_MISMATCH", 1);
    one("raise 1\n", "E_TYPE_MISMATCH", 1);
    one("x = ValueError\n", "E_FUNCTION_VALUE", 1);
    one("print(ValueError)\n", "E_FUNCTION_VALUE", 1);
}
