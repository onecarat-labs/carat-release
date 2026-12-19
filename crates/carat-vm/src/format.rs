//! Format specs of f-strings and `str.format` (`docs/GRAMMAR_EBNF.md` §1.7),
//! and exact decimal rounding shared with `round()`.
//!
//! Results follow Python's `format()` for the supported subset. Rust's own float
//! formatting is only used for conversions that are exact or correctly rounded
//! (`{:.N}` and `{:.Ne}` round the exact binary value half-to-even; checked by the
//! unit tests below), never for padding, signs or grouping.

use carat_core::lexer::FormatSpec;

use crate::error::VmResult;
use crate::fmt::{float_repr, to_str};
use crate::limits::Meter;
use crate::ops::{charge_bytes, index_err, key_err, new_str, type_err, value_err};
use crate::stdlib::Args;
use crate::value::Value;

/// A finite binary64 has at most 1074 fractional and 309 integer decimal digits.
const EXACT_FRACTION_DIGITS: usize = 1100;
/// A finite binary64 has at most 767 significant decimal digits.
const EXACT_SIGNIFICANT_DIGITS: usize = 800;

/// `format(value, spec)` for one replacement field. An empty spec is `str(value)`.
pub fn format_value(v: &Value, spec_text: &str, m: &mut Meter) -> VmResult<String> {
    if spec_text.is_empty() {
        return to_str(v, m);
    }
    let Some(spec) = FormatSpec::parse(spec_text) else {
        return Err(value_err(format!("invalid format spec {}", crate::ops::clip(spec_text))));
    };
    let width = u64::from(spec.width.unwrap_or(0));
    let precision = u64::from(spec.precision.unwrap_or(0));
    m.check_str_len(width.saturating_add(precision))?;
    m.charge(1 + (width + precision) / 8)?;
    match v {
        Value::Str(s) => fmt_text(s.as_str(), "str", &spec),
        Value::Bool(b) => fmt_text(if *b { "True" } else { "False" }, "bool", &spec),
        Value::Int(i) => fmt_int(*i, &spec),
        Value::Float(f) => fmt_float(*f, "float", &spec),
        other => Err(type_err(format!(
            "a '{}' value does not support the format spec {}",
            other.type_name(),
            crate::ops::clip(spec_text)
        ))),
    }
}

fn bad_code(code: char, type_name: &str) -> crate::error::Stop {
    value_err(format!("unknown format code '{code}' for a value of type '{type_name}'"))
}

fn pad(body: String, width: usize, fill: char, align: char) -> String {
    let n = body.chars().count();
    if n >= width {
        return body;
    }
    let total = width - n;
    let (left, right) = match align {
        '<' => (0, total),
        '^' => (total / 2, total - total / 2),
        _ => (total, 0),
    };
    let mut out = String::with_capacity(body.len() + total);
    out.extend(std::iter::repeat_n(fill, left));
    out.push_str(&body);
    out.extend(std::iter::repeat_n(fill, right));
    out
}

fn fmt_text(s: &str, type_name: &str, spec: &FormatSpec) -> VmResult<String> {
    if let Some(t) = spec.ty
        && t != 's'
    {
        return Err(bad_code(t, type_name));
    }
    if spec.sign.is_some() {
        return Err(value_err(format!("a sign is not allowed in a format spec for '{type_name}'")));
    }
    if spec.comma {
        return Err(value_err(format!("',' is not allowed in a format spec for '{type_name}'")));
    }
    let body: String = match spec.precision {
        Some(p) => s.chars().take(p as usize).collect(),
        None => s.to_string(),
    };
    let fill = spec.fill.unwrap_or(if spec.zero { '0' } else { ' ' });
    Ok(pad(body, spec.width.unwrap_or(0) as usize, fill, spec.align.unwrap_or('<')))
}

