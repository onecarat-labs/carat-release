//! csv module: RFC 4180 parsing and generation on strings.
mod stdlib_support;
use stdlib_support::*;

use carat_vm::{LimitKind, Limits, Value};

fn parse(env: &mut Env, text: &str) -> String {
    show(env.call("csv", "parse", vec![s(text)]))
}

#[test]
fn parse_rows_and_line_endings() {
    let mut env = Env::new();
    assert_eq!(parse(&mut env, "a,b\n1,2\n"), "[['a', 'b'], ['1', '2']]");
    assert_eq!(parse(&mut env, "a,b\n1,2"), "[['a', 'b'], ['1', '2']]");
    assert_eq!(parse(&mut env, "a,b\r\n1,2\r\n"), "[['a', 'b'], ['1', '2']]");
    assert_eq!(parse(&mut env, "a,b\r1,2\r"), "[['a', 'b'], ['1', '2']]");
    assert_eq!(parse(&mut env, "a,b\r\n1,2\n3,4\r5,6"), "[['a', 'b'], ['1', '2'], ['3', '4'], ['5', '6']]");
    assert_eq!(parse(&mut env, ""), "[]");
    assert_eq!(parse(&mut env, "a"), "[['a']]");
    // rows may have different lengths; all fields are str
    assert_eq!(parse(&mut env, "a,b,c\n1\n1,2,3,4\n"), "[['a', 'b', 'c'], ['1'], ['1', '2', '3', '4']]");
    assert_eq!(parse(&mut env, "1,2.5,true,\n"), "[['1', '2.5', 'true', '']]");
    // empty fields
    assert_eq!(parse(&mut env, "a,\n"), "[['a', '']]");
    assert_eq!(parse(&mut env, ",\n"), "[['', '']]");
    assert_eq!(parse(&mut env, ",a,,"), "[['', 'a', '', '']]");
    // blank lines are rows without fields; only the final line break is not a row
    assert_eq!(parse(&mut env, "a\n\nb\n"), "[['a'], [], ['b']]");
    assert_eq!(parse(&mut env, "a\n\n"), "[['a'], []]");
    assert_eq!(parse(&mut env, "\n"), "[[]]");
    assert_eq!(parse(&mut env, "\r\n\r\n"), "[[], []]");
    // spaces belong to the field
    assert_eq!(parse(&mut env, " a , b \n"), "[[' a ', ' b ']]");
    assert_eq!(parse(&mut env, "山田,太郎\n日本語,😀\n"), "[['山田', '太郎'], ['日本語', '😀']]");
}

#[test]
fn parse_quoted_fields() {
    let mut env = Env::new();
    assert_eq!(parse(&mut env, "\"a,b\",\"c\"\"d\",\"e\nf\"\n"), "[['a,b', 'c\"d', 'e\\nf']]");
    assert_eq!(parse(&mut env, "\"a\r\nb\",c\r\n"), "[['a\\r\\nb', 'c']]");
    assert_eq!(parse(&mut env, "\"\""), "[['']]");
    assert_eq!(parse(&mut env, "\"\"\n"), "[['']]");
    assert_eq!(parse(&mut env, "\"\",\"\"\n"), "[['', '']]");
    assert_eq!(parse(&mut env, "\"\"\"\"\n"), "[['\"']]");
    assert_eq!(parse(&mut env, "x,\"y\"\n"), "[['x', 'y']]");
    assert_eq!(parse(&mut env, "\"x\",y"), "[['x', 'y']]");
    assert_eq!(parse(&mut env, "\"a\"\n\"b\""), "[['a'], ['b']]");
    assert_eq!(parse(&mut env, "\" a \""), "[[' a ']]");
    // a quote inside an unquoted field is ordinary text
    assert_eq!(parse(&mut env, "a\"b,c\"\n"), "[['a\"b', 'c\"']]");
    assert_eq!(parse(&mut env, " \"a\",b"), "[[' \"a\"', 'b']]");
    // quoted line breaks do not end the row
    assert_eq!(parse(&mut env, "\"1\n2\r3\r\n4\",z\nnext"), "[['1\\n2\\r3\\r\\n4', 'z'], ['next']]");
}

