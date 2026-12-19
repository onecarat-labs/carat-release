//! Lexer for Carat source text (`docs/GRAMMAR_EBNF.md` §1).
//!
//! The lexer never fails: every problem becomes a [`Diagnostic`] and lexing
//! continues with the most useful recovery available. Tokens that were
//! already reported and cannot be given a meaning are emitted as [`Tok::Bad`]
//! so the parser can fail the statement without a second diagnostic.

use std::collections::{HashMap, HashSet};

use unicode_normalization::UnicodeNormalization;

use crate::diag::{Diagnostic, Span};

/// Keywords of the language (§1.4).
pub const KEYWORDS: &[&str] = &[
    "False", "None", "True", "and", "as", "assert", "break", "continue", "def", "del", "elif", "else", "except",
    "finally", "for", "from", "global", "if", "import", "in", "is", "not", "or", "pass", "raise", "return", "try",
    "while",
];

/// Reserved words of Python constructs Carat does not support (§1.4).
pub const UNSUPPORTED_KEYWORDS: &[&str] =
    &["class", "lambda", "with", "async", "await", "yield", "nonlocal", "match", "case"];

/// Operators and delimiters, longest first. Includes the ones Carat rejects so
/// the parser can explain them (`&`, `:=`, `;`, ...).
const OPERATORS: &[&str] = &[
    "**=", "//=", "<<=", ">>=", "...", "**", "//", "==", "!=", "<=", ">=", "+=", "-=", "*=", "/=", "%=", "->", "<<",
    ">>", ":=", "<>", "&=", "|=", "^=", "@=", "+", "-", "*", "/", "%", "<", ">", "=", "(", ")", "[", "]", "{", "}",
    ",", ":", ".", "|", "&", "^", "~", "@", ";",
];

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    /// Identifier, NFKC-normalized.
    Name(String),
    /// One of [`KEYWORDS`] or [`UNSUPPORTED_KEYWORDS`].
    Kw(&'static str),
    /// Magnitude of an integer literal (range is checked by the parser).
    Int(u64),
    Float(f64),
    /// Plain string literal, decoded.
    Str(String),
    /// f-string, split into literal text and replacement fields.
    FStr(Vec<FPiece>),
    Op(&'static str),
    Newline,
    Indent,
    Dedent,
    End,
    /// Something already reported by the lexer.
    Bad,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FPiece {
    Lit(String),
    Expr(FExpr),
}

/// One `{expression:spec}` field of an f-string.
#[derive(Debug, Clone, PartialEq)]
pub struct FExpr {
    /// Tokens of the embedded expression, terminated by [`Tok::End`].
    pub tokens: Vec<Token>,
    /// Raw format spec text (already validated), if a `:` was present.
    pub spec: Option<String>,
    /// Span of the whole field including the braces.
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: Tok,
    pub span: Span,
}

#[derive(Debug)]
pub struct LexOutput {
    pub tokens: Vec<Token>,
    pub diagnostics: Vec<Diagnostic>,
}

/// Parsed f-string format spec (§1.7).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FormatSpec {
    pub fill: Option<char>,
    pub align: Option<char>,
    pub sign: Option<char>,
    pub zero: bool,
    pub width: Option<u32>,
    pub comma: bool,
    pub precision: Option<u32>,
    pub ty: Option<char>,
}

impl FormatSpec {
    /// Parses `( fill? align )? sign? '0'? width? ','? ( '.' precision )? type?`.
    /// Returns `None` when the text is outside that grammar.
    pub fn parse(spec: &str) -> Option<FormatSpec> {
        let c: Vec<char> = spec.chars().collect();
        let mut out = FormatSpec::default();
        let mut i = 0;
        let is_align = |ch: char| matches!(ch, '<' | '>' | '^');
        if c.len() >= 2 && is_align(c[1]) {
            out.fill = Some(c[0]);
            out.align = Some(c[1]);
            i = 2;
        } else if !c.is_empty() && is_align(c[0]) {
            out.align = Some(c[0]);
            i = 1;
        }
        if i < c.len() && matches!(c[i], '+' | '-') {
            out.sign = Some(c[i]);
            i += 1;
        }
        if i < c.len() && c[i] == '0' {
            out.zero = true;
            i += 1;
        }
        let number = |i: &mut usize| -> Result<Option<u32>, ()> {
            let start = *i;
            let mut v: u32 = 0;
            while *i < c.len() && c[*i].is_ascii_digit() {
                v = v.checked_mul(10).and_then(|v| v.checked_add(c[*i] as u32 - '0' as u32)).ok_or(())?;
                *i += 1;
            }
            Ok(if *i > start { Some(v) } else { None })
        };
        out.width = number(&mut i).ok()?;
        if i < c.len() && c[i] == ',' {
            out.comma = true;
            i += 1;
        }
        if i < c.len() && c[i] == '.' {
            i += 1;
            out.precision = Some(number(&mut i).ok()??);
        }
        if i < c.len() && matches!(c[i], 'd' | 'f' | 'e' | '%' | 's' | 'x') {
            out.ty = Some(c[i]);
            i += 1;
        }
        if i == c.len() { Some(out) } else { None }
    }
}

/// Lexes a whole source file. One leading BOM is ignored.
pub fn lex(file: &str, source: &str) -> LexOutput {
    let mut lx = Lexer::new(file, source);
    let end = lx.chars.len();
    let tokens = lx.run(0, end, false);
    LexOutput { tokens, diagnostics: lx.diags }
}

pub fn is_id_start(c: char) -> bool {
    c == '_' || unicode_ident::is_xid_start(c)
}

pub fn is_id_continue(c: char) -> bool {
    c == '_' || unicode_ident::is_xid_continue(c)
}

fn keyword(s: &str) -> Option<&'static str> {
    KEYWORDS.iter().chain(UNSUPPORTED_KEYWORDS.iter()).find(|k| **k == s).copied()
}

