//! Methods of str, list and dict (`api/stdlib.json#methods`).
//!
//! No method runs Carat code. Operations that read one container while writing
//! another (or the same one: `a.extend(a)`, `d.update(d)`, `a.sort()`) take a
//! snapshot first, so a `RefCell` is never borrowed mutably while it is read.

use std::rc::Rc;

use crate::builtins::{bind, is_space, sort_values, take, want_bool, want_int, want_str};
use crate::error::VmResult;
use crate::limits::Meter;
use crate::ops::{self, attr_err, charge_bytes, index_err, mutated, new_list, new_str, type_err, value_err};
use crate::stdlib::Args;
use crate::value::{DictMap, DictObj, Key, ListObj, StrObj, Value};

pub fn call(recv: &Value, name: &str, args: Args, m: &mut Meter) -> VmResult<Value> {
    match recv {
        Value::Str(s) => str_method(s, name, args, m),
        Value::List(l) => list_method(l, name, args, m),
        Value::Dict(d) => dict_method(d, name, args, m),
        other => Err(no_method(other.type_name(), name)),
    }
}

fn no_method(type_name: &str, name: &str) -> crate::error::Stop {
    attr_err(format!("a '{type_name}' value has no method '{name}'"))
}

fn opt_str<'a>(fname: &str, pname: &str, v: &'a Option<Value>) -> VmResult<Option<&'a str>> {
    match v {
        None | Some(Value::None) => Ok(None),
        Some(v) => want_str(fname, pname, v).map(Some),
    }
}

// ---- str ----------------------------------------------------------------------------

fn push_part(out: &mut Vec<Value>, part: &str, m: &mut Meter) -> VmResult<()> {
    if out.len() as u64 >= m.limits.max_list_items {
        m.check_list_len(out.len() as u64 + 1)?;
    }
    out.push(Value::str(part));
    Ok(())
}

