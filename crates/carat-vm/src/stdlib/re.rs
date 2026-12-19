//! `re`: Python-style regular expression functions on the linear-time `regex`
//! engine. No backreferences, no look-around (ValueError `E_REGEX_UNSUPPORTED`).
//! All offsets returned to programs are code point indices.
//!
//! The pattern is rewritten before compiling so that Python syntax keeps its
//! Python meaning where the two dialects differ (`translate`):
//! - `\Z` -> `\z`; `\0`, `\0o`, `\0oo` octal escapes -> hex escapes.
//! - `{` that does not start a valid `{m}`, `{m,}`, `{,n}`, `{m,n}` and every `}`
//!   are literals; `{,n}` means `{0,n}`.
//! - Inside a character class: `[`, `&`, `~` are literals (no nested classes, POSIX
//!   classes or set operations), `\b` is backspace, a leading `]` is a literal.
//! - `\<`, `\>` and a backslash before a non-ASCII character are literals.
//! - `(?#...)` comments are removed. In verbose mode `(?x)` comments are removed,
//!   whitespace and `#` inside a class are kept, non-ASCII whitespace is kept.
//! - `x*+`, `x++`, `x?+` (possessive), `(?>...)`, `(?(1)...)`: E_REGEX_UNSUPPORTED;
//!   `x**` and similar: E_REGEX_SYNTAX ("multiple repeat"), as Python.
//!
//! Known differences from Python that are NOT bridged (documented for programs):
//! - `$` without `(?m)` matches only at the very end (Python also matches before a
//!   final line break). `\Z` behaves the same in both.
//! - After an empty match the search resumes one code point later; Python can
//!   still find a non-empty match starting at the same position
//!   (`re.findall("|a", "a")` is `['', 'a', '']` in Python, `['', '']` here).
//! - `\d`, `\w`, `\s`, `\b` and `(?i)` follow Unicode as implemented by the `regex`
//!   crate (e.g. `\s` does not include U+001C..U+001F).
//! - Inline flags `(?a)` and `(?L)` are syntax errors; flags may appear anywhere
//!   and apply to the rest of their group. `(?<name>...)`, `\p{..}`, `\P{..}`,
//!   `\x{..}`, `(?U)`, `(?R)` are accepted as extensions of the engine.
//! - `--` inside a character class is a set difference in the engine.
//! - Negative `count` / `maxsplit` are ValueError.

use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

use regex::{Captures, Regex, RegexBuilder};

use crate::error::{Stop, VmResult};
use crate::limits::Meter;
use crate::value::{DictMap, Key, Value};

use super::support::{D, StrBuilder, bind, clip, finish_list, int_arg, no_function, opt, push_checked, req, str_arg, value_error};
use super::{Args, StdCtx};

pub const FUNCTIONS: &[&str] = &["search", "match", "fullmatch", "findall", "sub", "split"];

/// Longest accepted pattern, in UTF-8 bytes.
const MAX_PATTERN_BYTES: usize = 16 * 1024;
/// Upper bound for one compiled program (`RegexBuilder::size_limit`).
const COMPILED_SIZE_LIMIT: usize = 8 * 1024 * 1024;
/// Number of compiled patterns kept per thread.
const CACHE_ENTRIES: usize = 16;
/// Fuel charged for compiling a pattern that was not in the cache.
const COMPILE_FUEL: u64 = 2000;

fn unsupported(what: &str) -> Stop {
    Stop::value_error("E_REGEX_UNSUPPORTED", format!("regular expression uses {what}, which Carat does not support (the engine is linear-time)"))
}

fn syntax(detail: &str) -> Stop {
    Stop::value_error("E_REGEX_SYNTAX", format!("invalid regular expression: {}", clip(detail)))
}

fn too_large(detail: &str) -> Stop {
    Stop::value_error("E_REGEX_TOO_LARGE", format!("regular expression is too large: {detail}"))
}

// ---- Pattern translation -------------------------------------------------------

fn push_hex(out: &mut String, c: char) {
    use std::fmt::Write;
    let _ = write!(out, "\\x{{{:X}}}", c as u32);
}