/// ASCII counterpart of a full-width symbol or digit (letters are identifiers).
fn fullwidth_ascii(c: char) -> Option<char> {
    match c {
        '\u{FF01}'..='\u{FF5E}' => {
            let a = char::from_u32(c as u32 - 0xFEE0)?;
            if a.is_ascii_alphabetic() { None } else { Some(a) }
        }
        '、' => Some(','),
        '。' => Some('.'),
        _ => None,
    }
}

/// Closing partner of a full-width / typographic quote.
fn fullwidth_quote(c: char) -> Option<(char, char)> {
    match c {
        '\u{201C}' => Some(('\u{201D}', '"')),
        '\u{201D}' => Some(('\u{201D}', '"')),
        '\u{2018}' => Some(('\u{2019}', '\'')),
        '\u{2019}' => Some(('\u{2019}', '\'')),
        '\u{FF02}' => Some(('\u{FF02}', '"')),
        '\u{FF07}' => Some(('\u{FF07}', '\'')),
        _ => None,
    }
}

fn valid_digitpart(d: &[char]) -> bool {
    if d.is_empty() || d[0] == '_' || d[d.len() - 1] == '_' {
        return false;
    }
    !d.windows(2).any(|w| w[0] == '_' && w[1] == '_')
}

struct Lexer<'a> {
    file: &'a str,
    chars: Vec<char>,
    /// (line, column) of every char, plus one entry for end of input.
    pos: Vec<(u32, u32)>,
    diags: Vec<Diagnostic>,
    /// NFKC form -> first spelling seen.
    names: HashMap<String, String>,
    reported_spellings: HashSet<String>,
}

impl<'a> Lexer<'a> {
    fn new(file: &'a str, source: &str) -> Self {
        let source = source.strip_prefix('\u{FEFF}').unwrap_or(source);
        let mut lx = Lexer {
            file,
            chars: Vec::with_capacity(source.len()),
            pos: Vec::with_capacity(source.len() + 1),
            diags: Vec::new(),
            names: HashMap::new(),
            reported_spellings: HashSet::new(),
        };
        let (mut line, mut col) = (1u32, 1u32);
        let mut it = source.chars().peekable();
        while let Some(c) = it.next() {
            match c {
                '\r' => {
                    if it.peek() == Some(&'\n') {
                        continue;
                    }
                    lx.diags.push(Diagnostic::error(
                        "E_SYNTAX",
                        file,
                        Span::point(line, col),
                        "単独のCR（\\r）は改行として使えません。LFまたはCRLFにしてください",
                        "A lone CR (\\r) is not a valid line ending; use LF or CRLF",
                    ));
                    lx.chars.push('\n');
                    lx.pos.push((line, col));
                    line = line.saturating_add(1);
                    col = 1;
                }
                '\n' => {
                    lx.chars.push('\n');
                    lx.pos.push((line, col));
                    line = line.saturating_add(1);
                    col = 1;
                }
                '\0' => {
                    lx.diags.push(Diagnostic::error(
                        "E_SYNTAX",
                        file,
                        Span::point(line, col),
                        "NUL文字はソースに書けません",
                        "NUL characters are not allowed in source",
                    ));
                    lx.chars.push(' ');
                    lx.pos.push((line, col));
                    col = col.saturating_add(1);
                }
                _ => {
                    lx.chars.push(c);
                    lx.pos.push((line, col));
                    col = col.saturating_add(1);
                }
            }
        }
        lx.pos.push((line, col));
        lx
    }

    /// Span of chars `[a, b)`; a point at `a` when the range is empty.
    fn sp(&self, a: usize, b: usize) -> Span {
        let (l, c) = self.pos[a.min(self.pos.len() - 1)];
        if b <= a {
            return Span::new(l, c, l, c.saturating_add(1));
        }
        let (el, ec) = self.pos[(b - 1).min(self.pos.len() - 1)];
        Span::new(l, c, el, ec.saturating_add(1))
    }

    fn err(&mut self, code: &str, span: Span, ja: impl Into<String>, en: impl Into<String>) {
        self.diags.push(Diagnostic::error(code, self.file, span, ja, en));
    }

    fn err_hint(&mut self, code: &str, span: Span, msg: (String, String), hint: (&str, &str), example: Option<&str>) {
        let mut d = Diagnostic::error(code, self.file, span, msg.0, msg.1).with_hint(hint.0, hint.1);
        if let Some(e) = example {
            d = d.with_example(e);
        }
        self.diags.push(d);
    }

    fn at(&self, i: usize, end: usize) -> Option<char> {
        if i < end { Some(self.chars[i]) } else { None }
    }

