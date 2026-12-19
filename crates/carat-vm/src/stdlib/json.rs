//! `json`: strict RFC 8259 parser and a serializer whose output equals Python's
//! `json.dumps` for the same arguments. Both are iterative (explicit stack), so the
//! nesting of the input can never overflow the native stack.

use std::fmt::Write;
use std::rc::Rc;

use crate::error::{Stop, VmResult};
use crate::fmt::float_repr;
use crate::limits::Meter;
use crate::value::{DictMap, DictObj, Key, ListObj, Value};

use super::support::{D, StrBuilder, bind, bool_arg, kw, no_function, push_checked, req, str_arg, type_error, value_error};
use super::{Args, StdCtx};

pub const FUNCTIONS: &[&str] = &["loads", "dumps"];

pub fn call(function: &str, args: Args, ctx: &mut StdCtx<'_>) -> VmResult<Value> {
    match function {
        "loads" => {
            let [text] = bind("json.loads", &[req("text")], args)?;
            let text = str_arg("json.loads", "text", &text)?;
            loads(text.as_str(), ctx.meter)
        }
        "dumps" => {
            let params = [req("value"), kw("indent", D::None), kw("ensure_ascii", D::Bool(true)), kw("sort_keys", D::Bool(false))];
            let [value, indent, ensure_ascii, sort_keys] = bind("json.dumps", &params, args)?;
            let indent = match &indent {
                Value::None => None,
                // Python: a negative indent behaves like 0 (line breaks, no indentation).
                Value::Int(i) => Some((*i).max(0) as u64),
                other => return Err(type_error("json.dumps", "indent", "int or None", other)),
            };
            let ensure_ascii = bool_arg("json.dumps", "ensure_ascii", &ensure_ascii)?;
            let sort_keys = bool_arg("json.dumps", "sort_keys", &sort_keys)?;
            dumps(value, indent, ensure_ascii, sort_keys, ctx.meter)
        }
        _ => Err(no_function("json", function)),
    }
}

// ---- loads ---------------------------------------------------------------------

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

enum Frame {
    List(Vec<Value>),
    /// Map under construction and the key waiting for its value.
    Dict(DictMap, Option<Key>),
}

