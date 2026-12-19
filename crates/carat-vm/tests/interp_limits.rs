//! Limits and robustness (acceptance case L04): the evaluator must never crash,
//! hang or overflow the native stack, whatever the program does.
mod common;
use carat_vm::{ExcKind, LimitKind, Limits};
use common::*;

fn small_fuel() -> Limits {
    Limits { fuel_instructions: 100_000, ..Limits::default() }
}

#[test]
fn fuel_stops_endless_programs_and_cannot_be_caught() {
    let r = limit("while True:\n    pass\n", small_fuel(), LimitKind::Fuel);
    assert_eq!(r.fuel_used, 100_000);
    limit("def f():\n    return 1\nwhile True:\n    f()\n", small_fuel(), LimitKind::Fuel);
    limit("x = 0\nwhile True:\n    x = (x + 1) % 7\n", small_fuel(), LimitKind::Fuel);
    let r = limit(
        "try:\n    while True:\n        pass\nexcept Exception:\n    print('caught')\nfinally:\n    print('finally')\n",
        small_fuel(),
        LimitKind::Fuel,
    );
    assert_eq!(r.out, "");
    // Work inside one built-in call is charged in proportion to the data.
    let r = run("a = range(100000)\nb = sorted(a, reverse=True)\nc = a + b\ns = 'x' * 800000\nt = s + s\nu = ','.join(['ab'] * 50000)\n");
    assert_eq!(r.outcome, Outcome::Ok);
    assert!(r.fuel_used > 1_000_000, "bulk work must cost fuel, used {}", r.fuel_used);
    limit("a = range(100000)\nwhile True:\n    b = a + a\n", Limits { fuel_instructions: 3_000_000, ..Limits::default() }, LimitKind::Fuel);
    limit("a = range(1000)\nwhile True:\n    b = 999 in a\n    c = a == a[:]\n", small_fuel(), LimitKind::Fuel);
}

#[test]
fn oversized_values_are_refused_before_allocation() {
    let cases = [
        "x = 'a' * 10 ** 12\n",
        "x = 10 ** 12 * 'a'\n",
        "x = [0] * 10 ** 12\n",
        "x = 'ab' * 2 ** 62\n",
        "x = [1, 2] * 2 ** 62\n",
        "x = 'ab' * 9223372036854775807\n",
        "x = [None] * 9223372036854775807\n",
        "x = list(range(10 ** 12))\n",
        "x = range(10 ** 12)\n",
        "x = range(0, -10 ** 12, -1)\n",
        "x = range(-9223372036854775807 - 1, 9223372036854775807)\n",
        "x = 'x'.zfill(10 ** 12)\n",
        "x = f\"{1:>4000000000}\"\n",
        "x = f\"{1.5:.4000000000f}\"\n",
        "x = '{:4000000000}'.format('a')\n",
        "x = 'abc'.replace('', 'y' * 1000000) * 1000\n",
        "x = ('a' * 60000000) + ('a' * 60000000)\n",
        "x = ['a' * 1000] * 20000000\n",
    ];
    for src in cases {
        let started = std::time::Instant::now();
        limit(src, test_limits(), LimitKind::Memory);
        assert!(started.elapsed().as_secs() < 20, "too slow: {src}");
    }
    // Not catchable, and `finally` does not run.
    let r = limit(
        "try:\n    x = 'a' * 10 ** 12\nexcept Exception:\n    print('caught')\nfinally:\n    print('finally')\n",
        test_limits(),
        LimitKind::Memory,
    );
    assert_eq!(r.out, "");
}