#[test]
fn parse_format_errors() {
    let mut env = Env::new();
    for bad in ["\"abc", "a,\"b\nc", "\"", "a\n\"b,c\n", "\"a\"\"", "x,\"\"\""] {
        let m = raises(env.call("csv", "parse", vec![s(bad)]), "ValueError", "E_CSV_FORMAT");
        assert!(m.contains("not closed"), "{m}");
    }
    for bad in ["\"a\"b", "\"a\" ,b", "\"a\"x\n", "x,\"a\"\"b\"c"] {
        let m = raises(env.call("csv", "parse", vec![s(bad)]), "ValueError", "E_CSV_FORMAT");
        assert!(m.contains("after the closing quote"), "{m}");
    }
    let m = raises(env.call("csv", "parse", vec![s("a\nb\n\"c\"d")]), "ValueError", "E_CSV_FORMAT");
    assert!(m.contains("line 3"), "{m}");
    let m = raises(env.call("csv", "parse", vec![s("a\n\"b\nc\nd")]), "ValueError", "E_CSV_FORMAT");
    assert!(m.contains("line 2"), "{m}");
}

#[test]
fn parse_delimiter() {
    let mut env = Env::new();
    assert_eq!(show(env.call_kw("csv", "parse", vec![s("a;b,c\n\"x;y\";z")], vec![("delimiter", s(";"))])), "[['a', 'b,c'], ['x;y', 'z']]");
    assert_eq!(show(env.call_kw("csv", "parse", vec![s("a\tb\n")], vec![("delimiter", s("\t"))])), "[['a', 'b']]");
    assert_eq!(show(env.call_kw("csv", "parse", vec![s("a、b")], vec![("delimiter", s("、"))])), "[['a', 'b']]");
    assert_eq!(show(env.call_kw("csv", "parse", vec![s("a b")], vec![("delimiter", s(" "))])), "[['a', 'b']]");
    for function in ["parse", "parse_dicts"] {
        for bad in ["", "ab", ",,", "\"", "\n", "\r", "\r\n"] {
            raises(env.call_kw("csv", function, vec![s("a,b")], vec![("delimiter", s(bad))]), "ValueError", "E_VALUE");
        }
        raises(env.call_kw("csv", function, vec![s("a,b")], vec![("delimiter", i(1))]), "TypeError", "E_TYPE");
        raises(env.call_kw("csv", function, vec![s("a,b")], vec![("delimiter", none())]), "TypeError", "E_TYPE");
        raises(env.call("csv", function, vec![s("a,b"), s(";")]), "TypeError", "E_ARG_BINDING");
        raises(env.call("csv", function, vec![]), "TypeError", "E_ARG_BINDING");
        raises(env.call("csv", function, vec![i(1)]), "TypeError", "E_TYPE");
        raises(env.call("csv", function, vec![list(vec![])]), "TypeError", "E_TYPE");
        raises(env.call_kw("csv", function, vec![s("a")], vec![("quotechar", s("'"))]), "TypeError", "E_ARG_BINDING");
    }
}

#[test]
fn parse_byte_order_mark() {
    let mut env = Env::new();
    assert_eq!(parse(&mut env, "\u{feff}name,age\nann,3\n"), "[['name', 'age'], ['ann', '3']]");
    assert_eq!(parse(&mut env, "\u{feff}\"a,b\",c"), "[['a,b', 'c']]");
    assert_eq!(parse(&mut env, "\u{feff}"), "[]");
    // only one, only at the very start
    assert_eq!(parse(&mut env, "\u{feff}\u{feff}a"), "[['\u{feff}a']]");
    assert_eq!(parse(&mut env, "a,\u{feff}b"), "[['a', '\u{feff}b']]");
    assert_eq!(show(env.call("csv", "parse_dicts", vec![s("\u{feff}name\nann\n")])), "[{'name': 'ann'}]");
}