impl Parser<'_> {
    fn error_at(&self, pos: usize, message: &str) -> Stop {
        let pos = pos.min(self.bytes.len());
        let before = &self.bytes[..pos];
        let line = before.iter().filter(|b| **b == b'\n').count() + 1;
        let line_start = before.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        // Count code points (bytes that are not UTF-8 continuation bytes).
        let column = before[line_start..].iter().filter(|b| (**b & 0xC0) != 0x80).count() + 1;
        Stop::value_error("E_JSON_DECODE", format!("invalid JSON: {message} at line {line} column {column}"))
    }

    fn error(&self, message: &str) -> Stop {
        self.error_at(self.pos, message)
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.peek() {
            self.pos += 1;
        }
    }

    fn literal(&mut self, word: &str, value: Value) -> VmResult<Value> {
        if self.bytes[self.pos..].starts_with(word.as_bytes()) {
            self.pos += word.len();
            Ok(value)
        } else {
            Err(self.error("expected a value"))
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.pos;
        while let Some(b'0'..=b'9') = self.peek() {
            self.pos += 1;
        }
        self.pos - start
    }

    fn number(&mut self) -> VmResult<Value> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                if let Some(b'0'..=b'9') = self.peek() {
                    return Err(self.error("a number must not have leading zeros"));
                }
            }
            Some(b'1'..=b'9') => {
                self.digits();
            }
            _ => return Err(self.error("expected a digit")),
        }
        let mut is_int = true;
        if self.peek() == Some(b'.') {
            is_int = false;
            self.pos += 1;
            if self.digits() == 0 {
                return Err(self.error("expected a digit after the decimal point"));
            }
        }
        if let Some(b'e' | b'E') = self.peek() {
            is_int = false;
            self.pos += 1;
            if let Some(b'+' | b'-') = self.peek() {
                self.pos += 1;
            }
            if self.digits() == 0 {
                return Err(self.error("expected a digit in the exponent"));
            }
        }
        let token = &self.src[start..self.pos];
        if is_int {
            match token.parse::<i64>() {
                Ok(i) => Ok(Value::Int(i)),
                Err(_) => Err(self.error_at(start, "integer is outside the signed 64-bit range")),
            }
        } else {
            match token.parse::<f64>() {
                Ok(f) if f.is_finite() => Ok(Value::Float(f)),
                _ => Err(self.error_at(start, "number is outside the float range")),
            }
        }
    }

    fn hex4(&mut self) -> VmResult<u32> {
        let Some(digits) = self.bytes.get(self.pos..self.pos + 4) else {
            return Err(self.error("truncated \\u escape"));
        };
        let mut n = 0u32;
        for d in digits {
            let v = match d {
                b'0'..=b'9' => d - b'0',
                b'a'..=b'f' => d - b'a' + 10,
                b'A'..=b'F' => d - b'A' + 10,
                _ => return Err(self.error("invalid \\u escape (4 hexadecimal digits required)")),
            };
            n = n * 16 + u32::from(v);
        }
        self.pos += 4;
        Ok(n)
    }

    /// Parse a string; `self.pos` is at the opening quote.
    fn string(&mut self) -> VmResult<String> {
        let open = self.pos;
        self.pos += 1;
        let mut out = String::new();
        loop {
            let run = self.pos;
            while let Some(b) = self.peek() {
                if b == b'"' || b == b'\\' || b < 0x20 {
                    break;
                }
                self.pos += 1;
            }
            // `"`, `\` and control bytes are ASCII, so both ends are char boundaries.
            out.push_str(&self.src[run..self.pos]);
            match self.peek() {
                None => return Err(self.error_at(open, "unterminated string")),
                Some(b'"') => {
                    self.pos += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    let esc = self.pos;
                    self.pos += 1;
                    let Some(c) = self.peek() else {
                        return Err(self.error_at(open, "unterminated string"));
                    };
                    self.pos += 1;
                    match c {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let first = self.hex4()?;
                            let code = match first {
                                0xD800..=0xDBFF => {
                                    if self.bytes[self.pos..].starts_with(b"\\u") {
                                        self.pos += 2;
                                        let second = self.hex4()?;
                                        if !(0xDC00..=0xDFFF).contains(&second) {
                                            return Err(self.error_at(esc, "lone surrogate in \\u escape"));
                                        }
                                        0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00)
                                    } else {
                                        return Err(self.error_at(esc, "lone surrogate in \\u escape"));
                                    }
                                }
                                0xDC00..=0xDFFF => return Err(self.error_at(esc, "lone surrogate in \\u escape")),
                                other => other,
                            };
                            match char::from_u32(code) {
                                Some(ch) => out.push(ch),
                                None => return Err(self.error_at(esc, "invalid \\u escape")),
                            }
                        }
                        _ => return Err(self.error_at(esc, "invalid escape sequence")),
                    }
                }
                Some(_) => return Err(self.error("control character in a string must be escaped")),
            }
        }
    }

    /// After `{` or `,` in an object: parse `"key" :` and return the key.
    fn key(&mut self) -> VmResult<Key> {
        self.skip_ws();
        if self.peek() != Some(b'"') {
            return Err(self.error("expected a string key in double quotes"));
        }
        let key = self.string()?;
        self.skip_ws();
        if self.peek() != Some(b':') {
            return Err(self.error("expected ':' after an object key"));
        }
        self.pos += 1;
        Ok(Key::new(&key))
    }
}