    fn run(&mut self, start: usize, end: usize, expr_mode: bool) -> Vec<Token> {
        let mut toks: Vec<Token> = Vec::new();
        let mut brackets: Vec<usize> = Vec::new();
        let mut indents: Vec<u32> = vec![0];
        let mut at_line_start = !expr_mode;
        let mut i = start;
        loop {
            if at_line_start {
                let ls = i;
                let mut bad: Option<usize> = None;
                while i < end {
                    let c = self.chars[i];
                    if c == ' ' {
                        i += 1;
                    } else if c != '\n' && c.is_whitespace() {
                        bad.get_or_insert(i);
                        i += 1;
                    } else {
                        break;
                    }
                }
                if i >= end {
                    break;
                }
                let c = self.chars[i];
                if c == '\n' {
                    i += 1;
                    continue;
                }
                if c == '#' {
                    while i < end && self.chars[i] != '\n' {
                        i += 1;
                    }
                    continue;
                }
                at_line_start = false;
                self.indentation(ls, i, bad, &mut indents, &mut toks);
            }
            if i >= end {
                break;
            }
            let c = self.chars[i];
            match c {
                '\n' => {
                    if brackets.is_empty() && !expr_mode {
                        toks.push(Token { kind: Tok::Newline, span: self.sp(i, i + 1) });
                        at_line_start = true;
                    }
                    i += 1;
                }
                ' ' | '\t' => i += 1,
                '#' => {
                    while i < end && self.chars[i] != '\n' {
                        i += 1;
                    }
                }
                '\\' => {
                    let mut j = i + 1;
                    while j < end && matches!(self.chars[j], ' ' | '\t') {
                        j += 1;
                    }
                    if j >= end || self.chars[j] == '\n' {
                        self.err_hint(
                            "E_UNSUPPORTED_SYNTAX",
                            self.sp(i, i + 1),
                            (
                                "行末の`\\`による行継続は使えません".to_string(),
                                "Backslash line continuation is not supported".to_string(),
                            ),
                            ("式を括弧で囲んで改行してください", "Wrap the expression in parentheses instead"),
                            Some("total = (a +\n         b)"),
                        );
                        i = (j + 1).min(end);
                    } else {
                        self.err("E_SYNTAX", self.sp(i, i + 1), "ここに`\\`は書けません", "Unexpected `\\`");
                        toks.push(Token { kind: Tok::Bad, span: self.sp(i, i + 1) });
                        i += 1;
                    }
                }
                '\'' | '"' => {
                    let (kind, ni) = self.string(i, i, end, false, false, expr_mode);
                    toks.push(Token { kind, span: self.sp(i, ni) });
                    i = ni;
                }
                '0'..='9' => {
                    let (kind, ni) = self.number(i, end);
                    toks.push(Token { kind, span: self.sp(i, ni) });
                    i = ni;
                }
                '.' if self.at(i + 1, end).is_some_and(|d| d.is_ascii_digit()) => {
                    let (kind, ni) = self.number(i, end);
                    toks.push(Token { kind, span: self.sp(i, ni) });
                    i = ni;
                }
                _ if is_id_start(c) => {
                    let (kind, ni) = self.ident(i, end, expr_mode);
                    toks.push(Token { kind, span: self.sp(i, ni) });
                    i = ni;
                }
                _ if c.is_whitespace() => {
                    if c == '\u{3000}' {
                        self.err_hint(
                            "E_FULLWIDTH_SYMBOL",
                            self.sp(i, i + 1),
                            ("全角空白は使えません".to_string(), "Full-width space is not allowed here".to_string()),
                            ("半角スペースを使ってください", "Use an ASCII space"),
                            None,
                        );
                    } else {
                        self.err(
                            "E_SYNTAX",
                            self.sp(i, i + 1),
                            format!("使えない空白文字（U+{:04X}）です", c as u32),
                            format!("Unsupported whitespace character U+{:04X}", c as u32),
                        );
                    }
                    i += 1;
                }
                _ => i = self.symbol(i, end, &mut toks, &mut brackets),
            }
        }
        let eof = self.sp(end, end);
        if !expr_mode {
            if let Some(&b) = brackets.last() {
                let open = self.chars[b];
                self.err(
                    "E_SYNTAX",
                    self.sp(b, b + 1),
                    format!("`{open}`が閉じられていません"),
                    format!("`{open}` was never closed"),
                );
                toks.push(Token { kind: Tok::Bad, span: eof });
            }
            if !at_line_start {
                toks.push(Token { kind: Tok::Newline, span: eof });
            }
            for _ in 1..indents.len() {
                toks.push(Token { kind: Tok::Dedent, span: eof });
            }
        }
        toks.push(Token { kind: Tok::End, span: eof });
        toks
    }

