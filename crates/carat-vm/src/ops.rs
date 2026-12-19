//! Operators, comparison, membership, indexing and slicing
//! (`docs/GRAMMAR_EBNF.md` §3.3).
//!
//! Nothing here runs Carat code, so shared `RefCell` borrows of containers are
//! safe for the duration of one operation. Every function that walks data
//! charges fuel first and checks result sizes before allocating.

use std::cmp::Ordering;
use std::rc::Rc;

use carat_core::ast::{BinOp, CmpOp, UnaryOp};

use crate::error::{ExcKind, Stop, VmResult};
use crate::limits::Meter;
use crate::value::{Key, StrObj, Value};

/// Allocations at least this large are followed by a total-memory check.
pub(crate) const BIG: usize = 1 << 16;

// ---- error constructors (codes are a contract with the other crates) ---------

pub fn type_err(msg: impl Into<String>) -> Stop {
    Stop::type_error("E_TYPE", msg)
}
pub fn arg_err(msg: impl Into<String>) -> Stop {
    Stop::type_error("E_ARG_BINDING", msg)
}
pub fn value_err(msg: impl Into<String>) -> Stop {
    Stop::value_error("E_VALUE", msg)
}
pub fn index_err(msg: impl Into<String>) -> Stop {
    Stop::raise(ExcKind::IndexError, "E_INDEX", msg)
}
pub fn key_err(key: &str) -> Stop {
    Stop::raise(ExcKind::KeyError, "E_KEY", format!("key {} is not in the dict", clip(key)))
}
pub fn zero_div(msg: impl Into<String>) -> Stop {
    Stop::raise(ExcKind::ZeroDivisionError, "E_ZERO_DIVISION", msg)
}
pub fn overflow(msg: impl Into<String>) -> Stop {
    Stop::raise(ExcKind::OverflowError, "E_INT_OVERFLOW", msg)
}
pub fn attr_err(msg: impl Into<String>) -> Stop {
    Stop::raise(ExcKind::AttributeError, "E_ATTRIBUTE", msg)
}
pub fn mutated() -> Stop {
    Stop::value_error("E_MUTATED_DURING_ITERATION", "the size of a list or dict was changed while it is being iterated")
}
pub fn depth_err(m: &Meter) -> Stop {
    Stop::value_error("E_VALUE_DEPTH", format!("value is nested deeper than {} levels", m.limits.nesting_depth_values))
}
pub fn exc_misuse(what: &str) -> Stop {
    type_err(format!("an exception value cannot be {what}"))
}

/// Quoted text for error messages, shortened to 40 code points.
pub fn clip(s: &str) -> String {
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i >= 40 {
            out.push_str("...");
            break;
        }
        out.push(c);
    }
    crate::fmt::str_repr(&out)
}

// ---- value construction with limits -------------------------------------------

/// Wrap a freshly built string, enforcing the str size limit.
pub fn new_str(s: String, m: &mut Meter) -> VmResult<Value> {
    if s.len() as u64 > m.limits.max_str_code_points {
        m.check_str_len(s.chars().count() as u64)?;
    }
    let big = s.len() >= BIG;
    let v = Value::str(s);
    if big {
        m.check_memory()?;
    }
    Ok(v)
}

/// Wrap a freshly built item vector, enforcing the list size limit.
pub fn new_list(items: Vec<Value>, m: &mut Meter) -> VmResult<Value> {
    if items.len() as u64 > m.limits.max_list_items {
        m.check_list_len(items.len() as u64)?;
    }
    let big = items.len() >= BIG / 16;
    let v = Value::list(items);
    if big {
        m.check_memory()?;
    }
    Ok(v)
}

/// Fuel for copying or scanning `bytes` bytes of text.
#[inline]
pub fn charge_bytes(m: &mut Meter, bytes: usize) -> VmResult<()> {
    m.charge(1 + (bytes as u64) / 8)
}

pub fn as_key(v: &Value) -> VmResult<Rc<StrObj>> {
    match v {
        Value::Str(s) => Ok(s.clone()),
        other => Err(type_err(format!("dict keys must be str, not '{}'", other.type_name()))),
    }
}

