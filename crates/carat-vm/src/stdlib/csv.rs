//! `csv`: RFC 4180 style parsing and generation on strings (not Python's csv API).
//!
//! Decisions for cases `api/stdlib.json` leaves open:
//! - One leading U+FEFF (byte order mark, as written by spreadsheet programs) is
//!   skipped by `parse` / `parse_dicts`.
//! - A blank line is a row with no fields (`[]`), as Python's `csv.reader`; a line
//!   holding only `""` is a row with one empty field. `parse_dicts` skips rows
//!   without fields (before and after the header), as `csv.DictReader`.
//! - A quote inside an unquoted field is ordinary text (`a"b` stays `a"b`).
//! - Spaces are part of a field; a quote after leading spaces does not open a
//!   quoted field.
//! - `format` writes a row whose only field is empty as `""` so that it reads back
//!   as one empty field, and quotes a field that starts with U+FEFF.
//! - The delimiter is exactly one code point and not `"`, CR or LF; `newline` is
//!   `"\n"`, `"\r\n"` or `"\r"` (ValueError `E_VALUE` otherwise).
//! - `format_dicts`: field names must be non-empty and unique (what `parse_dicts`
//!   accepts); keys of a row that are not in `fields` are ignored.

use crate::error::{ExcKind, Stop, VmResult};
use crate::fmt::to_str;
use crate::limits::Meter;
use crate::value::{DictMap, Key, Value};

use super::support::{D, StrBuilder, bind, clip, dict_ref, finish_list, kw, list_arg, no_function, push_checked, req, str_arg, value_error};
use super::{Args, StdCtx};

pub const FUNCTIONS: &[&str] = &["parse", "parse_dicts", "format", "format_dicts"];

fn format_error(message: String) -> Stop {
    Stop::value_error("E_CSV_FORMAT", message)
}

fn delimiter_arg(func: &str, v: &Value) -> VmResult<char> {
    let text = str_arg(func, "delimiter", v)?;
    let mut chars = text.as_str().chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c != '"' && c != '\r' && c != '\n' => Ok(c),
        (Some(_), None) => Err(value_error(format!("{func}(): delimiter must not be a double quote or a line break"))),
        _ => Err(value_error(format!("{func}(): delimiter must be exactly one character, not {} characters", text.char_len()))),
    }
}

fn newline_arg(func: &str, v: &Value) -> VmResult<&'static str> {
    let text = str_arg(func, "newline", v)?;
    match text.as_str() {
        "\n" => Ok("\n"),
        "\r\n" => Ok("\r\n"),
        "\r" => Ok("\r"),
        _ => Err(value_error(format!("{func}(): newline must be \"\\n\", \"\\r\\n\" or \"\\r\""))),
    }
}

enum State {
    /// At the start of a field.
    FieldStart,
    Unquoted,
    Quoted,
    /// Just after a quote inside a quoted field: closing quote or first half of `""`.
    QuoteSeen,
}