    fn indentation(&mut self, ls: usize, i: usize, bad: Option<usize>, indents: &mut Vec<u32>, toks: &mut Vec<Token>) {
        if let Some(b) = bad {
            let c = self.chars[b];
            let span = self.sp(b, b + 1);
            match c {
                '\t' => self.err_hint(
                    "E_INDENT_TAB",
                    span,
                    ("インデントにタブは使えません".to_string(), "Tabs cannot be used for indentation".to_string()),
                    ("半角スペースで字下げしてください", "Indent with ASCII spaces"),
                    None,
                ),
                '\u{3000}' => self.err_hint(
                    "E_INDENT_FULLWIDTH",
                    span,
                    (
                        "インデントに全角空白は使えません".to_string(),
                        "Full-width spaces cannot be used for indentation".to_string(),
                    ),
                    ("半角スペースで字下げしてください", "Indent with ASCII spaces"),
                    None,
                ),
                _ => self.err(
                    "E_INDENT",
                    span,
                    format!("インデントに使えない空白文字（U+{:04X}）です", c as u32),
                    format!("Whitespace character U+{:04X} cannot be used for indentation", c as u32),
                ),
            }
            // Recovery: every indentation character counts as one column.
        }
        let width = u32::try_from(i - ls).unwrap_or(u32::MAX);
        let top = indents.last().copied().unwrap_or(0);
        if width > top {
            indents.push(width);
            toks.push(Token { kind: Tok::Indent, span: self.sp(ls, i) });
        } else if width < top {
            while indents.len() > 1 && indents.last().copied().unwrap_or(0) > width {
                indents.pop();
                toks.push(Token { kind: Tok::Dedent, span: self.sp(i, i) });
            }
            if indents.last().copied().unwrap_or(0) != width {
                self.err(
                    "E_INDENT",
                    self.sp(ls, i),
                    "字下げ戻しが外側のどのブロックとも一致しません",
                    "Unindent does not match any outer indentation level",
                );
            }
        }
    }

    /// Handles operators, full-width symbols and unknown characters.
    fn symbol(&mut self, i: usize, end: usize, toks: &mut Vec<Token>, brackets: &mut Vec<usize>) -> usize {
        let c = self.chars[i];
        if let Some((close, ascii)) = fullwidth_quote(c) {
            self.err_hint(
                "E_FULLWIDTH_SYMBOL",
                self.sp(i, i + 1),
                (format!("全角の引用符`{c}`は使えません"), format!("Full-width quote `{c}` is not allowed")),
                (&format!("半角の`{ascii}`を使ってください"), &format!("Use ASCII `{ascii}`")),
                None,
            );
            // Recovery: if the quote is closed on the same line, treat it as a string.
            // The look-ahead is bounded so pathological lines stay linear.
            let mut j = i + 1;
            let limit = end.min(i + 1 + 200);
            while j < limit && self.chars[j] != '\n' {
                if self.chars[j] == close {
                    let text: String = self.chars[i + 1..j].iter().collect();
                    toks.push(Token { kind: Tok::Str(text), span: self.sp(i, j + 1) });
                    return j + 1;
                }
                j += 1;
            }
            return i + 1;
        }
        if let Some(ascii) = fullwidth_ascii(c) {
            self.err_hint(
                "E_FULLWIDTH_SYMBOL",
                self.sp(i, i + 1),
                (format!("全角の`{c}`は使えません"), format!("Full-width `{c}` is not allowed")),
                (&format!("半角の`{ascii}`を使ってください"), &format!("Use ASCII `{ascii}`")),
                None,
            );
            // Recovery: substitute the ASCII character and lex it again.
            self.chars[i] = ascii;
            if ascii.is_ascii_digit() {
                let mut j = i + 1;
                while j < end {
                    match fullwidth_ascii(self.chars[j]) {
                        Some(d) if d.is_ascii_digit() => self.chars[j] = d,
                        _ => break,
                    }
                    j += 1;
                }
            }
            return i;
        }
        for op in OPERATORS {
            let n = op.len();
            if i + n <= end && op.chars().zip(&self.chars[i..i + n]).all(|(a, b)| a == *b) {
                match *op {
                    "(" | "[" | "{" => brackets.push(i),
                    ")" | "]" | "}" => {
                        brackets.pop();
                    }
                    _ => {}
                }
                toks.push(Token { kind: Tok::Op(op), span: self.sp(i, i + n) });
                return i + n;
            }
        }
        let span = self.sp(i, i + 1);
        if c.is_control() || c == '\u{FEFF}' {
            self.err(
                "E_SYNTAX",
                span,
                format!("制御文字（U+{:04X}）は書けません", c as u32),
                format!("Control character U+{:04X} is not allowed", c as u32),
            );
        } else {
            self.err("E_SYNTAX", span, format!("使えない文字`{c}`です"), format!("Unexpected character `{c}`"));
            toks.push(Token { kind: Tok::Bad, span });
        }
        i + 1
    }

