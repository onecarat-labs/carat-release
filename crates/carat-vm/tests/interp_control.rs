//! Statements, scopes, functions, iteration, modules, REPL snippets.
mod common;
use carat_vm::{ExcKind, Interp, LimitKind, Limits, Stop, Value};
use common::*;

#[test]
fn the_test_harness_detects_wrong_output() {
    let r = run("print(1 + 1)\n");
    assert_eq!(r.out, "2\n");
    assert_ne!(r.out, "3\n");
    assert!(matches!(run("x = 1 / 0\n").outcome, Outcome::Raise { .. }));
}

#[test]
fn assignment_forms() {
    check(
        r#"
a, b = [1, 2]
print(a, b)
a, b = b, a
print(a, b)
[x, y] = [10, 20]
print(x, y)
p = q = []
p.append(1)
print(q)
i = j = k = 7
print(i + j + k)
m, n = "xy", [3]
print(m, n)
rows = [[1, "a"], [2, "b"]]
first, second = rows
print(first, second)
d = {}
d["k"], d["j"] = 1, 2
print(d)
lst = [0, 0]
lst[0], lst[1] = lst[1] + 1, lst[0] + 2
print(lst)
"#,
        "1 2\n2 1\n10 20\n[1]\n21\nxy [3]\n[1, 'a'] [2, 'b']\n{'k': 1, 'j': 2}\n[1, 2]",
    );
    raises("a, b = [1, 2, 3]\n", ExcKind::ValueError, "E_UNPACK");
    raises("a, b, c = [1, 2]\n", ExcKind::ValueError, "E_UNPACK");
    raises("a, b = []\n", ExcKind::ValueError, "E_UNPACK");
    raises("x = 5\na, b = x\n", ExcKind::TypeError, "E_TYPE");
    raises("x = 'ab'\na, b = x\n", ExcKind::TypeError, "E_TYPE");
    raises("for a, b in [[1, 2], [3]]:\n    pass\n", ExcKind::ValueError, "E_UNPACK");
    raises("for a, b in [1, 2]:\n    pass\n", ExcKind::TypeError, "E_TYPE");
}

#[test]
fn augmented_assignment() {
    check(
        r#"
x = 5
x += 1
x -= 2
x *= 10
x //= 3
x **= 2
x %= 50
print(x)
x /= 4
print(x)
s = "a"
s += "b"
s *= 2
print(s)
d = {"k": 1}
d["k"] += 41
print(d)
l = [1, 2]
l[0] *= 5
l[-1] -= 2
print(l)
def idx():
    print("idx")
    return 0
l[idx()] += 1
print(l)
"#,
        "19\n4.75\nabab\n{'k': 42}\n[5, 0]\nidx\n[6, 0]",
    );
    raises("x += 1\n", ExcKind::NameError, "E_NAME");
    raises("x = 'a'\nx += 1\n", ExcKind::TypeError, "E_TYPE");
    raises("d = {}\nd['k'] += 1\n", ExcKind::KeyError, "E_KEY");
    raises("x = 9223372036854775807\nx += 1\n", ExcKind::OverflowError, "E_INT_OVERFLOW");
}

/// GRAMMAR_EBNF §9 #12 (open question): `x += [..]` currently binds a new list.
#[test]
fn list_augmented_assignment_rebinds_a_new_list() {
    check("a = [1]\nb = a\na += [2]\nprint(a, b)\n", "[1, 2] [1]");
    // ... and therefore it is allowed while the old list is being iterated.
    check("a = [1, 2]\nfor x in a:\n    a += [x]\nprint(a)\n", "[1, 2, 1, 2]");
}

#[test]
fn annotations_never_convert_or_check() {
    check("x: int = 'text'\ny: float = 1\nz: list[int] = None\nprint(x, y, z)\n", "text 1 None");
    raises("w: int\nprint(w)\n", ExcKind::NameError, "E_NAME");
    check("def f(a: int, b: str = 'd') -> int:\n    return [a, b]\nprint(f('x'), f(1.5, 2))\n", "['x', 'd'] [1.5, 2]");
}

