//! Accept cases: every production of `docs/GRAMMAR_EBNF.md` with its AST shape.

mod common;

use carat_core::ast::*;
use common::*;

fn stmt(src: &str) -> StmtKind {
    let m = ok(src);
    assert_eq!(m.body.len(), 1, "expected one statement in {src:?}");
    m.body.into_iter().next().unwrap().kind
}

// ----- §1 source and lexical structure ----------------------------------

#[test]
fn empty_and_blank_sources() {
    assert!(ok("").body.is_empty());
    assert!(ok("\n\n").body.is_empty());
    assert!(ok("# only a comment").body.is_empty());
    assert!(ok("   \n\t\n  # indented comment\n").body.is_empty());
}

#[test]
fn bom_is_ignored_and_does_not_shift_columns() {
    let m = ok("\u{FEFF}x = 1\n");
    assert_eq!(span_of(m.body[0].span), (1, 1, 1, 6));
}

#[test]
fn crlf_and_mixed_line_endings() {
    let m = ok("x = 1\r\nif x:\r\n    y = 2\nz = 3\r\n");
    assert_eq!(m.body.len(), 3);
    assert_eq!(span_of(m.body[2].span), (4, 1, 4, 6));
}

#[test]
fn final_newline_is_optional() {
    assert_eq!(ok("x = 1").body.len(), 1);
    assert_eq!(ok("if x:\n    y = 1").body.len(), 1);
}

#[test]
fn comments_and_blank_lines_inside_blocks() {
    let m = ok("if a:\n    x = 1\n\n  # odd comment indent\n    y = 2  # trailing\n# end\nz = 3\n");
    assert_eq!(m.body.len(), 2);
    let StmtKind::If { branches, .. } = &m.body[0].kind else { panic!() };
    assert_eq!(branches[0].1.len(), 2);
}

#[test]
fn hash_inside_string_is_not_a_comment() {
    assert_eq!(string("\"a # b\""), "a # b");
}

#[test]
fn implicit_line_joining_in_brackets() {
    assert_eq!(expr("f(\n    1,\n        2,\n)"), "(call f 1 2)");
    assert_eq!(expr("[\n1,\n  2\n]"), "[1 2]");
    assert_eq!(expr("{\n\"a\":\n1\n}"), "{\"a\":1}");
    assert_eq!(expr("(1 +\n 2)"), "(+ 1 2)");
}

#[test]
fn any_consistent_indent_width() {
    let m = ok("if a:\n  if b:\n         x = 1\n  y = 2\n");
    let StmtKind::If { branches, .. } = &m.body[0].kind else { panic!() };
    assert_eq!(branches[0].1.len(), 2);
}

#[test]
fn japanese_identifiers_are_nfkc_normalized() {
    let StmtKind::Assign { targets, value } = stmt("合計 = 値１ + ｶﾅ\n") else { panic!() };
    assert_eq!(assign_target(&targets[0]), "合計");
    assert_eq!(sexp(&value), "(+ 値1 カナ)");
}

#[test]
fn same_spelling_repeated_is_not_a_collision() {
    ok("ｘ = 1\nｘ = ｘ + 1\n");
}

#[test]
fn columns_count_code_points() {
    let StmtKind::Assign { value, .. } = stmt("あ = \"日本語\" + い\n") else { panic!() };
    assert_eq!(span_of(value.span), (1, 5, 1, 14));
}

#[test]
fn integer_literals() {
    assert_eq!(expr("0"), "0");
    assert_eq!(expr("00"), "0");
    assert_eq!(expr("0_0"), "0");
    assert_eq!(expr("1_000_000"), "1000000");
    assert_eq!(expr("0xFF"), "255");
    assert_eq!(expr("0X_a_b"), "171");
    assert_eq!(expr("9223372036854775807"), "9223372036854775807");
    assert_eq!(expr("0x7FFFFFFFFFFFFFFF"), "9223372036854775807");
}

#[test]
fn i64_min_is_accepted_with_unary_minus() {
    assert_eq!(expr_node("-9223372036854775808").kind, ExprKind::Int(i64::MIN));
    assert_eq!(expr("x - -9223372036854775808"), "(- x -9223372036854775808)");
    assert_eq!(expr("-0x8000000000000000"), "-9223372036854775808");
}