/// `chars[i]` is `\` and `chars[i + 1]` is `0`: Python octal escape of up to three
/// digits. Returns the index after it.
fn push_octal(chars: &[char], i: usize, out: &mut String) -> usize {
    let mut value = 0u32;
    let mut j = i + 2;
    while j < i + 4 {
        match chars.get(j).and_then(|c| c.to_digit(8)) {
            Some(d) => {
                value = value * 8 + d;
                j += 1;
            }
            None => break,
        }
    }
    push_hex(out, char::from_u32(value).unwrap_or('\0'));
    j
}

/// `chars[i]` is `\` followed by `p`/`P` and `{`: copy through the closing `}`.
fn copy_property(chars: &[char], i: usize, out: &mut String) -> Option<usize> {
    if !matches!(chars.get(i + 1), Some('p' | 'P')) || chars.get(i + 2) != Some(&'{') {
        return None;
    }
    let close = chars[i + 3..].iter().position(|c| *c == '}')? + i + 3;
    out.extend(&chars[i..=close]);
    Some(close + 1)
}

/// Recognize a Python repetition `{m}`, `{m,}`, `{,n}`, `{m,n}` at `chars[i] == '{'`.
/// Returns the text to emit and the index after the closing brace.
fn counted_repeat(chars: &[char], i: usize) -> Option<(String, usize)> {
    let mut j = i + 1;
    let mut low = String::new();
    while let Some(c) = chars.get(j).filter(|c| c.is_ascii_digit()) {
        low.push(*c);
        j += 1;
    }
    let mut high = String::new();
    let comma = chars.get(j) == Some(&',');
    if comma {
        j += 1;
        while let Some(c) = chars.get(j).filter(|c| c.is_ascii_digit()) {
            high.push(*c);
            j += 1;
        }
    }
    if chars.get(j) != Some(&'}') || (low.is_empty() && !comma) {
        return None;
    }
    if low.is_empty() {
        low.push('0');
    }
    let text = if comma { format!("{{{low},{high}}}") } else { format!("{{{low}}}") };
    Some((text, j + 1))
}

#[derive(Clone, Copy, PartialEq)]
enum Quant {
    /// The previous token is not a repetition operator.
    None,
    /// Directly after `*`, `+`, `?` or `{m,n}`.
    Greedy,
    /// After a repetition operator and its lazy `?`.
    Lazy,
}

