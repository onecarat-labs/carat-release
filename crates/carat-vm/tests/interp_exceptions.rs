//! try / except / else / finally, raise, exception values, tracebacks, f-strings.
mod common;
use carat_vm::{ExcKind, LimitKind, Limits};
use common::*;

#[test]
fn try_except_else_finally_order() {
    check(
        r#"
def run(kind):
    try:
        print("body", kind)
        if kind == "value":
            raise ValueError("bad value")
        if kind == "zero":
            x = 1 / 0
        if kind == "key":
            x = {}["k"]
    except ValueError as e:
        print("value handler", e)
    except (ZeroDivisionError, KeyError) as e:
        print("group handler", e.code)
    else:
        print("else")
    finally:
        print("finally")
    print("after")
run("none")
run("value")
run("zero")
run("key")
"#,
        "body none\nelse\nfinally\nafter\nbody value\nvalue handler bad value\nfinally\nafter\nbody zero\ngroup handler E_ZERO_DIVISION\nfinally\nafter\nbody key\ngroup handler E_KEY\nfinally\nafter",
    );
}

#[test]
fn hierarchy_and_handler_order() {
    check(
        r#"
try:
    FILE.READ("x")
except FileError as e:
    print("FileError", e.code)
try:
    FILE.READ("x")
except Exception as e:
    print("Exception", e.code)
try:
    FILE.READ("x")
except FileNotFoundError:
    print("exact")
except FileError:
    print("not reached")
try:
    x = [][0]
except KeyError:
    print("wrong")
except Exception:
    print("first matching handler wins")
except IndexError:
    print("not reached")
try:
    try:
        x = int("x")
    except KeyError:
        print("inner wrong")
    finally:
        print("inner finally")
except ValueError as e:
    print("outer", e.code)
try:
    try:
        x = 1 / 0
    except ZeroDivisionError:
        y = undefined_name
except NameError as e:
    print("raised in handler", e.code)
try:
    try:
        pass
    except Exception:
        print("no")
    else:
        z = [1][3]
except IndexError:
    print("else errors are not caught by sibling handlers")
"#,
        "FileError E_FILE_NOT_FOUND\nException E_FILE_NOT_FOUND\nexact\nfirst matching handler wins\ninner finally\nouter E_VALUE\nraised in handler E_NAME\nelse errors are not caught by sibling handlers",
    );
    // FileError does not catch its siblings or parents.
    raises("try:\n    x = 1 / 0\nexcept FileError:\n    pass\n", ExcKind::ZeroDivisionError, "E_ZERO_DIVISION");
    raises("try:\n    raise FileError('x')\nexcept FileNotFoundError:\n    pass\n", ExcKind::FileError, "E_USER");
}

#[test]
fn raise_forms() {
    let r = raises("raise ValueError('custom message')\n", ExcKind::ValueError, "E_USER");
    assert!(matches!(&r.outcome, Outcome::Raise { message, .. } if message == "custom message"));
    let r = raises("raise KeyError\n", ExcKind::KeyError, "E_USER");
    assert!(matches!(&r.outcome, Outcome::Raise { message, .. } if message.is_empty()));
    raises("raise TimeoutError()\n", ExcKind::TimeoutError, "E_USER");
    raises("e = SkillError('later')\nraise e\n", ExcKind::SkillError, "E_USER");
    // Bare raise keeps kind, code and message.
    let r = raises("try:\n    x = 1 // 0\nexcept Exception:\n    raise\n", ExcKind::ZeroDivisionError, "E_ZERO_DIVISION");
    assert!(matches!(&r.outcome, Outcome::Raise { message, .. } if message.contains("zero")));
    raises("try:\n    x = [1][2]\nexcept IndexError as e:\n    raise e\n", ExcKind::IndexError, "E_INDEX");
    check(
        r#"
def reraiser():
    raise
saved = None
try:
    try:
        raise ValueError("first")
    except ValueError as e:
        saved = e
        reraiser()
except ValueError as e2:
    print("outer got", e2, e2.code)
try:
    raise saved
except Exception as e3:
    print("again", e3.message)
try:
    try:
        raise KeyError("inner")
    except KeyError:
        try:
            raise IndexError("nested")
        except IndexError:
            pass
        raise
except KeyError as e4:
    print("bare raise re-raises the handler's own exception:", e4)
"#,
        "outer got first E_USER\nagain first\nbare raise re-raises the handler's own exception: inner",
    );
    raises("raise 5\n", ExcKind::TypeError, "E_TYPE");
    raises("raise 'text'\n", ExcKind::TypeError, "E_TYPE");
    raises("x = None\nraise x\n", ExcKind::TypeError, "E_TYPE");
    raises("raise ValueError(5)\n", ExcKind::TypeError, "E_TYPE");
    raises("raise ValueError('a', 'b')\n", ExcKind::TypeError, "E_ARG_BINDING");
    raises("raise ValueError(message='a')\n", ExcKind::TypeError, "E_ARG_BINDING");
    // A bare raise with nothing being handled (reachable through a function).
    raises("def f():\n    raise\nf()\n", ExcKind::ValueError, "E_VALUE");
}

