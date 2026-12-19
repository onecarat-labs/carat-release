//! Robustness: arbitrary input must produce diagnostics, never a panic or a
//! stack overflow.

mod common;

use carat_core::ast::{collect_api_calls, collect_imports};
use carat_core::parse_source;
use common::*;

fn run_bytes(bytes: &[u8]) -> carat_core::ParseOutcome {
    let out = parse_source("fuzz.carat", bytes);
    check_invariants(&out);
    if let Some(m) = &out.module {
        // Walkers and clones must cope with whatever the parser accepted.
        let _ = collect_api_calls(m);
        let _ = collect_imports(m);
        assert_eq!(&m.clone(), m);
    }
    out
}

/// Runs `f` on a thread with the given stack size and propagates panics.
fn with_stack(bytes: usize, f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new().stack_size(bytes).spawn(f).unwrap().join().unwrap();
}

#[test]
fn empty_file() {
    let out = run_bytes(b"");
    assert!(out.ok());
    assert!(out.module.unwrap().body.is_empty());
}

#[test]
fn only_bom() {
    let out = run_bytes(b"\xEF\xBB\xBF");
    assert!(out.ok());
    assert!(out.module.unwrap().body.is_empty());
}

#[test]
fn second_bom_is_an_error() {
    only("\u{FEFF}\u{FEFF}x = 1\n", "E_SYNTAX", 1, 1);
}

#[test]
fn invalid_utf8_reports_position_of_first_bad_byte() {
    let out = run_bytes(b"x = 1\ny = \"\xFF\"\n");
    assert!(out.module.is_none());
    let got: Vec<_> = out.diagnostics.iter().map(|d| (d.code.as_str(), d.span.line, d.span.column)).collect();
    assert_eq!(got, [("E_SYNTAX", 2, 6)]);
    for bytes in [&b"\xFF"[..], b"\xC3", b"\xEF\xBB\xBF\x80", b"ab\xE3\x81", b"\xED\xA0\x80", b"\xF8\x88\x80\x80\x80"] {
        let out = run_bytes(bytes);
        assert_eq!(out.diagnostics.len(), 1);
        assert_eq!(out.diagnostics[0].code, "E_SYNTAX");
    }
    let out = run_bytes(b"\xEF\xBB\xBFab\xFF");
    assert_eq!((out.diagnostics[0].span.line, out.diagnostics[0].span.column), (1, 3));
}

#[test]
fn lone_cr() {
    only("\r", "E_SYNTAX", 1, 1);
    only("x = 1\ry = 2\r\nz = 3\n", "E_SYNTAX", 1, 6);
    assert_eq!(diags("a\rb\rc"), [("E_SYNTAX".to_string(), 1, 2), ("E_SYNTAX".to_string(), 2, 2)]);
}

#[test]
fn nul_and_control_characters_anywhere() {
    only("x = \"a\0b\"\n", "E_SYNTAX", 1, 7);
    only("# c\0\n", "E_SYNTAX", 1, 4);
    ok("x = \"a\u{1}b\"  # \u{2} control characters are allowed in strings and comments\n");
    for c in 0u8..=0x7F {
        run_bytes(&[c]);
        run_bytes(&[b'x', c, b'y', b'\n']);
        run_bytes(&[b' ', c, b'\n', c]);
    }
}

#[test]
fn every_single_byte_and_byte_pair_prefix() {
    for a in 0u8..=255 {
        run_bytes(&[a]);
        for b in [0u8, b'\n', b'\r', b' ', b'"', b'\'', b'\\', b'(', b'{', b'f', b'0', b'.', 0x80, 0xBF, 0xE3, 0xFF] {
            run_bytes(&[a, b]);
            run_bytes(&[b, a]);
            run_bytes(&[b'f', b'"', a, b, b'"']);
        }
    }
}

fn nesting_error(src: &str) {
    let out = run_bytes(src.as_bytes());
    assert!(out.module.is_none(), "deep nesting must be rejected");
    assert!(
        out.diagnostics.iter().any(|d| d.code == "E_SYNTAX" && d.message_en.contains("too deep")),
        "expected a nesting-depth diagnostic, got {:?}",
        out.diagnostics.iter().take(3).collect::<Vec<_>>()
    );
}

