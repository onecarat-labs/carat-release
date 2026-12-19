//! `math`: constants and the ten functions of `api/stdlib.json`. Results follow
//! Python's `math` module; bool is not a number.

use crate::error::{ExcKind, Stop, VmResult};
use crate::value::Value;

use super::support::{D, Num, bind, no_function, num_arg, opt, req, value_error};
use super::{Args, StdCtx};

pub const FUNCTIONS: &[&str] = &["sqrt", "floor", "ceil", "sin", "cos", "log", "exp", "fabs", "isnan", "isinf"];
pub const CONSTANTS: &[&str] = &["pi", "e", "inf", "nan"];

pub fn constant(name: &str) -> Option<Value> {
    match name {
        "pi" => Some(Value::Float(std::f64::consts::PI)),
        "e" => Some(Value::Float(std::f64::consts::E)),
        "inf" => Some(Value::Float(f64::INFINITY)),
        "nan" => Some(Value::Float(f64::NAN)),
        _ => None,
    }
}

fn one(func: &str, args: Args) -> VmResult<Num> {
    let [x] = bind(func, &[req("x")], args)?;
    num_arg(func, "x", &x)
}

fn domain_error(func: &str, detail: &str) -> Stop {
    value_error(format!("{func}(): math domain error ({detail})"))
}

/// floor/ceil of a float as an int. `rounded` is already integral or non-finite.
fn float_to_int(func: &str, rounded: f64) -> VmResult<Value> {
    if rounded.is_nan() {
        return Err(value_error(format!("{func}(): cannot convert float NaN to an integer")));
    }
    // -2^63 is exactly representable; 2^63 is the first value that does not fit.
    const LOW: f64 = -9_223_372_036_854_775_808.0;
    const HIGH: f64 = 9_223_372_036_854_775_808.0;
    if (LOW..HIGH).contains(&rounded) {
        Ok(Value::Int(rounded as i64))
    } else {
        Err(Stop::raise(ExcKind::OverflowError, "E_INT_OVERFLOW", format!("{func}(): result is outside the signed 64-bit integer range")))
    }
}

pub fn call(function: &str, args: Args, _ctx: &mut StdCtx<'_>) -> VmResult<Value> {
    match function {
        "sqrt" => {
            let x = one("math.sqrt", args)?.as_f64();
            if x < 0.0 {
                return Err(domain_error("math.sqrt", "x is negative"));
            }
            Ok(Value::Float(x.sqrt()))
        }
        "floor" => match one("math.floor", args)? {
            Num::Int(i) => Ok(Value::Int(i)),
            Num::Float(f) => float_to_int("math.floor", f.floor()),
        },
        "ceil" => match one("math.ceil", args)? {
            Num::Int(i) => Ok(Value::Int(i)),
            Num::Float(f) => float_to_int("math.ceil", f.ceil()),
        },
        "sin" => {
            let x = one("math.sin", args)?.as_f64();
            if x.is_infinite() {
                return Err(domain_error("math.sin", "x is infinite"));
            }
            Ok(Value::Float(x.sin()))
        }
        "cos" => {
            let x = one("math.cos", args)?.as_f64();
            if x.is_infinite() {
                return Err(domain_error("math.cos", "x is infinite"));
            }
            Ok(Value::Float(x.cos()))
        }
        "log" => {
            let [x, base] = bind("math.log", &[req("x"), opt("base", D::None)], args)?;
            let x = num_arg("math.log", "x", &x)?.as_f64();
            let base = match &base {
                Value::None => None,
                other => Some(num_arg("math.log", "base", other)?.as_f64()),
            };
            if x <= 0.0 {
                return Err(domain_error("math.log", "x must be greater than 0"));
            }
            match base {
                None => Ok(Value::Float(x.ln())),
                Some(b) => {
                    if b <= 0.0 {
                        return Err(domain_error("math.log", "base must be greater than 0"));
                    }
                    if b == 1.0 {
                        return Err(domain_error("math.log", "base must not be 1"));
                    }
                    Ok(Value::Float(x.ln() / b.ln()))
                }
            }
        }
        "exp" => {
            let x = one("math.exp", args)?.as_f64();
            let y = x.exp();
            if y.is_infinite() && x.is_finite() {
                return Err(Stop::raise(ExcKind::OverflowError, "E_FLOAT_OVERFLOW", "math.exp(): math range error (result is too large for a float)"));
            }
            Ok(Value::Float(y))
        }
        "fabs" => Ok(Value::Float(one("math.fabs", args)?.as_f64().abs())),
        "isnan" => Ok(Value::Bool(matches!(one("math.isnan", args)?, Num::Float(f) if f.is_nan()))),
        "isinf" => Ok(Value::Bool(matches!(one("math.isinf", args)?, Num::Float(f) if f.is_infinite()))),
        _ => Err(no_function("math", function)),
    }
}