#[test]
fn parse_dicts() {
    let mut env = Env::new();
    let mut pd = |t: &str| show(env.call("csv", "parse_dicts", vec![s(t)]));
    assert_eq!(pd("name,age\nann,3\nbob,41\n"), "[{'name': 'ann', 'age': '3'}, {'name': 'bob', 'age': '41'}]");
    // missing trailing fields become ''
    assert_eq!(pd("name,age,city\nann\nbob,41\n"), "[{'name': 'ann', 'age': '', 'city': ''}, {'name': 'bob', 'age': '41', 'city': ''}]");
    assert_eq!(pd("name,age\n"), "[]");
    assert_eq!(pd("name,age"), "[]");
    assert_eq!(pd(""), "[]");
    assert_eq!(pd("\n\n"), "[]");
    // rows without fields (blank lines) are skipped
    assert_eq!(pd("\nname\n\nann\n\n\nbob\n"), "[{'name': 'ann'}, {'name': 'bob'}]");
    assert_eq!(pd("\"full name\",\"note\"\n\"Yamada, Taro\",\"said \"\"hi\"\"\"\n"), "[{'full name': 'Yamada, Taro', 'note': 'said \"hi\"'}]");
    assert_eq!(pd("a\n\"\"\n"), "[{'a': ''}]");
    assert_eq!(pd("氏名,年齢\r\n山田,30\r\n"), "[{'氏名': '山田', '年齢': '30'}]");
    assert_eq!(show(env.call_kw("csv", "parse_dicts", vec![s("a;b\n1;2")], vec![("delimiter", s(";"))])), "[{'a': '1', 'b': '2'}]");
}

#[test]
fn parse_dicts_errors() {
    let mut env = Env::new();
    for bad in ["a,,c\n1,2,3", ",a\n", "a,\n1,2", "\"\"\nx"] {
        let m = raises(env.call("csv", "parse_dicts", vec![s(bad)]), "ValueError", "E_CSV_FORMAT");
        assert!(m.contains("empty name"), "{m}");
    }
    for bad in ["a,b,a\n1,2,3", "x,x"] {
        let m = raises(env.call("csv", "parse_dicts", vec![s(bad)]), "ValueError", "E_CSV_FORMAT");
        assert!(m.contains("more than once"), "{m}");
    }
    let m = raises(env.call("csv", "parse_dicts", vec![s("a,b\n1,2\n1,2,3\n")]), "ValueError", "E_CSV_FORMAT");
    assert!(m.contains("data row 2 has 3 fields but the header has 2"), "{m}");
    raises(env.call("csv", "parse_dicts", vec![s("a,b\n1,2,\n")]), "ValueError", "E_CSV_FORMAT");
    raises(env.call("csv", "parse_dicts", vec![s("a\n\"x")]), "ValueError", "E_CSV_FORMAT");
}

#[test]
fn format() {
    let mut env = Env::new();
    let rows = list(vec![list(vec![s("a"), i(1), f(2.5), none(), b(true), b(false)]), list(vec![s("x,y"), s("q\"r"), s("l\nm"), s("c\rd"), s(" sp "), s("")])]);
    assert_eq!(text(env.call("csv", "format", vec![rows])), "a,1,2.5,,True,False\n\"x,y\",\"q\"\"r\",\"l\nm\",\"c\rd\", sp ,\n");
    assert_eq!(text(env.call("csv", "format", vec![list(vec![])])), "");
    assert_eq!(text(env.call("csv", "format", vec![list(vec![list(vec![])])])), "\n");
    // a single empty field is quoted so that it is not read back as a blank line
    assert_eq!(text(env.call("csv", "format", vec![list(vec![list(vec![s("")]), list(vec![none()]), list(vec![s(""), s("")])])])), "\"\"\n\"\"\n,\n");
    // str() of other values
    let rows = list(vec![list(vec![f(1.0), f(1e16), i(-5), list(vec![i(1), s("a")]), dict(vec![("k", i(1))])])]);
    assert_eq!(text(env.call("csv", "format", vec![rows])), "1.0,1e+16,-5,\"[1, 'a']\",{'k': 1}\n");
    let rows = || list(vec![list(vec![s("a;b"), s("c,d")]), list(vec![s("山田"), s("😀")])]);
    assert_eq!(text(env.call_kw("csv", "format", vec![rows()], vec![("delimiter", s(";"))])), "\"a;b\";c,d\n山田;😀\n");
    assert_eq!(text(env.call_kw("csv", "format", vec![rows()], vec![("newline", s("\r\n"))])), "a;b,\"c,d\"\r\n山田,😀\r\n");
    assert_eq!(text(env.call_kw("csv", "format", vec![rows()], vec![("newline", s("\r")), ("delimiter", s("\t"))])), "a;b\tc,d\r山田\t😀\r");
    assert_eq!(text(env.call("csv", "format", vec![list(vec![list(vec![s("\u{feff}a"), s("b")])])])), "\"\u{feff}a\",b\n");
}