/// Rewrite a Python pattern for the `regex` crate (see the module comment) and
/// reject constructs that the engine cannot provide.
fn translate(pattern: &str) -> VmResult<String> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len() + 16);
    // Verbose flag per open group (the first entry is the top level).
    let mut verbose: Vec<bool> = vec![false];
    let mut in_class = false;
    let mut class_first = 0;
    let mut quant = Quant::None;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let is_verbose = verbose.last().copied().unwrap_or(false);
        if in_class {
            match c {
                '\\' => {
                    if let Some(next) = copy_property(&chars, i, &mut out) {
                        i = next;
                        continue;
                    }
                    match chars.get(i + 1).copied() {
                        None => out.push('\\'),
                        Some('b') => {
                            out.push_str("\\x08");
                            i += 1;
                        }
                        Some('0') => {
                            i = push_octal(&chars, i, &mut out);
                            continue;
                        }
                        Some(n) if !n.is_ascii() => {
                            push_hex(&mut out, n);
                            i += 1;
                        }
                        Some(n) => {
                            out.push('\\');
                            out.push(n);
                            i += 1;
                        }
                    }
                }
                ']' if i == class_first => out.push_str("\\]"),
                ']' => {
                    out.push(']');
                    in_class = false;
                }
                '[' => out.push_str("\\["),
                '&' => out.push_str("\\&"),
                '~' => out.push_str("\\~"),
                '#' if is_verbose => out.push_str("\\#"),
                c if is_verbose && c.is_whitespace() => push_hex(&mut out, c),
                c => out.push(c),
            }
            i += 1;
            continue;
        }
        match c {
            '\\' => {
                quant = Quant::None;
                if let Some(next) = copy_property(&chars, i, &mut out) {
                    i = next;
                    continue;
                }
                match chars.get(i + 1).copied() {
                    None => out.push('\\'),
                    Some('1'..='9') => return Err(unsupported("a backreference such as \\1")),
                    Some('0') => {
                        i = push_octal(&chars, i, &mut out);
                        continue;
                    }
                    Some('Z') => {
                        out.push_str("\\z");
                        i += 1;
                    }
                    Some(n @ ('<' | '>')) => {
                        out.push(n);
                        i += 1;
                    }
                    Some(n) if !n.is_ascii() => {
                        push_hex(&mut out, n);
                        i += 1;
                    }
                    Some(n) => {
                        out.push('\\');
                        out.push(n);
                        i += 1;
                    }
                }
                i += 1;
            }
            '[' => {
                quant = Quant::None;
                out.push('[');
                i += 1;
                if chars.get(i) == Some(&'^') {
                    out.push('^');
                    i += 1;
                }
                class_first = i;
                in_class = true;
            }
            '(' => {
                if chars.get(i + 1) != Some(&'?') {
                    quant = Quant::None;
                    out.push('(');
                    verbose.push(is_verbose);
                    i += 1;
                    continue;
                }
                match chars.get(i + 2).copied() {
                    Some('=' | '!') => return Err(unsupported("look-ahead (?=...) / (?!...)")),
                    Some('<') if matches!(chars.get(i + 3), Some('=' | '!')) => {
                        return Err(unsupported("look-behind (?<=...) / (?<!...)"));
                    }
                    Some('P') if chars.get(i + 3) == Some(&'=') => return Err(unsupported("a named backreference (?P=name)")),
                    Some('(') => return Err(unsupported("a conditional group (?(...)...)")),
                    Some('>') => return Err(unsupported("an atomic group (?>...)")),
                    Some('#') => {
                        let Some(close) = chars[i + 3..].iter().position(|c| *c == ')') else {
                            return Err(syntax("missing ')' after the comment (?#"));
                        };
                        i += 3 + close + 1;
                        continue;
                    }
                    _ => {}
                }
                quant = Quant::None;
                // Inline flags: `(?imsx-imsx)` or `(?imsx-imsx:` ... `)`.
                let mut j = i + 2;
                let mut on = true;
                let mut group_verbose = is_verbose;
                while let Some(f) = chars.get(j).copied() {
                    if f == '-' {
                        on = false;
                    } else if f.is_ascii_alphabetic() {
                        if f == 'x' {
                            group_verbose = on;
                        }
                    } else {
                        break;
                    }
                    j += 1;
                }
                match chars.get(j) {
                    Some(')') if j > i + 2 => {
                        out.extend(&chars[i..=j]);
                        if let Some(top) = verbose.last_mut() {
                            *top = group_verbose;
                        }
                        i = j + 1;
                    }
                    Some(':') => {
                        out.extend(&chars[i..=j]);
                        verbose.push(group_verbose);
                        i = j + 1;
                    }
                    _ => {
                        // Named group `(?P<name>` / `(?<name>`, or something the engine rejects.
                        out.push_str("(?");
                        verbose.push(is_verbose);
                        i += 2;
                    }
                }
            }
            ')' => {
                quant = Quant::None;
                if verbose.len() > 1 {
                    verbose.pop();
                }
                out.push(')');
                i += 1;
            }
            '*' | '+' | '?' => {
                quant = match (quant, c) {
                    (Quant::None, _) => Quant::Greedy,
                    (Quant::Greedy, '?') => Quant::Lazy,
                    (Quant::Greedy, '+') => return Err(unsupported("a possessive quantifier such as *+")),
                    _ => return Err(syntax("multiple repeat (a repetition operator follows another one)")),
                };
                out.push(c);
                i += 1;
            }
            '{' => match counted_repeat(&chars, i) {
                Some((text, next)) => {
                    if quant != Quant::None {
                        return Err(syntax("multiple repeat (a repetition operator follows another one)"));
                    }
                    quant = Quant::Greedy;
                    out.push_str(&text);
                    i = next;
                }
                None => {
                    quant = Quant::None;
                    out.push_str("\\{");
                    i += 1;
                }
            },
            '}' => {
                quant = Quant::None;
                out.push_str("\\}");
                i += 1;
            }
            '#' if is_verbose => {
                // Comment up to (not including) the end of the line.
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            c if is_verbose && c.is_whitespace() => {
                // Python ignores only ASCII whitespace in verbose mode.
                if c.is_ascii() {
                    out.push(c);
                } else {
                    quant = Quant::None;
                    push_hex(&mut out, c);
                }
                i += 1;
            }
            c => {
                quant = Quant::None;
                out.push(c);
                i += 1;
            }
        }
    }
    Ok(out)
}