fn loads(src: &str, meter: &mut Meter) -> VmResult<Value> {
    meter.charge(src.len() as u64)?;
    let max_depth = meter.limits.nesting_depth_values as usize;
    let mut p = Parser { src, bytes: src.as_bytes(), pos: 0 };
    let mut stack: Vec<Frame> = Vec::new();
    loop {
        // Parse the start of one value.
        meter.tick()?;
        p.skip_ws();
        let mut done: Value = match p.peek() {
            None => return Err(p.error("unexpected end of input, expected a value")),
            Some(open @ (b'[' | b'{')) => {
                if stack.len() >= max_depth {
                    return Err(p.error(&format!("nesting is deeper than {max_depth} levels")));
                }
                p.pos += 1;
                p.skip_ws();
                if open == b'[' {
                    if p.peek() == Some(b']') {
                        p.pos += 1;
                        Value::list(Vec::new())
                    } else {
                        stack.push(Frame::List(Vec::new()));
                        continue;
                    }
                } else if p.peek() == Some(b'}') {
                    p.pos += 1;
                    Value::empty_dict()
                } else {
                    let key = p.key()?;
                    stack.push(Frame::Dict(DictMap::default(), Some(key)));
                    continue;
                }
            }
            Some(b'"') => Value::str(p.string()?),
            Some(b'-' | b'0'..=b'9') => p.number()?,
            Some(b't') => p.literal("true", Value::Bool(true))?,
            Some(b'f') => p.literal("false", Value::Bool(false))?,
            Some(b'n') => p.literal("null", Value::None)?,
            Some(_) => return Err(p.error("expected a value")),
        };
        // Attach the finished value to its parent; close parents that end here.
        loop {
            let Some(top) = stack.last_mut() else {
                p.skip_ws();
                if p.pos != p.bytes.len() {
                    return Err(p.error("unexpected text after the JSON value"));
                }
                return Ok(done);
            };
            let closer = match top {
                Frame::List(items) => {
                    push_checked(items, done, meter)?;
                    b']'
                }
                Frame::Dict(map, pending) => {
                    let Some(key) = pending.take() else {
                        return Err(Stop::Internal("json.loads: object value without a key".to_string()));
                    };
                    if !map.contains_key(key.as_str()) {
                        let next = map.len() as u64 + 1;
                        if next > meter.limits.max_dict_items {
                            meter.check_dict_len(next)?;
                        }
                    }
                    // Duplicate key: the last value wins, the first position is kept (as Python).
                    map.insert(key, done);
                    b'}'
                }
            };
            p.skip_ws();
            match p.peek() {
                Some(b',') => {
                    p.pos += 1;
                    if closer == b'}' {
                        let key = p.key()?;
                        if let Some(Frame::Dict(_, pending)) = stack.last_mut() {
                            *pending = Some(key);
                        }
                    }
                    break; // parse the next element
                }
                Some(b) if b == closer => {
                    p.pos += 1;
                    done = match stack.pop() {
                        Some(Frame::List(items)) => {
                            meter.check_list_len(items.len() as u64)?;
                            Value::list(items)
                        }
                        Some(Frame::Dict(map, _)) => Value::dict(map),
                        None => return Err(Stop::Internal("json.loads: empty stack".to_string())),
                    };
                }
                None => {
                    return Err(p.error(if closer == b']' { "unexpected end of input, expected ',' or ']'" } else { "unexpected end of input, expected ',' or '}'" }));
                }
                Some(_) => return Err(p.error(if closer == b']' { "expected ',' or ']'" } else { "expected ',' or '}'" })),
            }
        }
    }
}

// ---- dumps ---------------------------------------------------------------------

enum Open {
    List { obj: Rc<ListObj>, next: usize },
    /// `order` holds the key order when `sort_keys` is on.
    Dict { obj: Rc<DictObj>, order: Option<Vec<usize>>, next: usize },
}

impl Open {
    fn id(&self) -> *const () {
        match self {
            Open::List { obj, .. } => Rc::as_ptr(obj) as *const (),
            Open::Dict { obj, .. } => Rc::as_ptr(obj) as *const (),
        }
    }
}

fn write_json_string(out: &mut StrBuilder, s: &str, ensure_ascii: bool, meter: &mut Meter) -> VmResult<()> {
    meter.charge(s.len() as u64)?;
    out.push('"')?;
    let mut hex = String::new();
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\"")?,
            '\\' => out.push_str("\\\\")?,
            '\n' => out.push_str("\\n")?,
            '\r' => out.push_str("\\r")?,
            '\t' => out.push_str("\\t")?,
            '\u{8}' => out.push_str("\\b")?,
            '\u{c}' => out.push_str("\\f")?,
            // Python escapes everything outside ' '..='~' when ensure_ascii is on
            // (this includes DEL), and only C0 controls otherwise.
            c if (c as u32) < 0x20 || (ensure_ascii && (c as u32) > 0x7e) => {
                hex.clear();
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    let _ = write!(hex, "\\u{unit:04x}");
                }
                out.push_str(&hex)?;
            }
            c => out.push(c)?,
        }
    }
    out.push('"')
}

fn newline_indent(out: &mut StrBuilder, indent: Option<u64>, depth: usize, meter: &mut Meter) -> VmResult<()> {
    if let Some(width) = indent {
        let spaces = width.saturating_mul(depth as u64);
        meter.charge(spaces.saturating_add(1))?;
        out.push('\n')?;
        out.push_repeat(' ', spaces)?;
    }
    Ok(())
}