#[test]
fn loops() {
    check(
        r#"
i = 0
while i < 10:
    i += 1
    if i % 2 == 0:
        continue
    if i > 7:
        break
    print(i)
for c in "aあ👍":
    print(c)
for k in {"x": 1, "y": 2}:
    print(k)
for v in [1, [2], None]:
    print(v)
for i in range(3):
    for j in range(3):
        if j == 1:
            break
        print(i, j)
for k, v in {"a": 1, "b": 2}.items():
    print(k, v)
for i, c in enumerate("ab"):
    print(i, c)
for a, b in zip([1, 2], ["x", "y"]):
    print(a, b)
for n in range(5, 0, -2):
    print(n)
for z in []:
    print("never")
total = 0
for q in range(101):
    total += q
print(total, q)
"#,
        "1\n3\n5\n7\na\nあ\n👍\nx\ny\n1\n[2]\nNone\n0 0\n1 0\n2 0\na 1\nb 2\n0 a\n1 b\n1 x\n2 y\n5\n3\n1\n5050 100",
    );
    exprs_raise(&["[x for x in 5]", "[x for x in None]", "[x for x in 1.5]"], ExcKind::TypeError, "E_TYPE");
    raises("for x in 5:\n    pass\n", ExcKind::TypeError, "E_TYPE");
    raises("for x in range(1, 5, 0):\n    pass\n", ExcKind::ValueError, "E_VALUE");
    raises("for x in range('a'):\n    pass\n", ExcKind::TypeError, "E_TYPE");
}

#[test]
fn range_enumerate_zip_are_lazy_as_for_sources_but_lists_as_values() {
    check(
        r#"
for i in range(10 ** 12):
    if i == 3:
        break
print(i)
for i, v in enumerate(range(10 ** 12)):
    if i == 2:
        break
print(i, v)
for a, b in zip(range(10 ** 12), "ab"):
    print(a, b)
for a, b in zip("ab", range(5, 10 ** 12)):
    print(a, b)
print([x for x in range(10 ** 12) if x < 0 or x == 0][0:1] if False else "skipped")
for i in range(9223372036854775806, 9223372036854775807, 5):
    print(i)
for i in range(9223372036854775800, 9223372036854775807, 4):
    print(i)
for i in range(-9223372036854775807, -9223372036854775807 - 1, -9):
    print(i)
for i, c in enumerate("ab", 10):
    print(i, c)
for row in zip():
    print("never")
for row in zip([1, 2]):
    print(row)
print(range(3), enumerate("a"), zip([1], [2]))
r = range(3)
r.append(9)
print(r)
"#,
        "3\n2 2\n0 a\n1 b\na 5\nb 6\nskipped\n9223372036854775806\n9223372036854775800\n9223372036854775804\n-9223372036854775807\n10 a\n11 b\n[1]\n[2]\n[0, 1, 2] [[0, 'a']] [[1, 2]]\n[0, 1, 2, 9]",
    );
    // As values they are lists: the size is checked before anything is allocated.
    for src in [
        "x = range(10 ** 12)\n",
        "x = list(range(10 ** 12))\n",
        "x = len(range(10 ** 12))\n",
        "x = enumerate(range(10 ** 12))\n",
        "for i in list(range(10 ** 12)):\n    pass\n",
        "for i in reversed(range(10 ** 12)):\n    pass\n",
    ] {
        limit(src, test_limits(), LimitKind::Memory);
    }
    // Lazy iteration runs until the fuel ends, without allocating.
    let small = Limits { fuel_instructions: 200_000, ..Limits::default() };
    limit("for i in range(10 ** 12):\n    pass\n", small.clone(), LimitKind::Fuel);
    limit("x = [0 for i in range(10 ** 12) if False]\n", small.clone(), LimitKind::Fuel);
    limit("for i, j in enumerate(range(10 ** 12)):\n    pass\n", small.clone(), LimitKind::Fuel);
    limit("for i, j in zip(range(10 ** 12), range(10 ** 12)):\n    pass\n", small, LimitKind::Fuel);
    // Overflow of the enumerate counter is an exception, not a panic.
    raises("for i, c in enumerate('abc', 9223372036854775806):\n    pass\n", ExcKind::OverflowError, "E_INT_OVERFLOW");
}

