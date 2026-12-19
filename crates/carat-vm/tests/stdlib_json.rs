//! json.loads / json.dumps.
mod stdlib_support;
use stdlib_support::*;

use carat_vm::error::ExcValue;
use carat_vm::{ExcKind, LimitKind, Limits, Value};

fn loads(env: &mut Env, text: &str) -> carat_vm::VmResult<Value> {
    env.call("json", "loads", vec![s(text)])
}

fn decode_error(env: &mut Env, text: &str) -> String {
    let message = raises(loads(env, text), "ValueError", "E_JSON_DECODE");
    assert!(message.contains(" at line ") && message.contains(" column "), "no position in: {message}");
    message
}

#[test]
fn loads_values() {
    let mut env = Env::new();
    assert_eq!(
        show(loads(&mut env, r#"{"a": [1, 2.5, "x", true, false, null], "b": {"c": -0}}"#)),
        "{'a': [1, 2.5, 'x', True, False, None], 'b': {'c': 0}}"
    );
    assert_eq!(show(loads(&mut env, " \n\t[ 1 , 2 ]\r\n ")), "[1, 2]");
    assert_eq!(show(loads(&mut env, "[]")), "[]");
    assert_eq!(show(loads(&mut env, "{}")), "{}");
    assert_eq!(show(loads(&mut env, "[ ]")), "[]");
    assert_eq!(show(loads(&mut env, "{ }")), "{}");
    assert_eq!(show(loads(&mut env, "null")), "None");
    assert_eq!(show(loads(&mut env, "true")), "True");
    assert_eq!(show(loads(&mut env, "false")), "False");
    assert_eq!(show(loads(&mut env, "\"\"")), "''");
    assert_eq!(show(loads(&mut env, "[[[]],{\"a\":{}}]")), "[[[]], {'a': {}}]");
}

#[test]
fn loads_numbers() {
    let mut env = Env::new();
    assert_eq!(show(loads(&mut env, "0")), "0");
    assert_eq!(show(loads(&mut env, "-0")), "0");
    assert_eq!(show(loads(&mut env, "-0.0")), "-0.0");
    assert_eq!(show(loads(&mut env, "42")), "42");
    assert_eq!(show(loads(&mut env, "1.0")), "1.0");
    assert_eq!(show(loads(&mut env, "1e2")), "100.0");
    assert_eq!(show(loads(&mut env, "1E+2")), "100.0");
    assert_eq!(show(loads(&mut env, "25e-1")), "2.5");
    assert_eq!(show(loads(&mut env, "0.1")), "0.1");
    assert_eq!(show(loads(&mut env, "1.5e300")), "1.5e+300");
    assert_eq!(show(loads(&mut env, "9223372036854775807")), "9223372036854775807");
    assert_eq!(show(loads(&mut env, "-9223372036854775808")), "-9223372036854775808");
    // an integer token outside 64-bit is an error, not a float
    let m = decode_error(&mut env, "9223372036854775808");
    assert!(m.contains("64-bit"), "{m}");
    decode_error(&mut env, "-9223372036854775809");
    decode_error(&mut env, "[123456789012345678901234567890]");
    // but the same digits as a float token are fine
    assert_eq!(show(loads(&mut env, "9223372036854775808.0")), "9.223372036854776e+18");
    decode_error(&mut env, "1e999");
    decode_error(&mut env, "-1e999");
    for bad in ["01", "-01", "1.", ".5", "+1", "-", "1e", "1e+", "0x10", "1_000", "--1", "1.e3", "-a"] {
        decode_error(&mut env, bad);
    }
    for bad in ["NaN", "Infinity", "-Infinity", "[NaN]", "nan", "inf"] {
        decode_error(&mut env, bad);
    }
}

#[test]
fn loads_strings() {
    let mut env = Env::new();
    assert_eq!(text(loads(&mut env, r#""a\"b\\c\/d\b\f\n\r\t""#)), "a\"b\\c/d\u{8}\u{c}\n\r\t");
    assert_eq!(text(loads(&mut env, r#""\u3042\u00e9\u0041""#)), "あéA");
    assert_eq!(text(loads(&mut env, r#""\ud83d\ude00""#)), "😀");
    assert_eq!(text(loads(&mut env, r#""\uD83D\uDE00""#)), "😀");
    assert_eq!(text(loads(&mut env, "\"日本語 😀 raw\"")), "日本語 😀 raw");
    assert_eq!(text(loads(&mut env, r#""\u0000""#)), "\0");
    assert_eq!(text(loads(&mut env, "\"\u{7f}\"")), "\u{7f}");
    for bad in [r#""\ud83d""#, r#""\ude00""#, r#""\ud83dx""#, r#""\ud83d\u0041""#, r#""\ud83d\ud83d""#, r#""\ude00\ud83d""#] {
        let m = decode_error(&mut env, bad);
        assert!(m.contains("surrogate"), "{m}");
    }
    for bad in [r#""\x41""#, r#""\u12""#, r#""\u12g4""#, r#""\"#, r#""abc"#, "\"a\nb\"", "\"a\tb\"", "\"\u{1}\"", r#""\u+123""#, r#"'a'"#, r#""\'""#] {
        decode_error(&mut env, bad);
    }
}

#[test]
fn loads_objects() {
    let mut env = Env::new();
    // duplicate keys: the last value wins, at the position of the first
    assert_eq!(show(loads(&mut env, r#"{"a":1,"b":2,"a":3}"#)), "{'a': 3, 'b': 2}");
    assert_eq!(show(loads(&mut env, r#"{"":1,"\u3042":2}"#)), "{'': 1, 'あ': 2}");
    for bad in [r#"{"a" 1}"#, r#"{1:2}"#, r#"{"a":1,}"#, r#"{"a"}"#, r#"{"a":}"#, r#"{,}"#, r#"{a:1}"#, r#"{"a":1 "b":2}"#, r#"{"a":1"#, "{", r#"{"a""#, r#"{"a":"#] {
        decode_error(&mut env, bad);
    }
}

#[test]
fn loads_syntax_errors_and_positions() {
    let mut env = Env::new();
    for bad in ["", "   ", "[1,]", "[,1]", "[1 2]", "[1", "[", "]", "tru", "nul", "True", "None", "[1] x", "1 2", "[1]]", "//c\n1", "\u{feff}1"] {
        decode_error(&mut env, bad);
    }
    let m = decode_error(&mut env, "[1,\n  x]");
    assert!(m.contains("line 2 column 3"), "{m}");
    let m = decode_error(&mut env, "");
    assert!(m.contains("line 1 column 1"), "{m}");
    // columns count code points, not bytes
    let m = decode_error(&mut env, "[\"ああ\", x]");
    assert!(m.contains("line 1 column 8"), "{m}");
    let m = decode_error(&mut env, "[1]\n\n  ?");
    assert!(m.contains("line 3 column 3"), "{m}");
    raises(env.call("json", "loads", vec![i(1)]), "TypeError", "E_TYPE");
    raises(env.call("json", "loads", vec![none()]), "TypeError", "E_TYPE");
    raises(env.call("json", "loads", vec![]), "TypeError", "E_ARG_BINDING");
    assert_eq!(show(env.call_kw("json", "loads", vec![], vec![("text", s("1"))])), "1");
}

#[test]
fn loads_depth() {
    let mut env = Env::new();
    let nested = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
    ok(loads(&mut env, &nested(200)));
    let m = decode_error(&mut env, &nested(201));
    assert!(m.contains("deeper than 200"), "{m}");
    // 100000 levels: an error, not a native stack overflow
    decode_error(&mut env, &"[".repeat(100_000));
    decode_error(&mut env, &nested(100_000));
    decode_error(&mut env, &"{\"a\":".repeat(100_000));
    decode_error(&mut env, &"[{\"k\":".repeat(50_000));
    // a raised depth limit is honoured without recursion
    let mut deep = Env::with_limits(Limits { nesting_depth_values: 150_000, ..Limits::default() });
    ok(loads(&mut deep, &nested(100_000)));
}

#[test]
fn loads_limits() {
    let mut env = Env::with_limits(Limits { max_list_items: 3, ..Limits::default() });
    ok(loads(&mut env, "[1,2,3]"));
    limit(loads(&mut env, "[1,2,3,4]"), LimitKind::Memory);
    let mut env = Env::with_limits(Limits { max_dict_items: 2, ..Limits::default() });
    ok(loads(&mut env, r#"{"a":1,"b":2,"a":3}"#));
    limit(loads(&mut env, r#"{"a":1,"b":2,"c":3}"#), LimitKind::Memory);
    let mut env = Env::with_limits(Limits { fuel_instructions: 50, ..Limits::default() });
    limit(loads(&mut env, &format!("[{}1]", "1,".repeat(100))), LimitKind::Fuel);
    let mut env = Env::with_limits(Limits { fuel_instructions: 50, ..Limits::default() });
    limit(loads(&mut env, &" ".repeat(1000)), LimitKind::Fuel);
}

fn dumps(env: &mut Env, v: Value) -> String {
    text(env.call("json", "dumps", vec![v]))
}

#[test]
fn dumps_default_form() {
    let mut env = Env::new();
    let v = dict(vec![("a", list(vec![i(1), f(2.5), s("x"), b(true), b(false), none()])), ("b", dict(vec![("c", i(-7))]))]);
    assert_eq!(dumps(&mut env, v), r#"{"a": [1, 2.5, "x", true, false, null], "b": {"c": -7}}"#);
    assert_eq!(dumps(&mut env, list(vec![])), "[]");
    assert_eq!(dumps(&mut env, dict(vec![])), "{}");
    assert_eq!(dumps(&mut env, list(vec![list(vec![]), dict(vec![])])), "[[], {}]");
    assert_eq!(dumps(&mut env, none()), "null");
    assert_eq!(dumps(&mut env, s("")), "\"\"");
    assert_eq!(dumps(&mut env, i(i64::MIN)), "-9223372036854775808");
}

#[test]
fn dumps_floats() {
    let mut env = Env::new();
    for (x, want) in [
        (1.0, "1.0"),
        (-0.0, "-0.0"),
        (0.1, "0.1"),
        (1e16, "1e+16"),
        (1e-5, "1e-05"),
        (1.5e300, "1.5e+300"),
        (1e15, "1000000000000000.0"),
        (0.1 + 0.2, "0.30000000000000004"),
    ] {
        assert_eq!(dumps(&mut env, f(x)), want);
    }
    for x in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        raises(env.call("json", "dumps", vec![f(x)]), "ValueError", "E_VALUE");
        raises(env.call("json", "dumps", vec![list(vec![i(1), f(x)])]), "ValueError", "E_VALUE");
    }
}

#[test]
fn dumps_strings() {
    let mut env = Env::new();
    assert_eq!(dumps(&mut env, s("a\"b\\c/d\u{8}\u{c}\n\r\t")), r#""a\"b\\c/d\b\f\n\r\t""#);
    assert_eq!(dumps(&mut env, s("\u{0}\u{1}\u{1f}")), r#""\u0000\u0001\u001f""#);
    // ensure_ascii=True escapes everything outside ' '..'~', DEL included, lowercase hex
    assert_eq!(dumps(&mut env, s("あ é😀\u{7f}~")), r#""\u3042 \u00e9\ud83d\ude00\u007f~""#);
    assert_eq!(dumps(&mut env, s("\u{2028}\u{ffff}\u{10000}\u{10ffff}")), r#""\u2028\uffff\ud800\udc00\udbff\udfff""#);
    let raw = text(env.call_kw("json", "dumps", vec![s("あ é😀\u{7f}\u{1}\"\n")], vec![("ensure_ascii", b(false))]));
    assert_eq!(raw, "\"あ é😀\u{7f}\\u0001\\\"\\n\"");
    // keys are escaped the same way
    assert_eq!(dumps(&mut env, dict(vec![("キー\n", i(1))])), r#"{"\u30ad\u30fc\n": 1}"#);
    assert_eq!(
        text(env.call_kw("json", "dumps", vec![dict(vec![("キー", s("値"))])], vec![("ensure_ascii", b(false))])),
        "{\"キー\": \"値\"}"
    );
}

#[test]
fn dumps_indent() {
    let mut env = Env::new();
    let v = || dict(vec![("a", list(vec![i(1), i(2)])), ("b", dict(vec![])), ("c", list(vec![])), ("d", dict(vec![("e", none())]))]);
    assert_eq!(
        text(env.call_kw("json", "dumps", vec![v()], vec![("indent", i(2))])),
        "{\n  \"a\": [\n    1,\n    2\n  ],\n  \"b\": {},\n  \"c\": [],\n  \"d\": {\n    \"e\": null\n  }\n}"
    );
    assert_eq!(text(env.call_kw("json", "dumps", vec![list(vec![i(1), list(vec![i(2)])])], vec![("indent", i(0))])), "[\n1,\n[\n2\n]\n]");
    assert_eq!(text(env.call_kw("json", "dumps", vec![list(vec![i(1), i(2)])], vec![("indent", i(-3))])), "[\n1,\n2\n]");
    assert_eq!(text(env.call_kw("json", "dumps", vec![list(vec![i(1), i(2)])], vec![("indent", none())])), "[1, 2]");
    assert_eq!(text(env.call_kw("json", "dumps", vec![i(5)], vec![("indent", i(4))])), "5");
    assert_eq!(text(env.call_kw("json", "dumps", vec![list(vec![])], vec![("indent", i(4))])), "[]");
    assert_eq!(text(env.call_kw("json", "dumps", vec![list(vec![s("x")])], vec![("indent", i(1))])), "[\n \"x\"\n]");
    raises(env.call_kw("json", "dumps", vec![i(1)], vec![("indent", b(true))]), "TypeError", "E_TYPE");
    raises(env.call_kw("json", "dumps", vec![i(1)], vec![("indent", s("  "))]), "TypeError", "E_TYPE");
    raises(env.call_kw("json", "dumps", vec![i(1)], vec![("indent", f(2.0))]), "TypeError", "E_TYPE");
    raises(env.call_kw("json", "dumps", vec![i(1)], vec![("ensure_ascii", i(1))]), "TypeError", "E_TYPE");
    raises(env.call_kw("json", "dumps", vec![i(1)], vec![("sort_keys", none())]), "TypeError", "E_TYPE");
    raises(env.call_kw("json", "dumps", vec![i(1)], vec![("separators", none())]), "TypeError", "E_ARG_BINDING");
    raises(env.call("json", "dumps", vec![]), "TypeError", "E_ARG_BINDING");
    // a huge indent is refused before anything is allocated
    let r = env.call_kw("json", "dumps", vec![list(vec![i(1)])], vec![("indent", i(i64::MAX))]);
    assert!(matches!(r, Err(carat_vm::Stop::Limit { .. })));
    let mut env = Env::new();
    limit(env.call_kw("json", "dumps", vec![list(vec![i(1)])], vec![("indent", i(100_000_000))]), LimitKind::Memory);
}

#[test]
fn dumps_sort_keys() {
    let mut env = Env::new();
    let v = || dict(vec![("b", i(1)), ("a", dict(vec![("z", i(1)), ("y", i(2))])), ("B", i(3)), ("あ", i(4)), ("", i(5)), ("ab", i(6))]);
    assert_eq!(
        text(env.call_kw("json", "dumps", vec![v()], vec![("sort_keys", b(true))])),
        r#"{"": 5, "B": 3, "a": {"y": 2, "z": 1}, "ab": 6, "b": 1, "\u3042": 4}"#
    );
    assert_eq!(dumps(&mut env, v()), r#"{"b": 1, "a": {"z": 1, "y": 2}, "B": 3, "\u3042": 4, "": 5, "ab": 6}"#);
    assert_eq!(
        text(env.call_kw(
            "json",
            "dumps",
            vec![dict(vec![("b", i(1)), ("a", i(2))])],
            vec![("sort_keys", b(true)), ("indent", i(1)), ("ensure_ascii", b(false))]
        )),
        "{\n \"a\": 2,\n \"b\": 1\n}"
    );
}

fn nested_list(depth: usize) -> Value {
    let mut v = list(vec![]);
    for _ in 1..depth {
        v = list(vec![v]);
    }
    v
}

#[test]
fn dumps_cycles_depth_and_bad_values() {
    let mut env = Env::new();
    // the same list twice is not a cycle
    let shared = list(vec![i(1)]);
    assert_eq!(dumps(&mut env, list(vec![shared.clone(), shared.clone()])), "[[1], [1]]");
    // a list containing itself (leaked on purpose: a cycle is never freed)
    let cyclic = list(vec![i(1)]);
    if let Value::List(l) = &cyclic {
        l.borrow_mut_resize().unwrap().push(cyclic.clone());
    }
    let m = raises(env.call("json", "dumps", vec![cyclic.clone()]), "ValueError", "E_VALUE_DEPTH");
    assert!(m.contains("circular"), "{m}");
    let d = dict(vec![]);
    if let Value::Dict(obj) = &d {
        obj.borrow_mut_resize().unwrap().insert(carat_vm::value::Key::new("self"), list(vec![d.clone()]));
    }
    raises(env.call("json", "dumps", vec![d.clone()]), "ValueError", "E_VALUE_DEPTH");
    raises(env.call_kw("json", "dumps", vec![d], vec![("sort_keys", b(true)), ("indent", i(2))]), "ValueError", "E_VALUE_DEPTH");

    assert_eq!(dumps(&mut env, nested_list(200)), format!("{}{}", "[".repeat(200), "]".repeat(200)));
    let m = raises(env.call("json", "dumps", vec![nested_list(201)]), "ValueError", "E_VALUE_DEPTH");
    assert!(m.contains("deeper than 200"), "{m}");
    raises(env.call("json", "dumps", vec![nested_list(100_000)]), "ValueError", "E_VALUE_DEPTH");
    let mut deep = Env::with_limits(Limits { nesting_depth_values: 20_000, ..Limits::default() });
    assert_eq!(text(deep.call("json", "dumps", vec![nested_list(10_000)])).len(), 20_000);

    let exc = Value::Exc(ExcValue::new(ExcKind::ValueError, "E_USER", "boom"));
    let m = raises(env.call("json", "dumps", vec![exc]), "TypeError", "E_TYPE");
    assert!(m.contains("ValueError"), "{m}");
}

#[test]
fn dumps_limits() {
    let mut env = Env::with_limits(Limits { max_str_code_points: 10, ..Limits::default() });
    assert_eq!(dumps(&mut env, list(vec![i(1), i(2), i(3)])), "[1, 2, 3]");
    limit(env.call("json", "dumps", vec![list(vec![i(1), i(2), i(3), i(4)])]), LimitKind::Memory);
    limit(env.call("json", "dumps", vec![s("0123456789")]), LimitKind::Memory);
    // "\u3042\u3042" with quotes is 14 code points; unescaped the same text is 4
    limit(env.call("json", "dumps", vec![s("ああ")]), LimitKind::Memory);
    assert_eq!(text(env.call_kw("json", "dumps", vec![s("あいうえおかきく")], vec![("ensure_ascii", b(false))])), "\"あいうえおかきく\"");
    let mut env = Env::with_limits(Limits { fuel_instructions: 100, ..Limits::default() });
    limit(env.call("json", "dumps", vec![list((0..1000).map(i).collect())]), LimitKind::Fuel);
}

#[test]
fn round_trip() {
    let mut env = Env::new();
    let source = r#"{"name": "\u5c71\u7530 \ud83d\ude00", "n": [1, -2, 3.5, 1e-07, 1e+22], "ok": true, "none": null, "nested": {"": [[], {}]}}"#;
    let value = ok(loads(&mut env, source));
    assert_eq!(dumps(&mut env, value.clone()), source);
    let pretty = text(env.call_kw("json", "dumps", vec![value.clone()], vec![("indent", i(3)), ("ensure_ascii", b(false)), ("sort_keys", b(true))]));
    let again = ok(loads(&mut env, &pretty));
    assert_eq!(
        text(env.call_kw("json", "dumps", vec![again], vec![("sort_keys", b(true))])),
        text(env.call_kw("json", "dumps", vec![value], vec![("sort_keys", b(true))]))
    );
}