/// Parse into rows of str values.
fn parse_rows(func: &str, text: &str, delimiter: char, meter: &mut Meter) -> VmResult<Vec<Vec<Value>>> {
    meter.charge(text.len() as u64)?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut rows: Vec<Vec<Value>> = Vec::new();
    let mut row: Vec<Value> = Vec::new();
    let mut field = String::new();
    let mut state = State::FieldStart;
    // True once the current line has any content (distinguishes a blank line from `a,`).
    let mut row_started = false;
    let mut line = 1u64;
    let mut quote_line = 1u64;
    let mut chars = text.chars().peekable();

    macro_rules! end_field {
        () => {{
            meter.tick()?;
            push_checked(&mut row, Value::str(std::mem::take(&mut field)), meter)?;
        }};
    }
    macro_rules! end_row {
        () => {{
            let next = rows.len() as u64 + 1;
            if next > meter.limits.max_list_items {
                meter.check_list_len(next)?;
            }
            rows.push(std::mem::take(&mut row));
            row_started = false;
        }};
    }

    while let Some(c) = chars.next() {
        let is_break = c == '\n' || c == '\r';
        if is_break && !matches!(state, State::Quoted) {
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            line += 1;
            if row_started {
                end_field!();
            }
            end_row!();
            state = State::FieldStart;
            continue;
        }
        match state {
            State::FieldStart => {
                row_started = true;
                if c == '"' {
                    quote_line = line;
                    state = State::Quoted;
                } else if c == delimiter {
                    end_field!();
                } else {
                    field.push(c);
                    state = State::Unquoted;
                }
            }
            State::Unquoted => {
                if c == delimiter {
                    end_field!();
                    state = State::FieldStart;
                } else {
                    field.push(c);
                }
            }
            State::Quoted => {
                if c == '"' {
                    state = State::QuoteSeen;
                } else {
                    if c == '\n' || (c == '\r' && chars.peek() != Some(&'\n')) {
                        line += 1;
                    }
                    field.push(c);
                }
            }
            State::QuoteSeen => {
                if c == '"' {
                    field.push('"');
                    state = State::Quoted;
                } else if c == delimiter {
                    end_field!();
                    state = State::FieldStart;
                } else {
                    return Err(format_error(format!(
                        "{func}(): line {line}: text after the closing quote of a quoted field (write a quote inside a quoted field as \"\")"
                    )));
                }
            }
        }
    }
    match state {
        State::Quoted => {
            return Err(format_error(format!("{func}(): the quoted field that starts on line {quote_line} is not closed")));
        }
        State::FieldStart if !row_started => {}
        _ => {
            end_field!();
            end_row!();
        }
    }
    let _ = row_started;
    Ok(rows)
}

fn rows_to_value(rows: Vec<Vec<Value>>, meter: &mut Meter) -> VmResult<Value> {
    let rows: Vec<Value> = rows.into_iter().map(Value::list).collect();
    finish_list(rows, meter)
}

fn parse_dicts(func: &str, text: &str, delimiter: char, meter: &mut Meter) -> VmResult<Value> {
    let mut rows = parse_rows(func, text, delimiter, meter)?.into_iter().filter(|r| !r.is_empty());
    let Some(header_row) = rows.next() else {
        return Ok(Value::list(Vec::new()));
    };
    let mut header: Vec<Key> = Vec::with_capacity(header_row.len());
    let mut seen = DictMap::default();
    for (i, name) in header_row.iter().enumerate() {
        let name = name.as_str().unwrap_or("");
        if name.is_empty() {
            return Err(format_error(format!("{func}(): header column {} has an empty name", i + 1)));
        }
        if seen.insert(Key::new(name), Value::None).is_some() {
            return Err(format_error(format!("{func}(): header name '{}' appears more than once", clip(name))));
        }
        header.push(Key::new(name));
    }
    let mut out = Vec::new();
    for (i, row) in rows.enumerate() {
        if row.len() > header.len() {
            return Err(format_error(format!(
                "{func}(): data row {} has {} fields but the header has {}",
                i + 1,
                row.len(),
                header.len()
            )));
        }
        meter.charge(header.len() as u64)?;
        let mut map = DictMap::default();
        let mut values = row.into_iter();
        for key in &header {
            map.insert(key.clone(), values.next().unwrap_or_else(|| Value::str("")));
        }
        push_checked(&mut out, Value::dict(map), meter)?;
    }
    finish_list(out, meter)
}

fn field_text(v: &Value, meter: &mut Meter) -> VmResult<String> {
    match v {
        Value::None => Ok(String::new()),
        other => to_str(other, meter),
    }
}

fn write_field(out: &mut StrBuilder, text: &str, delimiter: char, only_field: bool, meter: &mut Meter) -> VmResult<()> {
    meter.charge(text.len() as u64 + 1)?;
    let needs_quotes = text.contains([delimiter, '"', '\r', '\n']) || text.starts_with('\u{feff}') || (only_field && text.is_empty());
    if !needs_quotes {
        return out.push_str(text);
    }
    out.push('"')?;
    for c in text.chars() {
        if c == '"' {
            out.push('"')?;
        }
        out.push(c)?;
    }
    out.push('"')
}

fn format_rows(func: &str, rows: &Value, delimiter: char, newline: &str, meter: &mut Meter) -> VmResult<Value> {
    let rows = list_arg(func, "rows", rows)?;
    let rows = rows.borrow();
    let mut out = StrBuilder::new(meter);
    for (r, row) in rows.iter().enumerate() {
        let Value::List(row) = row else {
            return Err(Stop::type_error("E_TYPE", format!("{func}(): rows[{r}] must be a list, not {}", row.type_name())));
        };
        let row = row.borrow();
        for (i, value) in row.iter().enumerate() {
            if i > 0 {
                out.push(delimiter)?;
            }
            let text = field_text(value, meter)?;
            write_field(&mut out, &text, delimiter, row.len() == 1, meter)?;
        }
        meter.tick()?;
        out.push_str(newline)?;
    }
    out.finish(meter)
}