#[test]
fn resizing_a_container_while_iterating_it_is_an_error() {
    let cases = [
        "a = [1, 2]\nfor x in a:\n    a.append(x)\n",
        "a = [1, 2]\nfor x in a:\n    a.pop()\n",
        "a = [1, 2]\nfor x in a:\n    a.clear()\n",
        "a = [1, 2]\nfor x in a:\n    del a[0]\n",
        "a = [1, 2]\nfor x in a:\n    a.insert(0, 5)\n",
        "a = [1, 2]\nfor x in a:\n    a.remove(1)\n",
        "a = [1, 2]\nfor x in a:\n    a.extend([3])\n",
        "a = [1, 2]\nx = [a.append(v) for v in a]\n",
        "a = [1, 2]\nfor i, x in enumerate(a):\n    a.append(x)\n",
        "a = [1, 2]\nfor x, y in zip(a, a):\n    a.append(x)\n",
        "a = [1, 2]\nfor x in a:\n    for y in a:\n        break\n    a.append(1)\n",
        "a = [1, 2]\ndef grow():\n    a.append(1)\nfor x in a:\n    grow()\n",
        "d = {'a': 1}\nfor k in d:\n    d['b'] = 2\n",
        "d = {'a': 1}\nfor k in d:\n    d.pop('a')\n",
        "d = {'a': 1}\nfor k in d:\n    del d[k]\n",
        "d = {'a': 1}\nfor k in d:\n    d.clear()\n",
        "d = {'a': 1}\nfor k in d:\n    d.setdefault('z', 1)\n",
        "d = {'a': 1}\nfor k in d:\n    d.update({'z': 1})\n",
        "d = {'a': 1}\nx = [d.pop(k) for k in d]\n",
    ];
    for src in cases {
        raises(src, ExcKind::ValueError, "E_MUTATED_DURING_ITERATION");
    }
    // Same-size changes are fine, and the marker is released on every exit path.
    check(
        r#"
a = [3, 1, 2]
for x in a:
    a[0] = x
    a.sort()
    a.reverse()
print(a)
d = {"a": 1, "b": 2}
for k in d:
    d[k] = d[k] * 10
    d.update({"a": 0})
    d.setdefault("b", 5)
print(d)
for x in a:
    break
a.append(4)
def first(items):
    for x in items:
        return x
print(first(a))
a.append(5)
try:
    for x in a:
        y = 1 / 0
except ZeroDivisionError:
    a.append(6)
try:
    for x in a:
        a.append(0)
except ValueError as e:
    print(e.code)
a.append(7)
for x in a:
    for y in a:
        pass
a.append(8)
z = [v for v in a if v > 6]
a.append(9)
try:
    w = [1 / 0 for v in a]
except ZeroDivisionError:
    a.append(10)
for x in a.copy():
    a.append(x)
for k in d.keys():
    d[k + "2"] = 1
for x in a[:]:
    a.pop()
print(len(a), d, z)
"#,
        "[2, 1, 1]\n{'a': 0, 'b': 20}\n2\nE_MUTATED_DURING_ITERATION\n0 {'a': 0, 'b': 20, 'a2': 1, 'b2': 1} [7, 8]",
    );
}

#[test]
fn comprehensions() {
    check(
        r#"
print([x * 2 for x in [1, 2, 3]])
print([x for x in range(10) if x % 3 == 0])
print([c.upper() for c in "ab"])
print([k + str(v) for k, v in {"a": 1, "b": 2}.items()])
print([[y for y in range(x)] for x in range(3)])
print([x for x in []])
print([i + j for i, j in zip([1, 2], [10, 20])])
x = "outer"
y = [x for x in range(3)]
print(x, y)
def f(n):
    v = 100
    r = [v + i for i in range(n)]
    return [v, r]
print(f(2))
k = 5
print([k * i for i in range(3)])
print([[x, [x for x in "ab"]] for x in [1]])
"#,
        "[2, 4, 6]\n[0, 3, 6, 9]\n['A', 'B']\n['a1', 'b2']\n[[], [0], [0, 1]]\n[]\n[11, 22]\nouter [0, 1, 2]\n[100, [100, 101]]\n[0, 5, 10]\n[[1, ['a', 'b']]]",
    );
    // The comprehension variable does not leak.
    raises("y = [q for q in range(3)]\nprint(q)\n", ExcKind::NameError, "E_NAME");
    raises("def f():\n    y = [q for q in range(3)]\n    return q\nf()\n", ExcKind::NameError, "E_NAME");
    // ... and is not visible to functions called from the element expression.
    raises("def g():\n    return q\ny = [g() for q in range(3)]\n", ExcKind::NameError, "E_NAME");
}