#[test]
fn the_as_name_is_unbound_after_the_handler() {
    raises("try:\n    x = 1 / 0\nexcept ZeroDivisionError as e:\n    pass\nprint(e)\n", ExcKind::NameError, "E_NAME");
    raises("e = 'before'\ntry:\n    x = 1 / 0\nexcept ZeroDivisionError as e:\n    pass\nprint(e)\n", ExcKind::NameError, "E_NAME");
    raises(
        "def f():\n    try:\n        x = 1 / 0\n    except ZeroDivisionError as e:\n        pass\n    return e\nf()\n",
        ExcKind::NameError,
        "E_NAME",
    );
    check("try:\n    pass\nexcept Exception as e:\n    pass\ne = 1\nprint(e)\n", "1");
}

#[test]
fn exception_values() {
    check(
        r#"
try:
    raise ValueError("msg here")
except ValueError as e:
    print(e)
    print(str(e), repr(e))
    print(e.code, e.message)
    print(f"{e}|{e.message.upper()}")
    print(isinstance(e.code, str), bool(e))
    keep = e
print(keep.message)
try:
    SKILL.RUN("x")
except SkillError as e:
    print(e.code, e.state, e.execution_id, e.skill_id)
try:
    raise ModelError("m")
except ModelError as e:
    print(e.model, e.job_index)
made = KeyError("made, not raised")
print(made.code, made)
try:
    assert 1 == 2, "numbers differ"
except AssertionError as e:
    print(e.code, e)
try:
    assert [], [1, 2]
except AssertionError as e:
    print(e)
try:
    assert False
except AssertionError as e:
    print(e)
assert True, 1 / 1
assert 1
"#,
        "msg here\nmsg here ValueError('msg here')\nE_USER msg here\nmsg here|MSG HERE\nTrue True\nmsg here\nE_SKILL_UNKNOWN unknown exec-1 None\nNone None\nE_USER made, not raised\nE_ASSERT numbers differ\n[1, 2]\nassertion failed",
    );
    let pre = "try:\n    x = 1 / 0\nexcept Exception as e:\n";
    for (body, kind, code) in [
        ("    print(e.nosuch)\n", ExcKind::AttributeError, "E_ATTRIBUTE"),
        ("    print(e.state)\n", ExcKind::AttributeError, "E_ATTRIBUTE"),
        ("    e.strip()\n", ExcKind::AttributeError, "E_ATTRIBUTE"),
        ("    x = [e]\n", ExcKind::TypeError, "E_TYPE"),
        ("    x = {'k': e}\n", ExcKind::TypeError, "E_TYPE"),
        ("    x = [1]\n    x[0] = e\n", ExcKind::TypeError, "E_TYPE"),
        ("    x = {}\n    x['k'] = e\n", ExcKind::TypeError, "E_TYPE"),
        ("    x = []\n    x.append(e)\n", ExcKind::TypeError, "E_TYPE"),
        ("    x = {}\n    x.setdefault('k', e)\n", ExcKind::TypeError, "E_TYPE"),
        ("    x = [e for i in range(1)]\n", ExcKind::TypeError, "E_TYPE"),
        ("    a, b = e, 1\n", ExcKind::TypeError, "E_TYPE"),
        ("    x = e == e\n", ExcKind::TypeError, "E_TYPE"),
        ("    x = e != None\n", ExcKind::TypeError, "E_TYPE"),
        ("    x = e in [1]\n", ExcKind::TypeError, "E_TYPE"),
        ("    x = e < e\n", ExcKind::TypeError, "E_TYPE"),
        ("    x = e + 'a'\n", ExcKind::TypeError, "E_TYPE"),
        ("    x = len(e)\n", ExcKind::TypeError, "E_TYPE"),
        ("    x = sorted([1], by=e)\n", ExcKind::TypeError, "E_TYPE"),
        ("    x = 'a'.join(e)\n", ExcKind::TypeError, "E_TYPE"),
        ("    x = '{}'.format(e)\n", ExcKind::TypeError, "E_TYPE"),
        ("    x = f'{e:>10}'\n", ExcKind::TypeError, "E_TYPE"),
        ("    x = e[0]\n", ExcKind::TypeError, "E_TYPE"),
        ("    RUNTIME.ARGS(e)\n", ExcKind::TypeError, "E_TYPE"),
        ("    for q in e:\n        pass\n", ExcKind::TypeError, "E_TYPE"),
    ] {
        raises(&format!("{pre}{body}"), kind, code);
    }
    raises(
        "def show(x):\n    return 1\ntry:\n    x = 1 / 0\nexcept Exception as e:\n    show(e)\n",
        ExcKind::TypeError,
        "E_TYPE",
    );
    raises(
        "def show(x=None):\n    return 1\ntry:\n    x = 1 / 0\nexcept Exception as e:\n    show(x=e)\n",
        ExcKind::TypeError,
        "E_TYPE",
    );
    check("try:\n    x = 1 / 0\nexcept Exception as e:\n    print(e is None, e is not None)\n", "False True");
}

