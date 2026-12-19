//! The analyzer must never panic, overflow the stack or loop, and its output
//! must be deterministic.

mod common;

use std::collections::HashMap;

use common::*;

fn empty() -> MapLoader {
    MapLoader(HashMap::new())
}

/// Runs `f` on a thread with a 1 MiB stack (the default of the Windows main thread).
fn on_small_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new().stack_size(1024 * 1024).spawn(f).unwrap().join().unwrap()
}

#[test]
fn degenerate_inputs() {
    for src in [&b""[..], b"\n\n", b"# only a comment", b"\xEF\xBB\xBF", b"\xff\xfe", b"x = (", b"def", b"\0", b"import", b"from x import", b"\tx = 1"] {
        let a = analyze_bytes("main.carat", src, &empty());
        assert_eq!(a.program.is_some(), !a.diagnostics.iter().any(|d| d.is_error()));
    }
    ok("");
    ok("# nothing\n");
}

#[test]
fn syntax_errors_are_passed_through_without_semantic_noise() {
    let a = check("x = (1, 2)\nprint(undefined_name)\n");
    assert_eq!(codes(&a), [("E_UNSUPPORTED_SYNTAX".to_string(), 1)]);
    assert!(a.program.is_none());
}

#[test]
fn deepest_accepted_nesting_on_a_small_stack() {
    on_small_stack(|| {
        // blocks
        let mut src = String::new();
        for depth in 0..150 {
            src.push_str(&" ".repeat(depth));
            src.push_str("if x:\n");
        }
        src.push_str(&" ".repeat(150));
        src.push_str("y = undefined_deep\n");
        let a = analyze_bytes("main.carat", format!("x = 1\n{src}").as_bytes(), &empty());
        assert_eq!(codes(&a), [("E_NAME_UNDEFINED".to_string(), 152)], "{}", describe(&a));

        // brackets, calls, unary operators, long operator chains
        for (open, close, n) in [("[", "]", 150), ("(", ")", 150), ("f(", ")", 150), ("-", "", 150), ("not ", "", 150), ("{\"k\": ", "}", 150), ("len(", ")", 150)] {
            let src = format!("def f(v):\n    return v\n\n\nx = {}1{}\n", open.repeat(n), close.repeat(n));
            let a = analyze_bytes("main.carat", src.as_bytes(), &empty());
            assert!(a.diagnostics.iter().all(|d| d.span.line == 5), "{}", describe(&a));
        }
        let chain = vec!["1"; 280].join(" + ");
        let a = analyze_bytes("main.carat", format!("x = {chain}\n").as_bytes(), &empty());
        assert!(a.diagnostics.is_empty(), "{}", describe(&a));
        let chain = "v".to_string() + &".strip()".repeat(140);
        let a = analyze_bytes("main.carat", format!("v = \"a\"\nx = {chain}\n").as_bytes(), &empty());
        assert!(a.diagnostics.is_empty(), "{}", describe(&a));
        let chain = vec!["9223372036854775807"; 250].join(" * ");
        let a = analyze_bytes("main.carat", format!("x = {chain}\n").as_bytes(), &empty());
        assert_eq!(codes(&a), [("E_CONST_OVERFLOW".to_string(), 1)], "{}", describe(&a));
    });
}

#[test]
fn whatever_the_parser_accepts_at_its_limits_is_analyzed() {
    // Nesting beyond the parser's limits is a syntax error, never a crash.
    on_small_stack(|| {
        for n in [190, 199, 200, 201, 400, 5000] {
            for (open, close) in [("[", "]"), ("(", ")"), ("-", ""), ("f(", ")")] {
                let src = format!("def f(v):\n    return v\n\n\nx = {}1{}\n", open.repeat(n), close.repeat(n));
                let a = analyze_bytes("main.carat", src.as_bytes(), &empty());
                assert_eq!(a.program.is_some(), !a.diagnostics.iter().any(|d| d.is_error()));
            }
        }
        for n in [250, 299, 300, 301, 2000] {
            let src = format!("x = {}\n", vec!["1"; n].join(" + "));
            let a = analyze_bytes("main.carat", src.as_bytes(), &empty());
            assert_eq!(a.program.is_some(), !a.diagnostics.iter().any(|d| d.is_error()));
        }
    });
}

#[test]
fn large_flat_program() {
    let mut src = String::from("total = 0\n");
    for i in 0..5000 {
        src.push_str(&format!("def f{i}(a, b=1):\n    return a + b\n\n\ntotal += f{i}({i})\n"));
    }
    let a = check(&src);
    assert!(a.diagnostics.is_empty());
}

#[test]
fn output_is_deterministic() {
    let src = "import os\nimport helper\nfrom helper import nothing\nprint(aa, bb, cc)\nlen = 1\n\n\ndef f(sum, max):\n    count = helper.zzz + undefined_one\n    return f\n\n\ncount = 0\nx: int = \"a\" + 1\nraise Foo(1, 2)\n";
    let modules = [("helper", "import main_missing\nvalue = undefined_two\n\n\ndef g(a):\n    return g(1, 2)\n")];
    let first = analyze_with(src, &modules);
    assert!(first.diagnostics.len() >= 10, "{}", describe(&first));
    for _ in 0..20 {
        let again = analyze_with(src, &modules);
        assert_eq!(first.diagnostics, again.diagnostics);
    }
}

#[test]
fn malformed_contracts_do_not_panic() {
    let bad = serde_json::json!({"builtins": {"len": 3, "x": {"params": [1, ["a"], [null, "int"]], "kw_only": "no"}}, "methods": [], "pure_modules": {"m": 1}});
    let errors = serde_json::json!({"exceptions": []});
    let a = carat_analyze::analyze(
        "main.carat",
        b"import m\nprint(len(1), m.f(), x(1))\ntry:\n    pass\nexcept ValueError:\n    pass\n",
        &empty(),
        &carat_analyze::Contracts { stdlib: &bad, errors: &errors },
    );
    assert!(!a.diagnostics.is_empty());
    let null = serde_json::Value::Null;
    let a = carat_analyze::analyze("main.carat", b"x = 1\n", &empty(), &carat_analyze::Contracts { stdlib: &null, errors: &null });
    assert!(a.diagnostics.is_empty());
}