#[test]
fn ten_thousand_nested_brackets_give_a_diagnostic() {
    for (open, close) in [("[", "]"), ("(", ")"), ("{", "}")] {
        nesting_error(&format!("x = {}", open.repeat(10_000)));
        nesting_error(&format!("x = {}1{}\n", open.repeat(10_000), close.repeat(10_000)));
    }
    nesting_error(&format!("x = {}1{}\n", "f(".repeat(10_000), ")".repeat(10_000)));
    nesting_error(&format!("x = {}1{}\n", "a[".repeat(10_000), "]".repeat(10_000)));
    nesting_error(&format!("x = {}1{}\n", "{1: ".repeat(10_000), "}".repeat(10_000)));
    nesting_error(&format!("x: {}int{} = 1\n", "list[".repeat(10_000), "]".repeat(10_000)));
}

#[test]
fn nesting_limit_is_exactly_200() {
    // Each bracket level costs one unit; the statement's own expression is the first.
    let nested = |n: usize| format!("x = {}1{}\n", "[".repeat(n), "]".repeat(n));
    ok(&nested(199));
    let out = parse(&nested(200));
    assert_eq!(out.diagnostics.len(), 1);
    assert_eq!((out.diagnostics[0].code.as_str(), out.diagnostics[0].span.line), ("E_SYNTAX", 1));
    assert_eq!(out.diagnostics[0].span.column, 5 + 200);
    assert_eq!(carat_core::parser::MAX_NESTING_DEPTH, 200);
}

#[test]
fn deep_operator_chains_give_a_diagnostic() {
    nesting_error(&format!("x = {}1\n", "-".repeat(10_000)));
    nesting_error(&format!("x = {}1\n", "not ".repeat(10_000)));
    nesting_error(&format!("x = {}1\n", "2 ** ".repeat(10_000)));
    nesting_error(&format!("x = {}1\n", "a if b else ".repeat(10_000)));
}

#[test]
fn deep_block_nesting_gives_a_diagnostic() {
    let mut src = String::new();
    for i in 0..10_000 {
        src.push_str(&" ".repeat(i));
        src.push_str("if x:\n");
    }
    src.push_str(&" ".repeat(10_000));
    src.push_str("pass\n");
    nesting_error(&src);

    let mut src = String::new();
    for i in 0..150 {
        src.push_str(&" ".repeat(i));
        src.push_str("while x:\n");
    }
    src.push_str(&" ".repeat(150));
    src.push_str("pass\n");
    ok(&src);
}

fn too_long(src: &str) {
    let out = run_bytes(src.as_bytes());
    assert!(out.module.is_none());
    assert!(
        out.diagnostics.iter().any(|d| d.code == "E_SYNTAX" && d.message_en.contains("too long")),
        "expected an expression-height diagnostic, got {:?}",
        out.diagnostics.iter().take(3).collect::<Vec<_>>()
    );
}