#[test]
fn finally_runs_for_return_break_continue() {
    check(
        r#"
def ret():
    try:
        return "from try"
    finally:
        print("finally 1")
def override():
    try:
        return "from try"
    finally:
        return "from finally"
def swallow():
    try:
        x = 1 / 0
    finally:
        return "swallowed"
def loop():
    out = []
    for i in range(4):
        try:
            if i == 1:
                continue
            if i == 3:
                break
            out.append(i)
        finally:
            out.append("f" + str(i))
    return out
def nested():
    try:
        try:
            raise ValueError("deep")
        finally:
            print("inner finally")
    except ValueError as e:
        print("caught", e)
    finally:
        print("outer finally")
print(ret())
print(override())
print(swallow())
print(loop())
nested()
"#,
        "finally 1\nfrom try\nfrom finally\nswallowed\n[0, 'f0', 'f1', 2, 'f2', 'f3']\ninner finally\ncaught deep\nouter finally",
    );
    // An exception raised by `finally` replaces the pending one.
    let r = raises("try:\n    x = 1 / 0\nfinally:\n    y = [][0]\n", ExcKind::IndexError, "E_INDEX");
    assert_eq!(r.out, "");
    let r = raises("try:\n    x = 1 / 0\nfinally:\n    print('cleanup')\n", ExcKind::ZeroDivisionError, "E_ZERO_DIVISION");
    assert_eq!(r.out, "cleanup\n");
}

#[test]
fn exit_runs_finally_but_limits_and_runtime_failures_do_not() {
    let r = run("try:\n    try:\n        RUNTIME.EXIT(3)\n    except Exception:\n        print('caught')\n    finally:\n        print('inner finally')\nfinally:\n    print('outer finally')\nprint('after')\n");
    assert_eq!(r.outcome, Outcome::Exit(3));
    assert_eq!(r.out, "inner finally\nouter finally\n");

    let r = run("def f():\n    try:\n        RUNTIME.EXIT(0)\n    finally:\n        print('f finally')\nf()\n");
    assert_eq!(r.outcome, Outcome::Exit(0));
    assert_eq!(r.out, "f finally\n");

    let wrap = |call: &str| {
        format!("try:\n    try:\n        {call}\n    except Exception:\n        print('caught')\n    finally:\n        print('finally')\nexcept Exception:\n    print('caught outer')\nfinally:\n    print('finally outer')\n")
    };
    let r = run(&wrap("AI.ASK('q')"));
    assert_eq!(r.outcome, Outcome::NotImplemented("AI.ASK".to_string()));
    assert_eq!(r.out, "");
    let r = run(&wrap("UI.MESSAGE('m')"));
    assert_eq!(r.outcome, Outcome::Internal("test internal error".to_string()));
    assert_eq!(r.out, "");

    let small = Limits { fuel_instructions: 5_000, ..Limits::default() };
    let r = limit(&wrap("while True:\n            pass"), small.clone(), LimitKind::Fuel);
    assert_eq!(r.out, "");
    let r = limit(&wrap("x = 'a' * 10 ** 12"), small.clone(), LimitKind::Memory);
    assert_eq!(r.out, "");
    let r = limit(
        "def f():\n    try:\n        return f()\n    except Exception:\n        return f()\n    finally:\n        print('finally')\nf()\n",
        test_limits(),
        LimitKind::Depth,
    );
    assert_eq!(r.out, "");
}