    fn ident(&mut self, s: usize, end: usize, expr_mode: bool) -> (Tok, usize) {
        let mut e = s + 1;
        while e < end && is_id_continue(self.chars[e]) {
            e += 1;
        }
        if e < end
            && matches!(self.chars[e], '\'' | '"')
            && e - s <= 3
            && self.chars[s..e].iter().all(|c| "rRfFbBuU".contains(*c))
        {
            let lower: String = self.chars[s..e].iter().map(|c| c.to_ascii_lowercase()).collect();
            let raw = lower.contains('r');
            let mut is_f = false;
            if lower.contains('b') || lower.contains('u') {
                self.err_hint(
                    "E_UNSUPPORTED_LITERAL",
                    self.sp(s, e),
                    (
                        format!("文字列接頭辞`{lower}`は使えません"),
                        format!("String prefix `{lower}` is not supported"),
                    ),
                    ("通常の文字列（str）を使ってください", "Use a plain str literal"),
                    Some("\"text\""),
                );
            } else if matches!(lower.as_str(), "r" | "f" | "rf" | "fr") {
                is_f = lower.contains('f');
            } else {
                self.err(
                    "E_SYNTAX",
                    self.sp(s, e),
                    format!("文字列接頭辞`{lower}`は不正です"),
                    format!("Invalid string prefix `{lower}`"),
                );
            }
            return self.string(s, e, end, raw, is_f, expr_mode);
        }
        let raw: String = self.chars[s..e].iter().collect();
        if let Some(k) = keyword(&raw) {
            return (Tok::Kw(k), e);
        }
        let norm: String = if raw.is_ascii() { raw.clone() } else { raw.nfkc().collect() };
        if norm != raw && keyword(&norm).is_some() {
            self.err(
                "E_SYNTAX",
                self.sp(s, e),
                format!("`{raw}`は正規化するとキーワード`{norm}`になるため識別子に使えません"),
                format!("`{raw}` normalizes to the keyword `{norm}` and cannot be an identifier"),
            );
            return (Tok::Bad, e);
        }
        match self.names.get(&norm) {
            Some(first) if *first != raw => {
                if self.reported_spellings.insert(raw.clone()) {
                    let first = first.clone();
                    self.err(
                        "E_IDENT_NFKC_COLLISION",
                        self.sp(s, e),
                        format!("識別子`{raw}`は`{first}`と表記が異なりますが、正規化（NFKC）すると同じ名前になります"),
                        format!("Identifier `{raw}` is written differently from `{first}` but is the same name after NFKC normalization"),
                    );
                }
            }
            Some(_) => {}
            None => {
                self.names.insert(norm.clone(), raw);
            }
        }
        (Tok::Name(norm), e)
    }

    fn number(&mut self, s: usize, end: usize) -> (Tok, usize) {
        let alnum_run = |lx: &Lexer, mut j: usize| {
            while j < end && is_id_continue(lx.chars[j]) {
                j += 1;
            }
            j
        };
        let next = self.at(s + 1, end);
        if self.chars[s] == '0' && matches!(next, Some('x' | 'X')) {
            let e = alnum_run(self, s + 2);
            let body = &self.chars[s + 2..e];
            let ok = !body.is_empty()
                && body.iter().all(|c| c.is_ascii_hexdigit() || *c == '_')
                && body[body.len() - 1] != '_'
                && !body.windows(2).any(|w| w[0] == '_' && w[1] == '_');
            if !ok {
                self.err("E_SYNTAX", self.sp(s, e), "16進リテラルが不正です", "Invalid hexadecimal literal");
                return (Tok::Bad, e);
            }
            let digits: String = body.iter().filter(|c| **c != '_').collect();
            return match u64::from_str_radix(&digits, 16) {
                Ok(v) => (Tok::Int(v), e),
                Err(_) => {
                    self.overflow(s, e);
                    (Tok::Int(0), e)
                }
            };
        }
        if self.chars[s] == '0' && matches!(next, Some('o' | 'O' | 'b' | 'B')) {
            let e = alnum_run(self, s + 2);
            let (ja, en) = if matches!(next, Some('o' | 'O')) { ("8進", "Octal") } else { ("2進", "Binary") };
            self.err_hint(
                "E_UNSUPPORTED_LITERAL",
                self.sp(s, e),
                (format!("{ja}リテラルは使えません"), format!("{en} literals are not supported")),
                ("10進または16進で書いてください", "Write the number in decimal or hexadecimal"),
                Some("15  # or 0xF"),
            );
            return (Tok::Int(0), e);
        }
        let digits = |lx: &Lexer, mut j: usize| {
            while j < end && (lx.chars[j].is_ascii_digit() || lx.chars[j] == '_') {
                j += 1;
            }
            j
        };
        let int_end = digits(self, s);
        let mut j = int_end;
        let mut is_float = false;
        let mut valid = int_end == s || valid_digitpart(&self.chars[s..int_end]);
        if self.at(j, end) == Some('.') {
            is_float = true;
            j += 1;
            let fe = digits(self, j);
            if fe > j && !valid_digitpart(&self.chars[j..fe]) {
                valid = false;
            }
            j = fe;
        }
        if matches!(self.at(j, end), Some('e' | 'E')) {
            let mut k = j + 1;
            if matches!(self.at(k, end), Some('+' | '-')) {
                k += 1;
            }
            if self.at(k, end).is_some_and(|c| c.is_ascii_digit()) {
                is_float = true;
                let ee = digits(self, k);
                if !valid_digitpart(&self.chars[k..ee]) {
                    valid = false;
                }
                j = ee;
            }
        }
        if matches!(self.at(j, end), Some('j' | 'J')) && !self.at(j + 1, end).is_some_and(is_id_continue) {
            j += 1;
            self.err_hint(
                "E_UNSUPPORTED_LITERAL",
                self.sp(s, j),
                ("複素数リテラルは使えません".to_string(), "Complex literals are not supported".to_string()),
                ("intまたはfloatを使ってください", "Use int or float values"),
                None,
            );
            return (Tok::Float(0.0), j);
        }
        if self.at(j, end).is_some_and(is_id_continue) {
            let e = alnum_run(self, j);
            self.err("E_SYNTAX", self.sp(s, e), "数値リテラルが不正です", "Invalid numeric literal");
            return (Tok::Bad, e);
        }
        if !valid {
            self.err(
                "E_SYNTAX",
                self.sp(s, j),
                "数値リテラルの`_`の位置が不正です",
                "Invalid underscore placement in numeric literal",
            );
            return (Tok::Bad, j);
        }
        let text: String = self.chars[s..j].iter().filter(|c| **c != '_').collect();
        if is_float {
            return match text.parse::<f64>() {
                Ok(v) => (Tok::Float(v), j),
                Err(_) => {
                    self.err("E_SYNTAX", self.sp(s, j), "数値リテラルが不正です", "Invalid numeric literal");
                    (Tok::Bad, j)
                }
            };
        }
        if text.len() > 1 && text.starts_with('0') && text.chars().any(|c| c != '0') {
            self.err_hint(
                "E_UNSUPPORTED_LITERAL",
                self.sp(s, j),
                (
                    "先頭にゼロを付けた10進リテラルは使えません".to_string(),
                    "Decimal literals with leading zeros are not supported".to_string(),
                ),
                ("先頭のゼロを取り除いてください", "Remove the leading zeros"),
                Some(text.trim_start_matches('0')),
            );
            return (Tok::Int(0), j);
        }
        match text.parse::<u64>() {
            Ok(v) => (Tok::Int(v), j),
            Err(_) => {
                self.overflow(s, j);
                (Tok::Int(0), j)
            }
        }
    }

