//! Shared helpers of the pure standard modules: argument binding following
//! `api/stdlib.json` (`params` / `kw_only` / `variadic`), typed argument
//! extraction, and a size-checked string builder.

use std::rc::Rc;

use crate::error::{ExcKind, LimitKind, Stop, VmResult};
use crate::limits::Meter;
use crate::value::{DictObj, ListObj, StrObj, Value};

use super::Args;

/// Default of an optional parameter (all defaults are immutable literals).
#[derive(Clone, Copy)]
pub enum D {
    /// No default: the argument is required.
    Req,
    None,
    Bool(bool),
    Int(i64),
    Str(&'static str),
}

/// One declared parameter.
#[derive(Clone, Copy)]
pub struct P {
    pub name: &'static str,
    pub default: D,
    pub kw_only: bool,
}

/// Required positional-or-keyword parameter.
pub const fn req(name: &'static str) -> P {
    P { name, default: D::Req, kw_only: false }
}
/// Optional positional-or-keyword parameter.
pub const fn opt(name: &'static str, default: D) -> P {
    P { name, default, kw_only: false }
}
/// Optional keyword-only parameter.
pub const fn kw(name: &'static str, default: D) -> P {
    P { name, default, kw_only: true }
}

fn binding_error(message: String) -> Stop {
    Stop::type_error("E_ARG_BINDING", message)
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// Bind `args` to `params`. Every slot of the result is filled (defaults applied).
/// Wrong counts, unknown or duplicate keywords are TypeError `E_ARG_BINDING`.
pub fn bind<const N: usize>(func: &str, params: &[P; N], args: Args) -> VmResult<[Value; N]> {
    let max_positional = params.iter().filter(|p| !p.kw_only).count();
    let given = args.positional.len();
    if given > max_positional {
        let min_positional = params.iter().filter(|p| !p.kw_only && matches!(p.default, D::Req)).count();
        let range = if min_positional == max_positional { format!("{max_positional}") } else { format!("at most {max_positional}") };
        return Err(binding_error(format!(
            "{func}() takes {range} positional argument{} but {given} {} given",
            plural(max_positional),
            if given == 1 { "was" } else { "were" }
        )));
    }
    let mut slots: [Option<Value>; N] = std::array::from_fn(|_| None);
    let positional_slots = params.iter().enumerate().filter(|(_, p)| !p.kw_only).map(|(i, _)| i);
    for (value, slot) in args.positional.into_iter().zip(positional_slots) {
        slots[slot] = Some(value);
    }
    for (name, value) in args.keywords {
        let Some(slot) = params.iter().position(|p| p.name == name) else {
            return Err(binding_error(format!("{func}() got an unexpected keyword argument '{}'", clip(&name))));
        };
        if slots[slot].is_some() {
            return Err(binding_error(format!("{func}() got multiple values for argument '{name}'")));
        }
        slots[slot] = Some(value);
    }
    let mut missing: Option<&'static str> = None;
    let mut index = 0;
    let bound = slots.map(|slot| {
        let p = &params[index];
        index += 1;
        match slot {
            Some(v) => v,
            None => match p.default {
                D::Req => {
                    missing.get_or_insert(p.name);
                    Value::None
                }
                D::None => Value::None,
                D::Bool(b) => Value::Bool(b),
                D::Int(i) => Value::Int(i),
                D::Str(s) => Value::str(s),
            },
        }
    });
    if let Some(name) = missing {
        return Err(binding_error(format!("{func}() missing required argument '{name}'")));
    }
    Ok(bound)
}

/// Bind a function whose only parameter is variadic: positional values only.
pub fn bind_variadic(func: &str, args: Args) -> VmResult<Vec<Value>> {
    if let Some((name, _)) = args.keywords.first() {
        return Err(binding_error(format!("{func}() got an unexpected keyword argument '{}'", clip(name))));
    }
    Ok(args.positional)
}

/// Shorten untrusted text quoted in an error message.
pub fn clip(text: &str) -> String {
    const MAX: usize = 60;
    if text.chars().count() <= MAX {
        text.to_string()
    } else {
        let head: String = text.chars().take(MAX).collect();
        format!("{head}...")
    }
}

pub fn type_error(func: &str, name: &str, expected: &str, got: &Value) -> Stop {
    Stop::type_error("E_TYPE", format!("{func}() argument '{name}' must be {expected}, not {}", got.type_name()))
}

pub fn value_error(message: impl Into<String>) -> Stop {
    Stop::value_error("E_VALUE", message)
}

pub fn no_function(module: &str, function: &str) -> Stop {
    Stop::raise(ExcKind::AttributeError, "E_ATTRIBUTE", format!("module '{module}' has no function '{}'", clip(function)))
}

/// A Carat number (bool is not a number).
#[derive(Clone, Copy)]
pub enum Num {
    Int(i64),
    Float(f64),
}

impl Num {
    pub fn as_f64(self) -> f64 {
        match self {
            Num::Int(i) => i as f64,
            Num::Float(f) => f,
        }
    }
}

pub fn num_arg(func: &str, name: &str, v: &Value) -> VmResult<Num> {
    match v {
        Value::Int(i) => Ok(Num::Int(*i)),
        Value::Float(f) => Ok(Num::Float(*f)),
        other => Err(type_error(func, name, "int or float", other)),
    }
}

pub fn str_arg(func: &str, name: &str, v: &Value) -> VmResult<Rc<StrObj>> {
    match v {
        Value::Str(s) => Ok(s.clone()),
        other => Err(type_error(func, name, "str", other)),
    }
}

pub fn int_arg(func: &str, name: &str, v: &Value) -> VmResult<i64> {
    match v {
        Value::Int(i) => Ok(*i),
        other => Err(type_error(func, name, "int", other)),
    }
}

pub fn bool_arg(func: &str, name: &str, v: &Value) -> VmResult<bool> {
    match v {
        Value::Bool(b) => Ok(*b),
        other => Err(type_error(func, name, "bool", other)),
    }
}

pub fn list_arg(func: &str, name: &str, v: &Value) -> VmResult<Rc<ListObj>> {
    match v {
        Value::List(l) => Ok(l.clone()),
        other => Err(type_error(func, name, "list", other)),
    }
}

pub fn dict_ref(v: &Value) -> Option<&Rc<DictObj>> {
    match v {
        Value::Dict(d) => Some(d),
        _ => None,
    }
}

/// Push onto a result list, refusing to grow past `max_list_items`.
pub fn push_checked(items: &mut Vec<Value>, v: Value, meter: &mut Meter) -> VmResult<()> {
    let next = items.len() as u64 + 1;
    if next > meter.limits.max_list_items {
        meter.check_list_len(next)?;
    }
    items.push(v);
    Ok(())
}

/// Wrap a finished result list (checks the memory budget for its size).
pub fn finish_list(items: Vec<Value>, meter: &mut Meter) -> VmResult<Value> {
    meter.check_list_len(items.len() as u64)?;
    Ok(Value::list(items))
}

/// String builder that refuses to grow past `max_str_code_points`.
pub struct StrBuilder {
    buf: String,
    chars: u64,
    max: u64,
}

impl StrBuilder {
    pub fn new(meter: &Meter) -> Self {
        StrBuilder { buf: String::new(), chars: 0, max: meter.limits.max_str_code_points }
    }

    fn grow(&mut self, n: u64) -> VmResult<()> {
        let total = self.chars.saturating_add(n);
        if total > self.max {
            return Err(Stop::limit(
                LimitKind::Memory,
                format!("str of more than {} code points exceeds the limit of {}", self.max, self.max),
            ));
        }
        self.chars = total;
        Ok(())
    }

    pub fn push(&mut self, c: char) -> VmResult<()> {
        self.grow(1)?;
        self.buf.push(c);
        Ok(())
    }

    /// Append text, counting its code points.
    pub fn push_str(&mut self, s: &str) -> VmResult<()> {
        let n = if s.is_ascii() { s.len() } else { s.chars().count() };
        self.grow(n as u64)?;
        self.buf.push_str(s);
        Ok(())
    }

    /// Append `n` copies of an ASCII character (the size is checked before allocating).
    pub fn push_repeat(&mut self, c: char, n: u64) -> VmResult<()> {
        self.grow(n)?;
        self.buf.extend(std::iter::repeat_n(c, n as usize));
        Ok(())
    }

    pub fn finish(self, meter: &mut Meter) -> VmResult<Value> {
        meter.check_str_len(self.chars)?;
        Ok(Value::str(self.buf))
    }
}
