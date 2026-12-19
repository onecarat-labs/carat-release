//! Error type shared by the host-side modules (`carat-winfs`, `carat-winui`,
//! `carat-winuia`). The Runtime converts it into a Carat exception; these crates
//! know nothing about the evaluator.

/// A failure that becomes a Carat exception.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    /// Carat exception type name as listed in `api/errors.json`
    /// (`PermissionError`, `FileError`, `FileNotFoundError`, `FileExistsError`,
    /// `ValueError`, `TimeoutError`, `CancelledError`, `HeadlessError`, `WindowError`).
    pub kind: &'static str,
    /// Stable code, e.g. `E_PATH_FORBIDDEN`.
    pub code: &'static str,
    /// English message. Must not disclose anything about locations the program
    /// may not access (no existence, no resolved targets outside the scope).
    pub message: String,
}

pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    pub fn new(kind: &'static str, code: &'static str, message: impl Into<String>) -> Self {
        ApiError { kind, code, message: message.into() }
    }
    pub fn permission(code: &'static str, message: impl Into<String>) -> Self {
        Self::new("PermissionError", code, message)
    }
    pub fn file(code: &'static str, message: impl Into<String>) -> Self {
        Self::new("FileError", code, message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new("FileNotFoundError", "E_FILE_NOT_FOUND", message)
    }
    pub fn exists(message: impl Into<String>) -> Self {
        Self::new("FileExistsError", "E_FILE_EXISTS", message)
    }
    pub fn value(code: &'static str, message: impl Into<String>) -> Self {
        Self::new("ValueError", code, message)
    }
    pub fn window(code: &'static str, message: impl Into<String>) -> Self {
        Self::new("WindowError", code, message)
    }
    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new("TimeoutError", "E_TIMEOUT", message)
    }
    pub fn headless(code: &'static str, message: impl Into<String>) -> Self {
        Self::new("HeadlessError", code, message)
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}[{}]: {}", self.kind, self.code, self.message)
    }
}