// ---- Compilation and cache -----------------------------------------------------

struct Compiled {
    re: Regex,
    translated: String,
    /// `\A(?:pattern)\z`, built on first use by fullmatch.
    full: OnceCell<Regex>,
}

fn build(translated: &str) -> VmResult<Regex> {
    RegexBuilder::new(translated).size_limit(COMPILED_SIZE_LIMIT).build().map_err(|e| match e {
        regex::Error::CompiledTooBig(_) => too_large(&format!("the compiled form exceeds {COMPILED_SIZE_LIMIT} bytes")),
        regex::Error::Syntax(message) => {
            // The engine's message is multi-line with a caret diagram; keep the summary line.
            let detail = message.lines().rev().find_map(|l| l.trim().strip_prefix("error: ")).unwrap_or(message.as_str());
            syntax(detail)
        }
        other => syntax(&other.to_string()),
    })
}

impl Compiled {
    fn full(&self) -> VmResult<&Regex> {
        if self.full.get().is_none() {
            let wrapped = format!("\\A(?:{})\\z", self.translated);
            // A second compile of the same pattern cannot race: the cache is per thread.
            let _ = self.full.set(build(&wrapped)?);
        }
        self.full.get().ok_or_else(|| Stop::Internal("re: anchored pattern missing".to_string()))
    }
}

thread_local! {
    /// Most recently used last.
    static CACHE: RefCell<Vec<(Box<str>, Rc<Compiled>)>> = const { RefCell::new(Vec::new()) };
}

fn compile(pattern: &str, meter: &mut Meter) -> VmResult<Rc<Compiled>> {
    if pattern.len() > MAX_PATTERN_BYTES {
        return Err(too_large(&format!("the pattern is longer than {MAX_PATTERN_BYTES} bytes")));
    }
    meter.charge(pattern.len() as u64 + 1)?;
    let hit = CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        let index = cache.iter().position(|(key, _)| &**key == pattern)?;
        let entry = cache.remove(index);
        let compiled = entry.1.clone();
        cache.push(entry);
        Some(compiled)
    });
    if let Some(compiled) = hit {
        return Ok(compiled);
    }
    meter.charge(COMPILE_FUEL + pattern.len() as u64 * 16)?;
    let translated = translate(pattern)?;
    let re = build(&translated)?;
    let compiled = Rc::new(Compiled { re, translated, full: OnceCell::new() });
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= CACHE_ENTRIES {
            cache.remove(0);
        }
        cache.push((pattern.into(), compiled.clone()));
    });
    Ok(compiled)
}

// ---- Matching helpers ----------------------------------------------------------

/// Converts ascending byte offsets of one text to code point offsets in linear total time.
struct Offsets<'t> {
    text: &'t str,
    ascii: bool,
    byte: usize,
    chars: usize,
}

impl<'t> Offsets<'t> {
    fn new(text: &'t str) -> Self {
        Offsets { text, ascii: text.is_ascii(), byte: 0, chars: 0 }
    }
    fn at(&mut self, byte: usize) -> usize {
        if self.ascii {
            return byte;
        }
        if byte < self.byte {
            self.byte = 0;
            self.chars = 0;
        }
        self.chars += self.text[self.byte..byte].chars().count();
        self.byte = byte;
        self.chars
    }
}

fn group_value(caps: &Captures<'_>, index: usize) -> Value {
    match caps.get(index) {
        Some(m) => Value::str(m.as_str()),
        None => Value::None,
    }
}

/// The `match_result` dict of `api/stdlib.json`.
fn match_result(re: &Regex, caps: &Captures<'_>, offsets: &mut Offsets<'_>) -> VmResult<Value> {
    let Some(whole) = caps.get(0) else {
        return Err(Stop::Internal("re: match without group 0".to_string()));
    };
    let start = offsets.at(whole.start());
    let end = offsets.at(whole.end());
    let groups: Vec<Value> = (1..caps.len()).map(|i| group_value(caps, i)).collect();
    let mut named = DictMap::default();
    for (index, name) in re.capture_names().enumerate() {
        if let Some(name) = name {
            named.insert(Key::new(name), group_value(caps, index));
        }
    }
    let mut map = DictMap::default();
    map.insert(Key::new("match"), Value::str(whole.as_str()));
    map.insert(Key::new("start"), Value::Int(start as i64));
    map.insert(Key::new("end"), Value::Int(end as i64));
    map.insert(Key::new("groups"), Value::list(groups));
    map.insert(Key::new("named"), Value::dict(named));
    Ok(Value::dict(map))
}