fn str_method(s: &Rc<StrObj>, name: &str, args: Args, m: &mut Meter) -> VmResult<Value> {
    let text = s.as_str();
    match name {
        "split" => {
            let mut a = bind("split", args, &["sep", "maxsplit"], 0, 2)?;
            let sep_v = a[0].take();
            let sep = opt_str("split", "sep", &sep_v)?;
            let maxsplit = match a[1].take() {
                None => -1,
                Some(v) => want_int("split", "maxsplit", &v)?,
            };
            charge_bytes(m, text.len())?;
            let mut out = Vec::new();
            match sep {
                None => {
                    let mut rest = text.trim_start_matches(is_space);
                    let mut n: i64 = 0;
                    while !rest.is_empty() {
                        if maxsplit >= 0 && n >= maxsplit {
                            push_part(&mut out, rest, m)?;
                            break;
                        }
                        let end = rest.find(is_space).unwrap_or(rest.len());
                        push_part(&mut out, &rest[..end], m)?;
                        n += 1;
                        rest = rest[end..].trim_start_matches(is_space);
                    }
                }
                Some("") => return Err(value_err("split(): the separator cannot be empty")),
                Some(sep) => {
                    let mut rest = text;
                    let mut n: i64 = 0;
                    loop {
                        if maxsplit >= 0 && n >= maxsplit {
                            push_part(&mut out, rest, m)?;
                            break;
                        }
                        match rest.find(sep) {
                            Some(pos) => {
                                push_part(&mut out, &rest[..pos], m)?;
                                rest = &rest[pos + sep.len()..];
                                n += 1;
                            }
                            None => {
                                push_part(&mut out, rest, m)?;
                                break;
                            }
                        }
                    }
                }
            }
            m.charge(out.len() as u64)?;
            new_list(out, m)
        }
        "splitlines" => {
            bind("splitlines", args, &[], 0, 0)?;
            charge_bytes(m, text.len())?;
            let mut out = Vec::new();
            let bytes = text.as_bytes();
            let mut start = 0usize;
            let mut i = 0usize;
            while i < bytes.len() {
                match bytes[i] {
                    b'\n' => {
                        push_part(&mut out, &text[start..i], m)?;
                        i += 1;
                        start = i;
                    }
                    b'\r' => {
                        push_part(&mut out, &text[start..i], m)?;
                        i += if bytes.get(i + 1) == Some(&b'\n') { 2 } else { 1 };
                        start = i;
                    }
                    _ => i += 1,
                }
            }
            if start < bytes.len() {
                push_part(&mut out, &text[start..], m)?;
            }
            m.charge(out.len() as u64)?;
            new_list(out, m)
        }
        "join" => {
            let mut a = bind("join", args, &["items"], 1, 1)?;
            let v = take(&mut a, 0);
            let Value::List(l) = &v else {
                return Err(type_err(format!("join() needs a list of str, not '{}'", v.type_name())));
            };
            let items = l.borrow();
            m.charge(1 + items.len() as u64)?;
            let mut chars: u64 = (s.char_len() as u64).saturating_mul(items.len().saturating_sub(1) as u64);
            let mut bytes: usize = text.len().saturating_mul(items.len().saturating_sub(1));
            for (i, item) in items.iter().enumerate() {
                match item {
                    Value::Str(p) => {
                        chars = chars.saturating_add(p.char_len() as u64);
                        bytes = bytes.saturating_add(p.as_str().len());
                    }
                    other => {
                        return Err(type_err(format!(
                            "join(): element {i} must be str, not '{}'",
                            other.type_name()
                        )));
                    }
                }
            }
            m.check_str_len(chars)?;
            charge_bytes(m, bytes)?;
            let mut out = String::with_capacity(bytes);
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(text);
                }
                if let Value::Str(p) = item {
                    out.push_str(p.as_str());
                }
            }
            drop(items);
            new_str(out, m)
        }
        "strip" | "lstrip" | "rstrip" => {
            let mut a = bind(name, args, &["chars"], 0, 1)?;
            let chars_v = a[0].take();
            let chars = opt_str(name, "chars", &chars_v)?;
            charge_bytes(m, text.len())?;
            let set: Option<Vec<char>> = chars.map(|c| c.chars().collect());
            let is_strip = |c: char| match &set {
                None => is_space(c),
                Some(set) => set.contains(&c),
            };
            let out = match name {
                "strip" => text.trim_matches(is_strip),
                "lstrip" => text.trim_start_matches(is_strip),
                _ => text.trim_end_matches(is_strip),
            };
            if out.len() == text.len() { Ok(Value::Str(s.clone())) } else { Ok(Value::str(out)) }
        }
        "replace" => {
            let mut a = bind("replace", args, &["old", "new", "count"], 2, 3)?;
            let (old_v, new_v) = (take(&mut a, 0), take(&mut a, 1));
            let old = want_str("replace", "old", &old_v)?;
            let new = want_str("replace", "new", &new_v)?;
            let count = match a[2].take() {
                None => -1,
                Some(v) => want_int("replace", "count", &v)?,
            };
            charge_bytes(m, text.len())?;
            if count == 0 {
                return Ok(Value::Str(s.clone()));
            }
            let limit = if count < 0 { usize::MAX } else { usize::try_from(count).unwrap_or(usize::MAX) };
            let new_chars = new.chars().count() as u64;
            if old.is_empty() {
                // Python inserts `new` before every code point and at the end.
                let n = (s.char_len() + 1).min(limit);
                m.check_str_len((s.char_len() as u64).saturating_add(new_chars.saturating_mul(n as u64)))?;
                charge_bytes(m, new.len().saturating_mul(n))?;
                let mut out = String::with_capacity(text.len() + new.len().saturating_mul(n));
                let mut done = 0usize;
                for c in text.chars() {
                    if done < n {
                        out.push_str(new);
                        done += 1;
                    }
                    out.push(c);
                }
                if done < n {
                    out.push_str(new);
                }
                return new_str(out, m);
            }
            let n = text.matches(old).take(limit).count();
            if n == 0 {
                return Ok(Value::Str(s.clone()));
            }
            let old_chars = old.chars().count() as u64;
            let result_chars = (s.char_len() as u64 - old_chars * n as u64).saturating_add(new_chars.saturating_mul(n as u64));
            m.check_str_len(result_chars)?;
            charge_bytes(m, new.len().saturating_mul(n))?;
            new_str(text.replacen(old, new, n), m)
        }
        "startswith" | "endswith" => {
            let pname = if name == "startswith" { "prefix" } else { "suffix" };
            let mut a = bind(name, args, &[pname], 1, 1)?;
            let v = take(&mut a, 0);
            let p = want_str(name, pname, &v)?;
            Ok(Value::Bool(if name == "startswith" { text.starts_with(p) } else { text.ends_with(p) }))
        }
        "find" => {
            let mut a = bind("find", args, &["sub", "start"], 1, 2)?;
            let sub_v = take(&mut a, 0);
            let sub = want_str("find", "sub", &sub_v)?;
            let start = match a[1].take() {
                None => 0,
                Some(v) => want_int("find", "start", &v)?,
            };
            charge_bytes(m, text.len())?;
            let len = s.char_len() as i64;
            let start = if start < 0 { start.saturating_add(len).max(0) } else { start };
            if start > len {
                return Ok(Value::Int(-1));
            }
            let b0 = ops::byte_offset(s, start as usize);
            Ok(Value::Int(match text[b0..].find(sub) {
                None => -1,
                Some(pos) => {
                    if s.is_ascii() {
                        (b0 + pos) as i64
                    } else {
                        start + text[b0..b0 + pos].chars().count() as i64
                    }
                }
            }))
        }
        "count" => {
            let mut a = bind("count", args, &["sub"], 1, 1)?;
            let sub_v = take(&mut a, 0);
            let sub = want_str("count", "sub", &sub_v)?;
            charge_bytes(m, text.len())?;
            Ok(Value::Int(if sub.is_empty() { s.char_len() as i64 + 1 } else { text.matches(sub).count() as i64 }))
        }
        "lower" | "upper" => {
            bind(name, args, &[], 0, 0)?;
            charge_bytes(m, text.len())?;
            new_str(if name == "lower" { text.to_lowercase() } else { text.to_uppercase() }, m)
        }
        "isdigit" => {
            bind("isdigit", args, &[], 0, 0)?;
            charge_bytes(m, text.len())?;
            Ok(Value::Bool(!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())))
        }
        "zfill" => {
            let mut a = bind("zfill", args, &["width"], 1, 1)?;
            let width = want_int("zfill", "width", &take(&mut a, 0))?;
            let len = s.char_len() as i64;
            if width <= len {
                return Ok(Value::Str(s.clone()));
            }
            m.check_str_len(width as u64)?;
            let zeros = (width - len) as usize;
            charge_bytes(m, zeros + text.len())?;
            let (sign, digits) = match text.as_bytes().first() {
                Some(b'+' | b'-') => text.split_at(1),
                _ => ("", text),
            };
            let mut out = String::with_capacity(text.len() + zeros);
            out.push_str(sign);
            out.extend(std::iter::repeat_n('0', zeros));
            out.push_str(digits);
            new_str(out, m)
        }
        "format" => crate::format::str_format(text, &args, m),
        _ => Err(no_method("str", name)),
    }
}

