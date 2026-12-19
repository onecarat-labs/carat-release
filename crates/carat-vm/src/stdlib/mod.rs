//! Pure standard modules (`api/stdlib.json#pure_modules`): math, json, time, path, re, csv.
//!
//! Contract with the interpreter:
//! - `is_module(name)` tells whether `import name` refers to a standard module.
//! - `constant(module, name)` returns module constants (`math.pi`).
//! - `call(module, function, args, ctx)` runs a function. Argument binding
//!   (positional/keyword/defaults, TypeError for wrong counts or unknown keywords)
//!   is done HERE, per function, following the `params` / `kw_only` / `variadic`
//!   lists in `api/stdlib.json`.
//!
//! Error codes used by these modules:
//! - TypeError `E_ARG_BINDING` (counts, unknown/duplicate keyword), `E_TYPE` (argument type).
//! - ValueError `E_VALUE` (bad value) and the specific `E_JSON_DECODE`, `E_VALUE_DEPTH`,
//!   `E_REGEX_UNSUPPORTED`, `E_REGEX_SYNTAX`, `E_REGEX_TOO_LARGE`, `E_CSV_FORMAT`.
//! - OverflowError `E_INT_OVERFLOW` (math.floor/ceil), `E_FLOAT_OVERFLOW` (math.exp).
//! - KeyError `E_KEY` (csv.format_dicts), AttributeError `E_ATTRIBUTE` (unknown function).
//!
//! Every function charges fuel in proportion to the size of its input before working
//! and checks result sizes before building them.

use crate::error::{Stop, VmResult};
use crate::host::Host;
use crate::limits::Meter;
use crate::value::Value;

mod csv;
mod json;
mod math;
mod path;
mod re;
mod support;
mod time;

/// Evaluated call arguments.
pub struct Args {
    pub positional: Vec<Value>,
    /// Keyword arguments in source order (names are unique).
    pub keywords: Vec<(String, Value)>,
}

/// What a standard-module function may use besides its arguments.
pub struct StdCtx<'a> {
    pub meter: &'a mut Meter,
    pub host: &'a mut dyn Host,
}

pub const MODULES: &[&str] = &["math", "json", "time", "path", "re", "csv"];

pub fn is_module(name: &str) -> bool {
    MODULES.contains(&name)
}

/// Function names of a standard module, or None if there is no such module.
pub fn functions(module: &str) -> Option<&'static [&'static str]> {
    match module {
        "math" => Some(math::FUNCTIONS),
        "json" => Some(json::FUNCTIONS),
        "time" => Some(time::FUNCTIONS),
        "path" => Some(path::FUNCTIONS),
        "re" => Some(re::FUNCTIONS),
        "csv" => Some(csv::FUNCTIONS),
        _ => None,
    }
}

/// Constant names of a standard module (empty for modules without constants).
pub fn constants(module: &str) -> &'static [&'static str] {
    match module {
        "math" => math::CONSTANTS,
        _ => &[],
    }
}

/// Value of a module constant, or None if the module has no such constant.
pub fn constant(module: &str, name: &str) -> Option<Value> {
    match module {
        "math" => math::constant(name),
        _ => None,
    }
}

/// True when `module.function` exists (used for AttributeError vs call).
pub fn has_function(module: &str, function: &str) -> bool {
    functions(module).is_some_and(|names| names.contains(&function))
}

/// Call `module.function(args)`. An unknown function is AttributeError (E_ATTRIBUTE).
pub fn call(module: &str, function: &str, args: Args, ctx: &mut StdCtx<'_>) -> VmResult<Value> {
    ctx.meter.tick()?;
    match module {
        "math" => math::call(function, args, ctx),
        "json" => json::call(function, args, ctx),
        "time" => time::call(function, args, ctx),
        "path" => path::call(function, args, ctx),
        "re" => re::call(function, args, ctx),
        "csv" => csv::call(function, args, ctx),
        _ => Err(Stop::Internal(format!("stdlib::call: '{}' is not a standard module", support::clip(module)))),
    }
}
