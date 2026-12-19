//! Built-in functions of `api/stdlib.json#builtins` (all except `isinstance`,
//! whose second argument is syntax and is handled by the interpreter through
//! [`isinstance_check`]).

use std::cmp::Ordering;

use crate::error::{Stop, VmResult};
use crate::fmt::{to_repr, to_str};
use crate::host::Host;
use crate::limits::Meter;
use crate::ops::{self, arg_err, new_list, new_str, overflow, type_err, value_err};
use crate::stdlib::Args;
use crate::value::{DictMap, Key, Value};

pub const NAMES: &[&str] = &[
    "print",
    "len",
    "range",
    "int",
    "float",
    "str",
    "bool",
    "list",
    "dict",
    "abs",
    "min",
    "max",
    "sum",
    "round",
    "sorted",
    "reversed",
    "enumerate",
    "zip",
    "any",
    "all",
    "repr",
    "isinstance",
];

pub fn is_builtin(name: &str) -> bool {
    NAMES.contains(&name)
}

/// Built-ins that accept an exception value as an argument.
pub fn accepts_exception(name: &str) -> bool {
    matches!(name, "print" | "str" | "repr" | "bool")
}

// ---- argument binding ---------------------------------------------------------------

/// Bind call arguments to named parameters. `required` leading parameters must be
/// given; parameters from index `kw_only_from` on can only be passed by keyword.
pub fn bind(
    fname: &str,
    args: Args,
    names: &[&str],
    required: usize,
    kw_only_from: usize,
) -> VmResult<Vec<Option<Value>>> {
    let Args { positional, keywords } = args;
    let max_pos = kw_only_from.min(names.len());
    if positional.len() > max_pos {
        return Err(arg_err(format!(
            "{fname}() takes at most {max_pos} positional argument(s) but {} were given",
            positional.len()
        )));
    }
    let mut slots: Vec<Option<Value>> = vec![None; names.len()];
    for (slot, v) in slots.iter_mut().zip(positional) {
        *slot = Some(v);
    }
    for (k, v) in keywords {
        match names.iter().position(|n| *n == k) {
            None => return Err(arg_err(format!("{fname}() has no parameter named '{k}'"))),
            Some(i) => {
                if slots[i].is_some() {
                    return Err(arg_err(format!("{fname}() got more than one value for parameter '{k}'")));
                }
                slots[i] = Some(v);
            }
        }
    }
    for (i, name) in names.iter().enumerate().take(required) {
        if slots[i].is_none() {
            return Err(arg_err(format!("{fname}() is missing the required argument '{name}'")));
        }
    }
    Ok(slots)
}

pub fn no_keywords(fname: &str, args: &Args) -> VmResult<()> {
    match args.keywords.first() {
        Some((k, _)) => Err(arg_err(format!("{fname}() takes no keyword arguments (got '{k}')"))),
        None => Ok(()),
    }
}

/// Take a bound slot (required slots are always present after [`bind`]).
pub fn take(slots: &mut [Option<Value>], i: usize) -> Value {
    slots.get_mut(i).and_then(Option::take).unwrap_or(Value::None)
}

pub fn want_int(fname: &str, pname: &str, v: &Value) -> VmResult<i64> {
    match v {
        Value::Int(i) => Ok(*i),
        other => Err(type_err(format!("{fname}(): '{pname}' must be int, not '{}'", other.type_name()))),
    }
}

pub fn want_bool(fname: &str, pname: &str, v: &Value) -> VmResult<bool> {
    match v {
        Value::Bool(b) => Ok(*b),
        other => Err(type_err(format!("{fname}(): '{pname}' must be bool, not '{}'", other.type_name()))),
    }
}

pub fn want_str<'a>(fname: &str, pname: &str, v: &'a Value) -> VmResult<&'a str> {
    match v {
        Value::Str(s) => Ok(s.as_str()),
        other => Err(type_err(format!("{fname}(): '{pname}' must be str, not '{}'", other.type_name()))),
    }
}