fn format_dicts(func: &str, rows: &Value, fields: &Value, delimiter: char, newline: &str, meter: &mut Meter) -> VmResult<Value> {
    let rows = list_arg(func, "rows", rows)?;
    let fields = list_arg(func, "fields", fields)?;
    let rows = rows.borrow();
    let fields = fields.borrow();
    let mut names: Vec<&str> = Vec::with_capacity(fields.len());
    let mut seen = DictMap::default();
    for (i, field) in fields.iter().enumerate() {
        let Value::Str(name) = field else {
            return Err(Stop::type_error("E_TYPE", format!("{func}(): fields[{i}] must be a str, not {}", field.type_name())));
        };
        let name = name.as_str();
        if name.is_empty() {
            return Err(value_error(format!("{func}(): fields[{i}] is an empty name")));
        }
        if seen.insert(Key::new(name), Value::None).is_some() {
            return Err(value_error(format!("{func}(): field name '{}' appears more than once", clip(name))));
        }
        names.push(name);
    }
    let only_field = names.len() == 1;
    let mut out = StrBuilder::new(meter);
    for (i, name) in names.iter().enumerate() {
        if i > 0 {
            out.push(delimiter)?;
        }
        write_field(&mut out, name, delimiter, only_field, meter)?;
    }
    out.push_str(newline)?;
    for (r, row) in rows.iter().enumerate() {
        let Some(row) = dict_ref(row) else {
            return Err(Stop::type_error("E_TYPE", format!("{func}(): rows[{r}] must be a dict, not {}", row.type_name())));
        };
        let row = row.borrow();
        for (i, name) in names.iter().enumerate() {
            if i > 0 {
                out.push(delimiter)?;
            }
            let Some(value) = row.get(*name) else {
                return Err(Stop::raise(ExcKind::KeyError, "E_KEY", format!("{func}(): rows[{r}] has no field '{}'", clip(name))));
            };
            let text = field_text(value, meter)?;
            write_field(&mut out, &text, delimiter, only_field, meter)?;
        }
        meter.tick()?;
        out.push_str(newline)?;
    }
    out.finish(meter)
}

pub fn call(function: &str, args: Args, ctx: &mut StdCtx<'_>) -> VmResult<Value> {
    match function {
        "parse" | "parse_dicts" => {
            let func = if function == "parse" { "csv.parse" } else { "csv.parse_dicts" };
            let [text, delimiter] = bind(func, &[req("text"), kw("delimiter", D::Str(","))], args)?;
            let text = str_arg(func, "text", &text)?;
            let delimiter = delimiter_arg(func, &delimiter)?;
            if function == "parse" {
                let rows = parse_rows(func, text.as_str(), delimiter, ctx.meter)?;
                rows_to_value(rows, ctx.meter)
            } else {
                parse_dicts(func, text.as_str(), delimiter, ctx.meter)
            }
        }
        "format" => {
            let params = [req("rows"), kw("delimiter", D::Str(",")), kw("newline", D::Str("\n"))];
            let [rows, delimiter, newline] = bind("csv.format", &params, args)?;
            let delimiter = delimiter_arg("csv.format", &delimiter)?;
            let newline = newline_arg("csv.format", &newline)?;
            format_rows("csv.format", &rows, delimiter, newline, ctx.meter)
        }
        "format_dicts" => {
            let params = [req("rows"), req("fields"), kw("delimiter", D::Str(",")), kw("newline", D::Str("\n"))];
            let [rows, fields, delimiter, newline] = bind("csv.format_dicts", &params, args)?;
            let delimiter = delimiter_arg("csv.format_dicts", &delimiter)?;
            let newline = newline_arg("csv.format_dicts", &newline)?;
            format_dicts("csv.format_dicts", &rows, &fields, delimiter, newline, ctx.meter)
        }
        _ => Err(no_function("csv", function)),
    }
}