#[test]
fn float_literals() {
    assert_eq!(expr("1.5"), "1.5");
    assert_eq!(expr("1."), "1.0");
    assert_eq!(expr(".5"), "0.5");
    assert_eq!(expr("1e3"), "1000.0");
    assert_eq!(expr("1E-3"), "0.001");
    assert_eq!(expr("1.5e+2"), "150.0");
    assert_eq!(expr("1_0.2_5"), "10.25");
    assert_eq!(expr("012.5"), "12.5");
    assert_eq!(expr("0e0"), "0.0");
}

#[test]
fn string_quotes_and_prefixes() {
    assert_eq!(string("'a\"b'"), "a\"b");
    assert_eq!(string("\"a'b\""), "a'b");
    assert_eq!(string("''"), "");
    assert_eq!(string("r\"a\\nb\""), "a\\nb");
    assert_eq!(string("R'\\q\\''"), "\\q\\'");
    assert_eq!(string("'''a\n\"b\"\n'c' '''"), "a\n\"b\"\n'c' ");
    assert_eq!(string("\"\"\"x\"\"y\"\"\""), "x\"\"y");
}

#[test]
fn all_escapes() {
    assert_eq!(string(r#""\\ \' \" \n \r \t \0 \x41 \u3042 \U0001F600""#), "\\ ' \" \n \r \t \0 A あ \u{1F600}");
    assert_eq!(string("'''a\\\nb'''"), "ab");
    assert_eq!(string("\"\\xff\""), "\u{ff}");
}

#[test]
fn triple_quoted_string_spans_lines_with_crlf_normalized() {
    let StmtKind::Assign { value, .. } = stmt("x = \"\"\"a\r\nb\"\"\"\n") else { panic!() };
    assert_eq!(value.kind, ExprKind::Str("a\nb".to_string()));
    assert_eq!(span_of(value.span), (1, 5, 2, 5));
}

#[test]
fn adjacent_strings_concatenate() {
    assert_eq!(string("\"a\" 'b' r\"\\c\""), "ab\\c");
    assert_eq!(string("(\"long \"\n \"text\")"), "long text");
    assert_eq!(expr("\"a\" f\"{x}\" \"b\" \"c\""), "(f \"a\" {x} \"bc\")");
}

#[test]
fn docstring_statement() {
    let m = ok("def f():\n    \"\"\"doc\"\"\"\n    return 1\n");
    let StmtKind::FuncDef(d) = &m.body[0].kind else { panic!() };
    assert!(matches!(&d.body[0].kind, StmtKind::Expr(e) if e.kind == ExprKind::Str("doc".into())));
}

#[test]
fn fstrings() {
    assert_eq!(expr("f\"\""), "(f)");
    assert_eq!(expr("f\"plain\""), "(f \"plain\")");
    assert_eq!(expr("f\"a{x}b{{c}}\""), "(f \"a\" {x} \"b{c}\")");
    assert_eq!(expr("f\"{x:.2f}\""), "(f {x:.2f})");
    assert_eq!(expr("f\"{n:>8}\""), "(f {n:>8})");
    assert_eq!(expr("f\"{n:,}\""), "(f {n:,})");
    assert_eq!(expr("f\"{n:05d}\""), "(f {n:05d})");
    assert_eq!(expr("f\"{r:.1%}\""), "(f {r:.1%})");
    assert_eq!(expr("f\"{x:*^+012,.3e}\""), "(f {x:*^+012,.3e})");
    assert_eq!(expr("f\"{x:}\""), "(f {x:})");
    assert_eq!(expr("f\"{s:s}{n:x}{n:<5}{n:-d}\""), "(f {s:s} {n:x} {n:<5} {n:-d})");
    assert_eq!(expr("f\"{ a + b :>10}!\""), "(f {(+ a b):>10} \"!\")");
    assert_eq!(expr("f\"{d['k']}\""), "(f {(idx d \"k\")})");
    assert_eq!(expr("f'{d[\"k\"][1:]}'"), "(f {(slice (idx d \"k\") 1 _ _)})");
    assert_eq!(expr("f\"{x != y}{a == b}{a <= b}\""), "(f {(cmp x != y)} {(cmp a == b)} {(cmp a <= b)})");
    assert_eq!(expr("f\"{f(a, k=1)}\""), "(f {(call f a k=1)})");
    assert_eq!(expr("f\"{[v for v in xs]}{ {'a': 1}['a'] }\""), "(f {(comp v v xs)} {(idx {\"a\":1} \"a\")})");
    assert_eq!(expr("f\"a\\n{x}\\t\""), "(f \"a\\n\" {x} \"\\t\")");
    assert_eq!(expr("rf\"\\d{x}\""), "(f \"\\\\d\" {x})");
    assert_eq!(expr("Fr'{x}\\n'"), "(f {x} \"\\\\n\")");
    assert_eq!(expr("f\"\"\"{x}\n{y:>3}\"\"\""), "(f {x} \"\\n\" {y:>3})");
    assert_eq!(expr("f\"{a if b else c}\""), "(f {(if b a c)})");
}

#[test]
fn fstring_part_spans() {
    let e = expr_node("f\"ab{x:>3}\"");
    let ExprKind::FStr(parts) = &e.kind else { panic!() };
    let FStrPart::Expr { expr, span, spec } = &parts[1] else { panic!() };
    assert_eq!(span_of(*span), (1, 5, 1, 11));
    assert_eq!(span_of(expr.span), (1, 6, 1, 7));
    assert_eq!(spec.as_deref(), Some(">3"));
    assert_eq!(span_of(e.span), (1, 1, 1, 12));
}

#[test]
fn format_spec_grammar() {
    use carat_core::lexer::FormatSpec;
    let s = FormatSpec::parse("*^+012,.3e").unwrap();
    assert_eq!(
        (s.fill, s.align, s.sign, s.zero, s.width, s.comma, s.precision, s.ty),
        (Some('*'), Some('^'), Some('+'), true, Some(12), true, Some(3), Some('e'))
    );
    assert_eq!(FormatSpec::parse("").unwrap(), FormatSpec::default());
    assert_eq!(FormatSpec::parse("05d").unwrap().width, Some(5));
    assert_eq!(FormatSpec::parse(">8").unwrap().align, Some('>'));
    for bad in ["q", ".", "=8", "#x", "8.", "_", "5n", "d5", ".2.3f", "99999999999"] {
        assert!(FormatSpec::parse(bad).is_none(), "{bad:?} must be rejected");
    }
}

// ----- §2 statements ----------------------------------------------------

#[test]
fn simple_assignment_and_chain() {
    let StmtKind::Assign { targets, value } = stmt("x = 1\n") else { panic!() };
    assert_eq!((targets.len(), assign_target(&targets[0]), sexp(&value)), (1, "x".to_string(), "1".to_string()));
    let StmtKind::Assign { targets, value } = stmt("a = b = c[0] = 0\n") else { panic!() };
    assert_eq!(targets.iter().map(assign_target).collect::<Vec<_>>(), ["a", "b", "(idx c 0)"]);
    assert_eq!(sexp(&value), "0");
}

#[test]
fn unpacking_assignment() {
    let StmtKind::Assign { targets, value } = stmt("a, b = b, a\n") else { panic!() };
    assert_eq!(assign_target(&targets[0]), "(a b)");
    assert_eq!(sexp(&value), "[b a]");
    let StmtKind::Assign { targets, value } = stmt("a, b[0], = pair\n") else { panic!() };
    assert_eq!(assign_target(&targets[0]), "(a (idx b 0))");
    assert_eq!(sexp(&value), "pair");
    let StmtKind::Assign { targets, .. } = stmt("[a, b,] = pair\n") else { panic!() };
    assert_eq!(assign_target(&targets[0]), "(a b)");
    let StmtKind::Assign { targets, .. } = stmt("[a] = one\n") else { panic!() };
    assert!(matches!(&targets[0], AssignTarget::Unpack(t, _) if t.len() == 1));
    let StmtKind::Assign { targets, value } = stmt("a, b = c, d = 1, 2\n") else { panic!() };
    assert_eq!(targets.len(), 2);
    assert_eq!(sexp(&value), "[1 2]");
}

#[test]
fn index_targets() {
    let StmtKind::Assign { targets, .. } = stmt("d[\"k\"][i + 1] = v\n") else { panic!() };
    assert_eq!(assign_target(&targets[0]), "(idx (idx d \"k\") (+ i 1))");
    let StmtKind::Assign { targets, .. } = stmt("f(x).items[0] = v\n") else { panic!() };
    assert_eq!(assign_target(&targets[0]), "(idx (. (call f x) items) 0)");
}

#[test]
fn augmented_assignment_all_operators() {
    let cases = [
        ("+=", BinOp::Add),
        ("-=", BinOp::Sub),
        ("*=", BinOp::Mul),
        ("/=", BinOp::Div),
        ("//=", BinOp::FloorDiv),
        ("%=", BinOp::Mod),
        ("**=", BinOp::Pow),
    ];
    for (text, expected) in cases {
        let StmtKind::AugAssign { target: t, op, value } = stmt(&format!("x {text} y + 1\n")) else { panic!() };
        assert_eq!((target(&t), op, sexp(&value)), ("x".to_string(), expected, "(+ y 1)".to_string()));
    }
    let StmtKind::AugAssign { target: t, .. } = stmt("d[k] += 1\n") else { panic!() };
    assert_eq!(target(&t), "(idx d k)");
}

#[test]
fn annotated_assignment() {
    let StmtKind::AnnAssign { name, ty, value } = stmt("x: int = 1\n") else { panic!() };
    assert_eq!((name.name.as_str(), type_str(&ty).as_str(), value.map(|v| sexp(&v))), ("x", "int", Some("1".into())));
    let StmtKind::AnnAssign { ty, value, .. } = stmt("names: list[str] | None\n") else { panic!() };
    assert_eq!(type_str(&ty), "list[str] | None");
    assert!(value.is_none());
}

#[test]
fn type_annotations() {
    for t in [
        "int",
        "float",
        "str",
        "bool",
        "None",
        "list",
        "dict",
        "list[int]",
        "dict[str, float]",
        "dict[str, list[dict[str, int | None]]]",
        "int | float | None",
        "list[int | str] | None",
    ] {
        let StmtKind::AnnAssign { ty, .. } = stmt(&format!("x: {t} = y\n")) else { panic!() };
        assert_eq!(type_str(&ty), t);
    }
}

#[test]
fn del_subscript() {
    let StmtKind::Del { object, index } = stmt("del d[\"k\"]\n") else { panic!() };
    assert_eq!((sexp(&object), sexp(&index)), ("d".to_string(), "\"k\"".to_string()));
    let StmtKind::Del { object, index } = stmt("del a.b[0][i]\n") else { panic!() };
    assert_eq!((sexp(&object), sexp(&index)), ("(idx (. a b) 0)".to_string(), "i".to_string()));
}

#[test]
fn expression_statements() {
    assert!(matches!(stmt("x + 1\n"), StmtKind::Expr(_)));
    assert!(matches!(stmt("print(\"hi\")\n"), StmtKind::Expr(_)));
    assert!(matches!(stmt("\"docstring\"\n"), StmtKind::Expr(_)));
}

#[test]
fn pass_break_continue() {
    assert_eq!(stmt("pass\n"), StmtKind::Pass);
    let StmtKind::While { body, .. } = stmt("while True:\n    break\n") else { panic!() };
    assert_eq!(body[0].kind, StmtKind::Break);
    let StmtKind::For { body, .. } = stmt("for x in xs:\n    if x:\n        continue\n") else { panic!() };
    let StmtKind::If { branches, .. } = &body[0].kind else { panic!() };
    assert_eq!(branches[0].1[0].kind, StmtKind::Continue);
}

#[test]
fn if_elif_else() {
    let StmtKind::If { branches, orelse } = stmt("if a:\n    x = 1\nelif b:\n    x = 2\nelif c:\n    x = 3\nelse:\n    x = 4\n")
    else {
        panic!()
    };
    assert_eq!(branches.iter().map(|(t, _)| sexp(t)).collect::<Vec<_>>(), ["a", "b", "c"]);
    assert_eq!(orelse.unwrap().len(), 1);
    let StmtKind::If { branches, orelse } = stmt("if a:\n    pass\n") else { panic!() };
    assert_eq!((branches.len(), orelse), (1, None));
}

#[test]
fn while_loop() {
    let StmtKind::While { test, body } = stmt("while i < 10 and not done:\n    i += 1\n") else { panic!() };
    assert_eq!(sexp(&test), "(and (cmp i < 10) (not done))");
    assert_eq!(body.len(), 1);
}

#[test]
fn for_loop_targets() {
    let StmtKind::For { target, iter, .. } = stmt("for x in range(3):\n    pass\n") else { panic!() };
    assert_eq!((assign_target(&target), sexp(&iter)), ("x".to_string(), "(call range 3)".to_string()));
    let StmtKind::For { target, iter, .. } = stmt("for k, v in d.items():\n    pass\n") else { panic!() };
    assert_eq!((assign_target(&target), sexp(&iter)), ("(k v)".to_string(), "(call (. d items))".to_string()));
    let StmtKind::For { target, .. } = stmt("for [a, b] in pairs:\n    pass\n") else { panic!() };
    assert_eq!(assign_target(&target), "(a b)");
    let StmtKind::For { target, .. } = stmt("for i, row[0], in rows:\n    pass\n") else { panic!() };
    assert_eq!(assign_target(&target), "(i (idx row 0))");
    let StmtKind::For { iter, .. } = stmt("for x in a if c else b:\n    pass\n") else { panic!() };
    assert_eq!(sexp(&iter), "(if c a b)");
}

#[test]
fn try_statement_forms() {
    let src = "try:\n    a()\nexcept ValueError:\n    b()\nexcept (KeyError, IndexError,) as e:\n    c()\nelse:\n    d()\nfinally:\n    e()\n";
    let StmtKind::Try { body, handlers, orelse, finalbody } = stmt(src) else { panic!() };
    assert_eq!(body.len(), 1);
    assert_eq!(handlers.len(), 2);
    assert_eq!(handlers[0].types.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["ValueError"]);
    assert!(handlers[0].name.is_none());
    assert_eq!(handlers[1].types.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["KeyError", "IndexError"]);
    assert_eq!(handlers[1].name.as_ref().unwrap().name, "e");
    assert_eq!(span_of(handlers[0].span), (3, 1, 4, 8));
    assert!(orelse.is_some() && finalbody.is_some());

    let StmtKind::Try { handlers, orelse, finalbody, .. } = stmt("try:\n    a()\nfinally:\n    b()\n") else { panic!() };
    assert!(handlers.is_empty() && orelse.is_none() && finalbody.is_some());

    let StmtKind::Try { handlers, finalbody, .. } = stmt("try:\n    a()\nexcept Exception as err:\n    raise\n") else {
        panic!()
    };
    assert!(finalbody.is_none());
    assert_eq!(handlers[0].body[0].kind, StmtKind::Raise(None));
}

#[test]
fn raise_and_assert() {
    let StmtKind::Raise(Some(e)) = stmt("raise ValueError(\"bad\")\n") else { panic!() };
    assert_eq!(sexp(&e), "(call ValueError \"bad\")");
    let StmtKind::Raise(Some(e)) = stmt("raise KeyError\n") else { panic!() };
    assert_eq!(sexp(&e), "KeyError");
    let StmtKind::Assert { test, msg } = stmt("assert x > 0\n") else { panic!() };
    assert_eq!((sexp(&test), msg), ("(cmp x > 0)".to_string(), None));
    let StmtKind::Assert { msg, .. } = stmt("assert x, f\"bad {x}\"\n") else { panic!() };
    assert_eq!(sexp(&msg.unwrap()), "(f \"bad \" {x})");
}

#[test]
fn function_definitions() {
    let StmtKind::FuncDef(d) = stmt("def f():\n    pass\n") else { panic!() };
    assert_eq!((d.name.name.as_str(), d.params.len(), d.returns.is_none()), ("f", 0, true));

    let src = "def g(a, b: int, c=1, d: float = -2.5, e: str | None = None, f=\"s\" \"t\", g=True, h=False, i=-3,) -> list[str]:\n    return [a]\n";
    let StmtKind::FuncDef(d) = stmt(src) else { panic!() };
    let names: Vec<&str> = d.params.iter().map(|p| p.name.name.as_str()).collect();
    assert_eq!(names, ["a", "b", "c", "d", "e", "f", "g", "h", "i"]);
    assert_eq!(d.params[1].ty.as_ref().map(type_str).as_deref(), Some("int"));
    assert_eq!(d.params[4].ty.as_ref().map(type_str).as_deref(), Some("str | None"));
    let defaults: Vec<Option<ExprKind>> = d.params.iter().map(|p| p.default.as_ref().map(|e| e.kind.clone())).collect();
    assert_eq!(
        defaults,
        [
            None,
            None,
            Some(ExprKind::Int(1)),
            Some(ExprKind::Float(-2.5)),
            Some(ExprKind::None),
            Some(ExprKind::Str("st".into())),
            Some(ExprKind::Bool(true)),
            Some(ExprKind::Bool(false)),
            Some(ExprKind::Int(-3)),
        ]
    );
    assert_eq!(d.returns.as_ref().map(type_str).as_deref(), Some("list[str]"));
    assert_eq!(span_of(d.params[3].span), (1, 23, 1, 38));

    let StmtKind::FuncDef(d) = stmt("def h(n: int = -9223372036854775808) -> None:\n    return\n") else { panic!() };
    assert_eq!(d.params[0].default.as_ref().unwrap().kind, ExprKind::Int(i64::MIN));
    assert_eq!(d.body[0].kind, StmtKind::Return(None));
}

#[test]
fn return_global_inside_function() {
    let m = ok("total = 0\ndef add(n):\n    global total, count\n    total += n\n    return total if n else None\n");
    let StmtKind::FuncDef(d) = &m.body[1].kind else { panic!() };
    let StmtKind::Global(names) = &d.body[0].kind else { panic!() };
    assert_eq!(names.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["total", "count"]);
    let StmtKind::Return(Some(e)) = &d.body[2].kind else { panic!() };
    assert_eq!(sexp(e), "(if n total None)");
}

#[test]
fn loops_inside_functions_and_blocks() {
    ok("def f(xs):\n    for x in xs:\n        while x:\n            if x > 1:\n                break\n            continue\n    return None\n");
}

#[test]
fn import_statements() {
    let StmtKind::Import(names) = stmt("import math\n") else { panic!() };
    assert_eq!((names[0].name.name.as_str(), names[0].alias.is_none()), ("math", true));
    let StmtKind::Import(names) = stmt("import math as m, json, helper as h\n") else { panic!() };
    let got: Vec<(&str, Option<&str>)> =
        names.iter().map(|a| (a.name.name.as_str(), a.alias.as_ref().map(|x| x.name.as_str()))).collect();
    assert_eq!(got, [("math", Some("m")), ("json", None), ("helper", Some("h"))]);

    let StmtKind::FromImport { module, names } = stmt("from math import pi, floor as fl\n") else { panic!() };
    assert_eq!(module.name, "math");
    assert_eq!(names.len(), 2);
    assert_eq!(names[1].alias.as_ref().unwrap().name, "fl");
    let StmtKind::FromImport { names, .. } = stmt("from helper import (\n    a,\n    b as c,\n)\n") else { panic!() };
    assert_eq!(names.len(), 2);
    let StmtKind::FromImport { names, .. } = stmt("from helper import a, b,\n") else { panic!() };
    assert_eq!(names.len(), 2);
}

#[test]
fn python_module_names_parse_and_are_left_to_the_import_checker() {
    let m = ok("import os\nfrom typing import Optional\n");
    assert_eq!(collect_imports(&m), ["os", "typing"]);
}

// ----- §3 expressions ---------------------------------------------------

#[test]
fn precedence_table() {
    assert_eq!(expr("1 + 2 * 3"), "(+ 1 (* 2 3))");
    assert_eq!(expr("(1 + 2) * 3"), "(* (+ 1 2) 3)");
    assert_eq!(expr("-2 ** 2"), "(neg (** 2 2))");
    assert_eq!(expr("2 ** -1"), "(** 2 (neg 1))");
    assert_eq!(expr("2 ** 3 ** 2"), "(** 2 (** 3 2))");
    assert_eq!(expr("-x ** -y ** +z"), "(neg (** x (neg (** y (pos z)))))");
    assert_eq!(expr("not a == b"), "(not (cmp a == b))");
    assert_eq!(expr("not not a"), "(not (not a))");
    assert_eq!(expr("not a and b"), "(and (not a) b)");
    assert_eq!(expr("a or b and c"), "(or a (and b c))");
    assert_eq!(expr("a and b or c and d"), "(or (and a b) (and c d))");
    assert_eq!(expr("a or b or c"), "(or (or a b) c)");
    assert_eq!(expr("a - b - c"), "(- (- a b) c)");
    assert_eq!(expr("a / b // c % d * e"), "(* (% (// (/ a b) c) d) e)");
    assert_eq!(expr("a * -b"), "(* a (neg b))");
    assert_eq!(expr("+a // b"), "(// (pos a) b)");
    assert_eq!(expr("- - a"), "(neg (neg a))");
    assert_eq!(expr("a + b < c * d"), "(cmp (+ a b) < (* c d))");
    assert_eq!(expr("-x.y[0](1)"), "(neg (call (idx (. x y) 0) 1))");
    assert_eq!(expr("a ** b.c"), "(** a (. b c))");
    assert_eq!(expr("a.b ** c[0] ** d()"), "(** (. a b) (** (idx c 0) (call d)))");
}

#[test]
fn comparisons_chain() {
    assert_eq!(expr("a < b < c"), "(cmp a < b < c)");
    assert_eq!(expr("a < b == c in d"), "(cmp a < b == c in d)");
    assert_eq!(expr("a != b >= c <= d > e"), "(cmp a != b >= c <= d > e)");
    assert_eq!(expr("a not in b"), "(cmp a not-in b)");
    assert_eq!(expr("a is None"), "(cmp a is None)");
    assert_eq!(expr("a is not None"), "(cmp a is-not None)");
    assert_eq!(expr("not a in b"), "(not (cmp a in b))");
    assert_eq!(expr("a in b and c not in d"), "(and (cmp a in b) (cmp c not-in d))");
}

#[test]
fn conditional_expression_is_right_associative() {
    assert_eq!(expr("a if b else c"), "(if b a c)");
    assert_eq!(expr("a if b else c if d else e"), "(if b a (if d c e))");
    assert_eq!(expr("a + 1 if b or c else d"), "(if (or b c) (+ a 1) d)");
    assert_eq!(expr("(a if b else c) if d else e"), "(if d (if b a c) e)");
    assert_eq!(expr("[a if b else c, d]"), "[(if b a c) d]");
}

#[test]
fn calls_and_arguments() {
    assert_eq!(expr("f()"), "(call f)");
    assert_eq!(expr("f(a, b=1, c=x + 1,)"), "(call f a b=1 c=(+ x 1))");
    assert_eq!(expr("f(a == b)"), "(call f (cmp a == b))");
    assert_eq!(expr("m.f(x)(y)[0].g"), "(. (idx (call (call (. m f) x) y) 0) g)");
    assert_eq!(expr("\"a,b\".split(\",\")"), "(call (. \"a,b\" split) \",\")");
    assert_eq!(expr("FILE.READ(p, encoding=\"utf-8\")"), "(call (. FILE READ) p encoding=\"utf-8\")");
    assert_eq!(expr("f(x if c else y, [1][0])"), "(call f (if c x y) (idx [1] 0))");
}

#[test]
fn subscripts_and_slices() {
    assert_eq!(expr("a[0]"), "(idx a 0)");
    assert_eq!(expr("a[-1]"), "(idx a (neg 1))");
    assert_eq!(expr("a[i][j]"), "(idx (idx a i) j)");
    assert_eq!(expr("a[1:2]"), "(slice a 1 2 _)");
    assert_eq!(expr("a[:]"), "(slice a _ _ _)");
    assert_eq!(expr("a[1:]"), "(slice a 1 _ _)");
    assert_eq!(expr("a[:n]"), "(slice a _ n _)");
    assert_eq!(expr("a[::2]"), "(slice a _ _ 2)");
    assert_eq!(expr("a[1:n:2]"), "(slice a 1 n 2)");
    assert_eq!(expr("a[::-1]"), "(slice a _ _ (neg 1))");
    assert_eq!(expr("a[1::]"), "(slice a 1 _ _)");
    assert_eq!(expr("a[:n:]"), "(slice a _ n _)");
    assert_eq!(expr("a[x if c else y:]"), "(slice a (if c x y) _ _)");
}

#[test]
fn atoms_and_displays() {
    assert_eq!(expr("True"), "True");
    assert_eq!(expr("False"), "False");
    assert_eq!(expr("None"), "None");
    assert_eq!(expr("__name__"), "__name__");
    assert_eq!(expr("(((x)))"), "x");
    assert_eq!(expr("[]"), "[]");
    assert_eq!(expr("[1, 2, 3,]"), "[1 2 3]");
    assert_eq!(expr("[[1], [2, [3]]]"), "[[1] [2 [3]]]");
    assert_eq!(expr("{}"), "{}");
    assert_eq!(expr("{\"a\": 1, \"b\": [2], k: {\"c\": None},}"), "{\"a\":1 \"b\":[2] k:{\"c\":None}}");
}

#[test]
fn list_comprehensions() {
    assert_eq!(expr("[x for x in xs]"), "(comp x x xs)");
    assert_eq!(expr("[x * 2 for x in xs if x > 0]"), "(comp (* x 2) x xs (cmp x > 0))");
    assert_eq!(expr("[k for k, v in d.items()]"), "(comp k (k v) (call (. d items)))");
    assert_eq!(expr("[a + b for [a, b] in pairs if a or b]"), "(comp (+ a b) (a b) pairs (or a b))");
    assert_eq!(expr("[x if x else 0 for x in a or b]"), "(comp (if x x 0) x (or a b))");
    assert_eq!(expr("[[y for y in x] for x in m]"), "(comp (comp y y x) x m)");
    assert_eq!(expr("[x\n for x in xs\n if x]"), "(comp x x xs x)");
}

#[test]
fn parenthesized_span_includes_parentheses() {
    let e = expr_node("(a + b) * c");
    let ExprKind::Binary { left, .. } = &e.kind else { panic!() };
    assert_eq!(span_of(left.span), (1, 1, 1, 8));
    assert_eq!(span_of(e.span), (1, 1, 1, 12));
}

#[test]
fn node_spans() {
    let m = ok("x = foo(1,\n        b=2)\nif x:\n    y = [1, 2]\n");
    assert_eq!(span_of(m.body[0].span), (1, 1, 2, 13));
    let StmtKind::Assign { targets, value } = &m.body[0].kind else { panic!() };
    let AssignTarget::Single(t) = &targets[0] else { panic!() };
    assert_eq!(span_of(t.span), (1, 1, 1, 2));
    assert_eq!(span_of(value.span), (1, 5, 2, 13));
    let ExprKind::Call { func, args, keywords } = &value.kind else { panic!() };
    assert_eq!(span_of(func.span), (1, 5, 1, 8));
    assert_eq!(span_of(args[0].span), (1, 9, 1, 10));
    assert_eq!(span_of(keywords[0].name.span), (2, 9, 2, 10));
    assert_eq!(span_of(keywords[0].value.span), (2, 11, 2, 12));
    assert_eq!(span_of(m.body[1].span), (3, 1, 4, 15));
    let StmtKind::If { branches, .. } = &m.body[1].kind else { panic!() };
    assert_eq!(span_of(branches[0].1[0].span), (4, 5, 4, 15));
}

#[test]
fn realistic_program_parses_cleanly() {
    let src = include_str!("fixtures/realistic.carat");
    assert!(src.lines().count() >= 50);
    let m = ok(src);
    assert_eq!(m.body.len(), 13);
    assert_eq!(collect_imports(&m), ["json", "path", "time"]);
    let calls: Vec<String> = collect_api_calls(&m).iter().map(|c| format!("{}.{}", c.namespace, c.name)).collect();
    assert_eq!(calls, ["DIR.LIST", "FILE.READ", "AI.ASK", "RUNTIME.LOG", "UI.NOTIFY", "FILE.WRITE"]);
}

#[test]
fn realistic_program_parses_with_crlf_and_bom() {
    let src = format!("\u{FEFF}{}", include_str!("fixtures/realistic.carat").replace("\r\n", "\n").replace('\n', "\r\n"));
    let lf = include_str!("fixtures/realistic.carat").replace("\r\n", "\n");
    assert_eq!(ok(&src), ok(&lf));
}