#[test]
fn growth_in_small_steps_hits_the_size_limits() {
    let tight = Limits { max_list_items: 1000, max_dict_items: 100, max_str_code_points: 5000, ..test_limits() };
    let cases = [
        "a = []\nwhile True:\n    a.append(1)\n",
        "a = [0]\nwhile True:\n    a = a + a\n",
        "a = [0]\nwhile True:\n    a.extend(a)\n",
        "a = [0]\nwhile True:\n    a.insert(0, 1)\n",
        "a = [0]\nwhile True:\n    a += [1]\n",
        "a = [0]\nwhile True:\n    a *= 2\n",
        "x = [i for i in range(10 ** 9)]\n",
        "d = {}\ni = 0\nwhile True:\n    d[str(i)] = i\n    i += 1\n",
        "d = {}\ni = 0\nwhile True:\n    d.setdefault(str(i), i)\n    i += 1\n",
        "d = {}\ni = 0\nwhile True:\n    d.update({str(i): i})\n    i += 1\n",
        "s = 'a'\nwhile True:\n    s = s + s\n",
        "s = 'a'\nwhile True:\n    s += 'b'\n",
        "s = 'a'\nwhile True:\n    s = f'{s}{s}'\n",
        "s = 'a'\nwhile True:\n    s = '{}{}'.format(s, s)\n",
        "s = 'a'\nwhile True:\n    s = s.replace('a', 'aa')\n",
        "s = 'a'\nwhile True:\n    s = ','.join([s, s])\n",
        "s = 'a'\nwhile True:\n    s = s.upper() * 2\n",
        "x = ('a,' * 2000).split(',')\n",
        "x = ('a\\n' * 2000).splitlines()\n",
        "x = ('a ' * 2000).split()\n",
        "x = list('a' * 2000)\n",
        "x = sorted('a' * 2000)\n",
        "x = str(range(1000) * 1)\nx = x + x\n",
        "x = repr('a' * 4999) + 'bb'\n",
        "x = enumerate('a' * 2000)\n",
        "x = [0] * 600\ny = x + x\n",
        "x = [0] * 600\ny = zip(x, x) + zip(x, x)\n",
    ];
    for src in cases {
        limit(src, tight.clone(), LimitKind::Memory);
    }
}

#[test]
fn default_size_limits_with_doubling() {
    limit("a = [0]\nwhile True:\n    a = a + a\n", test_limits(), LimitKind::Memory);
    limit("s = 'ab'\nwhile True:\n    s = s + s\n", test_limits(), LimitKind::Memory);
}

#[test]
fn deep_recursion_with_deep_expressions_does_not_overflow_the_native_stack() {
    // Parenthesis nesting close to the parser's limit of 200, at every call level.
    let nested = |levels: usize| {
        let mut expr = String::from("f(n + 1)");
        for _ in 0..levels {
            expr = format!("(1 + {expr})");
        }
        expr
    };
    // The deepest nesting the parser accepts.
    let levels = (1..200)
        .rev()
        .find(|n| carat_core::parse_source("probe.carat", format!("def f(n):\n    try:\n        return {}\n    finally:\n        pass\n", nested(*n)).as_bytes()).ok())
        .expect("some nesting parses");
    assert!(levels >= 90, "parser accepted only {levels} levels");
    let expr = nested(levels);
    let src = format!("def f(n):\n    return {expr}\nf(0)\n");
    raises(&src, ExcKind::RecursionError, "E_RECURSION");
    let r = limit(
        &format!("def f(n):\n    try:\n        return {expr}\n    except RecursionError:\n        return {expr}\nf(0)\n"),
        test_limits(),
        LimitKind::Depth,
    );
    assert_eq!(r.out, "");

    // Long operator chains (expression height close to the parser's limit of 300).
    let chain = format!("{}f(n + 1)", "not ".repeat(190));
    raises(&format!("def f(n):\n    return {chain}\nf(0)\n"), ExcKind::RecursionError, "E_RECURSION");
    let unary = format!("{}f(n + 1)", "- ".repeat(190));
    raises(&format!("def f(n):\n    return {unary}\nf(0)\n"), ExcKind::RecursionError, "E_RECURSION");
    let power = format!("f(n + 1){}", " + 1".repeat(280));
    raises(&format!("def f(n):\n    return {power}\nf(0)\n"), ExcKind::RecursionError, "E_RECURSION");

    // Deeply nested blocks and comprehensions inside the recursion.
    let mut body = String::from("x = [f(n + 1) for i in [[[[f(n + 1)]]] for j in [1]]]\n");
    for depth in (0..60).rev() {
        let pad = "    ".repeat(depth + 1);
        let inner: String = body.lines().map(|l| format!("{pad}    {l}\n")).collect();
        body = match depth % 4 {
            0 => format!("if True:\n{inner}"),
            1 => format!("for q{depth} in [1]:\n{inner}"),
            2 => format!("while True:\n{inner}{pad}    break\n").replace(&format!("{pad}    break\n{pad}    break\n"), &format!("{pad}    break\n")),
            _ => format!("try:\n{inner}finally:\n    pass\n"),
        };
        // Re-indent relative to the enclosing statement on the next round.
        body = body.lines().map(|l| l.strip_prefix(&pad).unwrap_or(l).to_string() + "\n").collect();
    }
    let indented: String = body.lines().map(|l| format!("    {l}\n")).collect();
    let src = format!("def f(n):\n{indented}    return 1\nf(0)\n");
    let r = run(&src);
    assert!(
        matches!(&r.outcome, Outcome::Raise { kind: ExcKind::RecursionError, .. } | Outcome::Limit(LimitKind::Depth)),
        "{:?}",
        r.outcome
    );

    // With the call-depth limits out of the way, the native stack budget itself stops the run.
    let unlimited = Limits {
        recursion_depth_catchable: u32::MAX,
        recursion_depth_hard: u32::MAX,
        fuel_instructions: u64::MAX / 2,
        ..Limits::default()
    };
    let src = format!("def f(n):\n    return {expr}\ntry:\n    f(0)\nexcept Exception:\n    print('never')\n");
    let r = limit(&src, unlimited.clone(), LimitKind::Depth);
    assert_eq!(r.out, "");
    limit("def f(n):\n    return f(n + 1)\nf(0)\n", unlimited.clone(), LimitKind::Depth);
    limit("def a(n):\n    return [b(n) for i in [1]]\ndef b(n):\n    for i in [1]:\n        return a(n)\na(0)\n", unlimited, LimitKind::Depth);
}