// ---- arithmetic -----------------------------------------------------------------

pub fn bin_sym(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::FloorDiv => "//",
        BinOp::Mod => "%",
        BinOp::Pow => "**",
    }
}

pub fn binary(op: BinOp, a: &Value, b: &Value, m: &mut Meter) -> VmResult<Value> {
    use Value::*;
    match (a, b) {
        (Int(x), Int(y)) => int_op(op, *x, *y),
        (Int(x), Float(y)) => float_op(op, *x as f64, *y),
        (Float(x), Int(y)) => float_op(op, *x, *y as f64),
        (Float(x), Float(y)) => float_op(op, *x, *y),
        (Str(x), Str(y)) if op == BinOp::Add => {
            m.check_str_len(x.char_len() as u64 + y.char_len() as u64)?;
            charge_bytes(m, x.as_str().len() + y.as_str().len())?;
            let mut s = String::with_capacity(x.as_str().len() + y.as_str().len());
            s.push_str(x.as_str());
            s.push_str(y.as_str());
            new_str(s, m)
        }
        (List(x), List(y)) if op == BinOp::Add => {
            let (xa, ya) = (x.borrow(), y.borrow());
            let total = xa.len() + ya.len();
            m.check_list_len(total as u64)?;
            m.charge(1 + total as u64)?;
            let mut out = Vec::with_capacity(total);
            out.extend(xa.iter().cloned());
            out.extend(ya.iter().cloned());
            drop((xa, ya));
            new_list(out, m)
        }
        (Str(s), Int(n)) | (Int(n), Str(s)) if op == BinOp::Mul => {
            if *n <= 0 || s.char_len() == 0 {
                return Ok(Value::str(""));
            }
            let chars = (s.char_len() as u64).saturating_mul(*n as u64);
            m.check_str_len(chars)?;
            let bytes = s.as_str().len().saturating_mul(*n as usize);
            charge_bytes(m, bytes)?;
            new_str(s.as_str().repeat(*n as usize), m)
        }
        (List(l), Int(n)) | (Int(n), List(l)) if op == BinOp::Mul => {
            let items = l.borrow();
            if *n <= 0 || items.is_empty() {
                return Ok(Value::list(Vec::new()));
            }
            let total = (items.len() as u64).saturating_mul(*n as u64);
            m.check_list_len(total)?;
            m.charge(1 + total)?;
            let mut out = Vec::with_capacity(total as usize);
            for _ in 0..*n {
                out.extend(items.iter().cloned());
            }
            drop(items);
            new_list(out, m)
        }
        _ => Err(type_err(format!(
            "unsupported operand types for {}: '{}' and '{}'",
            bin_sym(op),
            a.type_name(),
            b.type_name()
        ))),
    }
}

fn int_overflow(op: BinOp, x: i64, y: i64) -> Stop {
    overflow(format!("int result of {x} {} {y} is outside the signed 64-bit range", bin_sym(op)))
}

fn int_op(op: BinOp, x: i64, y: i64) -> VmResult<Value> {
    let r = match op {
        BinOp::Add => x.checked_add(y),
        BinOp::Sub => x.checked_sub(y),
        BinOp::Mul => x.checked_mul(y),
        BinOp::Div => {
            if y == 0 {
                return Err(zero_div("division by zero"));
            }
            return Ok(Value::Float(x as f64 / y as f64));
        }
        BinOp::FloorDiv => {
            if y == 0 {
                return Err(zero_div("integer division by zero"));
            }
            match x.checked_div(y) {
                None => None,
                Some(q) => {
                    let r = x.wrapping_rem(y);
                    if r != 0 && ((r < 0) != (y < 0)) { Some(q - 1) } else { Some(q) }
                }
            }
        }
        BinOp::Mod => {
            if y == 0 {
                return Err(zero_div("integer modulo by zero"));
            }
            let r = x.wrapping_rem(y);
            if r != 0 && ((r < 0) != (y < 0)) { Some(r + y) } else { Some(r) }
        }
        BinOp::Pow => {
            if y < 0 {
                return float_pow(x as f64, y as f64).map(Value::Float);
            }
            int_pow(x, y)
        }
    };
    r.map(Value::Int).ok_or_else(|| int_overflow(op, x, y))
}