/// Insert `,` every three digits of an all-digit string.
fn group_thousands(digits: &str) -> String {
    let n = digits.len();
    let mut out = String::with_capacity(n + n / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (n - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Sign, integer digits and the rest (`.25`, `e+03`, `%`) of a formatted number.
struct Num {
    sign: &'static str,
    int_digits: String,
    rest: String,
    /// False for `inf` / `nan`: no grouping.
    numeric: bool,
}

fn finish_number(num: Num, spec: &FormatSpec) -> String {
    let width = spec.width.unwrap_or(0) as usize;
    let Num { sign, mut int_digits, rest, numeric } = num;
    let zero_pad = spec.zero && spec.align.is_none();
    if zero_pad {
        // Sign-aware zero padding: zeros go between the sign and the digits, and
        // take part in the thousands grouping (Python: format(1234, '08,') == '0,001,234').
        let needed = width.saturating_sub(sign.len() + rest.chars().count());
        if numeric && spec.comma {
            let mut n = int_digits.len();
            while n + (n.saturating_sub(1)) / 3 < needed {
                n += 1;
            }
            let zeros = n - int_digits.len();
            int_digits = format!("{}{}", "0".repeat(zeros), int_digits);
            int_digits = group_thousands(&int_digits);
        } else if int_digits.len() < needed {
            int_digits = format!("{}{}", "0".repeat(needed - int_digits.len()), int_digits);
        }
        return format!("{sign}{int_digits}{rest}");
    }
    if numeric && spec.comma {
        int_digits = group_thousands(&int_digits);
    }
    let fill = spec.fill.unwrap_or(if spec.zero { '0' } else { ' ' });
    pad(format!("{sign}{int_digits}{rest}"), width, fill, spec.align.unwrap_or('>'))
}

fn sign_of(negative: bool, spec: &FormatSpec) -> &'static str {
    if negative {
        "-"
    } else if spec.sign == Some('+') {
        "+"
    } else {
        ""
    }
}

fn fmt_int(i: i64, spec: &FormatSpec) -> VmResult<String> {
    let digits = match spec.ty {
        None | Some('d') => {
            if spec.precision.is_some() {
                return Err(value_err("a precision is not allowed in an integer format spec"));
            }
            i.unsigned_abs().to_string()
        }
        Some('x') => {
            if spec.precision.is_some() {
                return Err(value_err("a precision is not allowed in an integer format spec"));
            }
            if spec.comma {
                return Err(value_err("',' cannot be combined with format code 'x'"));
            }
            format!("{:x}", i.unsigned_abs())
        }
        Some('f' | 'e' | '%') => return fmt_float(i as f64, "int", spec),
        Some(t) => return Err(bad_code(t, "int")),
    };
    Ok(finish_number(Num { sign: sign_of(i < 0, spec), int_digits: digits, rest: String::new(), numeric: true }, spec))
}

/// `{:.prec}` of a non-negative finite float, correctly rounded, for any precision.
pub(crate) fn fixed(a: f64, prec: usize) -> String {
    if prec > EXACT_FRACTION_DIGITS {
        // Digits past the 1074th are exactly zero.
        let mut s = format!("{:.*}", EXACT_FRACTION_DIGITS, a);
        s.extend(std::iter::repeat_n('0', prec - EXACT_FRACTION_DIGITS));
        s
    } else {
        format!("{:.*}", prec, a)
    }
}

/// Mantissa text (with `prec` fraction digits) and decimal exponent of a
/// non-negative finite float, correctly rounded.
fn sci_parts(a: f64, prec: usize) -> (String, i32) {
    let p = prec.min(EXACT_SIGNIFICANT_DIGITS);
    let s = format!("{:.*e}", p, a);
    let (mant, exp) = s.split_once('e').unwrap_or((s.as_str(), "0"));
    let mut mant = mant.to_string();
    if prec > p {
        mant.extend(std::iter::repeat_n('0', prec - p));
    }
    (mant, exp.parse().unwrap_or(0))
}

fn exp_text(exp: i32) -> String {
    format!("e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.unsigned_abs())
}

fn strip_zeros(s: &str) -> &str {
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.') } else { s }
}

fn fmt_float(f: f64, type_name: &str, spec: &FormatSpec) -> VmResult<String> {
    if let Some(t @ ('d' | 'x' | 's')) = spec.ty {
        return Err(bad_code(t, type_name));
    }
    let negative = !f.is_nan() && f.is_sign_negative();
    let sign = sign_of(negative, spec);
    let a = f.abs();
    let percent = spec.ty == Some('%');
    if !a.is_finite() {
        let mut rest = String::new();
        if percent {
            rest.push('%');
        }
        let word = if a.is_nan() { "nan" } else { "inf" };
        return Ok(finish_number(Num { sign, int_digits: word.to_string(), rest, numeric: false }, spec));
    }
    let text: String = match spec.ty {
        Some('f') => fixed(a, spec.precision.unwrap_or(6) as usize),
        Some('%') => fixed(a * 100.0, spec.precision.unwrap_or(6) as usize),
        Some('e') => {
            let (mant, exp) = sci_parts(a, spec.precision.unwrap_or(6) as usize);
            format!("{mant}{}", exp_text(exp))
        }
        _ => match spec.precision {
            None => float_repr(a),
            Some(p) => {
                // Python: like 'g', but fixed notation keeps at least one fraction
                // digit and scientific notation starts at exponent >= p - 1.
                let p = (p as usize).max(1);
                let (mant, exp) = if a == 0.0 { ("0".to_string(), 0) } else { sci_parts(a, p - 1) };
                if exp >= -4 && (exp as i64) < (p as i64) - 1 {
                    let decimals = (p as i64 - 1 - exp as i64).max(0) as usize;
                    let s = fixed(a, decimals);
                    let s = strip_zeros(&s);
                    if s.contains('.') { s.to_string() } else { format!("{s}.0") }
                } else {
                    format!("{}{}", strip_zeros(&mant), exp_text(exp))
                }
            }
        },
    };
    // `(a * 100.0)` may overflow to infinity for '%'.
    if text.starts_with("inf") || text.starts_with("NaN") || text.starts_with("nan") {
        let rest = if percent { "%".to_string() } else { String::new() };
        return Ok(finish_number(Num { sign, int_digits: "inf".to_string(), rest, numeric: false }, spec));
    }
    let split = text.find(['.', 'e']).unwrap_or(text.len());
    let (int_digits, tail) = text.split_at(split);
    let mut rest = tail.to_string();
    if percent {
        rest.push('%');
    }
    Ok(finish_number(Num { sign, int_digits: int_digits.to_string(), rest, numeric: true }, spec))
}

// ---- str.format ---------------------------------------------------------------------

/// `template.format(*positional, **keywords)`.
pub fn str_format(template: &str, args: &Args, m: &mut Meter) -> VmResult<Value> {
    charge_bytes(m, template.len())?;
    let limit_bytes = m.limits.max_str_code_points.saturating_mul(4);
    let mut out = String::with_capacity(template.len());
    let mut auto_index: usize = 0;
    let mut used_auto = false;
    let mut used_manual = false;
    let mut chars = template.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '{' => {
                if matches!(chars.peek(), Some((_, '{'))) {
                    chars.next();
                    out.push('{');
                    continue;
                }
                let start = i + 1;
                let mut end = None;
                for (j, d) in chars.by_ref() {
                    match d {
                        '}' => {
                            end = Some(j);
                            break;
                        }
                        '{' => {
                            return Err(value_err("nested replacement fields are not supported in str.format()"));
                        }
                        _ => {}
                    }
                }
                let Some(end) = end else {
                    return Err(value_err("'{' without a matching '}' in the format string"));
                };
                let field = &template[start..end];
                let (name, spec) = match field.split_once(':') {
                    Some((n, s)) => (n, s),
                    None => (field, ""),
                };
                if name.contains('!') {
                    return Err(value_err("conversions such as !r are not supported in str.format()"));
                }
                if name.contains(['.', '[', ']']) {
                    return Err(value_err("attribute or index access inside a format field is not supported"));
                }
                let value: &Value = if name.is_empty() {
                    if used_manual {
                        return Err(value_err("cannot mix automatic '{}' and numbered '{0}' fields"));
                    }
                    used_auto = true;
                    let v = args.positional.get(auto_index).ok_or_else(|| {
                        index_err(format!("format field {auto_index} has no matching positional argument"))
                    })?;
                    auto_index += 1;
                    v
                } else if name.bytes().all(|b| b.is_ascii_digit()) {
                    if used_auto {
                        return Err(value_err("cannot mix automatic '{}' and numbered '{0}' fields"));
                    }
                    used_manual = true;
                    let idx: usize = name.parse().map_err(|_| index_err(format!("format field index {name} is too large")))?;
                    args.positional
                        .get(idx)
                        .ok_or_else(|| index_err(format!("format field {idx} has no matching positional argument")))?
                } else {
                    match args.keywords.iter().find(|(k, _)| k == name) {
                        Some((_, v)) => v,
                        None => return Err(key_err(name)),
                    }
                };
                out.push_str(&format_value(value, spec, m)?);
                if out.len() as u64 > limit_bytes {
                    m.check_str_len(out.chars().count() as u64)?;
                }
            }
            '}' => {
                if matches!(chars.peek(), Some((_, '}'))) {
                    chars.next();
                    out.push('}');
                } else {
                    return Err(value_err("single '}' in the format string (write '}}' for a literal brace)"));
                }
            }
            c => out.push(c),
        }
    }
    new_str(out, m)
}

// ---- exact decimal rounding (round()) -------------------------------------------------

/// Round a finite, non-negative float half-to-even at `ndigits` decimal places
/// (negative: tens, hundreds, ...) on its exact binary value. Returns the decimal
/// text of the result.
pub(crate) fn round_decimal_text(a: f64, ndigits: i32) -> String {
    // Exact decimal expansion: enough fraction digits for any binary64.
    let exact = format!("{:.*}", EXACT_FRACTION_DIGITS, a);
    let (int_part, frac_part) = exact.split_once('.').unwrap_or((exact.as_str(), ""));
    let mut digits: Vec<u8> = Vec::with_capacity(int_part.len() + frac_part.len());
    digits.extend(int_part.bytes().map(|b| b - b'0'));
    digits.extend(frac_part.bytes().map(|b| b - b'0'));
    let point = int_part.len() as i64;
    let cut = point + i64::from(ndigits);
    if cut >= digits.len() as i64 {
        return exact;
    }
    let (mut kept, rest): (Vec<u8>, &[u8]) =
        if cut <= 0 { (vec![0], &digits[..]) } else { (digits[..cut as usize].to_vec(), &digits[cut as usize..]) };
    // When cut < 0 the value is below a tenth of the rounding unit: never rounds up.
    let round_up = if cut < 0 {
        false
    } else {
        match rest.first() {
            Some(d) if *d > 5 => true,
            Some(5) => {
                let exact_half = rest[1..].iter().all(|d| *d == 0);
                if exact_half { kept.last().is_some_and(|d| d % 2 == 1) } else { true }
            }
            _ => false,
        }
    };
    if round_up {
        let mut i = kept.len();
        loop {
            if i == 0 {
                kept.insert(0, 1);
                break;
            }
            i -= 1;
            if kept[i] == 9 {
                kept[i] = 0;
            } else {
                kept[i] += 1;
                break;
            }
        }
    }
    let mut text: String = kept.iter().map(|d| (b'0' + d) as char).collect();
    if ndigits > 0 {
        let nd = ndigits as usize;
        while text.len() <= nd {
            text.insert(0, '0');
        }
        text.insert(text.len() - nd, '.');
    } else {
        text.extend(std::iter::repeat_n('0', (-ndigits) as usize));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The interpreter relies on these properties of Rust's float formatting.
    #[test]
    fn rust_fixed_formatting_rounds_exact_value_half_even() {
        assert_eq!(format!("{:.0}", 0.5f64), "0");
        assert_eq!(format!("{:.0}", 1.5f64), "2");
        assert_eq!(format!("{:.0}", 2.5f64), "2");
        assert_eq!(format!("{:.1}", 0.25f64), "0.2");
        assert_eq!(format!("{:.1}", 0.35f64), "0.3"); // 0.35 is below the tie in binary
        assert_eq!(format!("{:.2}", 0.125f64), "0.12");
        assert_eq!(format!("{:.2}", 2.675f64), "2.67");
        assert_eq!(format!("{:.2}", 1.005f64), "1.00");
        assert_eq!(format!("{:.2e}", 1.125f64), "1.12e0");
        assert_eq!(format!("{:.2e}", 9.995f64), "9.99e0"); // 9.995 is below the tie in binary
        assert_eq!(format!("{:.1e}", 9.96f64), "1.0e1");
        assert_eq!(format!("{:.3}", 1e21f64), "1000000000000000000000.000");
        // Exact expansion of the smallest subnormal ends in ...625 after 1074 digits.
        let tiny = format!("{:.1100}", 5e-324f64);
        assert!(tiny.starts_with("0.000"));
        assert!(tiny.trim_end_matches('0').ends_with("625"));
        assert_eq!(tiny.trim_end_matches('0').len(), 2 + 1074);
        assert_eq!(format!("{:.20}", 0.1f64), "0.10000000000000000555");
    }

    #[test]
    fn exact_rounding() {
        assert_eq!(round_decimal_text(2.675, 2), "2.67");
        assert_eq!(round_decimal_text(0.125, 2), "0.12");
        assert_eq!(round_decimal_text(0.375, 2), "0.38");
        assert_eq!(round_decimal_text(1234.5, -2), "1200");
        assert_eq!(round_decimal_text(1250.0, -2), "1200");
        assert_eq!(round_decimal_text(1350.0, -2), "1400");
        assert_eq!(round_decimal_text(1250.5, -2), "1300");
        assert_eq!(round_decimal_text(0.5, 0), "0");
        assert_eq!(round_decimal_text(1.5, 0), "2");
        assert_eq!(round_decimal_text(999.9, 0), "1000");
        assert_eq!(round_decimal_text(0.999, 2), "1.00");
        assert_eq!(round_decimal_text(4.0, -1), "00");
        assert_eq!(round_decimal_text(5.0, -1), "00");
        assert_eq!(round_decimal_text(15.0, -1), "20");
        assert_eq!(round_decimal_text(6.0, -1), "10");
        assert_eq!(round_decimal_text(3.0, -3), "0000");
        assert_eq!(round_decimal_text(0.001, 2), "0.00");
    }

    #[test]
    fn grouping() {
        assert_eq!(group_thousands("1"), "1");
        assert_eq!(group_thousands("123"), "123");
        assert_eq!(group_thousands("1234"), "1,234");
        assert_eq!(group_thousands("1234567"), "1,234,567");
    }
}