fn dumps(value: Value, indent: Option<u64>, ensure_ascii: bool, sort_keys: bool, meter: &mut Meter) -> VmResult<Value> {
    let max_depth = meter.limits.nesting_depth_values as usize;
    let mut out = StrBuilder::new(meter);
    let mut stack: Vec<Open> = Vec::new();
    let mut current = Some(value);
    loop {
        if let Some(v) = current.take() {
            meter.tick()?;
            // An empty container counts as a level too, exactly as in str()/repr().
            if matches!(v, Value::List(_) | Value::Dict(_)) && stack.len() >= max_depth {
                return Err(Stop::value_error("E_VALUE_DEPTH", format!("json.dumps(): value is nested deeper than {max_depth} levels")));
            }
            let opened = match v {
                Value::None => {
                    out.push_str("null")?;
                    None
                }
                Value::Bool(b) => {
                    out.push_str(if b { "true" } else { "false" })?;
                    None
                }
                Value::Int(i) => {
                    out.push_str(&i.to_string())?;
                    None
                }
                Value::Float(f) => {
                    if !f.is_finite() {
                        return Err(value_error(format!("json.dumps(): {} is not allowed in JSON", float_repr(f))));
                    }
                    out.push_str(&float_repr(f))?;
                    None
                }
                Value::Str(s) => {
                    write_json_string(&mut out, s.as_str(), ensure_ascii, meter)?;
                    None
                }
                Value::Exc(e) => {
                    return Err(Stop::type_error("E_TYPE", format!("json.dumps(): a value of type {} cannot be converted to JSON", e.kind.name())));
                }
                Value::List(obj) => {
                    if obj.is_empty() {
                        out.push_str("[]")?;
                        None
                    } else {
                        out.push('[')?;
                        Some(Open::List { obj, next: 0 })
                    }
                }
                Value::Dict(obj) => {
                    if obj.is_empty() {
                        out.push_str("{}")?;
                        None
                    } else {
                        let order = if sort_keys {
                            let map = obj.borrow();
                            meter.charge(map.len() as u64)?;
                            let mut order: Vec<usize> = (0..map.len()).collect();
                            // Byte order of UTF-8 equals code point order (Python's str order).
                            order.sort_by(|a, b| {
                                let ka = map.get_index(*a).map(|(k, _)| k.as_str());
                                let kb = map.get_index(*b).map(|(k, _)| k.as_str());
                                ka.cmp(&kb)
                            });
                            Some(order)
                        } else {
                            None
                        };
                        out.push('{')?;
                        Some(Open::Dict { obj, order, next: 0 })
                    }
                }
            };
            if let Some(open) = opened {
                let id = open.id();
                if stack.iter().any(|o| o.id() == id) {
                    return Err(Stop::value_error("E_VALUE_DEPTH", "json.dumps(): the value contains itself (circular reference)"));
                }
                stack.push(open);
            }
        }
        // Emit the next element of the innermost open container, or close it.
        let depth = stack.len();
        let Some(top) = stack.last_mut() else {
            break;
        };
        let (first, next_value, key) = match top {
            Open::List { obj, next } => {
                let item = obj.borrow().get(*next).cloned();
                *next += 1;
                (*next == 1, item, None)
            }
            Open::Dict { obj, order, next } => {
                let index = match order {
                    Some(order) => order.get(*next).copied(),
                    None => Some(*next),
                };
                let entry = index.and_then(|i| obj.borrow().get_index(i).map(|(k, v)| (k.clone(), v.clone())));
                *next += 1;
                match entry {
                    Some((k, v)) => (*next == 1, Some(v), Some(k)),
                    None => (false, None, None),
                }
            }
        };
        match next_value {
            Some(v) => {
                if !first {
                    out.push_str(if indent.is_some() { "," } else { ", " })?;
                }
                newline_indent(&mut out, indent, depth, meter)?;
                if let Some(k) = key {
                    write_json_string(&mut out, k.as_str(), ensure_ascii, meter)?;
                    out.push_str(": ")?;
                }
                current = Some(v);
            }
            None => {
                let closer = match stack.pop() {
                    Some(Open::List { .. }) => ']',
                    _ => '}',
                };
                newline_indent(&mut out, indent, depth - 1, meter)?;
                out.push(closer)?;
            }
        }
    }
    out.finish(meter)
}