    fn overflow(&mut self, s: usize, e: usize) {
        self.err(
            "E_CONST_OVERFLOW",
            self.sp(s, e),
            "整数リテラルが符号付き64bitの範囲を超えています",
            "Integer literal does not fit in a signed 64-bit integer",
        );
    }

    /// Lexes a string literal whose (optional) prefix starts at `s` and whose
    /// opening quote is at `q`. Returns the token kind and the index after it.
    fn string(&mut self, s: usize, q: usize, end: usize, raw: bool, is_f: bool, expr_mode: bool) -> (Tok, usize) {
        let quote = self.chars[q];
        let triple = self.at(q + 1, end) == Some(quote) && self.at(q + 2, end) == Some(quote);
        let bs = if triple { q + 3 } else { q + 1 };
        let mut j = bs;
        let be;
        let after;
        loop {
            let Some(c) = self.at(j, end) else {
                self.err(
                    "E_SYNTAX",
                    self.sp(s, (q + 1).min(end)),
                    "文字列が閉じられていません",
                    "Unterminated string literal",
                );
                return (Tok::Bad, end);
            };
            if c == '\n' && !triple {
                self.err(
                    "E_SYNTAX",
                    self.sp(s, j),
                    "文字列が行末までに閉じられていません",
                    "Unterminated string literal (strings in single quotes cannot span lines)",
                );
                return (Tok::Bad, j);
            }
            if c == '\\' {
                if !triple && self.at(j + 1, end) == Some('\n') {
                    // Recovery: report it, then let the string continue on the next line.
                    self.err(
                        "E_SYNTAX",
                        self.sp(j, j + 1),
                        "引用符1つの文字列は行末の`\\`で次の行へ続けられません（三重引用符か隣接リテラルを使ってください）",
                        "A backslash cannot continue a single-quoted string onto the next line (use triple quotes or adjacent literals)",
                    );
                }
                j = (j + 2).min(end);
                continue;
            }
            if c == quote {
                if !triple {
                    be = j;
                    after = j + 1;
                    break;
                }
                if self.at(j + 1, end) == Some(quote) && self.at(j + 2, end) == Some(quote) {
                    be = j;
                    after = j + 3;
                    break;
                }
            }
            j += 1;
        }
        if is_f && expr_mode {
            self.err_hint(
                "E_UNSUPPORTED_LITERAL",
                self.sp(s, after),
                ("f-stringの入れ子は使えません".to_string(), "Nested f-strings are not supported".to_string()),
                ("内側の値を先に変数へ代入してください", "Assign the inner value to a variable first"),
                None,
            );
            return (Tok::Str(String::new()), after);
        }
        if is_f {
            return (Tok::FStr(self.fstring_body(bs, be, quote, raw)), after);
        }
        let mut out = String::new();
        let mut j = bs;
        while j < be {
            let c = self.chars[j];
            if c == '\\' && !raw {
                let (decoded, nj) = self.escape(j, be);
                if let Some(d) = decoded {
                    out.push(d);
                }
                j = nj;
            } else {
                out.push(c);
                j += 1;
            }
        }
        (Tok::Str(out), after)
    }

