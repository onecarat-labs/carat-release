//! Helpers shared by the integration tests of the syntax front end.
#![allow(dead_code)]

use carat_core::ast::*;
use carat_core::diag::is_valid_code;
use carat_core::{ParseOutcome, parse_source};

/// Codes the syntax stage is allowed to emit (subset of `api/errors.json#static_codes`).
pub const SYNTAX_CODES: &[&str] = &[
    "E_SYNTAX",
    "E_INDENT_TAB",
    "E_INDENT_FULLWIDTH",
    "E_INDENT",
    "E_FULLWIDTH_SYMBOL",
    "E_UNSUPPORTED_SYNTAX",
    "E_UNSUPPORTED_LITERAL",
    "E_IDENT_NFKC_COLLISION",
    "E_CONST_OVERFLOW",
    "E_RESERVED_NAMESPACE",
    "E_FORBIDDEN_NAME",
];

pub fn parse(src: &str) -> ParseOutcome {
    let out = parse_source("test.carat", src.as_bytes());
    check_invariants(&out);
    out
}

/// Properties every outcome must have, whatever the input.
pub fn check_invariants(out: &ParseOutcome) {
    let has_error = out.diagnostics.iter().any(|d| d.is_error());
    assert_eq!(out.module.is_some(), !has_error, "module must be present exactly when there is no error");
    for d in &out.diagnostics {
        assert!(is_valid_code(&d.code), "bad code format {}", d.code);
        assert!(SYNTAX_CODES.contains(&d.code.as_str()), "code {} is not a syntax-stage code", d.code);
        assert!(!d.message_ja.is_empty() && !d.message_en.is_empty(), "both messages are required: {d:?}");
        assert!(d.span.line >= 1 && d.span.column >= 1, "positions are 1-based: {d:?}");
        assert!(
            (d.span.end_line, d.span.end_column) > (d.span.line, d.span.column),
            "span must not be empty: {d:?}"
        );
        if matches!(d.code.as_str(), "E_UNSUPPORTED_SYNTAX" | "E_UNSUPPORTED_LITERAL" | "E_FULLWIDTH_SYMBOL") {
            assert!(d.hint_ja.is_some() && d.hint_en.is_some(), "hint required for {d:?}");
        }
    }
}

/// Parses and requires zero diagnostics.
pub fn ok(src: &str) -> Module {
    let out = parse(src);
    assert!(out.diagnostics.is_empty(), "unexpected diagnostics for {src:?}: {:#?}", out.diagnostics);
    out.module.expect("module")
}

/// (code, line, column) of every diagnostic.
pub fn diags(src: &str) -> Vec<(String, u32, u32)> {
    parse(src).diagnostics.iter().map(|d| (d.code.clone(), d.span.line, d.span.column)).collect()
}

/// Requires exactly one diagnostic with this code and position.
#[track_caller]
pub fn only(src: &str, code: &str, line: u32, column: u32) {
    let out = parse(src);
    let got: Vec<(String, u32, u32)> =
        out.diagnostics.iter().map(|d| (d.code.clone(), d.span.line, d.span.column)).collect();
    assert_eq!(got, vec![(code.to_string(), line, column)], "source {src:?}\n{:#?}", out.diagnostics);
    assert!(out.module.is_none());
}

/// Requires a diagnostic with this code and position among the results.
#[track_caller]
pub fn has(src: &str, code: &str, line: u32, column: u32) {
    let got = diags(src);
    assert!(got.contains(&(code.to_string(), line, column)), "source {src:?}: expected {code} at {line}:{column}, got {got:?}");
}

/// The single expression statement of `src`, as an s-expression.
#[track_caller]
pub fn expr(src: &str) -> String {
    sexp(&expr_node(src))
}

#[track_caller]
pub fn expr_node(src: &str) -> Expr {
    let m = ok(&format!("{src}\n"));
    assert_eq!(m.body.len(), 1, "expected one statement in {src:?}");
    match &m.body[0].kind {
        StmtKind::Expr(e) => e.clone(),
        other => panic!("expected an expression statement, got {other:?}"),
    }
}

/// Decoded value of a string-literal expression.
#[track_caller]
pub fn string(src: &str) -> String {
    match expr_node(src).kind {
        ExprKind::Str(s) => s,
        other => panic!("expected a string, got {other:?}"),
    }
}

pub fn span_of(s: carat_core::Span) -> (u32, u32, u32, u32) {
    (s.line, s.column, s.end_line, s.end_column)
}

pub fn target(t: &Target) -> String {
    match &t.kind {
        TargetKind::Name(n) => n.clone(),
        TargetKind::Index { object, index } => format!("(idx {} {})", sexp(object), sexp(index)),
    }
}

pub fn assign_target(t: &AssignTarget) -> String {
    match t {
        AssignTarget::Single(t) => target(t),
        AssignTarget::Unpack(ts, _) => format!("({})", ts.iter().map(target).collect::<Vec<_>>().join(" ")),
    }
}