/// Items of a list, code points of a str or keys of a dict as a new vector.
pub fn iter_values(fname: &str, v: &Value, m: &mut Meter) -> VmResult<Vec<Value>> {
    match v {
        Value::List(l) => {
            let items = l.borrow();
            m.charge(1 + items.len() as u64)?;
            Ok(items.clone())
        }
        Value::Str(s) => {
            m.check_list_len(s.char_len() as u64)?;
            m.charge(1 + s.char_len() as u64)?;
            let mut buf = [0u8; 4];
            Ok(s.as_str().chars().map(|c| Value::str(&*c.encode_utf8(&mut buf))).collect())
        }
        Value::Dict(d) => {
            let map = d.borrow();
            m.charge(1 + map.len() as u64)?;
            Ok(map.keys().map(Key::to_value).collect())
        }
        other => Err(type_err(format!("{fname}() needs a list, str or dict, not '{}'", other.type_name()))),
    }
}

// ---- dispatcher ---------------------------------------------------------------------

pub fn call(name: &str, args: Args, m: &mut Meter, host: &mut dyn Host) -> VmResult<Value> {
    match name {
        "print" => b_print(args, m, host),
        "len" => {
            let mut a = bind("len", args, &["x"], 1, 1)?;
            match take(&mut a, 0) {
                Value::Str(s) => Ok(Value::Int(s.char_len() as i64)),
                Value::List(l) => Ok(Value::Int(l.len() as i64)),
                Value::Dict(d) => Ok(Value::Int(d.len() as i64)),
                other => Err(type_err(format!("len() needs a str, list or dict, not '{}'", other.type_name()))),
            }
        }
        "range" => {
            let (start, stop, step) = range_args(args)?;
            let n = range_len(start, stop, step);
            m.check_list_len(n)?;
            m.charge(1 + n)?;
            let mut out = Vec::with_capacity(n as usize);
            let mut cur = start;
            for _ in 0..n {
                out.push(Value::Int(cur));
                cur = cur.wrapping_add(step);
            }
            new_list(out, m)
        }
        "int" => b_int(args),
        "float" => b_float(args),
        "str" => {
            let mut a = bind("str", args, &["x"], 0, 1)?;
            match a[0].take() {
                None => Ok(Value::str("")),
                Some(v @ Value::Str(_)) => Ok(v),
                Some(v) => {
                    let s = to_str(&v, m)?;
                    new_str(s, m)
                }
            }
        }
        "repr" => {
            let mut a = bind("repr", args, &["x"], 1, 1)?;
            let s = to_repr(&take(&mut a, 0), m)?;
            new_str(s, m)
        }
        "bool" => {
            let mut a = bind("bool", args, &["x"], 0, 1)?;
            Ok(Value::Bool(a[0].take().is_some_and(|v| v.truthy())))
        }
        "list" => {
            let mut a = bind("list", args, &["x"], 0, 1)?;
            match a[0].take() {
                None => Ok(Value::list(Vec::new())),
                Some(v) => {
                    let items = iter_values("list", &v, m)?;
                    new_list(items, m)
                }
            }
        }
        "dict" => b_dict(args, m),
        "abs" => {
            let mut a = bind("abs", args, &["x"], 1, 1)?;
            match take(&mut a, 0) {
                Value::Int(i) => i
                    .checked_abs()
                    .map(Value::Int)
                    .ok_or_else(|| overflow(format!("abs({i}) is outside the signed 64-bit range"))),
                Value::Float(f) => Ok(Value::Float(f.abs())),
                other => Err(type_err(format!("abs() needs an int or float, not '{}'", other.type_name()))),
            }
        }
        "min" => min_max("min", args, m),
        "max" => min_max("max", args, m),
        "sum" => b_sum(args, m),
        "round" => b_round(args, m),
        "sorted" => {
            let mut a = bind("sorted", args, &["items", "by", "reverse"], 1, 1)?;
            let items = iter_values("sorted", &take(&mut a, 0), m)?;
            let by = a[1].take().unwrap_or(Value::None);
            let reverse = match a[2].take() {
                None => false,
                Some(v) => want_bool("sorted", "reverse", &v)?,
            };
            let out = sort_values("sorted", items, &by, reverse, m)?;
            new_list(out, m)
        }
        "reversed" => {
            let mut a = bind("reversed", args, &["items"], 1, 1)?;
            let v = take(&mut a, 0);
            if matches!(v, Value::Dict(_)) {
                return Err(type_err("reversed() needs a list or str, not 'dict'"));
            }
            let mut items = iter_values("reversed", &v, m)?;
            items.reverse();
            new_list(items, m)
        }
        "enumerate" => {
            let mut a = bind("enumerate", args, &["items", "start"], 1, 2)?;
            let items = iter_values("enumerate", &take(&mut a, 0), m)?;
            let start = match a[1].take() {
                None => 0,
                Some(v) => want_int("enumerate", "start", &v)?,
            };
            if start.checked_add(items.len() as i64).is_none() {
                return Err(overflow("enumerate() index is outside the signed 64-bit range"));
            }
            m.charge(items.len() as u64)?;
            let out: Vec<Value> = items
                .into_iter()
                .enumerate()
                .map(|(i, v)| Value::list(vec![Value::Int(start.wrapping_add(i as i64)), v]))
                .collect();
            new_list(out, m)
        }
        "zip" => {
            no_keywords("zip", &args)?;
            let mut columns: Vec<Vec<Value>> = Vec::with_capacity(args.positional.len());
            for v in &args.positional {
                columns.push(iter_values("zip", v, m)?);
            }
            let n = columns.iter().map(Vec::len).min().unwrap_or(0);
            m.charge(1 + (n as u64).saturating_mul(columns.len() as u64 + 1))?;
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                out.push(Value::list(columns.iter().map(|c| c[i].clone()).collect()));
            }
            new_list(out, m)
        }
        "any" | "all" => {
            let mut a = bind(name, args, &["items"], 1, 1)?;
            let v = take(&mut a, 0);
            let Value::List(l) = &v else {
                return Err(type_err(format!("{name}() needs a list, not '{}'", v.type_name())));
            };
            let items = l.borrow();
            m.charge(1 + items.len() as u64)?;
            let want_any = name == "any";
            let found = items.iter().any(|x| x.truthy() == want_any);
            Ok(Value::Bool(found == want_any))
        }
        "isinstance" => Err(type_err("isinstance() needs a value and a type name written literally, e.g. isinstance(x, int)")),
        _ => Err(Stop::Internal(format!("unknown built-in function '{name}'"))),
    }
}