    /// Decodes the escape sequence whose backslash is at `j`.
    fn escape(&mut self, j: usize, be: usize) -> (Option<char>, usize) {
        let Some(c) = self.at(j + 1, be) else {
            self.err("E_SYNTAX", self.sp(j, j + 1), "エスケープが途中で終わっています", "Incomplete escape sequence");
            return (None, j + 1);
        };
        let simple = match c {
            '\\' => Some('\\'),
            '\'' => Some('\''),
            '"' => Some('"'),
            'n' => Some('\n'),
            'r' => Some('\r'),
            't' => Some('\t'),
            _ => None,
        };
        if simple.is_some() {
            return (simple, j + 2);
        }
        match c {
            '\n' => (None, j + 2),
            '0' => {
                if self.at(j + 2, be).is_some_and(|d| d.is_ascii_digit()) {
                    self.err(
                        "E_SYNTAX",
                        self.sp(j, j + 3),
                        "8進エスケープは使えません（`\\0`の直後に数字は書けません）",
                        "Octal escapes are not supported (`\\0` cannot be followed by a digit)",
                    );
                    return (None, j + 2);
                }
                (Some('\0'), j + 2)
            }
            'x' | 'u' | 'U' => {
                let n = match c {
                    'x' => 2,
                    'u' => 4,
                    _ => 8,
                };
                let mut v: u32 = 0;
                let mut k = j + 2;
                let mut got = 0;
                while got < n {
                    match self.at(k, be).and_then(|h| h.to_digit(16)) {
                        Some(d) => v = (v << 4) | d,
                        None => break,
                    }
                    k += 1;
                    got += 1;
                }
                if got < n {
                    self.err(
                        "E_SYNTAX",
                        self.sp(j, k),
                        format!("`\\{c}`には16進{n}桁が必要です"),
                        format!("`\\{c}` needs exactly {n} hexadecimal digits"),
                    );
                    return (None, k);
                }
                match char::from_u32(v) {
                    Some(ch) => (Some(ch), k),
                    None => {
                        self.err(
                            "E_SYNTAX",
                            self.sp(j, k),
                            "サロゲートや範囲外のコードポイントは書けません",
                            "Surrogate or out-of-range code point in escape",
                        );
                        (None, k)
                    }
                }
            }
            _ => {
                self.err(
                    "E_SYNTAX",
                    self.sp(j, j + 2),
                    format!("`\\{c}`は使えないエスケープです"),
                    format!("Unknown escape sequence `\\{c}`"),
                );
                (None, j + 2)
            }
        }
    }

    fn fstring_body(&mut self, bs: usize, be: usize, quote: char, raw: bool) -> Vec<FPiece> {
        let mut pieces: Vec<FPiece> = Vec::new();
        let mut lit = String::new();
        let mut j = bs;
        while j < be {
            let c = self.chars[j];
            match c {
                '\\' if !raw => {
                    let (decoded, nj) = self.escape(j, be);
                    if let Some(d) = decoded {
                        lit.push(d);
                    }
                    j = nj;
                }
                '{' => {
                    if self.at(j + 1, be) == Some('{') {
                        lit.push('{');
                        j += 2;
                        continue;
                    }
                    let (field, nj) = self.fstring_field(j, be, quote);
                    if let Some(f) = field {
                        if !lit.is_empty() {
                            pieces.push(FPiece::Lit(std::mem::take(&mut lit)));
                        }
                        pieces.push(FPiece::Expr(f));
                    }
                    j = nj;
                }
                '}' => {
                    if self.at(j + 1, be) == Some('}') {
                        lit.push('}');
                        j += 2;
                    } else {
                        self.err(
                            "E_SYNTAX",
                            self.sp(j, j + 1),
                            "f-string内の単独の`}`は`}}`と書いてください",
                            "A single `}` in an f-string must be written `}}`",
                        );
                        j += 1;
                    }
                }
                _ => {
                    lit.push(c);
                    j += 1;
                }
            }
        }
        if !lit.is_empty() {
            pieces.push(FPiece::Lit(lit));
        }
        pieces
    }