#[test]
fn evaluation_on_a_small_thread_stays_within_its_stack() {
    // Without `run_on_big_stack` the interpreter assumes a small stack and stops early
    // instead of overflowing (2 MiB test thread here; 1 MiB main threads exist on Windows).
    let program = program("def f(n):\n    return f(n + 1)\nf(0)\n", &[]);
    let mut host = TestHost::default();
    let limits = Limits { recursion_depth_catchable: u32::MAX, recursion_depth_hard: u32::MAX, ..Limits::default() };
    let mut interp = carat_vm::Interp::new(program, &mut host, limits);
    let outcome = interp.run().map_err(Outcome::from_stop);
    assert_eq!(outcome, Err(Outcome::Limit(LimitKind::Depth)));
}

#[test]
fn cyclic_values_terminate() {
    check(
        r#"
a = []
a.append(a)
print(a)
print(str(a), repr(a), f"{a}", "{}".format(a))
print(a == a, a != a, a in a, a <= a, a.count(a), a.index(a))
b = a.copy()
c = list(a)
print(len(b), len(c), b[0] == a, sorted(a) == a, sorted([a, a])[0] == a)
d = {}
d["self"] = d
print(d)
print(d == d, dict(d)["self"] == d, d.copy()["self"]["self"] == d)
mixed = [1, {"k": []}]
mixed[1]["k"].append(mixed)
print(mixed)
x = [1]
x[0] = x
print(x, len(x))
y = [0, 0]
y[0] = y
y[1] = y
print(y)
a.insert(0, a)
a.extend(a)
print(len(a), a.count(a))
a.remove(a)
print(len(a), max(a, a) == a, min([a]) == a)
a.clear()
print(a)
"#,
        "[[...]]\n[[...]] [[...]] [[...]] [[...]]\nTrue False True True 1 0\n1 1 True True True\n{'self': {...}}\nTrue True True\n[1, {'k': [[...]]}]\n[[...]] 1\n[[...], [...]]\n4 4\n3 True True\n[]",
    );
    // Two distinct but identically shaped cycles cannot be compared: an error, not a hang.
    let two = "a = []\na.append(a)\nb = []\nb.append(b)\n";
    for tail in [
        "print(a == b)\n",
        "print(a != b)\n",
        "print(a < b)\n",
        "print(a in b)\n",
        "print(b.index(a))\n",
        "print(sorted([a, b]))\n",
        "print(max(a, b))\n",
        "x = [a, b]\nx.sort()\n",
        "print([a].count(b))\n",
        "print({'k': a} == {'k': b})\n",
    ] {
        let r = raises(&format!("{two}{tail}"), ExcKind::ValueError, "E_VALUE_DEPTH");
        assert_eq!(r.out, "");
    }
    check(&format!("{two}try:\n    print(a == b)\nexcept ValueError as e:\n    print(e.code)\nprint(a == [1], a == 5, a == [])\n"), "E_VALUE_DEPTH\nFalse False False");
}

