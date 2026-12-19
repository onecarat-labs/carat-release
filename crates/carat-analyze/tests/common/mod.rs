//! Helpers shared by the analyzer's integration tests.
#![allow(dead_code)]

use std::collections::HashMap;

use carat_analyze::{Analysis, Contracts, SourceLoader, analyze};
use carat_core::diag::is_valid_code;
use serde_json::Value;

pub struct MapLoader(pub HashMap<String, String>);

impl SourceLoader for MapLoader {
    fn load(&self, name: &str) -> Option<(String, Vec<u8>)> {
        self.0.get(name).map(|s| (format!("{name}.carat"), s.as_bytes().to_vec()))
    }
}

pub fn stdlib() -> Value {
    serde_json::from_str(include_str!("../../../../api/stdlib.json")).expect("stdlib.json")
}

pub fn errors() -> Value {
    serde_json::from_str(include_str!("../../../../api/errors.json")).expect("errors.json")
}

/// Analyzes `src` as `main.carat` with the given local modules (name, source).
pub fn analyze_with(src: &str, modules: &[(&str, &str)]) -> Analysis {
    let loader = MapLoader(modules.iter().map(|(n, s)| (n.to_string(), s.to_string())).collect());
    analyze_bytes("main.carat", src.as_bytes(), &loader)
}

pub fn analyze_bytes(file: &str, src: &[u8], loader: &dyn SourceLoader) -> Analysis {
    let (stdlib, errors) = (stdlib(), errors());
    let a = analyze(file, src, loader, &Contracts { stdlib: &stdlib, errors: &errors });
    check_invariants(&a, &errors);
    a
}

pub fn check(src: &str) -> Analysis {
    analyze_with(src, &[])
}

/// Properties every result must have, whatever the input.
pub fn check_invariants(a: &Analysis, errors: &Value) {
    let static_codes = errors["static_codes"].as_object().expect("static_codes");
    let has_error = a.diagnostics.iter().any(|d| d.is_error());
    assert_eq!(a.program.is_some(), !has_error, "program must be present exactly when there is no error");
    for d in &a.diagnostics {
        assert!(is_valid_code(&d.code), "bad code format {}", d.code);
        assert!(static_codes.contains_key(&d.code), "code {} is not in api/errors.json#static_codes", d.code);
        assert_eq!(d.is_error(), d.code.starts_with("E_"), "severity and prefix must agree: {d:?}");
        assert!(!d.message_ja.is_empty() && !d.message_en.is_empty(), "both messages are required: {d:?}");
        assert_eq!(d.hint_ja.is_some(), d.hint_en.is_some(), "hints come in both languages: {d:?}");
        assert!(d.span.line >= 1 && d.span.column >= 1, "positions are 1-based: {d:?}");
        assert!((d.span.end_line, d.span.end_column) > (d.span.line, d.span.column), "span must not be empty: {d:?}");
    }
    let keys: Vec<_> = a.diagnostics.iter().map(|d| (d.file.clone(), d.span.line, d.span.column)).collect();
    let mut sorted = keys.clone();
    sorted.sort();
    assert_eq!(keys, sorted, "diagnostics must be sorted by (file, line, column)");
}

/// (code, line) of every diagnostic, in output order.
pub fn codes(a: &Analysis) -> Vec<(String, u32)> {
    a.diagnostics.iter().map(|d| (d.code.clone(), d.span.line)).collect()
}

pub fn describe(a: &Analysis) -> String {
    a.diagnostics
        .iter()
        .map(|d| format!("{}:{}:{} {} {} | {}", d.file, d.span.line, d.span.column, d.code, d.message_en, d.hint_en.clone().unwrap_or_default()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The program must produce no diagnostic at all (no warning either).
#[track_caller]
pub fn ok(src: &str) {
    let a = check(src);
    assert!(a.diagnostics.is_empty(), "expected no diagnostics for:\n{src}\ngot:\n{}", describe(&a));
    assert!(a.program.is_some());
}

/// The program must produce exactly the given (code, line) diagnostics.
#[track_caller]
pub fn expect(src: &str, expected: &[(&str, u32)]) {
    let a = check(src);
    expect_in(&a, src, expected);
}

#[track_caller]
pub fn expect_in(a: &Analysis, src: &str, expected: &[(&str, u32)]) {
    let got = codes(a);
    let want: Vec<(String, u32)> = expected.iter().map(|(c, l)| (c.to_string(), *l)).collect();
    assert_eq!(got, want, "for:\n{src}\ngot:\n{}", describe(a));
}

/// Exactly one diagnostic with this code on this line; returns it.
#[track_caller]
pub fn one(src: &str, code: &str, line: u32) -> carat_core::Diagnostic {
    let a = check(src);
    expect_in(&a, src, &[(code, line)]);
    a.diagnostics[0].clone()
}