#[test]
fn uncaught_exception_has_a_traceback_innermost_last() {
    let r = raises(
        "def g(d):\n    return 10 / d\ndef f(d):\n    x = 1\n    return g(d) + x\nif True:\n    f(0)\n",
        ExcKind::ZeroDivisionError,
        "E_ZERO_DIVISION",
    );
    let Outcome::Raise { trace, .. } = &r.outcome else { unreachable!() };
    let got: Vec<(&str, &str, u32)> = trace.iter().map(|t| (t.file.as_str(), t.function.as_str(), t.span.line)).collect();
    assert_eq!(got, vec![("main.carat", "<module>", 7), ("main.carat", "f", 5), ("main.carat", "g", 2)]);

    // Frames of other modules carry their own file label; `finally` does not disturb the line.
    let r = run_full(
        "import lib\ndef outer():\n    try:\n        lib.fail('x')\n    finally:\n        y = 1\n        y = 2\nouter()\n",
        &[("lib", "def fail(s):\n\n    return int(s)\n")],
        test_limits(),
    );
    let Outcome::Raise { kind, code, trace, .. } = &r.outcome else { panic!("{:?}", r.outcome) };
    assert_eq!((*kind, code.as_str()), (ExcKind::ValueError, "E_VALUE"));
    let got: Vec<(&str, &str, u32)> = trace.iter().map(|t| (t.file.as_str(), t.function.as_str(), t.span.line)).collect();
    assert_eq!(got, vec![("main.carat", "<module>", 8), ("main.carat", "outer", 4), ("lib.carat", "fail", 3)]);

    // An explicit `raise e` of a stored exception starts a fresh traceback.
    let r = raises(
        "def boom():\n    raise ValueError('v')\nsaved = None\ntry:\n    boom()\nexcept ValueError as e:\n    saved = e\nx = 1\nraise saved\n",
        ExcKind::ValueError,
        "E_USER",
    );
    let Outcome::Raise { trace, .. } = &r.outcome else { unreachable!() };
    assert_eq!(trace.len(), 1);
    assert_eq!(trace[0].span.line, 9);
}

#[test]
fn recursion_error_is_catchable_and_the_hard_limit_is_not() {
    check(
        r#"
depth = 0
def down(n):
    global depth
    depth = n
    return down(n + 1)
try:
    down(1)
except RecursionError as e:
    print(e.code, depth)
# The counter is back to normal afterwards: the same thing happens again.
try:
    down(1)
except RecursionError as e:
    print(e.code, depth)
def ok(n):
    return 0 if n == 0 else 1 + ok(n - 1)
print(ok(990))
"#,
        "E_RECURSION 1000\nE_RECURSION 1000\n990",
    );
    raises("def f(n):\n    return f(n + 1)\nf(0)\n", ExcKind::RecursionError, "E_RECURSION");
    // Catching RecursionError and recursing again reaches the uncatchable hard limit.
    let r = limit(
        "def f(n):\n    try:\n        return f(n + 1)\n    except RecursionError:\n        print('caught at', n)\n        return f(n + 1)\nf(1)\n",
        test_limits(),
        LimitKind::Depth,
    );
    assert_eq!(r.out, "caught at 1000\n");
    let r = limit(
        "def f(n):\n    try:\n        return f(n + 1)\n    except Exception:\n        return f(n + 1)\ntry:\n    f(1)\nexcept Exception:\n    print('never')\n",
        test_limits(),
        LimitKind::Depth,
    );
    assert_eq!(r.out, "");
    // Custom thresholds are honoured.
    let tight = Limits { recursion_depth_catchable: 10, recursion_depth_hard: 20, ..test_limits() };
    let r = run_limits("n = 0\ndef f():\n    global n\n    n += 1\n    f()\ntry:\n    f()\nexcept RecursionError:\n    print(n)\n", tight);
    assert_eq!((r.outcome, r.out.as_str()), (Outcome::Ok, "10\n"));
}