// ---- print --------------------------------------------------------------------------

fn b_print(args: Args, m: &mut Meter, host: &mut dyn Host) -> VmResult<Value> {
    let mut sep: Option<Value> = None;
    let mut end: Option<Value> = None;
    for (k, v) in args.keywords {
        match k.as_str() {
            "sep" => sep = Some(v),
            "end" => end = Some(v),
            other => {
                return Err(arg_err(format!("print() has no parameter named '{other}' (only sep= and end=)")));
            }
        }
    }
    let sep = match &sep {
        None => " ",
        Some(v) => want_str("print", "sep", v)?,
    };
    let end = match &end {
        None => "\n",
        Some(v) => want_str("print", "end", v)?,
    };
    let limit_bytes = m.limits.max_str_code_points.saturating_mul(4);
    let mut out = String::new();
    for (i, v) in args.positional.iter().enumerate() {
        if i > 0 {
            out.push_str(sep);
        }
        match v {
            Value::Str(s) => out.push_str(s.as_str()),
            other => out.push_str(&to_str(other, m)?),
        }
        if out.len() as u64 > limit_bytes {
            m.check_str_len(out.chars().count() as u64)?;
        }
    }
    out.push_str(end);
    ops::charge_bytes(m, out.len())?;
    host.write_stdout(&out)?;
    Ok(Value::None)
}

// ---- conversions --------------------------------------------------------------------

