//! Carat evaluator. OS-independent and effect-free: all output, clock
//! access and reserved-namespace APIs go through [`host::Host`].
//!
//! Layout:
//! - `value`, `error`, `limits`, `host`, `fmt`: shared foundation.
//! - `ops`: operators, comparison, indexing, f-string formatting.
//! - `builtins`, `methods`: `api/stdlib.json` built-in functions and type methods.
//! - `stdlib`: pure standard modules math / json / time / path / re / csv.
//! - `interp`: statements, expressions, functions, exceptions, modules.

pub mod error;
pub mod fmt;
pub mod host;
pub mod limits;
pub mod value;

pub mod builtins;
pub mod format;
pub mod interp;
pub mod methods;
pub mod ops;
pub mod stdlib;

pub use error::{ExcKind, ExcValue, LimitKind, Stop, VmResult};
pub use host::{ApiRequest, Host};
pub use interp::{Interp, run_on_big_stack};
pub use limits::{Limits, Meter};
pub use value::Value;
