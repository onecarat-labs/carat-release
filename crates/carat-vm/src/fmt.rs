//! Text forms of values: `str()`, `repr()`, and Python-compatible float text.
//! Shared by print, f-strings, json and csv.

use std::fmt::Write;

use crate::error::{Stop, VmResult};
use crate::limits::Meter;
use crate::value::Value;

/// Python `repr(float)`: shortest digits that round-trip, fixed notation when the
/// decimal point position is in -3..=16, otherwise `d.ddde+XX`.
pub fn float_repr(f: f64) -> String {
    if f.is_nan() {
        return "nan".to_string();
    }
    if f.is_infinite() {
        return if f > 0.0 { "inf".to_string() } else { "-inf".to_string() };
    }
    if f == 0.0 {
        return if f.is_sign_negative() { "-0.0".to_string() } else { "0.0".to_string() };
    }
    // Rust's `{:e}` prints the shortest round-trip digits: "-1.2345e-5".
    let sci = format!("{:e}", f.abs());
    let (mantissa, exp) = sci.split_once('e').expect("exponent form");
    let exp: i32 = exp.parse().expect("exponent");
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let decpt = exp + 1; // position of the decimal point relative to `digits`
    let mut out = String::new();
    if f < 0.0 {
        out.push('-');
    }
    if (-3..=16).contains(&decpt) {
        if decpt <= 0 {
            out.push_str("0.");
            for _ in 0..(-decpt) {
                out.push('0');
            }
            out.push_str(&digits);
        } else if (decpt as usize) >= digits.len() {
            out.push_str(&digits);
            for _ in 0..(decpt as usize - digits.len()) {
                out.push('0');
            }
            out.push_str(".0");
        } else {
            out.push_str(&digits[..decpt as usize]);
            out.push('.');
            out.push_str(&digits[decpt as usize..]);
        }
    } else {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        let _ = write!(out, "e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs());
    }
    out
}

/// Python `repr(str)`: single quotes unless the text has `'` and no `"`.
pub fn str_repr(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || (0x7f..=0x9f).contains(&(c as u32)) => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// `str(value)`. Fails with ValueError (E_VALUE_DEPTH) when non-cyclic nesting is
/// deeper than `nesting_depth_values`; cycles print as `[...]` / `{...}`.
pub fn to_str(v: &Value, meter: &mut Meter) -> VmResult<String> {
    match v {
        Value::Str(s) => Ok(s.as_str().to_string()),
        Value::Exc(e) => Ok(e.message.clone()),
        _ => to_repr(v, meter),
    }
}

/// `repr(value)`.
pub fn to_repr(v: &Value, meter: &mut Meter) -> VmResult<String> {
    let mut out = String::new();
    let mut active: Vec<*const ()> = Vec::new();
    write_repr(v, &mut out, &mut active, meter)?;
    Ok(out)
}

fn write_repr(v: &Value, out: &mut String, active: &mut Vec<*const ()>, meter: &mut Meter) -> VmResult<()> {
    meter.tick()?;
    match v {
        Value::None => out.push_str("None"),
        Value::Bool(true) => out.push_str("True"),
        Value::Bool(false) => out.push_str("False"),
        Value::Int(i) => {
            let _ = write!(out, "{i}");
        }
        Value::Float(f) => out.push_str(&float_repr(*f)),
        Value::Str(s) => out.push_str(&str_repr(s.as_str())),
        Value::Exc(e) => {
            let _ = write!(out, "{}({})", e.kind.name(), str_repr(&e.message));
        }
        Value::List(l) => {
            let id = std::rc::Rc::as_ptr(l) as *const ();
            if active.contains(&id) {
                out.push_str("[...]");
                return Ok(());
            }
            enter(active, id, meter)?;
            out.push('[');
            let items = l.borrow();
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_repr(item, out, active, meter)?;
                check_len(out, meter)?;
            }
            out.push(']');
            active.pop();
        }
        Value::Dict(d) => {
            let id = std::rc::Rc::as_ptr(d) as *const ();
            if active.contains(&id) {
                out.push_str("{...}");
                return Ok(());
            }
            enter(active, id, meter)?;
            out.push('{');
            let map = d.borrow();
            for (i, (k, item)) in map.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&str_repr(k.as_str()));
                out.push_str(": ");
                write_repr(item, out, active, meter)?;
                check_len(out, meter)?;
            }
            out.push('}');
            active.pop();
        }
    }
    Ok(())
}

fn enter(active: &mut Vec<*const ()>, id: *const (), meter: &Meter) -> VmResult<()> {
    if active.len() as u32 >= meter.limits.nesting_depth_values {
        return Err(Stop::value_error("E_VALUE_DEPTH", format!("value is nested deeper than {} levels", meter.limits.nesting_depth_values)));
    }
    active.push(id);
    Ok(())
}

fn check_len(out: &str, meter: &mut Meter) -> VmResult<()> {
    // Bytes >= code points, so this is a conservative (early) check.
    if out.len() as u64 > meter.limits.max_str_code_points.saturating_mul(4) {
        return meter.check_str_len(out.chars().count() as u64);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn float_text_matches_python_repr() {
        let cases: &[(f64, &str)] = &[
            (1.0, "1.0"),
            (0.1, "0.1"),
            (3.5, "3.5"),
            (-2.5, "-2.5"),
            (100.0, "100.0"),
            (1e15, "1000000000000000.0"),
            (1e16, "1e+16"),
            (1.5e16, "1.5e+16"),
            (123456789012345680.0, "1.2345678901234568e+17"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (1.5e-7, "1.5e-07"),
            (1e100, "1e+100"),
            (1e-100, "1e-100"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1.0 / 3.0, "0.3333333333333333"),
            (2.0f64.powi(53), "9007199254740992.0"),
            (5e-324, "5e-324"),
            (1.7976931348623157e308, "1.7976931348623157e+308"),
            (-0.0, "-0.0"),
            (f64::INFINITY, "inf"),
            (f64::NEG_INFINITY, "-inf"),
        ];
        for (f, want) in cases {
            assert_eq!(float_repr(*f), *want, "{f:e}");
        }
        assert_eq!(float_repr(f64::NAN), "nan");
    }

    #[test]
    fn str_repr_matches_python() {
        assert_eq!(str_repr("a"), "'a'");
        assert_eq!(str_repr("it's"), "\"it's\"");
        assert_eq!(str_repr("say \"hi\""), "'say \"hi\"'");
        assert_eq!(str_repr("both ' and \""), "'both \\' and \"'");
        assert_eq!(str_repr("a\nb\t\\"), "'a\\nb\\t\\\\'");
        assert_eq!(str_repr("日本語"), "'日本語'");
        assert_eq!(str_repr("\u{1}"), "'\\x01'");
    }
}