/// Whitespace as Python's `str.isspace` / `str.split()` / `str.strip()` see it.
pub fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Base-10 integer literal with optional sign and single `_` between digits.
/// `None`: not a literal. `Some(None)`: outside 64-bit.
fn parse_int_text(text: &str) -> Option<Option<i64>> {
    let t = text.trim_matches(is_space);
    let (neg, digits) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let bytes = digits.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_digit() || !bytes[bytes.len() - 1].is_ascii_digit() {
        return None;
    }
    let mut acc: Option<i64> = Some(0);
    let mut prev_underscore = false;
    for b in bytes {
        match b {
            b'0'..=b'9' => {
                prev_underscore = false;
                let d = i64::from(b - b'0');
                // Accumulate as a negative number so that -2^63 parses.
                acc = acc.and_then(|a| a.checked_mul(10)).and_then(|a| a.checked_sub(d));
            }
            b'_' if !prev_underscore => prev_underscore = true,
            _ => return None,
        }
    }
    Some(match (acc, neg) {
        (Some(a), true) => Some(a),
        (Some(a), false) => a.checked_neg(),
        (None, _) => None,
    })
}

fn b_int(args: Args) -> VmResult<Value> {
    let mut a = bind("int", args, &["x"], 0, 1)?;
    match a[0].take() {
        None => Ok(Value::Int(0)),
        Some(Value::Int(i)) => Ok(Value::Int(i)),
        Some(Value::Bool(b)) => Ok(Value::Int(i64::from(b))),
        Some(Value::Float(f)) => float_to_int(f, "int()"),
        Some(Value::Str(s)) => match parse_int_text(s.as_str()) {
            Some(Some(i)) => Ok(Value::Int(i)),
            Some(None) => Err(overflow(format!("int(): {} is outside the signed 64-bit range", ops::clip(s.as_str())))),
            None => Err(value_err(format!("int(): {} is not a base-10 integer", ops::clip(s.as_str())))),
        },
        Some(other) => Err(type_err(format!("int() needs an int, float, str or bool, not '{}'", other.type_name()))),
    }
}

/// Truncate toward zero with range checks (also used by `round`).
pub fn float_to_int(f: f64, what: &str) -> VmResult<Value> {
    if f.is_nan() {
        return Err(value_err(format!("{what}: cannot convert NaN to int")));
    }
    let t = f.trunc();
    // -2^63 is representable; 2^63 is the first value out of range.
    if f.is_infinite() || !(-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&t) {
        return Err(overflow(format!(
            "{what}: {} is outside the signed 64-bit range",
            crate::fmt::float_repr(f)
        )));
    }
    Ok(Value::Int(t as i64))
}

/// Python's float literal grammar (after trimming): sign, digits with single
/// underscores, optional fraction and exponent, or inf / infinity / nan.
fn parse_float_text(text: &str) -> Option<f64> {
    let t = text.trim_matches(is_space);
    let body = t.strip_prefix(['+', '-']).unwrap_or(t);
    let lower = body.to_ascii_lowercase();
    if matches!(lower.as_str(), "inf" | "infinity" | "nan") {
        let v = if lower == "nan" { f64::NAN } else { f64::INFINITY };
        return Some(if t.starts_with('-') { -v } else { v });
    }
    // digitpart = digit ('_'? digit)*
    fn digitpart(b: &[u8], mut i: usize) -> Option<usize> {
        if !b.get(i)?.is_ascii_digit() {
            return None;
        }
        i += 1;
        loop {
            match b.get(i) {
                Some(c) if c.is_ascii_digit() => i += 1,
                Some(b'_') if b.get(i + 1).is_some_and(u8::is_ascii_digit) => i += 2,
                _ => return Some(i),
            }
        }
    }
    let b = body.as_bytes();
    let mut i = 0;
    let mut any_digits = false;
    if let Some(j) = digitpart(b, i) {
        i = j;
        any_digits = true;
    }
    if b.get(i) == Some(&b'.') {
        i += 1;
        if let Some(j) = digitpart(b, i) {
            i = j;
            any_digits = true;
        }
    }
    if !any_digits {
        return None;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        i = digitpart(b, i)?;
    }
    if i != b.len() {
        return None;
    }
    let cleaned: String = t.chars().filter(|c| *c != '_').collect();
    cleaned.parse::<f64>().ok()
}