/// Successive matches with Python's rules for empty matches: an empty match may
/// directly follow a non-empty one; after an empty match the search moves on by
/// one code point.
struct Matches<'r, 't> {
    re: &'r Regex,
    text: &'t str,
    pos: usize,
    done: bool,
    count: u64,
}

impl<'r, 't> Matches<'r, 't> {
    fn new(re: &'r Regex, text: &'t str) -> Self {
        Matches { re, text, pos: 0, done: false, count: 0 }
    }

    fn next(&mut self, meter: &mut Meter) -> VmResult<Option<Captures<'t>>> {
        if self.done {
            return Ok(None);
        }
        meter.tick()?;
        self.count += 1;
        // A single search can scan the rest of a long text; keep the deadline and
        // the cancel flag responsive even when few fuel units are spent.
        if self.text.len() >= 65_536 || self.count.is_multiple_of(1024) {
            meter.check_now()?;
        }
        let Some(caps) = self.re.captures_at(self.text, self.pos) else {
            self.done = true;
            return Ok(None);
        };
        let Some(whole) = caps.get(0) else {
            self.done = true;
            return Ok(None);
        };
        if whole.is_empty() {
            match self.text[whole.end()..].chars().next() {
                Some(c) => self.pos = whole.end() + c.len_utf8(),
                None => self.done = true,
            }
        } else {
            self.pos = whole.end();
        }
        Ok(Some(caps))
    }
}

// ---- Replacement templates -----------------------------------------------------

enum Piece {
    Literal(String),
    Group(usize),
}

fn template_error(detail: String) -> Stop {
    value_error(format!("re.sub(): invalid replacement: {detail}"))
}

fn push_literal(pieces: &mut Vec<Piece>, c: char) {
    if let Some(Piece::Literal(text)) = pieces.last_mut() {
        text.push(c);
    } else {
        pieces.push(Piece::Literal(c.to_string()));
    }
}