// ---- list ---------------------------------------------------------------------------

fn no_exc(v: &Value) -> VmResult<()> {
    if matches!(v, Value::Exc(_)) { Err(ops::exc_misuse("stored in a list or dict")) } else { Ok(()) }
}

fn list_method(l: &Rc<ListObj>, name: &str, args: Args, m: &mut Meter) -> VmResult<Value> {
    match name {
        "append" => {
            let mut a = bind("append", args, &["x"], 1, 1)?;
            let x = take(&mut a, 0);
            no_exc(&x)?;
            m.check_list_len(l.len() as u64 + 1)?;
            l.borrow_mut_resize().map_err(|_| mutated())?.push(x);
            Ok(Value::None)
        }
        "extend" => {
            let mut a = bind("extend", args, &["items"], 1, 1)?;
            let v = take(&mut a, 0);
            let Value::List(other) = &v else {
                return Err(type_err(format!("extend() needs a list, not '{}'", v.type_name())));
            };
            // Snapshot first: `a.extend(a)` must not read and write the same list.
            let extra: Vec<Value> = {
                let items = other.borrow();
                m.check_list_len(l.len() as u64 + items.len() as u64)?;
                m.charge(1 + items.len() as u64)?;
                items.clone()
            };
            l.borrow_mut_resize().map_err(|_| mutated())?.extend(extra);
            m.check_memory()?;
            Ok(Value::None)
        }
        "insert" => {
            let mut a = bind("insert", args, &["index", "x"], 2, 2)?;
            let index = want_int("insert", "index", &take(&mut a, 0))?;
            let x = take(&mut a, 1);
            no_exc(&x)?;
            let len = l.len();
            m.check_list_len(len as u64 + 1)?;
            let pos = if index < 0 { index.saturating_add(len as i64).max(0) as usize } else { (index as u64).min(len as u64) as usize };
            m.charge(1 + ((len - pos) as u64) / 8)?;
            l.borrow_mut_resize().map_err(|_| mutated())?.insert(pos, x);
            Ok(Value::None)
        }
        "pop" => {
            let mut a = bind("pop", args, &["index"], 0, 1)?;
            let index = match a[0].take() {
                None => -1,
                Some(v) => want_int("pop", "index", &v)?,
            };
            let len = l.len();
            if len == 0 {
                return Err(index_err("pop() from an empty list"));
            }
            let Some(pos) = ops::norm_index(index, len) else {
                return Err(index_err(format!("pop() index {index} is out of range (length {len})")));
            };
            m.charge(1 + ((len - pos) as u64) / 8)?;
            let v = l.borrow_mut_resize().map_err(|_| mutated())?.remove(pos);
            Ok(v)
        }
        "remove" | "index" | "count" => {
            let mut a = bind(name, args, &["x"], 1, 1)?;
            let x = take(&mut a, 0);
            let mut first: Option<usize> = None;
            let mut count: i64 = 0;
            {
                let items = l.borrow();
                for (i, item) in items.iter().enumerate() {
                    if ops::eq(item, &x, m)? {
                        count += 1;
                        if first.is_none() {
                            first = Some(i);
                            if name != "count" {
                                break;
                            }
                        }
                    }
                }
            }
            match name {
                "count" => Ok(Value::Int(count)),
                "index" => match first {
                    Some(i) => Ok(Value::Int(i as i64)),
                    None => Err(value_err("index(): the value is not in the list")),
                },
                _ => match first {
                    Some(i) => {
                        m.charge(1 + ((l.len() - i) as u64) / 8)?;
                        let old = l.borrow_mut_resize().map_err(|_| mutated())?.remove(i);
                        drop(old);
                        Ok(Value::None)
                    }
                    None => Err(value_err("remove(): the value is not in the list")),
                },
            }
        }
        "sort" => {
            let mut a = bind("sort", args, &["by", "reverse"], 0, 0)?;
            let by = a[0].take().unwrap_or(Value::None);
            let reverse = match a[1].take() {
                None => false,
                Some(v) => want_bool("sort", "reverse", &v)?,
            };
            // Sort a snapshot: elements may refer back to this list.
            let snapshot: Vec<Value> = l.borrow().clone();
            let sorted = sort_values("sort", snapshot, &by, reverse, m)?;
            let old = std::mem::replace(&mut *l.borrow_mut_same_len(), sorted);
            drop(old);
            Ok(Value::None)
        }
        "reverse" => {
            bind("reverse", args, &[], 0, 0)?;
            m.charge(1 + l.len() as u64 / 2)?;
            l.borrow_mut_same_len().reverse();
            Ok(Value::None)
        }
        "copy" => {
            bind("copy", args, &[], 0, 0)?;
            let items = l.borrow();
            m.charge(1 + items.len() as u64)?;
            let copy = items.clone();
            drop(items);
            new_list(copy, m)
        }
        "clear" => {
            bind("clear", args, &[], 0, 0)?;
            let old = std::mem::take(&mut *l.borrow_mut_resize().map_err(|_| mutated())?);
            m.charge(1 + old.len() as u64 / 8)?;
            drop(old);
            Ok(Value::None)
        }
        _ => Err(no_method("list", name)),
    }
}

