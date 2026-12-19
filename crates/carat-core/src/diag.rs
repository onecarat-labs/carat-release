//! Diagnostics shared by every stage. The JSON shape is the contract in
//! `api/errors.json#diagnostics.schema`; do not change field names without
//! changing that contract.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

/// 1-based position counted in Unicode code points, end exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct Span {
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub end_column: u32,
}

impl Span {
    pub fn new(line: u32, column: u32, end_line: u32, end_column: u32) -> Self {
        Self { line, column, end_line, end_column }
    }

    pub fn point(line: u32, column: u32) -> Self {
        Self { line, column, end_line: line, end_column: column + 1 }
    }

    /// Smallest span covering both.
    pub fn to(self, other: Span) -> Span {
        Span { line: self.line, column: self.column, end_line: other.end_line, end_column: other.end_column }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: String,
    pub message_ja: String,
    pub message_en: String,
    pub file: String,
    #[serde(flatten)]
    pub span: Span,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint_ja: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint_en: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub example: Option<String>,
}

impl Diagnostic {
    pub fn error(code: &str, file: &str, span: Span, message_ja: impl Into<String>, message_en: impl Into<String>) -> Self {
        Self {
            severity: Severity::Error,
            code: code.to_string(),
            message_ja: message_ja.into(),
            message_en: message_en.into(),
            file: file.replace('\\', "/"),
            span,
            hint_ja: None,
            hint_en: None,
            example: None,
        }
    }

    pub fn warning(code: &str, file: &str, span: Span, message_ja: impl Into<String>, message_en: impl Into<String>) -> Self {
        Self { severity: Severity::Warning, ..Self::error(code, file, span, message_ja, message_en) }
    }

    pub fn with_hint(mut self, hint_ja: impl Into<String>, hint_en: impl Into<String>) -> Self {
        self.hint_ja = Some(hint_ja.into());
        self.hint_en = Some(hint_en.into());
        self
    }

    pub fn with_example(mut self, example: impl Into<String>) -> Self {
        self.example = Some(example.into());
        self
    }

    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }
}

/// True when `code` follows `api/errors.json#code_format` (E_ or W_ prefix).
pub fn is_valid_code(code: &str) -> bool {
    let Some(rest) = code.strip_prefix("E_").or_else(|| code.strip_prefix("W_")) else {
        return false;
    };
    let mut prev_underscore = true;
    let mut first = true;
    for c in rest.chars() {
        match c {
            'A'..='Z' => prev_underscore = false,
            '0'..='9' if !first => prev_underscore = false,
            '_' if !prev_underscore => prev_underscore = true,
            _ => return false,
        }
        first = false;
    }
    !rest.is_empty() && !prev_underscore
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_format() {
        assert!(is_valid_code("E_SYNTAX"));
        assert!(is_valid_code("W_TYPE_UNKNOWN"));
        assert!(is_valid_code("E_AI_NO_MODEL"));
        assert!(!is_valid_code("E_"));
        assert!(!is_valid_code("E__X"));
        assert!(!is_valid_code("E_X_"));
        assert!(!is_valid_code("X_SYNTAX"));
        assert!(!is_valid_code("E_syntax"));
    }

    #[test]
    fn json_shape_matches_contract() {
        let d = Diagnostic::error("E_SYNTAX", "a\\b.carat", Span::new(1, 2, 1, 3), "構文エラー", "syntax error")
            .with_hint("ヒント", "hint");
        let v = serde_json::to_value(&d).unwrap();
        let obj = v.as_object().unwrap();
        for key in ["severity", "code", "message_ja", "message_en", "file", "line", "column", "end_line", "end_column"] {
            assert!(obj.contains_key(key), "missing {key}");
        }
        assert_eq!(obj["severity"], "error");
        assert_eq!(obj["file"], "a/b.carat");
        assert!(!obj.contains_key("example"));
    }
}