/// Parse a Python replacement template (`\1`, `\g<name>`, `\g<1>`, `\\`, `\n` ...).
/// Everything else, including `$`, is literal text.
fn parse_template(repl: &str, re: &Regex) -> VmResult<Vec<Piece>> {
    let chars: Vec<char> = repl.chars().collect();
    let group_count = re.captures_len(); // including group 0
    let mut pieces = Vec::new();
    let check_group = |index: usize| -> VmResult<usize> {
        if index < group_count { Ok(index) } else { Err(template_error(format!("invalid group reference {index}"))) }
    };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c != '\\' {
            push_literal(&mut pieces, c);
            i += 1;
            continue;
        }
        let Some(e) = chars.get(i + 1).copied() else {
            return Err(template_error("it ends with a single backslash".to_string()));
        };
        i += 2;
        match e {
            'g' => {
                if chars.get(i) != Some(&'<') {
                    return Err(template_error("'<' is missing after \\g".to_string()));
                }
                let Some(len) = chars[i + 1..].iter().position(|c| *c == '>') else {
                    return Err(template_error("'>' is missing after \\g<".to_string()));
                };
                let name: String = chars[i + 1..i + 1 + len].iter().collect();
                i += len + 2;
                if name.is_empty() {
                    return Err(template_error("the group name in \\g<> is empty".to_string()));
                }
                let index = if name.chars().all(|c| c.is_ascii_digit()) {
                    // More digits than any group count can have is certainly invalid.
                    let index = name.parse::<usize>().unwrap_or(usize::MAX);
                    if index >= group_count {
                        return Err(template_error(format!("invalid group reference {}", clip(&name))));
                    }
                    index
                } else {
                    match re.capture_names().position(|n| n == Some(name.as_str())) {
                        Some(index) => index,
                        None => return Err(template_error(format!("unknown group name '{}'", clip(&name)))),
                    }
                };
                pieces.push(Piece::Group(index));
            }
            '0' => {
                // Octal escape: up to two more octal digits.
                let mut value = 0u32;
                let mut n = 0;
                while n < 2 {
                    match chars.get(i).and_then(|c| c.to_digit(8)) {
                        Some(d) => {
                            value = value * 8 + d;
                            i += 1;
                            n += 1;
                        }
                        None => break,
                    }
                }
                push_literal(&mut pieces, char::from_u32(value).unwrap_or('\0'));
            }
            '1'..='9' => {
                let first = e.to_digit(10).unwrap_or(0);
                let mut index = first as usize;
                let mut octal = false;
                if let Some(second) = chars.get(i).and_then(|c| c.to_digit(10)) {
                    i += 1;
                    let third = chars.get(i).and_then(|c| c.to_digit(8));
                    match third {
                        Some(third) if first < 8 && second < 8 => {
                            i += 1;
                            let value = first * 64 + second * 8 + third;
                            if value > 0o377 {
                                return Err(template_error(format!("octal escape value \\{first}{second}{third} is outside the range 0-0o377")));
                            }
                            push_literal(&mut pieces, char::from_u32(value).unwrap_or('\0'));
                            octal = true;
                        }
                        _ => index = (first * 10 + second) as usize,
                    }
                }
                if !octal {
                    pieces.push(Piece::Group(check_group(index)?));
                }
            }
            'a' => push_literal(&mut pieces, '\u{7}'),
            'b' => push_literal(&mut pieces, '\u{8}'),
            'f' => push_literal(&mut pieces, '\u{c}'),
            'n' => push_literal(&mut pieces, '\n'),
            'r' => push_literal(&mut pieces, '\r'),
            't' => push_literal(&mut pieces, '\t'),
            'v' => push_literal(&mut pieces, '\u{b}'),
            '\\' => push_literal(&mut pieces, '\\'),
            other if other.is_ascii_alphabetic() => {
                return Err(template_error(format!("bad escape \\{other}")));
            }
            other => {
                // Python keeps an unknown escape of a non-letter as written.
                push_literal(&mut pieces, '\\');
                push_literal(&mut pieces, other);
            }
        }
    }
    Ok(pieces)
}

// ---- Functions -----------------------------------------------------------------

fn non_negative(func: &str, name: &str, v: &Value) -> VmResult<usize> {
    let n = int_arg(func, name, v)?;
    if n < 0 {
        return Err(value_error(format!("{func}(): {name} must be 0 (no limit) or positive, not {n}")));
    }
    Ok(usize::try_from(n).unwrap_or(usize::MAX))
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Search,
    Match,
    Full,
}

fn find_one(func: &str, mode: Mode, args: Args, ctx: &mut StdCtx<'_>) -> VmResult<Value> {
    let [pattern, text] = bind(func, &[req("pattern"), req("text")], args)?;
    let pattern = str_arg(func, "pattern", &pattern)?;
    let text = str_arg(func, "text", &text)?;
    let compiled = compile(pattern.as_str(), ctx.meter)?;
    let text = text.as_str();
    ctx.meter.charge(text.len() as u64)?;
    let re = match mode {
        Mode::Full => compiled.full()?,
        _ => &compiled.re,
    };
    let Some(caps) = re.captures(text) else {
        return Ok(Value::None);
    };
    // The leftmost match starts at 0 exactly when some match starts at 0, and it is
    // then the preferred one there: this is Python's re.match.
    if mode == Mode::Match && caps.get(0).is_none_or(|m| m.start() != 0) {
        return Ok(Value::None);
    }
    match_result(re, &caps, &mut Offsets::new(text))
}

fn findall(args: Args, ctx: &mut StdCtx<'_>) -> VmResult<Value> {
    let [pattern, text] = bind("re.findall", &[req("pattern"), req("text")], args)?;
    let pattern = str_arg("re.findall", "pattern", &pattern)?;
    let text = str_arg("re.findall", "text", &text)?;
    let compiled = compile(pattern.as_str(), ctx.meter)?;
    let text = text.as_str();
    ctx.meter.charge(text.len() as u64)?;
    let re = &compiled.re;
    let groups = re.captures_len() - 1;
    let mut found = Vec::new();
    let mut matches = Matches::new(re, text);
    let text_of = |caps: &Captures<'_>, i: usize| Value::str(caps.get(i).map_or("", |m| m.as_str()));
    while let Some(caps) = matches.next(ctx.meter)? {
        let item = match groups {
            0 => text_of(&caps, 0),
            1 => text_of(&caps, 1),
            _ => {
                ctx.meter.charge(groups as u64)?;
                Value::list((1..=groups).map(|i| text_of(&caps, i)).collect())
            }
        };
        push_checked(&mut found, item, ctx.meter)?;
    }
    finish_list(found, ctx.meter)
}