fn int_pow(mut base: i64, mut exp: i64) -> Option<i64> {
    let mut result: i64 = 1;
    while exp > 0 {
        if exp & 1 == 1 {
            result = result.checked_mul(base)?;
        }
        exp >>= 1;
        if exp > 0 {
            base = base.checked_mul(base)?;
        }
    }
    Some(result)
}

fn float_op(op: BinOp, x: f64, y: f64) -> VmResult<Value> {
    Ok(Value::Float(match op {
        BinOp::Add => x + y,
        BinOp::Sub => x - y,
        BinOp::Mul => x * y,
        BinOp::Div => {
            if y == 0.0 {
                return Err(zero_div("float division by zero"));
            }
            x / y
        }
        BinOp::FloorDiv => {
            if y == 0.0 {
                return Err(zero_div("float floor division by zero"));
            }
            float_divmod(x, y).0
        }
        BinOp::Mod => {
            if y == 0.0 {
                return Err(zero_div("float modulo by zero"));
            }
            float_divmod(x, y).1
        }
        BinOp::Pow => float_pow(x, y)?,
    }))
}

/// CPython's `float_divmod`: floor division and a remainder with the sign of the divisor.
fn float_divmod(vx: f64, wx: f64) -> (f64, f64) {
    let mut md = vx % wx;
    let mut div = (vx - md) / wx;
    if md != 0.0 {
        if (wx < 0.0) != (md < 0.0) {
            md += wx;
            div -= 1.0;
        }
    } else {
        md = 0.0f64.copysign(wx);
    }
    let floordiv = if div != 0.0 {
        let f = div.floor();
        if div - f > 0.5 { f + 1.0 } else { f }
    } else {
        0.0f64.copysign(vx / wx)
    };
    (floordiv, md)
}

/// CPython's `float_pow`, with the complex case turned into ValueError.
fn float_pow(iv: f64, iw: f64) -> VmResult<f64> {
    if iw == 0.0 {
        return Ok(1.0);
    }
    if iv.is_nan() {
        return Ok(iv);
    }
    if iw.is_nan() {
        return Ok(if iv == 1.0 { 1.0 } else { iw });
    }
    if iw.is_infinite() {
        let a = iv.abs();
        return Ok(if a == 1.0 {
            1.0
        } else if (iw > 0.0) == (a > 1.0) {
            iw.abs()
        } else {
            0.0
        });
    }
    let iw_is_odd = (iw.abs() % 2.0) == 1.0;
    if iv.is_infinite() {
        return Ok(if iw > 0.0 {
            if iw_is_odd { iv } else { iv.abs() }
        } else if iw_is_odd {
            0.0f64.copysign(iv)
        } else {
            0.0
        });
    }
    if iv == 0.0 {
        if iw < 0.0 {
            return Err(zero_div("0 cannot be raised to a negative power"));
        }
        return Ok(if iw_is_odd { iv } else { 0.0 });
    }
    let mut base = iv;
    let mut negate = false;
    if base < 0.0 {
        if iw != iw.floor() {
            return Err(value_err(format!(
                "a negative number ({}) cannot be raised to a fractional power ({})",
                crate::fmt::float_repr(iv),
                crate::fmt::float_repr(iw)
            )));
        }
        negate = iw_is_odd;
        base = -base;
    }
    if base == 1.0 {
        return Ok(if negate { -1.0 } else { 1.0 });
    }
    let r = base.powf(iw);
    if r.is_infinite() {
        return Err(overflow(format!(
            "float result of {} ** {} is too large",
            crate::fmt::float_repr(iv),
            crate::fmt::float_repr(iw)
        )));
    }
    Ok(if negate { -r } else { r })
}