#[test]
fn format_errors() {
    let mut env = Env::new();
    raises(env.call("csv", "format", vec![s("a,b")]), "TypeError", "E_TYPE");
    raises(env.call("csv", "format", vec![dict(vec![])]), "TypeError", "E_TYPE");
    let m = raises(env.call("csv", "format", vec![list(vec![list(vec![]), s("a")])]), "TypeError", "E_TYPE");
    assert!(m.contains("rows[1]"), "{m}");
    raises(env.call("csv", "format", vec![list(vec![dict(vec![])])]), "TypeError", "E_TYPE");
    raises(env.call("csv", "format", vec![]), "TypeError", "E_ARG_BINDING");
    raises(env.call("csv", "format", vec![list(vec![]), s(",")]), "TypeError", "E_ARG_BINDING");
    for bad in ["", "ab", "\"", "\n", "\r"] {
        raises(env.call_kw("csv", "format", vec![list(vec![])], vec![("delimiter", s(bad))]), "ValueError", "E_VALUE");
    }
    for bad in ["", "x", "\n\n", "\n\r", " "] {
        raises(env.call_kw("csv", "format", vec![list(vec![])], vec![("newline", s(bad))]), "ValueError", "E_VALUE");
    }
    raises(env.call_kw("csv", "format", vec![list(vec![])], vec![("newline", none())]), "TypeError", "E_TYPE");
    raises(env.call_kw("csv", "format", vec![list(vec![])], vec![("delimiter", b(true))]), "TypeError", "E_TYPE");
}

#[test]
fn format_dicts() {
    let mut env = Env::new();
    let rows = || list(vec![dict(vec![("a", i(1)), ("b", s("x"))]), dict(vec![("a", none()), ("b", s("y,z")), ("extra", i(9))])]);
    assert_eq!(text(env.call("csv", "format_dicts", vec![rows(), list(vec![s("b"), s("a")])])), "b,a\nx,1\n\"y,z\",\n");
    assert_eq!(text(env.call_kw("csv", "format_dicts", vec![], vec![("fields", list(vec![s("a")])), ("rows", rows())])), "a\n1\n\"\"\n");
    assert_eq!(
        text(env.call_kw("csv", "format_dicts", vec![rows(), list(vec![s("a"), s("b")])], vec![("delimiter", s(";")), ("newline", s("\r\n"))])),
        "a;b\r\n1;x\r\n;y,z\r\n"
    );
    assert_eq!(text(env.call("csv", "format_dicts", vec![list(vec![]), list(vec![s("氏 名"), s("a,b")])])), "氏 名,\"a,b\"\n");
    assert_eq!(text(env.call("csv", "format_dicts", vec![list(vec![dict(vec![])]), list(vec![])])), "\n\n");

    let m = raises(env.call("csv", "format_dicts", vec![rows(), list(vec![s("a"), s("c")])]), "KeyError", "E_KEY");
    assert!(m.contains("rows[0]") && m.contains("'c'"), "{m}");
    raises(env.call("csv", "format_dicts", vec![rows(), list(vec![s("extra")])]), "KeyError", "E_KEY");
    raises(env.call("csv", "format_dicts", vec![rows(), list(vec![s("a"), i(1)])]), "TypeError", "E_TYPE");
    raises(env.call("csv", "format_dicts", vec![rows(), s("a")]), "TypeError", "E_TYPE");
    raises(env.call("csv", "format_dicts", vec![dict(vec![]), list(vec![s("a")])]), "TypeError", "E_TYPE");
    raises(env.call("csv", "format_dicts", vec![list(vec![list(vec![i(1)])]), list(vec![s("a")])]), "TypeError", "E_TYPE");
    raises(env.call("csv", "format_dicts", vec![rows()]), "TypeError", "E_ARG_BINDING");
    raises(env.call("csv", "format_dicts", vec![rows(), list(vec![s("a")]), s(";")]), "TypeError", "E_ARG_BINDING");
    raises(env.call("csv", "format_dicts", vec![rows(), list(vec![s("a"), s("a")])]), "ValueError", "E_VALUE");
    raises(env.call("csv", "format_dicts", vec![rows(), list(vec![s("")])]), "ValueError", "E_VALUE");
    raises(env.call_kw("csv", "format_dicts", vec![rows(), list(vec![s("a")])], vec![("newline", s("|"))]), "ValueError", "E_VALUE");
}