fn b_float(args: Args) -> VmResult<Value> {
    let mut a = bind("float", args, &["x"], 0, 1)?;
    match a[0].take() {
        None => Ok(Value::Float(0.0)),
        Some(Value::Float(f)) => Ok(Value::Float(f)),
        Some(Value::Int(i)) => Ok(Value::Float(i as f64)),
        Some(Value::Bool(b)) => Ok(Value::Float(if b { 1.0 } else { 0.0 })),
        Some(Value::Str(s)) => parse_float_text(s.as_str())
            .map(Value::Float)
            .ok_or_else(|| value_err(format!("float(): {} is not a number", ops::clip(s.as_str())))),
        Some(other) => Err(type_err(format!("float() needs an int, float, str or bool, not '{}'", other.type_name()))),
    }
}

fn b_dict(args: Args, m: &mut Meter) -> VmResult<Value> {
    let mut a = bind("dict", args, &["x"], 0, 1)?;
    match a[0].take() {
        None => Ok(Value::empty_dict()),
        Some(Value::Dict(d)) => {
            let map = d.borrow();
            m.charge(1 + map.len() as u64)?;
            let copy: DictMap = map.clone();
            drop(map);
            let v = Value::dict(copy);
            m.check_memory()?;
            Ok(v)
        }
        Some(Value::List(l)) => {
            let items = l.borrow();
            m.charge(1 + items.len() as u64)?;
            let mut map = DictMap::default();
            for (i, pair) in items.iter().enumerate() {
                let Value::List(p) = pair else {
                    return Err(value_err(format!(
                        "dict(): element {i} must be a [key, value] list, not '{}'",
                        pair.type_name()
                    )));
                };
                let p = p.borrow();
                if p.len() != 2 {
                    return Err(value_err(format!(
                        "dict(): element {i} must have exactly 2 items, not {}",
                        p.len()
                    )));
                }
                let key = ops::as_key(&p[0])?;
                map.insert(Key(key), p[1].clone());
            }
            drop(items);
            Ok(Value::dict(map))
        }
        Some(other) => Err(type_err(format!("dict() needs a dict or a list of [key, value] lists, not '{}'", other.type_name()))),
    }
}

// ---- range --------------------------------------------------------------------------

/// `(start, stop, step)` of `range(...)`; shared with the lazy `for` iteration.
pub fn range_args(args: Args) -> VmResult<(i64, i64, i64)> {
    let mut a = bind("range", args, &["start_or_stop", "stop", "step"], 1, 3)?;
    let first = want_int("range", "start_or_stop", &take(&mut a, 0))?;
    let stop = match a[1].take() {
        None => None,
        Some(v) => Some(want_int("range", "stop", &v)?),
    };
    let step = match a[2].take() {
        None => 1,
        Some(v) => want_int("range", "step", &v)?,
    };
    if step == 0 {
        return Err(value_err("range(): step cannot be 0"));
    }
    Ok(match stop {
        None => (0, first, step),
        Some(stop) => (first, stop, step),
    })
}

/// Number of values `range(start, stop, step)` produces (`step != 0`).
pub fn range_len(start: i64, stop: i64, step: i64) -> u64 {
    let (lo, hi, st) = if step > 0 {
        (i128::from(start), i128::from(stop), i128::from(step))
    } else {
        (i128::from(stop), i128::from(start), -i128::from(step))
    };
    if lo >= hi { 0 } else { ((hi - lo - 1) / st + 1) as u64 }
}

// ---- min / max / sum / round -------------------------------------------------------------

fn min_max(fname: &str, args: Args, m: &mut Meter) -> VmResult<Value> {
    no_keywords(fname, &args)?;
    let items: Vec<Value> = match args.positional.len() {
        0 => return Err(arg_err(format!("{fname}() needs at least one argument"))),
        1 => match &args.positional[0] {
            Value::List(l) => {
                let items = l.borrow();
                m.charge(1 + items.len() as u64)?;
                items.clone()
            }
            other => {
                return Err(type_err(format!(
                    "{fname}() with one argument needs a list, not '{}'",
                    other.type_name()
                )));
            }
        },
        _ => args.positional,
    };
    let mut it = items.into_iter();
    let Some(mut best) = it.next() else {
        return Err(value_err(format!("{fname}() of an empty list")));
    };
    let want = if fname == "min" { Ordering::Less } else { Ordering::Greater };
    let sym = if fname == "min" { "<" } else { ">" };
    for v in it {
        if ops::order(&v, &best, sym, m)? == Some(want) {
            best = v;
        }
    }
    Ok(best)
}