#[test]
fn scopes() {
    check(
        r#"
count = 0
name = "module"
def read():
    return name
def bump():
    global count
    count += 1
    count = count + 1
def local_only():
    tmp = 5
    return tmp
def make_global():
    global created
    created = "yes"
def branch(flag):
    if flag:
        inner = 1
    for i in range(2):
        last = i
    return [inner, last, i]
bump()
bump()
make_global()
print(read(), count, local_only(), created, branch(True))
if True:
    blockvar = 1
print(blockvar)
"#,
        "module 4 5 yes [1, 1, 1]
1",
    );
    raises("def f():\n    return tmp\ndef g():\n    tmp = 1\n    return f()\ng()\n", ExcKind::NameError, "E_NAME");
    raises("def local_only():\n    tmp = 5\nlocal_only()\nprint(tmp)\n", ExcKind::NameError, "E_NAME");
    raises("def branch(flag):\n    if flag:\n        inner = 1\n    return inner\nbranch(False)\n", ExcKind::NameError, "E_NAME");
    raises("print(undefined_name)\n", ExcKind::NameError, "E_NAME");
    raises("if False:\n    v = 1\nprint(v)\n", ExcKind::NameError, "E_NAME");
}

#[test]
fn functions() {
    check(
        r#"
print(later(2))
def later(x):
    return x * 2
def defaults(a, b=10, c="z", d=None, e=-1.5, f=True):
    return [a, b, c, d, e, f]
print(defaults(1))
print(defaults(1, 2))
print(defaults(1, c="k"))
print(defaults(a=0, f=False, b=5))
print(defaults(1, 2, 3, 4, 5, 6))
def nothing():
    pass
def early(x):
    if x:
        return
    return "late"
print(nothing(), early(1), early(0))
def fib(n):
    if n < 2:
        return n
    return fib(n - 1) + fib(n - 2)
print(fib(15))
def mutate(items, d):
    items.append(1)
    d["k"] = 1
    items = []
    return items
a = []
dd = {}
print(mutate(a, dd), a, dd)
def is_even(n):
    return True if n == 0 else is_odd(n - 1)
def is_odd(n):
    return False if n == 0 else is_even(n - 1)
print(is_even(10), is_odd(7))
def order(a, b):
    return a - b
print(order(b=1, a=10))
"#,
        "4\n[1, 10, 'z', None, -1.5, True]\n[1, 2, 'z', None, -1.5, True]\n[1, 10, 'k', None, -1.5, True]\n[0, 5, 'z', None, -1.5, False]\n[1, 2, 3, 4, 5, 6]\nNone None late\n610\n[] [1] {'k': 1}\nTrue True\n9",
    );
    let binding = [
        "def f(a, b=1):\n    return a\nf()\n",
        "def f(a, b=1):\n    return a\nf(1, 2, 3)\n",
        "def f(a, b=1):\n    return a\nf(1, c=3)\n",
        "def f(a, b=1):\n    return a\nf(1, a=3)\n",
        "def f(a, b=1):\n    return a\nf(b=3)\n",
        "def f():\n    return 1\nf(1)\n",
    ];
    for src in binding {
        raises(src, ExcKind::TypeError, "E_ARG_BINDING");
    }
    // Functions are not values (the static check reports these first; this is the run-time net).
    raises("def f():\n    return 1\nx = f\n", ExcKind::TypeError, "E_TYPE");
    raises("x = len\n", ExcKind::TypeError, "E_TYPE");
    raises("x = 5\nx()\n", ExcKind::TypeError, "E_TYPE");
    raises("nosuch()\n", ExcKind::NameError, "E_NAME");
    raises("x = [1]\nx[0]()\n", ExcKind::TypeError, "E_TYPE");
}