fn sub(args: Args, ctx: &mut StdCtx<'_>) -> VmResult<Value> {
    let params = [req("pattern"), req("repl"), req("text"), opt("count", D::Int(0))];
    let [pattern, repl, text, count] = bind("re.sub", &params, args)?;
    let pattern = str_arg("re.sub", "pattern", &pattern)?;
    let repl = str_arg("re.sub", "repl", &repl)?;
    let text = str_arg("re.sub", "text", &text)?;
    let count = non_negative("re.sub", "count", &count)?;
    let compiled = compile(pattern.as_str(), ctx.meter)?;
    let text = text.as_str();
    ctx.meter.charge(text.len() as u64 + repl.as_str().len() as u64)?;
    let re = &compiled.re;
    let pieces = parse_template(repl.as_str(), re)?;
    let per_match = repl.as_str().len() as u64 + 1;
    let mut out = StrBuilder::new(ctx.meter);
    let mut last = 0;
    let mut done = 0;
    let mut matches = Matches::new(re, text);
    while count == 0 || done < count {
        let Some(caps) = matches.next(ctx.meter)? else {
            break;
        };
        let Some(whole) = caps.get(0) else {
            break;
        };
        ctx.meter.charge(per_match)?;
        out.push_str(&text[last..whole.start()])?;
        for piece in &pieces {
            match piece {
                Piece::Literal(literal) => out.push_str(literal)?,
                Piece::Group(index) => {
                    if let Some(m) = caps.get(*index) {
                        ctx.meter.charge(m.len() as u64)?;
                        out.push_str(m.as_str())?;
                    }
                }
            }
        }
        last = whole.end();
        done += 1;
    }
    out.push_str(&text[last..])?;
    out.finish(ctx.meter)
}

fn split(args: Args, ctx: &mut StdCtx<'_>) -> VmResult<Value> {
    let [pattern, text, maxsplit] = bind("re.split", &[req("pattern"), req("text"), opt("maxsplit", D::Int(0))], args)?;
    let pattern = str_arg("re.split", "pattern", &pattern)?;
    let text = str_arg("re.split", "text", &text)?;
    let maxsplit = non_negative("re.split", "maxsplit", &maxsplit)?;
    let compiled = compile(pattern.as_str(), ctx.meter)?;
    let text = text.as_str();
    ctx.meter.charge(text.len() as u64)?;
    let re = &compiled.re;
    let groups = re.captures_len() - 1;
    let mut parts = Vec::new();
    let mut last = 0;
    let mut done = 0;
    let mut matches = Matches::new(re, text);
    while maxsplit == 0 || done < maxsplit {
        let Some(caps) = matches.next(ctx.meter)? else {
            break;
        };
        let Some(whole) = caps.get(0) else {
            break;
        };
        push_checked(&mut parts, Value::str(&text[last..whole.start()]), ctx.meter)?;
        ctx.meter.charge(groups as u64)?;
        for i in 1..=groups {
            push_checked(&mut parts, group_value(&caps, i), ctx.meter)?;
        }
        last = whole.end();
        done += 1;
    }
    push_checked(&mut parts, Value::str(&text[last..]), ctx.meter)?;
    finish_list(parts, ctx.meter)
}

pub fn call(function: &str, args: Args, ctx: &mut StdCtx<'_>) -> VmResult<Value> {
    match function {
        "search" => find_one("re.search", Mode::Search, args, ctx),
        "match" => find_one("re.match", Mode::Match, args, ctx),
        "fullmatch" => find_one("re.fullmatch", Mode::Full, args, ctx),
        "findall" => findall(args, ctx),
        "sub" => sub(args, ctx),
        "split" => split(args, ctx),
        _ => Err(no_function("re", function)),
    }
}