fn b_sum(args: Args, m: &mut Meter) -> VmResult<Value> {
    let mut a = bind("sum", args, &["items", "start"], 1, 2)?;
    let items_v = take(&mut a, 0);
    let Value::List(l) = &items_v else {
        return Err(type_err(format!("sum() needs a list, not '{}'", items_v.type_name())));
    };
    let start = a[1].take().unwrap_or(Value::Int(0));
    let items = l.borrow();
    m.charge(1 + items.len() as u64)?;
    let mut int_acc: i64 = 0;
    // Float phase uses compensated (Neumaier) summation like CPython 3.12+.
    let mut float_acc: Option<(f64, f64)> = None;
    match start {
        Value::Int(i) => int_acc = i,
        Value::Float(f) => float_acc = Some((f, 0.0)),
        other => return Err(type_err(format!("sum(): 'start' must be int or float, not '{}'", other.type_name()))),
    }
    let add = |(hi, lo): (f64, f64), x: f64| -> (f64, f64) {
        let t = hi + x;
        let lo = if hi.abs() >= x.abs() { lo + ((hi - t) + x) } else { lo + ((x - t) + hi) };
        (t, lo)
    };
    for (i, v) in items.iter().enumerate() {
        match (v, float_acc) {
            (Value::Int(x), None) => {
                int_acc = int_acc
                    .checked_add(*x)
                    .ok_or_else(|| overflow("sum(): int result is outside the signed 64-bit range"))?;
            }
            (Value::Float(x), None) => float_acc = Some(add((int_acc as f64, 0.0), *x)),
            (Value::Int(x), Some(acc)) => float_acc = Some(add(acc, *x as f64)),
            (Value::Float(x), Some(acc)) => float_acc = Some(add(acc, *x)),
            (other, _) => {
                return Err(type_err(format!(
                    "sum(): element {i} must be int or float, not '{}'",
                    other.type_name()
                )));
            }
        }
    }
    Ok(match float_acc {
        None => Value::Int(int_acc),
        Some((hi, lo)) => Value::Float(if lo != 0.0 && lo.is_finite() { hi + lo } else { hi }),
    })
}

fn b_round(args: Args, m: &mut Meter) -> VmResult<Value> {
    let mut a = bind("round", args, &["x", "ndigits"], 1, 2)?;
    let x = take(&mut a, 0);
    let ndigits = match a[1].take() {
        None | Some(Value::None) => None,
        Some(Value::Int(n)) => Some(n),
        Some(other) => {
            return Err(type_err(format!("round(): 'ndigits' must be int or None, not '{}'", other.type_name())));
        }
    };
    match (x, ndigits) {
        (Value::Int(i), None) => Ok(Value::Int(i)),
        (Value::Int(i), Some(n)) => {
            if n >= 0 {
                return Ok(Value::Int(i));
            }
            let k = n.unsigned_abs();
            if k > 19 {
                return Ok(Value::Int(0));
            }
            let p = 10i128.pow(k as u32);
            let x = i128::from(i);
            let (q, r) = (x.div_euclid(p), x.rem_euclid(p));
            let q = match (2 * r).cmp(&p) {
                Ordering::Greater => q + 1,
                Ordering::Equal => q + (q & 1),
                Ordering::Less => q,
            };
            i64::try_from(q * p)
                .map(Value::Int)
                .map_err(|_| overflow(format!("round({i}, {n}) is outside the signed 64-bit range")))
        }
        (Value::Float(f), None) => {
            if f.is_nan() {
                return Err(value_err("round(): cannot convert NaN to int"));
            }
            float_to_int(f.round_ties_even(), "round()")
        }
        (Value::Float(f), Some(n)) => {
            if !f.is_finite() || f == 0.0 || n > 400 {
                return Ok(Value::Float(f));
            }
            if n < -400 {
                return Ok(Value::Float(0.0f64.copysign(f)));
            }
            m.charge(64)?;
            let text = crate::format::round_decimal_text(f.abs(), n as i32);
            let r: f64 = text.parse().map_err(|_| Stop::Internal(format!("round(): bad decimal text {text}")))?;
            if r.is_infinite() {
                return Err(overflow("round(): rounded value is too large for a float"));
            }
            Ok(Value::Float(r.copysign(f)))
        }
        (other, _) => Err(type_err(format!("round() needs an int or float, not '{}'", other.type_name()))),
    }
}