// ---- dict ---------------------------------------------------------------------------

fn dict_set(d: &Rc<DictObj>, key: Rc<StrObj>, value: Value, m: &mut Meter) -> VmResult<()> {
    let exists = d.borrow().contains_key(key.as_str());
    if exists {
        d.replace_existing(key.as_str(), value);
    } else {
        m.check_dict_len(d.len() as u64 + 1)?;
        d.borrow_mut_resize().map_err(|_| mutated())?.insert(Key(key), value);
    }
    Ok(())
}

fn dict_method(d: &Rc<DictObj>, name: &str, args: Args, m: &mut Meter) -> VmResult<Value> {
    match name {
        "get" => {
            let mut a = bind("get", args, &["key", "default"], 1, 2)?;
            let key = ops::as_key(&take(&mut a, 0))?;
            let found = d.borrow().get(key.as_str()).cloned();
            Ok(found.unwrap_or_else(|| a[1].take().unwrap_or(Value::None)))
        }
        "keys" | "values" | "items" => {
            bind(name, args, &[], 0, 0)?;
            let map = d.borrow();
            m.check_list_len(map.len() as u64)?;
            m.charge(1 + map.len() as u64)?;
            let out: Vec<Value> = match name {
                "keys" => map.keys().map(Key::to_value).collect(),
                "values" => map.values().cloned().collect(),
                _ => map.iter().map(|(k, v)| Value::list(vec![k.to_value(), v.clone()])).collect(),
            };
            drop(map);
            new_list(out, m)
        }
        "pop" => {
            let mut a = bind("pop", args, &["key", "default"], 1, 2)?;
            let key = ops::as_key(&take(&mut a, 0))?;
            let pos = d.borrow().get_index_of(key.as_str());
            match pos {
                Some(pos) => {
                    m.charge(1 + ((d.len() - pos) as u64) / 8)?;
                    let v = d.borrow_mut_resize().map_err(|_| mutated())?.shift_remove(key.as_str());
                    Ok(v.unwrap_or(Value::None))
                }
                None => match a[1].take() {
                    Some(default) => Ok(default),
                    None => Err(ops::key_err(key.as_str())),
                },
            }
        }
        "update" => {
            let mut a = bind("update", args, &["other"], 1, 1)?;
            let v = take(&mut a, 0);
            let Value::Dict(other) = &v else {
                return Err(type_err(format!("update() needs a dict, not '{}'", v.type_name())));
            };
            if Rc::ptr_eq(d, other) {
                return Ok(Value::None);
            }
            // Snapshot first so that neither dict is borrowed while the other is written.
            let entries: Vec<(Key, Value)> = {
                let map = other.borrow();
                m.charge(1 + map.len() as u64)?;
                map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
            };
            for (k, v) in entries {
                dict_set(d, k.0, v, m)?;
            }
            m.check_memory()?;
            Ok(Value::None)
        }
        "setdefault" => {
            let mut a = bind("setdefault", args, &["key", "default"], 1, 2)?;
            let key = ops::as_key(&take(&mut a, 0))?;
            let found = d.borrow().get(key.as_str()).cloned();
            match found {
                Some(v) => Ok(v),
                None => {
                    let default = a[1].take().unwrap_or(Value::None);
                    no_exc(&default)?;
                    dict_set(d, key, default.clone(), m)?;
                    Ok(default)
                }
            }
        }
        "copy" => {
            bind("copy", args, &[], 0, 0)?;
            let map = d.borrow();
            m.charge(1 + map.len() as u64)?;
            let copy: DictMap = map.clone();
            drop(map);
            let v = Value::dict(copy);
            m.check_memory()?;
            Ok(v)
        }
        "clear" => {
            bind("clear", args, &[], 0, 0)?;
            let old = std::mem::take(&mut *d.borrow_mut_resize().map_err(|_| mutated())?);
            m.charge(1 + old.len() as u64 / 8)?;
            drop(old);
            Ok(Value::None)
        }
        _ => Err(no_method("dict", name)),
    }
}