pub fn type_str(t: &TypeExpr) -> String {
    t.alternatives
        .iter()
        .map(|a| match &a.kind {
            TypeAtomKind::Int => "int".to_string(),
            TypeAtomKind::Float => "float".to_string(),
            TypeAtomKind::Str => "str".to_string(),
            TypeAtomKind::Bool => "bool".to_string(),
            TypeAtomKind::None => "None".to_string(),
            TypeAtomKind::List(None) => "list".to_string(),
            TypeAtomKind::List(Some(t)) => format!("list[{}]", type_str(t)),
            TypeAtomKind::Dict(None) => "dict".to_string(),
            TypeAtomKind::Dict(Some(t)) => format!("dict[str, {}]", type_str(t)),
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

/// Compact s-expression of an expression, for asserting tree shapes.
pub fn sexp(e: &Expr) -> String {
    let opt = |x: &Option<Box<Expr>>| x.as_ref().map_or("_".to_string(), |x| sexp(x));
    match &e.kind {
        ExprKind::Name(n) => n.clone(),
        ExprKind::Int(v) => v.to_string(),
        ExprKind::Float(v) => format!("{v:?}"),
        ExprKind::Str(s) => format!("{s:?}"),
        ExprKind::FStr(parts) => {
            let mut out = vec!["f".to_string()];
            for p in parts {
                out.push(match p {
                    FStrPart::Literal(s) => format!("{s:?}"),
                    FStrPart::Expr { expr, spec: None, .. } => format!("{{{}}}", sexp(expr)),
                    FStrPart::Expr { expr, spec: Some(s), .. } => format!("{{{}:{}}}", sexp(expr), s),
                });
            }
            format!("({})", out.join(" "))
        }
        ExprKind::Bool(true) => "True".to_string(),
        ExprKind::Bool(false) => "False".to_string(),
        ExprKind::None => "None".to_string(),
        ExprKind::List(items) => format!("[{}]", items.iter().map(sexp).collect::<Vec<_>>().join(" ")),
        ExprKind::Dict(items) => format!(
            "{{{}}}",
            items.iter().map(|(k, v)| format!("{}:{}", sexp(k), sexp(v))).collect::<Vec<_>>().join(" ")
        ),
        ExprKind::ListComp { elt, target, iter, cond } => match cond {
            Some(c) => format!("(comp {} {} {} {})", sexp(elt), assign_target(target), sexp(iter), sexp(c)),
            None => format!("(comp {} {} {})", sexp(elt), assign_target(target), sexp(iter)),
        },
        ExprKind::Unary { op, operand } => {
            let name = match op {
                UnaryOp::Not => "not",
                UnaryOp::Neg => "neg",
                UnaryOp::Pos => "pos",
            };
            format!("({name} {})", sexp(operand))
        }
        ExprKind::Binary { op, left, right } => {
            let name = match op {
                BinOp::Add => "+",
                BinOp::Sub => "-",
                BinOp::Mul => "*",
                BinOp::Div => "/",
                BinOp::FloorDiv => "//",
                BinOp::Mod => "%",
                BinOp::Pow => "**",
            };
            format!("({name} {} {})", sexp(left), sexp(right))
        }
        ExprKind::BoolOp { op, left, right } => {
            let name = if *op == BoolOp::And { "and" } else { "or" };
            format!("({name} {} {})", sexp(left), sexp(right))
        }
        ExprKind::Compare { left, ops, comparators } => {
            let mut out = format!("(cmp {}", sexp(left));
            for (op, c) in ops.iter().zip(comparators) {
                let name = match op {
                    CmpOp::Eq => "==",
                    CmpOp::Ne => "!=",
                    CmpOp::Lt => "<",
                    CmpOp::Le => "<=",
                    CmpOp::Gt => ">",
                    CmpOp::Ge => ">=",
                    CmpOp::In => "in",
                    CmpOp::NotIn => "not-in",
                    CmpOp::Is => "is",
                    CmpOp::IsNot => "is-not",
                };
                out.push_str(&format!(" {name} {}", sexp(c)));
            }
            out.push(')');
            out
        }
        ExprKind::IfExp { test, body, orelse } => format!("(if {} {} {})", sexp(test), sexp(body), sexp(orelse)),
        ExprKind::Call { func, args, keywords } => {
            let mut out = vec!["call".to_string(), sexp(func)];
            out.extend(args.iter().map(sexp));
            out.extend(keywords.iter().map(|k| format!("{}={}", k.name.name, sexp(&k.value))));
            format!("({})", out.join(" "))
        }
        ExprKind::Index { object, index } => format!("(idx {} {})", sexp(object), sexp(index)),
        ExprKind::Slice { object, lower, upper, step } => {
            format!("(slice {} {} {} {})", sexp(object), opt(lower), opt(upper), opt(step))
        }
        ExprKind::Attribute { object, name } => format!("(. {} {})", sexp(object), name.name),
    }
}