pub fn unary(op: UnaryOp, v: &Value) -> VmResult<Value> {
    match (op, v) {
        (UnaryOp::Not, _) => Ok(Value::Bool(!v.truthy())),
        (UnaryOp::Neg, Value::Int(i)) => {
            i.checked_neg().map(Value::Int).ok_or_else(|| overflow(format!("int result of -({i}) is outside the signed 64-bit range")))
        }
        (UnaryOp::Neg, Value::Float(f)) => Ok(Value::Float(-*f)),
        (UnaryOp::Pos, Value::Int(_) | Value::Float(_)) => Ok(v.clone()),
        (UnaryOp::Neg, _) => Err(type_err(format!("bad operand type for unary -: '{}'", v.type_name()))),
        (UnaryOp::Pos, _) => Err(type_err(format!("bad operand type for unary +: '{}'", v.type_name()))),
    }
}

// ---- equality and ordering ------------------------------------------------------

/// Exact comparison of an int with a float (no precision loss for large ints).
pub fn int_float_cmp(i: i64, f: f64) -> Option<Ordering> {
    if f.is_nan() {
        return None;
    }
    const TWO63: f64 = 9_223_372_036_854_775_808.0;
    if f >= TWO63 {
        return Some(Ordering::Less);
    }
    if f < -TWO63 {
        return Some(Ordering::Greater);
    }
    let t = f.trunc();
    let ti = t as i64; // exact: -2^63 <= t < 2^63
    Some(match i.cmp(&ti) {
        Ordering::Equal => {
            let frac = f - t;
            if frac > 0.0 {
                Ordering::Less
            } else if frac < 0.0 {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        }
        other => other,
    })
}

/// `a == b`. Different types are unequal (int and float compare as numbers).
pub fn eq(a: &Value, b: &Value, m: &mut Meter) -> VmResult<bool> {
    eq_d(a, b, m, 0)
}

fn eq_d(a: &Value, b: &Value, m: &mut Meter, depth: u32) -> VmResult<bool> {
    use Value::*;
    m.tick()?;
    Ok(match (a, b) {
        (Exc(_), _) | (_, Exc(_)) => return Err(exc_misuse("compared with == or !=, or searched for")),
        (None, None) => true,
        (Bool(x), Bool(y)) => x == y,
        (Int(x), Int(y)) => x == y,
        (Float(x), Float(y)) => x == y,
        (Int(x), Float(y)) | (Float(y), Int(x)) => int_float_cmp(*x, *y) == Some(Ordering::Equal),
        (Str(x), Str(y)) => {
            if Rc::ptr_eq(x, y) {
                true
            } else if x.as_str().len() != y.as_str().len() {
                false
            } else {
                charge_bytes(m, x.as_str().len())?;
                x.as_str() == y.as_str()
            }
        }
        (List(x), List(y)) => {
            if Rc::ptr_eq(x, y) {
                return Ok(true);
            }
            let (xa, ya) = (x.borrow(), y.borrow());
            if xa.len() != ya.len() {
                return Ok(false);
            }
            if depth >= m.limits.nesting_depth_values {
                return Err(depth_err(m));
            }
            for (p, q) in xa.iter().zip(ya.iter()) {
                if !eq_d(p, q, m, depth + 1)? {
                    return Ok(false);
                }
            }
            true
        }
        (Dict(x), Dict(y)) => {
            if Rc::ptr_eq(x, y) {
                return Ok(true);
            }
            let (xa, ya) = (x.borrow(), y.borrow());
            if xa.len() != ya.len() {
                return Ok(false);
            }
            if depth >= m.limits.nesting_depth_values {
                return Err(depth_err(m));
            }
            for (k, v) in xa.iter() {
                match ya.get(k.as_str()) {
                    Some(w) => {
                        if !eq_d(v, w, m, depth + 1)? {
                            return Ok(false);
                        }
                    }
                    Option::None => return Ok(false),
                }
            }
            true
        }
        _ => false,
    })
}

/// Ordering of two values for `<`, `<=`, `>`, `>=`, sorting, min and max.
/// `Ok(None)` means unordered (a NaN is involved): every comparison is False.
pub fn order(a: &Value, b: &Value, sym: &str, m: &mut Meter) -> VmResult<Option<Ordering>> {
    order_d(a, b, sym, m, 0)
}

fn order_d(a: &Value, b: &Value, sym: &str, m: &mut Meter, depth: u32) -> VmResult<Option<Ordering>> {
    use Value::*;
    m.tick()?;
    match (a, b) {
        (Int(x), Int(y)) => Ok(Some(x.cmp(y))),
        (Float(x), Float(y)) => Ok(x.partial_cmp(y)),
        (Int(x), Float(y)) => Ok(int_float_cmp(*x, *y)),
        (Float(x), Int(y)) => Ok(int_float_cmp(*y, *x).map(Ordering::reverse)),
        (Str(x), Str(y)) => {
            charge_bytes(m, x.as_str().len().min(y.as_str().len()))?;
            // UTF-8 byte order equals code point order.
            Ok(Some(x.as_str().cmp(y.as_str())))
        }
        (List(x), List(y)) => {
            if Rc::ptr_eq(x, y) {
                return Ok(Some(Ordering::Equal));
            }
            let (xa, ya) = (x.borrow(), y.borrow());
            if depth >= m.limits.nesting_depth_values {
                return Err(depth_err(m));
            }
            for (p, q) in xa.iter().zip(ya.iter()) {
                if !eq_d(p, q, m, depth + 1)? {
                    return order_d(p, q, sym, m, depth + 1);
                }
            }
            Ok(Some(xa.len().cmp(&ya.len())))
        }
        _ => Err(type_err(format!(
            "'{sym}' is not supported between '{}' and '{}'",
            a.type_name(),
            b.type_name()
        ))),
    }
}

pub fn cmp_sym(op: CmpOp) -> &'static str {
    match op {
        CmpOp::Eq => "==",
        CmpOp::Ne => "!=",
        CmpOp::Lt => "<",
        CmpOp::Le => "<=",
        CmpOp::Gt => ">",
        CmpOp::Ge => ">=",
        CmpOp::In => "in",
        CmpOp::NotIn => "not in",
        CmpOp::Is => "is",
        CmpOp::IsNot => "is not",
    }
}