#[test]
fn modules() {
    let helper = r#"
print("helper loading", __name__)
LIMIT = 10
counter = 0
def inc():
    global counter
    counter += 1
    return counter
def scaled(x):
    return x * LIMIT
def name():
    return __name__
"#;
    let other = "import helper\nfrom helper import inc\ndef twice():\n    inc()\n    return helper.inc()\n";
    let main = r#"
import helper
import helper as h
import other
from helper import scaled, LIMIT as L, counter
from helper import (inc as bump, name)
print(__name__, helper.LIMIT, h.LIMIT, L)
print(helper.scaled(2), h.scaled(3), scaled(4))
print(bump(), helper.inc(), other.twice())
print(helper.counter, counter)
print(name(), helper.name())
LIMIT = 99
print(scaled(1))
if __name__ == "__main__":
    print("entry")
"#;
    let r = run_full(main, &[("helper", helper), ("other", other)], test_limits());
    assert_eq!(r.outcome, Outcome::Ok, "{}", r.out);
    assert_eq!(
        r.out,
        "helper loading helper\n__main__ 10 10 10\n20 30 40\n1 2 4\n4 0\nhelper helper\n10\nentry\n"
    );
}

#[test]
fn module_failures() {
    let bad = "print('bad start')\nx = 1 / 0\nprint('unreachable')\n";
    // `import` is top-level only, so an ImportError can never be caught by the importing module:
    // it travels up through every importer.
    let r = run_full("import mid
print('unreachable')
", &[("bad", bad), ("mid", "import bad
")], test_limits());
    assert_eq!(r.out, "bad start
");
    match &r.outcome {
        Outcome::Raise { kind: ExcKind::ImportError, code, message, .. } => {
            assert_eq!(code, "E_IMPORT");
            assert!(message.contains("'mid'") && message.contains("'bad'") && message.contains("ZeroDivisionError"), "{message}");
        }
        other => panic!("unexpected {other:?}"),
    }

    let r = run_full("import bad\n", &[("bad", bad)], test_limits());
    match &r.outcome {
        Outcome::Raise { kind: ExcKind::ImportError, code, trace, .. } => {
            assert_eq!(code, "E_IMPORT");
            let labels: Vec<(String, String, u32)> =
                trace.iter().map(|t| (t.file.clone(), t.function.clone(), t.span.line)).collect();
            assert_eq!(
                labels,
                vec![
                    ("main.carat".to_string(), "<module>".to_string(), 1),
                    ("bad.carat".to_string(), "<module>".to_string(), 2)
                ]
            );
        }
        other => panic!("unexpected {other:?}"),
    }

    let ok = "VALUE = 1\ndef f():\n    return 1\n";
    for (src, kind, code) in [
        ("import missing\n", ExcKind::ImportError, "E_IMPORT"),
        ("from ok import nosuch\n", ExcKind::ImportError, "E_IMPORT"),
        ("from math import nosuch_name\n", ExcKind::ImportError, "E_IMPORT"),
        ("import ok\nprint(ok.NOSUCH)\n", ExcKind::AttributeError, "E_ATTRIBUTE"),
        ("import ok\nok.nosuch()\n", ExcKind::AttributeError, "E_ATTRIBUTE"),
        ("import ok\nok.VALUE()\n", ExcKind::TypeError, "E_TYPE"),
        ("import ok\nx = ok\n", ExcKind::TypeError, "E_TYPE"),
        ("import math\nmath.nosuch_function(1)\n", ExcKind::AttributeError, "E_ATTRIBUTE"),
        ("import math\nx = math.nosuch_constant\n", ExcKind::AttributeError, "E_ATTRIBUTE"),
    ] {
        let r = run_full(src, &[("ok", ok)], test_limits());
        match &r.outcome {
            Outcome::Raise { kind: k, code: c, .. } if *k == kind && c == code => {}
            other => panic!("{src}: expected {kind:?}/{code}, got {other:?}"),
        }
    }
    // Uncatchable stops inside a module are not turned into ImportError.
    let r = run_full(
        "import spin\nprint('after')\n",
        &[("spin", "while True:\n    pass\n")],
        Limits { fuel_instructions: 10_000, ..Limits::default() },
    );
    assert_eq!(r.outcome, Outcome::Limit(LimitKind::Fuel));
    assert_eq!(r.out, "");
    // Circular import (normally rejected statically) is an ImportError, not a hang.
    let r = run_full("import a\nprint('ok')\n", &[("a", "import b\n"), ("b", "import a\n")], test_limits());
    assert!(matches!(&r.outcome, Outcome::Raise { kind: ExcKind::ImportError, .. }), "{:?}", r.outcome);
}

#[test]
fn reserved_namespace_calls_go_to_the_host() {
    check(
        "r = RUNTIME.ARGS(1, 'two', [3], key='v', other=None)\nprint(r)\n",
        "[[1, 'two', [3]], {'key': 'v', 'other': None}, 'main.carat', 1]",
    );
    raises("x = FILE.READ('nope.txt')\n", ExcKind::FileNotFoundError, "E_FILE_NOT_FOUND");
    check("try:\n    FILE.READ('nope.txt')\nexcept FileError as e:\n    print(e.code)\n", "E_FILE_NOT_FOUND");
    raises("RUNTIME.ARGS(1, k=1, k=2)\n", ExcKind::TypeError, "E_ARG_BINDING");
}

fn int_of(v: Option<Value>) -> i64 {
    match v {
        Some(Value::Int(i)) => i,
        _ => panic!("expected an int result"),
    }
}

#[test]
fn repl_snippets_share_the_entry_scope() {
    carat_vm::run_on_big_stack(|| {
        let mut host = TestHost::default();
        {
            let program = program("x = 1\ndef f():\n    return x + 100\n", &[("m", "V = 7\n")]);
            let mut interp = Interp::new(program, &mut host, test_limits());
            assert!(interp.run().is_ok());
            let snip = |src: &str| parse("<repl>", src);
            assert_eq!(int_of(interp.exec_snippet(&snip("x + 1\n")).ok().flatten()), 2);
            assert!(matches!(interp.exec_snippet(&snip("y = f() + 10\n")), Ok(None)));
            assert_eq!(int_of(interp.exec_snippet(&snip("y\n")).ok().flatten()), 111);
            assert!(matches!(interp.exec_snippet(&snip("def g(n):\n    return n * x\n")), Ok(None)));
            assert_eq!(int_of(interp.exec_snippet(&snip("x = 5\ng(3)\n")).ok().flatten()), 15);
            assert!(matches!(interp.exec_snippet(&snip("print('hi')\n")), Ok(Some(Value::None))));
            assert!(matches!(interp.exec_snippet(&snip("")), Ok(None)));
            assert_eq!(int_of(interp.exec_snippet(&snip("import m\nm.V\n")).ok().flatten()), 7);
            // An error leaves the interpreter usable and keeps earlier effects.
            match interp.exec_snippet(&snip("x = 6\n[1][5]\n")) {
                Err(Stop::Raise(e)) => {
                    assert_eq!(e.kind, ExcKind::IndexError);
                    let trace = e.trace.borrow();
                    assert_eq!(trace.len(), 1);
                    assert_eq!((trace[0].function.as_str(), trace[0].span.line), ("<module>", 2));
                }
                _ => panic!("expected IndexError"),
            }
            assert_eq!(int_of(interp.exec_snippet(&snip("x\n")).ok().flatten()), 6);
            match interp.exec_snippet(&snip("def boom():\n    return 1 / 0\nboom()\n")) {
                Err(Stop::Raise(e)) => assert_eq!(e.trace.borrow().len(), 2),
                _ => panic!("expected ZeroDivisionError"),
            }
            // A comprehension that fails must not leave its variable behind.
            assert!(interp.exec_snippet(&snip("[1 / 0 for q in [1]]\n")).is_err());
            assert!(matches!(interp.exec_snippet(&snip("q\n")), Err(Stop::Raise(e)) if e.kind == ExcKind::NameError));
            assert!(interp.meter().fuel_used() > 0);
            interp.meter_mut().cancel.store(false, std::sync::atomic::Ordering::Relaxed);
        }
        assert_eq!(host.out, "hi\n");
    });
}
