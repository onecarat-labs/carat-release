//! Boundary between the pure evaluator and everything with an effect.
//!
//! The evaluator itself never touches files, the console, the network or other
//! processes. Output, the clock and every reserved-namespace API
//! (`FILE.*`, `UI.*`, `RUNTIME.*`, ...) go through this trait, which the Runtime
//! implements with capability checks before each side effect.

use carat_core::Span;

use crate::error::VmResult;
use crate::limits::Meter;
use crate::value::Value;

/// One call of `NAMESPACE.NAME(...)` with evaluated arguments.
pub struct ApiRequest<'a> {
    pub namespace: &'a str,
    pub name: &'a str,
    pub positional: Vec<Value>,
    /// Keyword arguments in source order (names are unique).
    pub keywords: Vec<(String, Value)>,
    pub file: &'a str,
    pub span: Span,
}

pub trait Host {
    /// `print` output (already joined, includes the `end` text). UTF-8.
    fn write_stdout(&mut self, text: &str) -> VmResult<()>;

    /// Seconds since the Unix epoch, for `time.time()` / `time.now_iso()`.
    fn unix_time(&mut self) -> f64;

    /// Offset of local time from UTC in seconds at the given Unix time, for
    /// `time.format(..., tz="local")` and `time.now_iso("local")`.
    fn local_utc_offset_seconds(&mut self, unix_seconds: f64) -> i32;

    /// Execute a reserved-namespace API. The host validates arguments against the
    /// catalog, checks capabilities and performs the effect, or returns
    /// `Stop::Raise` / `Stop::Exit` / `Stop::NotImplemented`. `meter` lets the host
    /// charge fuel for data-proportional work and check result sizes.
    fn call_api(&mut self, request: ApiRequest<'_>, meter: &mut Meter) -> VmResult<Value>;
}