#[test]
fn a_million_levels_of_nesting_can_be_built_inspected_and_dropped() {
    let limits = Limits { fuel_instructions: 200_000_000, ..Limits::default() };
    let r = run_limits(
        r#"
x = []
y = []
d = {}
for i in range(1000000):
    x = [x]
    y = [y]
    d = {"k": d}
print("built")
for probe in ["print", "str", "repr", "fstring", "eq", "lt", "in", "sorted", "dicteq", "dictstr"]:
    try:
        if probe == "print":
            print(x)
        if probe == "str":
            s = str(x)
        if probe == "repr":
            s = repr(x)
        if probe == "fstring":
            s = f"{x}"
        if probe == "eq":
            s = x == y
        if probe == "lt":
            s = x < y
        if probe == "in":
            s = x in [y]
        if probe == "sorted":
            s = sorted([x, y])
        if probe == "dicteq":
            s = d == {"k": d["k"].copy()}
        if probe == "dictstr":
            s = str(d)
        print(probe, "finished")
    except ValueError as e:
        print(probe, e.code)
print(x == x, len(x), len(x.copy()), len(list(x)), len(dict(d)))
z = x[0][0][0]
x = None
print("dropped one")
y = None
d = None
z = None
print("dropped all")
"#,
        limits,
    );
    assert_eq!(r.outcome, Outcome::Ok, "{}", r.out);
    assert_eq!(
        r.out,
        "built\nprint E_VALUE_DEPTH\nstr E_VALUE_DEPTH\nrepr E_VALUE_DEPTH\nfstring E_VALUE_DEPTH\neq E_VALUE_DEPTH\nlt E_VALUE_DEPTH\nin E_VALUE_DEPTH\nsorted E_VALUE_DEPTH\ndicteq finished\ndictstr E_VALUE_DEPTH\nTrue 1 1 1 1\ndropped one\ndropped all\n"
    );
    // The same value left alive until the interpreter itself is dropped.
    let r = run_limits("x = []\nfor i in range(1000000):\n    x = [x, {'k': x}]\n", Limits { fuel_instructions: 200_000_000, ..Limits::default() });
    assert_eq!(r.outcome, Outcome::Ok);
    // Nesting at the limit still prints; one level more does not.
    check("x = []\nfor i in range(199):\n    x = [x]\nprint(len(str(x)))\ny = []\nfor i in range(199):\n    y = [y]\nprint(x == y)\n", "400\nTrue");
    raises("x = []\nfor i in range(200):\n    x = [x]\nprint(x)\n", ExcKind::ValueError, "E_VALUE_DEPTH");
}

#[test]
fn aliasing_never_causes_a_double_borrow() {
    check(
        r#"
a = [3, 1, 2]
a.extend(a)
print(a)
a.sort()
print(a)
print(a + a == a * 2, a[:] == a, a.count(a), a.index(3))
d = {"x": 1}
d.update(d)
print(d)
d["d"] = d
d.update(d)
print(len(d), d.setdefault("d", d) == d, d.get("d") == d, d.pop("d") == d, d)
n = [[2], [1]]
n.append(n)
try:
    n.sort()
except TypeError as e:
    print("sort", e.code)
print(len(n))
n.pop()
n.sort()
print(n)
m = [[2, "b"], [1, "a"]]
m[0].append(m)
m.sort(by=0)
print(m[0][1], len(m[1]))
s = [5]
s[0] = s
s.insert(0, s)
s.append(s)
s.reverse()
print(len(s), s.copy() == s, s[0] == s, s == s[0][0])
t = [1, 2, 3]
for v in t:
    t[0] = t
    t.reverse()
    t.sort(by=None, reverse=False) if False else None
print(len(t))
z = zip(t, t)
e = enumerate(t)
print(len(z), len(e), len(t + t), len(t * 3))
k = {"a": [1]}
k["a"].append(k)
k2 = k.copy()
k.update(k2)
k.clear()
print(len(k2["a"]), k)
u = [1, 2]
u2 = [u, u]
u.append(u2)
print(u2 == u2, u == u, u2.index(u), u in u2, [u2] * 2 == [u2, u2])
w = []
w.append(w)
w.extend(w)
w.extend(w)
w.remove(w)
print(len(w), sorted(w, reverse=True) == w, min(w, w) == w)
"#,
        "[3, 1, 2, 3, 1, 2]\n[1, 1, 2, 2, 3, 3]\nTrue True 0 4\n{'x': 1}\n2 True True True {'x': 1}\nsort E_TYPE\n3\n[[1], [2]]\na 3\n3 True True True\n3\n3 3 6 9\n2 {}\nTrue True 0 True True\n3 True True",
    );
}

