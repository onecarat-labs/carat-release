//! path module: pure string operations.
mod stdlib_support;
use stdlib_support::*;

use carat_vm::{LimitKind, Limits};

fn one(env: &mut Env, function: &str, p: &str) -> String {
    text(env.call("path", function, vec![s(p)]))
}

#[test]
fn join() {
    let mut env = Env::new();
    let mut j = |parts: &[&str]| text(env.call("path", "join", parts.iter().map(|p| s(p)).collect()));
    assert_eq!(j(&["a", "b", "c.txt"]), "a/b/c.txt");
    assert_eq!(j(&["a"]), "a");
    assert_eq!(j(&["a/", "b"]), "a/b");
    assert_eq!(j(&["a\\", "b\\c"]), "a/b/c");
    assert_eq!(j(&["reports\\2026", "01.csv"]), "reports/2026/01.csv");
    assert_eq!(j(&["/root", "x"]), "/root/x");
    assert_eq!(j(&["/", "x"]), "/x");
    assert_eq!(j(&["C:\\data", "x", "y.txt"]), "C:/data/x/y.txt");
    assert_eq!(j(&["C:/", "x"]), "C:/x");
    assert_eq!(j(&["\\\\server\\share", "x"]), "//server/share/x");
    // empty parts are skipped
    assert_eq!(j(&["", "a", "", "b", ""]), "a/b");
    assert_eq!(j(&[""]), "");
    assert_eq!(j(&["", ""]), "");
    // no normalization
    assert_eq!(j(&["a", "..", "b"]), "a/../b");
    assert_eq!(j(&["a//b", "./c/"]), "a//b/./c/");
    assert_eq!(j(&["データ", "報告.txt"]), "データ/報告.txt");
}

#[test]
fn join_errors() {
    let mut env = Env::new();
    for later in ["/b", "\\b", "C:/b", "C:b", "c:\\b", "//server/share", "\\\\server\\share"] {
        let m = raises(env.call("path", "join", vec![s("a"), s(later)]), "ValueError", "E_VALUE");
        assert!(m.contains("absolute"), "{m}");
        raises(env.call("path", "join", vec![s(""), s(later)]), "ValueError", "E_VALUE");
        raises(env.call("path", "join", vec![s("a"), s("b"), s(later)]), "ValueError", "E_VALUE");
    }
    raises(env.call("path", "join", vec![]), "TypeError", "E_ARG_BINDING");
    raises(env.call("path", "join", vec![s("a"), i(1)]), "TypeError", "E_TYPE");
    raises(env.call("path", "join", vec![none()]), "TypeError", "E_TYPE");
    raises(env.call("path", "join", vec![list(vec![s("a"), s("b")])]), "TypeError", "E_TYPE");
    raises(env.call_kw("path", "join", vec![s("a")], vec![("sep", s("/"))]), "TypeError", "E_ARG_BINDING");
}

#[test]
fn basename() {
    let mut env = Env::new();
    for (p, want) in [
        ("reports/2026-01.csv", "2026-01.csv"),
        ("reports\\2026-01.csv", "2026-01.csv"),
        ("a/b/c", "c"),
        ("c", "c"),
        ("a/b/", "b"),
        ("a/b//", "b"),
        ("a\\b\\", "b"),
        ("/", ""),
        ("//", ""),
        ("", ""),
        ("/a", "a"),
        ("C:/dir/file.txt", "file.txt"),
        ("C:\\dir\\file.txt", "file.txt"),
        ("C:file.txt", "file.txt"),
        ("C:", ""),
        ("C:/", ""),
        (".", "."),
        ("..", ".."),
        ("a/..", ".."),
        (".gitignore", ".gitignore"),
        ("//server/share/x.y", "x.y"),
        ("データ/報告 書.txt", "報告 書.txt"),
        ("a:b", "b"),
        ("ab:c/d", "d"),
    ] {
        assert_eq!(one(&mut env, "basename", p), want, "basename({p:?})");
    }
}

#[test]
fn dirname() {
    let mut env = Env::new();
    for (p, want) in [
        ("reports/2026-01.csv", "reports"),
        ("a\\b\\c.txt", "a/b"),
        ("a/b/c", "a/b"),
        ("c.txt", ""),
        ("", ""),
        ("a/b/", "a"),
        ("a//b", "a"),
        ("a/b//", "a"),
        ("/a", "/"),
        ("/a/b", "/a"),
        ("/", "/"),
        ("\\", "/"),
        ("C:/dir/file.txt", "C:/dir"),
        ("C:\\file.txt", "C:/"),
        ("C:/", "C:/"),
        ("C:", "C:"),
        ("C:file.txt", "C:"),
        ("//server/share/x", "//server/share"),
        ("//a", "//"),
        ("./a", "."),
        ("../a", ".."),
        ("データ/報告.txt", "データ"),
    ] {
        assert_eq!(one(&mut env, "dirname", p), want, "dirname({p:?})");
    }
}

