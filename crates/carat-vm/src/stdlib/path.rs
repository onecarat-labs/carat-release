//! `path`: pure string operations on paths. Never touches the file system and
//! confers no access. Both `/` and `\` are separators on input; results use `/`.
//!
//! Decisions for cases `api/stdlib.json` leaves open:
//! - A drive prefix is an ASCII letter followed by `:` at the start (`C:`, also the
//!   drive-relative `C:name`). "Absolute" means: starts with a separator (this
//!   includes UNC `//server/share`) or has a drive prefix.
//! - Trailing separators are ignored by basename/dirname/stem/extension
//!   (`basename("a/b/") == "b"`, `dirname("a/b/") == "a"`), like pathlib and unlike
//!   `os.path`.
//! - `dirname` of a bare name is `""`; `dirname("/a") == "/"`; a root stays itself.
//! - The extension is the last `.suffix` of the basename, unless the dot is the
//!   leading character(s) of the name: `.gitignore` has no extension,
//!   `a.tar.gz` -> `.gz`, `a.` -> `.` (as `os.path.splitext`).
//! - `join` skips empty parts, inserts exactly one `/` between parts, does not
//!   normalize, needs at least one part, and rejects a later absolute part.
//! - `normalize_relative` returns `"."` for an empty result and drops a trailing
//!   separator.

use crate::error::{Stop, VmResult};
use crate::value::Value;

use super::support::{StrBuilder, bind, bind_variadic, clip, no_function, req, str_arg, type_error, value_error};
use super::{Args, StdCtx};

pub const FUNCTIONS: &[&str] = &["join", "basename", "dirname", "stem", "extension", "normalize_relative"];

fn forward(p: &str) -> String {
    p.replace('\\', "/")
}

/// Length in bytes of a drive prefix (`C:`), 0 if there is none.
fn drive_len(p: &str) -> usize {
    let b = p.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' { 2 } else { 0 }
}

fn is_absolute(p: &str) -> bool {
    p.starts_with('/') || p.starts_with('\\') || drive_len(p) > 0
}

/// Last component of an already forward-slashed path, ignoring trailing separators.
fn base_of(p: &str) -> &str {
    let rest = p[drive_len(p)..].trim_end_matches('/');
    match rest.rfind('/') {
        Some(i) => &rest[i + 1..],
        None => rest,
    }
}

/// Byte index of the dot that starts the extension of `name`, if any.
fn extension_start(name: &str) -> Option<usize> {
    let dot = name.rfind('.')?;
    // A dot counts only when some non-dot character precedes it.
    if name[..dot].chars().any(|c| c != '.') { Some(dot) } else { None }
}

fn dirname(p: &str) -> String {
    let drive = &p[..drive_len(p)];
    let rest = &p[drive.len()..];
    let trimmed = rest.trim_end_matches('/');
    if trimmed.is_empty() {
        // "", "/", "C:", "C:/": nothing above.
        return p.to_string();
    }
    match trimmed.rfind('/') {
        None => drive.to_string(),
        Some(i) => {
            let head = trimmed[..i].trim_end_matches('/');
            if head.is_empty() {
                // Only the root is left: keep the leading separators as written.
                format!("{drive}{}", &trimmed[..=i])
            } else {
                format!("{drive}{head}")
            }
        }
    }
}

fn normalize_relative(p: &str) -> Result<String, &'static str> {
    if p.starts_with("//") {
        return Err("UNC paths are not relative");
    }
    if p.starts_with('/') {
        return Err("the path is absolute");
    }
    if drive_len(p) > 0 {
        return Err("the path has a drive prefix");
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in p.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err("'..' climbs above the starting directory");
                }
            }
            other => parts.push(other),
        }
    }
    Ok(if parts.is_empty() { ".".to_string() } else { parts.join("/") })
}

fn one_path(func: &str, args: Args, ctx: &mut StdCtx<'_>) -> VmResult<String> {
    let [p] = bind(func, &[req("p")], args)?;
    let p = str_arg(func, "p", &p)?;
    ctx.meter.charge(p.as_str().len() as u64)?;
    Ok(forward(p.as_str()))
}

fn join(args: Args, ctx: &mut StdCtx<'_>) -> VmResult<Value> {
    let parts = bind_variadic("path.join", args)?;
    if parts.is_empty() {
        return Err(Stop::type_error("E_ARG_BINDING", "path.join() needs at least one part"));
    }
    let mut out = StrBuilder::new(ctx.meter);
    let mut ends_with_separator = false;
    let mut empty = true;
    for (i, part) in parts.iter().enumerate() {
        let Value::Str(part) = part else {
            return Err(type_error("path.join", &format!("parts[{i}]"), "str", part));
        };
        let part = part.as_str();
        ctx.meter.charge(part.len() as u64 + 1)?;
        if i > 0 && is_absolute(part) {
            return Err(value_error(format!("path.join(): part {} ('{}') is absolute; only the first part may be", i + 1, clip(part))));
        }
        if part.is_empty() {
            continue;
        }
        if !empty && !ends_with_separator {
            out.push('/')?;
        }
        out.push_str(&forward(part))?;
        ends_with_separator = part.ends_with(['/', '\\']);
        empty = false;
    }
    out.finish(ctx.meter)
}

pub fn call(function: &str, args: Args, ctx: &mut StdCtx<'_>) -> VmResult<Value> {
    match function {
        "join" => join(args, ctx),
        "basename" => {
            let p = one_path("path.basename", args, ctx)?;
            Ok(Value::str(base_of(&p)))
        }
        "dirname" => {
            let p = one_path("path.dirname", args, ctx)?;
            Ok(Value::str(dirname(&p)))
        }
        "stem" => {
            let p = one_path("path.stem", args, ctx)?;
            let name = base_of(&p);
            Ok(Value::str(match extension_start(name) {
                Some(dot) => &name[..dot],
                None => name,
            }))
        }
        "extension" => {
            let p = one_path("path.extension", args, ctx)?;
            let name = base_of(&p);
            Ok(Value::str(match extension_start(name) {
                Some(dot) => &name[dot..],
                None => "",
            }))
        }
        "normalize_relative" => {
            let p = one_path("path.normalize_relative", args, ctx)?;
            match normalize_relative(&p) {
                Ok(text) => Ok(Value::str(text)),
                Err(reason) => Err(value_error(format!("path.normalize_relative(): '{}' is not acceptable: {reason}", clip(&p)))),
            }
        }
        _ => Err(no_function("path", function)),
    }
}