// ---- sorting ------------------------------------------------------------------------

fn sort_key(fname: &str, item: &Value, by: &Value) -> VmResult<Value> {
    match by {
        Value::None => Ok(item.clone()),
        Value::Str(k) => match item {
            Value::Dict(d) => d.borrow().get(k.as_str()).cloned().ok_or_else(|| ops::key_err(k.as_str())),
            other => Err(type_err(format!(
                "{fname}(by={}): every element must be a dict, not '{}'",
                ops::clip(k.as_str()),
                other.type_name()
            ))),
        },
        Value::Int(i) => match item {
            Value::List(l) => {
                let items = l.borrow();
                match ops::norm_index(*i, items.len()) {
                    Some(k) => Ok(items[k].clone()),
                    None => Err(ops::index_err(format!(
                        "{fname}(by={i}): index is out of range for an element of length {}",
                        items.len()
                    ))),
                }
            }
            other => Err(type_err(format!("{fname}(by={i}): every element must be a list, not '{}'", other.type_name()))),
        },
        other => Err(type_err(format!("{fname}(): 'by' must be str, int or None, not '{}'", other.type_name()))),
    }
}

/// Stable merge sort with a fallible comparison (TypeError for unorderable
/// values). Never panics whatever the ordering says (NaN included).
pub fn sort_values(fname: &str, items: Vec<Value>, by: &Value, reverse: bool, m: &mut Meter) -> VmResult<Vec<Value>> {
    let n = items.len();
    m.charge(1 + n as u64)?;
    let mut keys: Vec<Value> = Vec::new();
    if !matches!(by, Value::None) {
        keys.reserve(n);
        for item in &items {
            keys.push(sort_key(fname, item, by)?);
        }
    }
    let keys_ref: &[Value] = if keys.is_empty() { &items } else { &keys };
    let mut src: Vec<usize> = (0..n).collect();
    let mut dst: Vec<usize> = vec![0; n];
    let mut width = 1usize;
    while width < n {
        let mut start = 0usize;
        while start < n {
            let mid = (start + width).min(n);
            let end = (start + 2 * width).min(n);
            let (mut i, mut j, mut k) = (start, mid, start);
            while i < mid && j < end {
                let (left, right) = (&keys_ref[src[i]], &keys_ref[src[j]]);
                // Take the right element only when it must come first (stability).
                let take_right = if reverse {
                    ops::order(left, right, "<", m)? == Some(Ordering::Less)
                } else {
                    ops::order(right, left, "<", m)? == Some(Ordering::Less)
                };
                if take_right {
                    dst[k] = src[j];
                    j += 1;
                } else {
                    dst[k] = src[i];
                    i += 1;
                }
                k += 1;
            }
            while i < mid {
                dst[k] = src[i];
                i += 1;
                k += 1;
            }
            while j < end {
                dst[k] = src[j];
                j += 1;
                k += 1;
            }
            start = end;
        }
        std::mem::swap(&mut src, &mut dst);
        width = width.saturating_mul(2);
    }
    Ok(src.into_iter().map(|i| items[i].clone()).collect())
}

// ---- isinstance ---------------------------------------------------------------------

/// `isinstance(v, <type name>)` for one literal type name.
/// Returns `None` when `type_name` is not one of the seven type names.
pub fn isinstance_check(v: &Value, type_name: &str) -> Option<bool> {
    Some(match type_name {
        "int" => matches!(v, Value::Int(_)),
        "float" => matches!(v, Value::Float(_)),
        "str" => matches!(v, Value::Str(_)),
        "bool" => matches!(v, Value::Bool(_)),
        "list" => matches!(v, Value::List(_)),
        "dict" => matches!(v, Value::Dict(_)),
        "None" => matches!(v, Value::None),
        _ => return None,
    })
}