#[test]
fn stem_and_extension() {
    let mut env = Env::new();
    for (p, stem, extension) in [
        ("reports/2026-01.csv", "2026-01", ".csv"),
        ("DATA.CSV", "DATA", ".CSV"),
        ("a.tar.gz", "a.tar", ".gz"),
        ("dir.d/file", "file", ""),
        ("dir.d\\file.txt", "file", ".txt"),
        ("file", "file", ""),
        (".gitignore", ".gitignore", ""),
        ("x/.gitignore", ".gitignore", ""),
        (".config.json", ".config", ".json"),
        ("a.", "a", "."),
        ("a..", "a.", "."),
        ("..", "..", ""),
        (".", ".", ""),
        ("...", "...", ""),
        ("..a", "..a", ""),
        ("..a.b", "..a", ".b"),
        ("", "", ""),
        ("/", "", ""),
        ("a/b.txt/", "b", ".txt"),
        ("C:notes.md", "notes", ".md"),
        ("報告.書.txt", "報告.書", ".txt"),
        ("a b.c d", "a b", ".c d"),
    ] {
        assert_eq!(one(&mut env, "stem", p), stem, "stem({p:?})");
        assert_eq!(one(&mut env, "extension", p), extension, "extension({p:?})");
    }
}

#[test]
fn normalize_relative() {
    let mut env = Env::new();
    for (p, want) in [
        ("a/b/c", "a/b/c"),
        ("a\\b\\c", "a/b/c"),
        ("a//b///c", "a/b/c"),
        ("./a/./b/.", "a/b"),
        ("a/b/../c", "a/c"),
        ("a/b/../../c", "c"),
        ("a/..", "."),
        ("a/../", "."),
        ("", "."),
        (".", "."),
        ("./", "."),
        ("a/", "a"),
        ("a/b/", "a/b"),
        ("...", "..."),
        ("a/.../b", "a/.../b"),
        ("a/..b/c", "a/..b/c"),
        ("x/../y/../z", "z"),
        ("データ/../報告.txt", "報告.txt"),
        ("a b/c", "a b/c"),
    ] {
        assert_eq!(one(&mut env, "normalize_relative", p), want, "normalize_relative({p:?})");
    }
    for bad in [
        "/a", "\\a", "/", "//server/share/x", "\\\\server\\share", "C:/a", "C:\\a", "c:a", "C:", "..", "../a", "a/../..", "a/../../b", "./..", "a/b/../../../c",
        "..\\secret",
    ] {
        raises(env.call("path", "normalize_relative", vec![s(bad)]), "ValueError", "E_VALUE");
    }
}

#[test]
fn argument_errors() {
    let mut env = Env::new();
    for function in ["basename", "dirname", "stem", "extension", "normalize_relative"] {
        raises(env.call("path", function, vec![]), "TypeError", "E_ARG_BINDING");
        raises(env.call("path", function, vec![s("a"), s("b")]), "TypeError", "E_ARG_BINDING");
        raises(env.call("path", function, vec![i(1)]), "TypeError", "E_TYPE");
        raises(env.call("path", function, vec![none()]), "TypeError", "E_TYPE");
        raises(env.call_kw("path", function, vec![], vec![("path", s("a"))]), "TypeError", "E_ARG_BINDING");
        ok(env.call_kw("path", function, vec![], vec![("p", s("a"))]));
    }
}

#[test]
fn limits() {
    let mut env = Env::with_limits(Limits { max_str_code_points: 8, ..Limits::default() });
    assert_eq!(text(env.call("path", "join", vec![s("abc"), s("defg")])), "abc/defg");
    limit(env.call("path", "join", vec![s("abc"), s("defgh")]), LimitKind::Memory);
    let mut env = Env::with_limits(Limits { fuel_instructions: 100, ..Limits::default() });
    limit(env.call("path", "basename", vec![s(&"a/".repeat(500))]), LimitKind::Fuel);
    let mut env = Env::with_limits(Limits { fuel_instructions: 100, ..Limits::default() });
    limit(env.call("path", "join", (0..200).map(|_| s("a")).collect()), LimitKind::Fuel);
    // long inputs do not misbehave
    let mut env = Env::new();
    let deep = "a/".repeat(100_000);
    assert_eq!(one(&mut env, "normalize_relative", &deep).len(), 199_999);
    assert_eq!(one(&mut env, "normalize_relative", &format!("{deep}{}", "../".repeat(100_000))), ".");
    raises(env.call("path", "normalize_relative", vec![s(&format!("{deep}{}", "../".repeat(100_001)))]), "ValueError", "E_VALUE");
}