#[test]
fn very_long_left_associative_chains_give_a_diagnostic() {
    too_long(&format!("x = 1{}\n", " + 1".repeat(100_000)));
    too_long(&format!("x = 1{}\n", " * 1".repeat(100_000)));
    too_long(&format!("x = a{}\n", " or a".repeat(100_000)));
    too_long(&format!("x = a{}\n", " and a".repeat(100_000)));
    too_long(&format!("x = a{}\n", ".b".repeat(100_000)));
    too_long(&format!("x = a{}\n", "[0]".repeat(100_000)));
    too_long(&format!("x = a{}\n", "()".repeat(100_000)));
    // Chains nested inside brackets add up as well.
    too_long(&format!("x = {}1{}
", "(".repeat(150), format!("{})", " + 1".repeat(10)).repeat(150)));
}

#[test]
fn ordinary_long_expressions_are_accepted() {
    ok(&format!("x = 1{}\n", " + 1".repeat(290)));
    ok(&format!("x = \"a\"{}\n", " \"b\"".repeat(50_000)));
    ok(&format!("x = [{}]\n", "1, ".repeat(50_000)));
    ok(&format!("x = a{}\n", " < a".repeat(50_000)));
    ok(&format!("x = f({})\n", "a, ".repeat(50_000)));
    let mut src = String::from("if a:\n    pass\n");
    for _ in 0..5_000 {
        src.push_str("elif a:\n    pass\n");
    }
    ok(&src);
}

#[test]
fn deepest_accepted_inputs_fit_in_a_small_stack() {
    // Windows main threads have 1 MiB of stack. Parsing and walking the deepest
    // accepted inputs must fit in half of that, unoptimized builds included.
    with_stack(512 * 1024, || {
        let nested = format!("x = {}FILE.READ(p){}\n", "[".repeat(198), "]".repeat(198));
        let m = ok(&nested);
        assert_eq!(collect_api_calls(&m).len(), 1);
        let chain = format!("x = FILE.READ(p){}\n", " + 1".repeat(290));
        let m = ok(&chain);
        assert_eq!(collect_api_calls(&m).len(), 1);
        let mixed = format!("x = {}a{}\n", "-(not (".repeat(45), "))".repeat(45));
        ok(&mixed);
        let mut blocks = String::new();
        for i in 0..190 {
            blocks.push_str(&" ".repeat(i));
            blocks.push_str(if i % 2 == 0 { "if x:\n" } else { "try:\n" });
        }
        blocks.push_str(&" ".repeat(190));
        blocks.push_str("y = [[1]]\n");
        for i in (0..190).rev().filter(|i| i % 2 == 1) {
            blocks.push_str(&" ".repeat(i));
            blocks.push_str("finally:\n");
            blocks.push_str(&" ".repeat(i + 1));
            blocks.push_str("pass\n");
        }
        ok(&blocks);
    });
    // The derived Clone / PartialEq / Debug of the AST recurse with larger
    // frames; they must still fit in a 1 MiB stack.
    with_stack(1024 * 1024, || {
        for src in [
            format!("x = {}FILE.READ(p){}\n", "[".repeat(198), "]".repeat(198)),
            format!("x = FILE.READ(p){}\n", " + 1".repeat(290)),
            format!("x = {}1{}\n", "f(a, k=[".repeat(99), "])".repeat(99)),
        ] {
            let m = ok(&src);
            assert_eq!(m.clone(), m);
            assert!(format!("{m:?}").len() > 1000);
        }
    });
}

#[test]
fn unterminated_constructs_at_end_of_input() {
    for src in [
        "x = \"", "x = '''", "x = f\"{", "x = f\"{a:", "x = f\"{a!", "x = (", "x = [1,", "x = {\"a\":", "def f(", "def f(a",
        "def f():", "if x:", "if x:\n", "if x:\n    ", "try:\n    pass\nexcept", "x = 1 +", "x = \\", "\\", "x = 0x", "x = 1e",
        "x = 1.", "for", "for x", "for x in", "from", "from m", "from m import", "from m import (", "import", "x.", "x[",
        "x[1:", "f(a=", "@", ";", ":", "=", ")", "]", "}", "\"\\", "'\\", "f'{'", "f'}'", "rb", "r", "f", "0", "0_", ".",
        "..", "...", "lambda", "class", "é", "ｘ", "\u{3000}", "\t", " ", "\n", "#", "\u{FEFF}",
    ] {
        run_bytes(src.as_bytes());
    }
}

#[test]
fn every_prefix_and_suffix_of_the_realistic_program() {
    let src = include_str!("fixtures/realistic.carat");
    let bytes = src.as_bytes();
    for i in 0..=bytes.len() {
        run_bytes(&bytes[..i]);
        run_bytes(&bytes[i..]);
    }
}

#[test]
fn every_single_character_deletion_and_replacement_in_a_sample() {
    let src = "def f(a: int = 1, b=\"x\") -> list[str] | None:\n    try:\n        return [f\"{k:>4}{v!r}\" for k, v in d.items() if k not in s]\n    except (KeyError, ValueError) as e:\n        raise\n    finally:\n        x[0], y = y, FILE.READ(p, mode=\"r\")[1:-1:2]\n";
    let chars: Vec<char> = src.chars().collect();
    for i in 0..chars.len() {
        let mut deleted = chars.clone();
        deleted.remove(i);
        run_bytes(deleted.iter().collect::<String>().as_bytes());
        for r in ['(', ')', '"', '\'', '{', '}', ':', '\\', '\n', ' ', '=', '\t', '0', 'f', '\u{3000}', '\r'] {
            let mut replaced = chars.clone();
            replaced[i] = r;
            run_bytes(replaced.iter().collect::<String>().as_bytes());
        }
    }
}

#[test]
fn pseudo_random_token_soup() {
    let vocab: &[&str] = &[
        "x", "y", "FILE", "AI", ".", "READ", "(", ")", "[", "]", "{", "}", ",", ":", "=", "==", "+", "-", "*", "**", "/",
        "//", "%", "<", ">=", "!=", "->", "|", "+=", "if", "else", "elif", "for", "in", "not", "is", "None", "True", "and",
        "or", "def", "return", "try", "except", "finally", "raise", "assert", "del", "import", "from", "as", "global",
        "pass", "break", "continue", "while", "lambda", "class", "with", "yield", "await", "1", "0x1F", "2.5", "1e9",
        "9223372036854775808", "\"s\"", "'t'", "f\"{x}\"", "f\"{x:>3}\"", "f\"{\"", "\"", "'''", "\n", "\n    ", "\n        ",
        "\n\t", " ", "#c", ";", "@", ":=", "&", "~", "...", "\\", "\\\n", "\r", "\0", "（", "”", "ｘ", "変数", "eval", "list",
    ];
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..4000 {
        let len = (next() % 40) as usize;
        let mut src = String::new();
        for _ in 0..len {
            src.push_str(vocab[(next() % vocab.len() as u64) as usize]);
            if next() % 3 != 0 {
                src.push(' ');
            }
        }
        run_bytes(src.as_bytes());
    }
}

#[test]
fn pseudo_random_bytes() {
    let mut state: u64 = 0x1234_5678_9ABC_DEF1;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..3000 {
        let len = (next() % 64) as usize;
        let bytes: Vec<u8> = (0..len).map(|_| (next() >> 24) as u8).collect();
        run_bytes(&bytes);
        let ascii: Vec<u8> = bytes.iter().map(|b| b % 96 + 32).collect();
        run_bytes(&ascii);
    }
}

#[test]
fn huge_flat_input_is_handled() {
    let src = "x = 1\n".repeat(50_000);
    assert_eq!(ok(&src).body.len(), 50_000);
    let out = run_bytes("x = (1, 2)\n".repeat(5_000).as_bytes());
    assert_eq!(out.diagnostics.len(), 5_000);
    run_bytes(&vec![b'('; 200_000]);
    run_bytes(&vec![b')'; 200_000]);
    run_bytes(&vec![b'"'; 200_001]);
    run_bytes(&vec![b'\\'; 100_000]);
    run_bytes(" ".repeat(100_000).as_bytes());
    run_bytes(format!("x = {}\n", "9".repeat(100_000)).as_bytes());
    run_bytes(format!("x = \"{}\n", "{".repeat(100_000)).as_bytes());
    run_bytes(format!("x = f\"{}\"\n", "{".repeat(100_000)).as_bytes());
    run_bytes(format!("x = f\"{}\"\n", "{a:".repeat(50_000)).as_bytes());
    run_bytes(format!("{}x = 1\n", " ".repeat(100_000)).as_bytes());
}

#[test]
fn pathological_inputs_stay_fast() {
    let start = std::time::Instant::now();
    run_bytes(format!("x = {}\n", "“".repeat(200_000)).as_bytes());
    run_bytes(format!("def f({}):\n    pass\n", (0..100_000).map(|i| format!("a{i}, ")).collect::<String>()).as_bytes());
    run_bytes(format!("x = f\"{}\"\n", "{!".repeat(100_000)).as_bytes());
    run_bytes(format!("x = f\"{}\"\n", "{a{".repeat(100_000)).as_bytes());
    run_bytes(format!("x = {}\n", "ｘ x ".repeat(50_000)).as_bytes());
    run_bytes(format!("{}\n", "@ ".repeat(100_000)).as_bytes());
    run_bytes("    x = 1\n  y = 2\n".repeat(30_000).as_bytes());
    run_bytes("if x:\n".repeat(50_000).as_bytes());
    assert!(start.elapsed() < std::time::Duration::from_secs(60), "took {:?}", start.elapsed());
}