#[test]
fn extreme_integers_never_panic() {
    check_exprs(&[
        ("[1, 2, 3][::-9223372036854775807 - 1]", "[3]"),
        ("'abc'[9223372036854775807:-9223372036854775807 - 1:-9223372036854775807]", "c"),
        ("'日本語'[-9223372036854775807 - 1::9223372036854775807]", "日"),
        ("'a'.split(',', -9223372036854775807 - 1)", "['a']"),
        ("'a,b'.split(',', 9223372036854775807)", "['a', 'b']"),
        ("'abc'.find('c', 9223372036854775807)", "-1"),
        ("'x'.zfill(-9223372036854775807 - 1)", "x"),
        ("'aaa'.replace('a', 'b', -9223372036854775807 - 1)", "bbb"),
        ("round(5, 9223372036854775807)", "5"),
        ("round(-7.5, -9223372036854775807)", "-0.0"),
        ("range(9223372036854775807, -9223372036854775807 - 1, -9223372036854775807)", "[9223372036854775807, 0, -9223372036854775807]"),
        ("len(range(-5, 5, 9223372036854775807))", "1"),
        ("sum([1.5], 9223372036854775807)", "9.223372036854776e+18"),
        ("abs(-9223372036854775807)", "9223372036854775807"),
        ("-9223372036854775807 - 1 == -9223372036854775808.0", "True"),
        ("9223372036854775807 // -1", "-9223372036854775807"),
        ("(-9223372036854775807 - 1) // 2", "-4611686018427387904"),
        ("(-9223372036854775807 - 1) % 9223372036854775807", "9223372036854775806"),
        ("9223372036854775807 % (-9223372036854775807 - 1)", "-1"),
        ("int(-9223372036854775808.0)", "-9223372036854775808"),
        ("f'{-9223372036854775807 - 1:,}'", "-9,223,372,036,854,775,808"),
        ("f'{-9223372036854775807 - 1:x}'", "-8000000000000000"),
        ("enumerate('a', -9223372036854775807 - 1)", "[[-9223372036854775808, 'a']]"),
        ("[0, 1][-9223372036854775807 - 1:][0]", "0"),
    ]);
    check("a = [1]\na.insert(-9223372036854775807 - 1, 0)\na.insert(9223372036854775807, 2)\nprint(a)\n", "[0, 1, 2]");
    exprs_raise(&["[1].pop(-9223372036854775807 - 1)", "'a'[-9223372036854775807 - 1]"], ExcKind::IndexError, "E_INDEX");
    exprs_raise(
        &["round(9223372036854775807, -19)", "sum([9223372036854775807], 1)", "-9223372036854775807 - 1 - 1", "(-9223372036854775807 - 1) ** 3"],
        ExcKind::OverflowError,
        "E_INT_OVERFLOW",
    );
}

#[test]
fn wall_clock_and_cancellation_stop_the_run() {
    let r = run_limits("while True:\n    pass\n", Limits { wall_clock: std::time::Duration::from_millis(50), ..Limits::default() });
    assert_eq!(r.outcome, Outcome::Limit(LimitKind::Deadline));
    let done = carat_vm::run_on_big_stack(|| {
        let program = program("while True:\n    pass\n", &[]);
        let mut host = TestHost::default();
        let mut interp = carat_vm::Interp::new(program, &mut host, Limits::default());
        let cancel = interp.meter().cancel.clone();
        let setter = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        let outcome = interp.run().map_err(Outcome::from_stop);
        let _ = setter.join();
        outcome
    });
    assert_eq!(done, Err(Outcome::Limit(LimitKind::Deadline)));
}
