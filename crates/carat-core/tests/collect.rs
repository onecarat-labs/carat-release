//! `collect_api_calls` and `collect_imports`.

mod common;

use carat_core::ast::{ApiCall, collect_api_calls, collect_imports};
use common::*;

const SAMPLE: &str = r#"import json
import helper as h, math
from path import join, basename as base

設定 = FILE.READ("config.json", encoding="utf-8")


def load(folder: str) -> list:
    out = []
    for name in DIR.LIST(folder, pattern="*.txt", recursive=False):
        if FILE.EXISTS(join(folder, name)):
            out.append(FILE.READ(join(folder, name)))
    return out


def ask(texts: list, model: str = "small") -> list:
    answers = [AI.ASK(f"要約: {FILE.READ(t)}", model=model, max_tokens=100) for t in texts if UI.CONFIRM(t)]
    try:
        SKILL.RUN("notify", {"count": len(answers)})
    except SkillError as e:
        RUNTIME.LOG(f"{e.code}: {WINDOW.TITLE():>10}")
        raise
    finally:
        d = {"k": AI.EMBED(texts[0])}
        d[RUNTIME.ENV("KEY")] = 1
        del d[RUNTIME.ENV("KEY")]
    while UI.ASK("続けますか?") == "y":
        pass
    assert RUNTIME.NOW() > 0, UI.NOTIFY("bad clock")
    return answers if answers else AI.ASK("none")


print(h.run(ask(load("notes"))), math.pi, json.dumps(設定))
RUNTIME.EXIT(
    0,
)
"#;

fn call(namespace: &str, name: &str, positional: usize, keywords: &[&str], line: u32, column: u32) -> (String, String, usize, Vec<String>, u32, u32) {
    (namespace.to_string(), name.to_string(), positional, keywords.iter().map(|k| k.to_string()).collect(), line, column)
}

fn flat(c: &ApiCall) -> (String, String, usize, Vec<String>, u32, u32) {
    (c.namespace.clone(), c.name.clone(), c.positional, c.keywords.clone(), c.span.line, c.span.column)
}

#[test]
fn api_calls_in_source_order_with_argument_shapes() {
    let m = ok(SAMPLE);
    let got: Vec<_> = collect_api_calls(&m).iter().map(flat).collect();
    let expected = vec![
        call("FILE", "READ", 1, &["encoding"], 5, 6),
        call("DIR", "LIST", 1, &["pattern", "recursive"], 10, 17),
        call("FILE", "EXISTS", 1, &[], 11, 12),
        call("FILE", "READ", 1, &[], 12, 24),
        call("AI", "ASK", 1, &["model", "max_tokens"], 17, 16),
        call("FILE", "READ", 1, &[], 17, 30),
        call("UI", "CONFIRM", 1, &[], 17, 93),
        call("SKILL", "RUN", 2, &[], 19, 9),
        call("RUNTIME", "LOG", 1, &[], 21, 9),
        call("WINDOW", "TITLE", 0, &[], 21, 34),
        call("AI", "EMBED", 1, &[], 24, 19),
        call("RUNTIME", "ENV", 1, &[], 25, 11),
        call("RUNTIME", "ENV", 1, &[], 26, 15),
        call("UI", "ASK", 1, &[], 27, 11),
        call("RUNTIME", "NOW", 0, &[], 29, 12),
        call("UI", "NOTIFY", 1, &[], 29, 31),
        call("AI", "ASK", 1, &[], 30, 36),
        call("RUNTIME", "EXIT", 1, &[], 34, 1),
    ];
    assert_eq!(got, expected);
}

#[test]
fn api_call_span_covers_the_whole_call() {
    let m = ok(SAMPLE);
    let calls = collect_api_calls(&m);
    assert_eq!(span_of(calls[0].span), (5, 6, 5, 48));
    let last = calls.last().unwrap();
    assert_eq!(span_of(last.span), (34, 1, 36, 2));
}

#[test]
fn only_reserved_namespaces_count() {
    let m = ok("import math\nx = math.floor(1.5)\ny = s.READ()\nz = file.READ(p)\nw = FILE.READ(p).strip()\nv = FILE.LIST(d)[0]\n");
    let got: Vec<String> = collect_api_calls(&m).iter().map(|c| format!("{}.{}", c.namespace, c.name)).collect();
    assert_eq!(got, ["FILE.READ", "FILE.LIST"]);
}

#[test]
fn nested_api_calls_report_outer_first() {
    let m = ok("AI.ASK(FILE.READ(UI.ASK(\"path?\")), model=RUNTIME.ENV(\"M\"))\n");
    let got: Vec<String> = collect_api_calls(&m).iter().map(|c| format!("{}.{}", c.namespace, c.name)).collect();
    assert_eq!(got, ["AI.ASK", "FILE.READ", "UI.ASK", "RUNTIME.ENV"]);
}

#[test]
fn api_calls_in_every_expression_position() {
    let src = "a = [FILE.A(), {\"k\": FILE.B()}, FILE.C()[FILE.D():FILE.E():FILE.F()], -FILE.G(), not FILE.H(), FILE.I() < FILE.J() < FILE.K(), FILE.L() if FILE.M() else FILE.N(), FILE.O() or FILE.P(), FILE.Q() ** FILE.R()]\nx[FILE.S()], y = FILE.T(), 1\nfor q[FILE.U()] in FILE.V():\n    pass\nx[FILE.W()] += FILE.X()\nraise ValueError(FILE.Y())\n";
    let m = ok(src);
    let got: String = collect_api_calls(&m).iter().map(|c| c.name.clone()).collect();
    // The conditional expression is written body-first: L, M, N.
    assert_eq!(got, "ABCDEFGHIJKLMNOPQRSTUVWXY");
}

#[test]
fn imports_in_source_order() {
    let m = ok(SAMPLE);
    assert_eq!(collect_imports(&m), ["json", "helper", "math", "path"]);
    assert!(collect_imports(&ok("x = 1\n")).is_empty());
    assert_eq!(collect_imports(&ok("from a import b\nimport a\nimport c as d\n")), ["a", "a", "c"]);
}