#[test]
fn f_strings_and_format_specs_match_python() {
    check(
        r#"
name = "world"
n = 42
pi = 3.14159
print(f"hello {name}!")
print(f"{n}{n + 1}|{name.upper()}|{[1, 'a']}|{None}|{True}|{1.0}|{{literal}}")
print(f"{pi:.2f}|{'a':>8}|{'a':^7}|{'ab':^7}|{1234567:,}|{42:05d}|{-42:05d}|{42:+d}")
print(f"{0.256:.1%}|{12345.678:e}|{255:x}|{'s':s}|{1234567.891:,.2f}")
print(f"{'a':*<5}|{'a':*^5}|{5:*>4}|{5:<4}|{5:4}|{'x':4}|{5:^5}|{5:^4}")
print(f"{1.5:8.2f}|{1.5:<8.2f}|{-1.5:08.2f}|{1234:08,d}|{1234.5:,}|{3:05.1f}")
print(f"{2.5:.0f}|{3.5:.0f}|{0.125:.2f}|{2.675:.2f}|{1e10:.2e}|{0.00012346:.3e}|{7:.2f}|{1:.1%}")
print(f"{3.14159:.3}|{1234567.0:.3}|{12.0:.3}|{100.0:.3}|{0.0001234:.2}|{0.00001234:.2}")
print(f"{-255:x}|{255:+x}|{255:6x}|{'abcdef':.3}|{True:>6}|{'日本':>4}|{'日本':*^6}")
print(f"{float('inf'):.2f}|{float('nan'):5}|{-float('inf'):+.1f}|{0:+d}|{-0.0:.1f}|{0.5:.0%}|{0.999:.0%}")
print(f"{1e21:.1f}|{12:e}|{'a':05}|{1.0:5}|{2:<05d}|{-3:>5}|{1.5:+}|{1e-7:.2f}|{123456789:,.2f}")
print(f"{0:,}|{999:,}|{1000:,}|{-1234567:,}|{1234.5678:10,.1f}|{12345:010,}|{0.5:e}|{1234567.0:,}")
print(f"{n:>5}|{n * 2:<6}|", end="")
print(f"{'multi'}" f"{'part'}" "plain")
"#,
        "hello world!\n4243|WORLD|[1, 'a']|None|True|1.0|{literal}\n3.14|       a|   a   |  ab   |1,234,567|00042|-0042|+42\n25.6%|1.234568e+04|ff|s|1,234,567.89\na****|**a**|***5|5   |   5|x   |  5  | 5  \n    1.50|1.50    |-0001.50|0,001,234|1,234.5|003.0\n2|4|0.12|2.67|1.00e+10|1.235e-04|7.00|100.0%\n3.14|1.23e+06|12.0|1e+02|0.00012|1.2e-05\n-ff|+ff|    ff|abc|  True|  日本|**日本**\ninf|  nan|-inf|+0|-0.0|50%|100%\n1000000000000000000000.0|1.200000e+01|a0000|  1.0|20000|   -3|+1.5|0.00|123,456,789.00\n0|999|1,000|-1,234,567|   1,234.6|00,012,345|5.000000e-01|1,234,567.0\n   42|84    |multipartplain",
    );
    for expr in [
        "f\"{'a':d}\"",
        "f\"{1:s}\"",
        "f\"{1.5:d}\"",
        "f\"{1.5:x}\"",
        "f\"{1.5:s}\"",
        "f\"{'a':+}\"",
        "f\"{'a':,}\"",
        "f\"{'a':f}\"",
        "f\"{1:.2d}\"",
        "f\"{1:.2}\"",
        "f\"{255:,x}\"",
        "f\"{255:.1x}\"",
        "f\"{True:d}\"",
        "f\"{True:+}\"",
    ] {
        raises(&format!("x = {expr}\n"), ExcKind::ValueError, "E_VALUE");
    }
    for expr in ["f\"{None:>5}\"", "f\"{[1]:5}\"", "f\"{ {'a': 1}:5}\"", "f\"{None:d}\""] {
        raises(&format!("x = {expr}\n"), ExcKind::TypeError, "E_TYPE");
    }
    // Errors inside the embedded expression propagate normally.
    raises("x = f\"{1 / 0}\"\n", ExcKind::ZeroDivisionError, "E_ZERO_DIVISION");
    raises("x = f\"{nosuch}\"\n", ExcKind::NameError, "E_NAME");
}