    /// Scans one replacement field starting at the `{` at `open`.
    fn fstring_field(&mut self, open: usize, be: usize, quote: char) -> (Option<FExpr>, usize) {
        let recover = |lx: &Lexer, from: usize| {
            let mut k = from;
            while k < be && lx.chars[k] != '}' {
                k += 1;
            }
            (None, (k + 1).min(be))
        };
        let mut j = open + 1;
        let mut depth = 0u32;
        let expr_end;
        let mut spec: Option<(usize, usize)> = None;
        let close;
        loop {
            let Some(c) = self.at(j, be) else {
                self.err(
                    "E_SYNTAX",
                    self.sp(open, open + 1),
                    "f-stringの`{`が閉じられていません",
                    "`{` in f-string was never closed",
                );
                return (None, be);
            };
            match c {
                '\\' | '#' | '\n' => {
                    let (ja, en) = match c {
                        '\\' => ("バックスラッシュ", "a backslash"),
                        '#' => ("`#`", "`#`"),
                        _ => ("改行", "a newline"),
                    };
                    self.err(
                        "E_SYNTAX",
                        self.sp(j, j + 1),
                        format!("f-stringの式の中に{ja}は書けません"),
                        format!("An f-string expression cannot contain {en}"),
                    );
                    return recover(self, j);
                }
                '\'' | '"' => {
                    if c == quote {
                        self.err(
                            "E_SYNTAX",
                            self.sp(j, j + 1),
                            "f-stringの式の中に外側と同じ種類の引用符は書けません",
                            "An f-string expression cannot contain the same kind of quote as the f-string",
                        );
                        return recover(self, j);
                    }
                    let mut k = j + 1;
                    while k < be && self.chars[k] != c && self.chars[k] != '\n' && self.chars[k] != '\\' {
                        k += 1;
                    }
                    if self.at(k, be) == Some('\\') {
                        j = k; // reported as a backslash on the next round
                        continue;
                    }
                    if self.at(k, be) != Some(c) {
                        self.err(
                            "E_SYNTAX",
                            self.sp(j, j + 1),
                            "f-stringの式の中の文字列が閉じられていません",
                            "Unterminated string inside an f-string expression",
                        );
                        return recover(self, j);
                    }
                    j = k + 1;
                    continue;
                }
                '(' | '[' | '{' => depth += 1,
                ')' | ']' => depth = depth.saturating_sub(1),
                '}' => {
                    if depth == 0 {
                        expr_end = j;
                        close = j;
                        break;
                    }
                    depth -= 1;
                }
                ':' if depth == 0 => {
                    expr_end = j;
                    let mut k = j + 1;
                    let mut d = 0u32;
                    loop {
                        match self.at(k, be) {
                            None => {
                                self.err(
                                    "E_SYNTAX",
                                    self.sp(open, open + 1),
                                    "f-stringの`{`が閉じられていません",
                                    "`{` in f-string was never closed",
                                );
                                return (None, be);
                            }
                            Some('{') => d += 1,
                            Some('}') => {
                                if d == 0 {
                                    break;
                                }
                                d -= 1;
                            }
                            Some(_) => {}
                        }
                        k += 1;
                    }
                    spec = Some((j + 1, k));
                    close = k;
                    break;
                }
                '!' if depth == 0 && self.at(j + 1, be) != Some('=') => {
                    self.err_hint(
                        "E_UNSUPPORTED_LITERAL",
                        self.sp(j, (j + 2).min(be)),
                        (
                            "f-stringの変換指定（`!r` `!s` `!a`）は使えません".to_string(),
                            "f-string conversions (`!r`, `!s`, `!a`) are not supported".to_string(),
                        ),
                        ("`str(x)`などで明示的に変換してください", "Convert explicitly, e.g. with `str(x)`"),
                        Some("f\"{str(x)}\""),
                    );
                    return recover(self, j);
                }
                '=' if depth == 0 => {
                    if self.at(j + 1, be) == Some('=') {
                        j += 2;
                        continue;
                    }
                    let prev = self.chars[j - 1];
                    if !matches!(prev, '=' | '!' | '<' | '>') {
                        let mut k = j + 1;
                        while self.at(k, be) == Some(' ') {
                            k += 1;
                        }
                        if matches!(self.at(k, be), Some('}' | ':' | '!')) {
                            self.err_hint(
                                "E_UNSUPPORTED_LITERAL",
                                self.sp(j, j + 1),
                                (
                                    "f-stringの`{x=}`形式は使えません".to_string(),
                                    "The f-string `{x=}` form is not supported".to_string(),
                                ),
                                ("名前を文字列として書いてください", "Write the name as literal text"),
                                Some("f\"x={x}\""),
                            );
                            return recover(self, j);
                        }
                    }
                }
                _ => {}
            }
            j += 1;
        }
        let span = self.sp(open, close + 1);
        let mut a = open + 1;
        let mut b = expr_end;
        while a < b && matches!(self.chars[a], ' ' | '\t') {
            a += 1;
        }
        while b > a && matches!(self.chars[b - 1], ' ' | '\t') {
            b -= 1;
        }
        if a == b {
            self.err("E_SYNTAX", span, "f-stringの`{}`に式がありません", "Empty expression in f-string field");
            return (None, close + 1);
        }
        let spec_text = match spec {
            None => None,
            Some((ss, se)) => {
                let text: String = self.chars[ss..se].iter().collect();
                let spec_span = if se > ss { self.sp(ss, se) } else { self.sp(ss - 1, ss) };
                if text.contains('{') {
                    self.err_hint(
                        "E_UNSUPPORTED_LITERAL",
                        spec_span,
                        (
                            "書式指定の中に`{}`は書けません".to_string(),
                            "Nested `{}` inside a format spec is not supported".to_string(),
                        ),
                        ("幅や精度は数値で直接書いてください", "Write the width and precision as plain numbers"),
                        Some("f\"{x:>8.2f}\""),
                    );
                    return (None, close + 1);
                }
                if FormatSpec::parse(&text).is_none() {
                    self.err_hint(
                        "E_UNSUPPORTED_LITERAL",
                        spec_span,
                        (
                            format!("書式指定`{text}`は使えません"),
                            format!("Format spec `{text}` is not supported"),
                        ),
                        (
                            "使える形式: [[fill]align][sign][0][width][,][.precision][type]、typeは d f e % s x",
                            "Supported form: [[fill]align][sign][0][width][,][.precision][type] with type one of d f e % s x",
                        ),
                        Some("f\"{x:.2f}\""),
                    );
                    return (None, close + 1);
                }
                Some(text)
            }
        };
        let tokens = self.run(a, b, true);
        (Some(FExpr { tokens, spec: spec_text, span }), close + 1)
    }
}