#[test]
fn round_trips() {
    let mut env = Env::new();
    let rows = || {
        list(vec![
            list(vec![s("id"), s("note"), s("multi")]),
            list(vec![s("1"), s("plain"), s("line1\nline2")]),
            list(vec![s("2"), s("with, comma and \"quotes\""), s("cr\rlf\r\nend")]),
            list(vec![s(""), s(" spaces "), s("")]),
            list(vec![s("")]),
            list(vec![]),
            list(vec![s("\u{feff}bom"), s("日本語")]),
        ])
    };
    let want = show(Ok(rows()));
    for (delimiter, newline) in [(",", "\n"), (";", "\r\n"), ("\t", "\r"), ("|", "\n")] {
        let csv_text = ok(env.call_kw("csv", "format", vec![rows()], vec![("delimiter", s(delimiter)), ("newline", s(newline))]));
        assert_eq!(show(env.call_kw("csv", "parse", vec![csv_text], vec![("delimiter", s(delimiter))])), want, "{delimiter:?} {newline:?}");
    }
    let dicts = || list(vec![dict(vec![("k", s("v,1")), ("n", s("a\"b"))]), dict(vec![("k", s("")), ("n", s("x\ny"))])]);
    let csv_text = ok(env.call("csv", "format_dicts", vec![dicts(), list(vec![s("k"), s("n")])]));
    assert_eq!(show(env.call("csv", "parse_dicts", vec![csv_text])), show(Ok(dicts())));
}

#[test]
fn limits() {
    let mut env = Env::with_limits(Limits { max_list_items: 3, ..Limits::default() });
    ok(env.call("csv", "parse", vec![s("a,b,c\n1\n2\n")]));
    limit(env.call("csv", "parse", vec![s("a,b,c,d\n")]), LimitKind::Memory);
    limit(env.call("csv", "parse", vec![s("1\n2\n3\n4\n")]), LimitKind::Memory);
    limit(env.call("csv", "parse_dicts", vec![s("h\n1\n2\n3\n4\n")]), LimitKind::Memory);
    let mut env = Env::with_limits(Limits { max_str_code_points: 8, ..Limits::default() });
    assert_eq!(text(env.call("csv", "format", vec![list(vec![list(vec![s("abc"), s("def")])])])), "abc,def\n");
    limit(env.call("csv", "format", vec![list(vec![list(vec![s("abc"), s("defg")])])]), LimitKind::Memory);
    limit(env.call("csv", "format_dicts", vec![list(vec![]), list(vec![s("abcd"), s("efgh")])]), LimitKind::Memory);
    let mut env = Env::with_limits(Limits { fuel_instructions: 100, ..Limits::default() });
    limit(env.call("csv", "parse", vec![s(&"a,b\n".repeat(100))]), LimitKind::Fuel);
    let mut env = Env::with_limits(Limits { fuel_instructions: 100, ..Limits::default() });
    let many = list((0..200).map(|n| list(vec![i(n)])).collect());
    limit(env.call("csv", "format", vec![many]), LimitKind::Fuel);
    // a value nested too deeply cannot be converted with str()
    let mut env = Env::new();
    let mut deep = list(vec![]);
    for _ in 0..300 {
        deep = list(vec![deep]);
    }
    raises(env.call("csv", "format", vec![list(vec![list(vec![deep])])]), "ValueError", "E_VALUE_DEPTH");
    // large input
    let big = "field one,\"field, two\",3\n".repeat(20_000);
    match ok(env.call("csv", "parse", vec![s(&big)])) {
        Value::List(rows) => assert_eq!(rows.len(), 20_000),
        _ => panic!("expected a list"),
    }
}