pub fn compare(op: CmpOp, a: &Value, b: &Value, m: &mut Meter) -> VmResult<bool> {
    match op {
        CmpOp::Eq => eq(a, b, m),
        CmpOp::Ne => Ok(!eq(a, b, m)?),
        CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge => {
            let o = order(a, b, cmp_sym(op), m)?;
            Ok(match o {
                None => false,
                Some(o) => match op {
                    CmpOp::Lt => o == Ordering::Less,
                    CmpOp::Le => o != Ordering::Greater,
                    CmpOp::Gt => o == Ordering::Greater,
                    _ => o != Ordering::Less,
                },
            })
        }
        CmpOp::In => contains(b, a, m),
        CmpOp::NotIn => Ok(!contains(b, a, m)?),
        CmpOp::Is | CmpOp::IsNot => {
            if !matches!(b, Value::None) {
                return Err(type_err("'is' and 'is not' can only test against None; use == instead"));
            }
            Ok(matches!(a, Value::None) == (op == CmpOp::Is))
        }
    }
}

/// `item in container`.
pub fn contains(container: &Value, item: &Value, m: &mut Meter) -> VmResult<bool> {
    match container {
        Value::Str(hay) => match item {
            Value::Str(needle) => {
                charge_bytes(m, hay.as_str().len())?;
                Ok(hay.as_str().contains(needle.as_str()))
            }
            other => Err(type_err(format!("'in <str>' requires a str on the left, not '{}'", other.type_name()))),
        },
        Value::List(l) => {
            let items = l.borrow();
            for x in items.iter() {
                if eq(x, item, m)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        Value::Dict(d) => Ok(match item {
            Value::Str(k) => d.borrow().contains_key(k.as_str()),
            _ => false,
        }),
        other => Err(type_err(format!("'in' needs a str, list or dict on the right, not '{}'", other.type_name()))),
    }
}

// ---- indexing and slicing ---------------------------------------------------------

/// Resolve a possibly negative index against `len`.
pub fn norm_index(i: i64, len: usize) -> Option<usize> {
    let idx = if i < 0 { i.checked_add(len as i64)? } else { i };
    if idx >= 0 && (idx as u64) < len as u64 { Some(idx as usize) } else { None }
}

/// Byte offset of code point `cp` (or the end of the text).
pub fn byte_offset(s: &StrObj, cp: usize) -> usize {
    if s.is_ascii() {
        cp.min(s.as_str().len())
    } else {
        s.as_str().char_indices().nth(cp).map(|(b, _)| b).unwrap_or(s.as_str().len())
    }
}

/// Text of code points `start..end` (both already clamped to the length).
pub fn char_range(s: &StrObj, start: usize, end: usize) -> &str {
    let text = s.as_str();
    if start >= end {
        return "";
    }
    if s.is_ascii() {
        return text.get(start..end).unwrap_or("");
    }
    let mut it = text.char_indices();
    let b0 = it.nth(start).map(|(b, _)| b).unwrap_or(text.len());
    let b1 = if end - start == 0 {
        b0
    } else {
        // `it` now points just after code point `start`.
        it.nth(end - start - 1).map(|(b, _)| b).unwrap_or(text.len())
    };
    text.get(b0..b1).unwrap_or("")
}

fn index_type_err(obj: &Value, idx: &Value) -> Stop {
    match obj {
        Value::List(_) | Value::Str(_) => {
            type_err(format!("{} indexes must be int, not '{}'", obj.type_name(), idx.type_name()))
        }
        Value::Dict(_) => type_err(format!("dict keys must be str, not '{}'", idx.type_name())),
        _ => type_err(format!("a '{}' value cannot be indexed", obj.type_name())),
    }
}

pub fn index_get(obj: &Value, idx: &Value, m: &mut Meter) -> VmResult<Value> {
    match (obj, idx) {
        (Value::List(l), Value::Int(i)) => {
            let items = l.borrow();
            match norm_index(*i, items.len()) {
                Some(k) => Ok(items[k].clone()),
                None => Err(index_err(format!("list index {i} is out of range (length {})", items.len()))),
            }
        }
        (Value::Str(s), Value::Int(i)) => match norm_index(*i, s.char_len()) {
            Some(k) => {
                if !s.is_ascii() {
                    charge_bytes(m, s.as_str().len() / 4)?;
                }
                Ok(Value::str(char_range(s, k, k + 1)))
            }
            None => Err(index_err(format!("str index {i} is out of range (length {})", s.char_len()))),
        },
        (Value::Dict(d), Value::Str(k)) => match d.borrow().get(k.as_str()) {
            Some(v) => Ok(v.clone()),
            None => Err(key_err(k.as_str())),
        },
        _ => Err(index_type_err(obj, idx)),
    }
}

/// `obj[idx] = value`.
pub fn index_set(obj: &Value, idx: &Value, value: Value, m: &mut Meter) -> VmResult<()> {
    if matches!(value, Value::Exc(_)) {
        return Err(exc_misuse("stored in a list or dict"));
    }
    match (obj, idx) {
        (Value::List(l), Value::Int(i)) => {
            let old = {
                let mut items = l.borrow_mut_same_len();
                match norm_index(*i, items.len()) {
                    Some(k) => std::mem::replace(&mut items[k], value),
                    None => {
                        return Err(index_err(format!(
                            "list assignment index {i} is out of range (length {})",
                            items.len()
                        )));
                    }
                }
            };
            drop(old);
            Ok(())
        }
        (Value::Dict(d), Value::Str(k)) => {
            let exists = d.borrow().contains_key(k.as_str());
            if exists {
                d.replace_existing(k.as_str(), value);
            } else {
                m.check_dict_len(d.len() as u64 + 1)?;
                let mut map = d.borrow_mut_resize().map_err(|_| mutated())?;
                map.insert(Key(k.clone()), value);
            }
            Ok(())
        }
        (Value::Str(_), Value::Int(_)) => Err(type_err("str values are immutable: item assignment is not possible")),
        _ => Err(index_type_err(obj, idx)),
    }
}

/// `del obj[idx]`.
pub fn index_del(obj: &Value, idx: &Value, m: &mut Meter) -> VmResult<()> {
    match (obj, idx) {
        (Value::List(l), Value::Int(i)) => {
            let len = l.len();
            let Some(k) = norm_index(*i, len) else {
                return Err(index_err(format!("list index {i} is out of range (length {len})")));
            };
            m.charge(1 + ((len - k) as u64) / 8)?;
            let old = l.borrow_mut_resize().map_err(|_| mutated())?.remove(k);
            drop(old);
            Ok(())
        }
        (Value::Dict(d), Value::Str(k)) => {
            let pos = d.borrow().get_index_of(k.as_str());
            let Some(pos) = pos else { return Err(key_err(k.as_str())) };
            m.charge(1 + ((d.len() - pos) as u64) / 8)?;
            let old = d.borrow_mut_resize().map_err(|_| mutated())?.shift_remove(k.as_str());
            drop(old);
            Ok(())
        }
        (Value::Str(_), Value::Int(_)) => Err(type_err("str values are immutable: item deletion is not possible")),
        _ => Err(index_type_err(obj, idx)),
    }
}

fn slice_bound(v: &Option<Value>) -> VmResult<Option<i64>> {
    match v {
        None | Some(Value::None) => Ok(None),
        Some(Value::Int(i)) => Ok(Some(*i)),
        Some(other) => Err(type_err(format!("slice bounds must be int or None, not '{}'", other.type_name()))),
    }
}

/// Python's `slice.indices`: (start, step, number of items).
pub fn slice_indices(len: usize, lo: Option<i64>, hi: Option<i64>, step: i64) -> (i64, i64, usize) {
    let len = len as i64;
    let neg = step < 0;
    let clamp = |v: Option<i64>, default: i64| -> i64 {
        match v {
            None => default,
            Some(v) => {
                if v < 0 {
                    let w = v.saturating_add(len);
                    if w < 0 {
                        if neg { -1 } else { 0 }
                    } else {
                        w
                    }
                } else if v >= len {
                    if neg { len - 1 } else { len }
                } else {
                    v
                }
            }
        }
    };
    let start = clamp(lo, if neg { len - 1 } else { 0 });
    let stop = clamp(hi, if neg { -1 } else { len });
    let count: i128 = if neg {
        if stop < start { (start as i128 - stop as i128 - 1) / (-(step as i128)) + 1 } else { 0 }
    } else if start < stop {
        (stop as i128 - start as i128 - 1) / (step as i128) + 1
    } else {
        0
    };
    (start, step, count as usize)
}

pub fn slice_get(
    obj: &Value,
    lower: Option<Value>,
    upper: Option<Value>,
    step: Option<Value>,
    m: &mut Meter,
) -> VmResult<Value> {
    let lo = slice_bound(&lower)?;
    let hi = slice_bound(&upper)?;
    let st = slice_bound(&step)?.unwrap_or(1);
    if st == 0 {
        return Err(value_err("slice step cannot be 0"));
    }
    match obj {
        Value::List(l) => {
            let items = l.borrow();
            let (start, step, count) = slice_indices(items.len(), lo, hi, st);
            m.charge(1 + count as u64)?;
            let mut out = Vec::with_capacity(count);
            for k in 0..count {
                let idx = start as i128 + (k as i128) * (step as i128);
                if let Some(v) = items.get(idx as usize) {
                    out.push(v.clone());
                }
            }
            drop(items);
            new_list(out, m)
        }
        Value::Str(s) => {
            let (start, step, count) = slice_indices(s.char_len(), lo, hi, st);
            if count == 0 {
                return Ok(Value::str(""));
            }
            charge_bytes(m, s.as_str().len())?;
            if step == 1 {
                let start = start as usize;
                return new_str(char_range(s, start, start + count).to_string(), m);
            }
            let mut out = String::new();
            if s.is_ascii() {
                let bytes = s.as_str().as_bytes();
                for k in 0..count {
                    let idx = start as i128 + (k as i128) * (step as i128);
                    if let Some(b) = bytes.get(idx as usize) {
                        out.push(*b as char);
                    }
                }
            } else {
                let chars: Vec<char> = s.as_str().chars().collect();
                for k in 0..count {
                    let idx = start as i128 + (k as i128) * (step as i128);
                    if let Some(c) = chars.get(idx as usize) {
                        out.push(*c);
                    }
                }
            }
            new_str(out, m)
        }
        other => Err(type_err(format!("a '{}' value cannot be sliced", other.type_name()))),
    }
}
