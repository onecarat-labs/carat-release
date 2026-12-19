//! Carat language core (OS-independent).
//!
//! `diag` is the shared diagnostics contract. The syntax front end (`lexer`,
//! `ast`, `parser`) follows `docs/GRAMMAR_EBNF.md`. Static analysis and
//! evaluation are in the crates `carat-analyze` and `carat-vm`.

pub mod ast;
pub mod diag;
pub mod lexer;
pub mod parser;
pub mod program;

pub use diag::{Diagnostic, Severity, Span};

/// Result of the syntax stage for one source file.
#[derive(Debug)]
pub struct ParseOutcome {
    /// Present when no error-severity diagnostic was produced.
    pub module: Option<ast::Module>,
    pub diagnostics: Vec<Diagnostic>,
}

impl ParseOutcome {
    pub fn ok(&self) -> bool {
        self.module.is_some() && !self.diagnostics.iter().any(Diagnostic::is_error)
    }
}

/// Lex and parse one Carat source file given as raw bytes (UTF-8, optional BOM).
/// `file` is only used to label diagnostics.
pub fn parse_source(file: &str, source: &[u8]) -> ParseOutcome {
    parser::parse_source(file, source)
}
