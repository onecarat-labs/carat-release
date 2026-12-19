//! Recursive-descent parser for Carat (`docs/GRAMMAR_EBNF.md` §2–§4, §7).
//!
//! Errors are reported as diagnostics; a failed statement is skipped up to the
//! next logical line (and its indented block, if any) so several independent
//! problems can be reported in one run. Nothing here panics on any input:
//! recursion is bounded by [`MAX_NESTING_DEPTH`] and the height of expression
//! trees by [`MAX_EXPR_HEIGHT`].

// Nodes are passed around boxed on purpose: it keeps the stack frames of the
// recursive functions small (see the note above `parse_expression`).
#![allow(clippy::boxed_local)]

use std::collections::HashSet;

use crate::ParseOutcome;
use crate::ast::*;
use crate::diag::{Diagnostic, Span};
use crate::lexer::{self, FPiece, Tok, Token, UNSUPPORTED_KEYWORDS};

/// Maximum syntactic nesting (brackets, blocks, unary/power/conditional chains).
pub const MAX_NESTING_DEPTH: u32 = 200;
/// Maximum height of one expression tree, counting long operator and
/// call/attribute chains such as `a + b + c + ...` (a chain of about 290
/// operators at statement level). The value keeps recursive consumers of the
/// AST (walkers, the derived `Clone`/`Debug`) inside a 1 MiB stack even in
/// unoptimized builds.
pub const MAX_EXPR_HEIGHT: u32 = 300;

/// `Err(())` means "a diagnostic was already pushed; abandon this statement".
type PResult<T> = Result<T, ()>;
type PExpr = PResult<Box<Expr>>;

// Binding strength of the infix levels of §3.1 (weakest first).
const PREC_OR: u8 = 1;
const PREC_AND: u8 = 2;
const PREC_NOT: u8 = 3;
const PREC_CMP: u8 = 4;
const PREC_ADD: u8 = 5;
const PREC_MUL: u8 = 6;

#[derive(Debug, Clone, Copy)]
enum Infix {
    Or,
    And,
    Cmp,
    Bin(BinOp),
}

/// Decodes, lexes and parses one source file.
pub fn parse_source(file: &str, source: &[u8]) -> ParseOutcome {
    let text = match std::str::from_utf8(source) {
        Ok(t) => t,
        Err(e) => {
            let prefix = std::str::from_utf8(&source[..e.valid_up_to()]).unwrap_or("");
            let prefix = prefix.strip_prefix('\u{FEFF}').unwrap_or(prefix);
            let (mut line, mut col) = (1u32, 1u32);
            for c in prefix.chars() {
                if c == '\n' {
                    line = line.saturating_add(1);
                    col = 1;
                } else {
                    col = col.saturating_add(1);
                }
            }
            let d = Diagnostic::error(
                "E_SYNTAX",
                file,
                Span::point(line, col),
                "ソースが正しいUTF-8ではありません",
                "Source is not valid UTF-8",
            );
            return ParseOutcome { module: None, diagnostics: vec![d] };
        }
    };
    let lexed = lexer::lex(file, text);
    let mut parser = Parser::new(file, lexed.tokens);
    let module = parser.parse_module();
    let mut diagnostics = lexed.diagnostics;
    diagnostics.append(&mut parser.diags);
    diagnostics.sort_by_key(|d| (d.span.line, d.span.column));
    let failed = diagnostics.iter().any(Diagnostic::is_error);
    ParseOutcome { module: if failed { None } else { Some(module) }, diagnostics }
}

/// Unsupported Python constructs, each with its own guidance (§7).
#[derive(Debug, Clone, Copy)]
enum Un {
    Class,
    Lambda,
    With,
    Async,
    Yield,
    Nonlocal,
    Match,
    Tuple,
    ReturnTuple,
    Set,
    DictComp,
    SetComp,
    Generator,
    LoopElse,
    BareExcept,
    IsNonNone,
    StarParams,
    StarUnpack,
    NestedDef,
    Decorator,
    Walrus,
    DelName,
    DelOther,
    Semicolon,
    OneLineBody,
    RaiseFrom,
    NestedImport,
    RelativeImport,
    DottedImport,
    StarImport,
    Bitwise,
    MatMul,
    Ellipsis,
    DiamondNe,
    AttrAssign,
    SliceAssign,
    NestedTarget,
    SingleUnpack,
    CompExtra,
    DefaultValue,
    TypeUnsupported,
    DictKeyType,
    AnnTarget,
}

struct Parser<'f> {
    file: &'f str,
    toks: Vec<Token>,
    pos: usize,
    diags: Vec<Diagnostic>,
    /// Span of the last consumed token that is not layout.
    last_span: Span,
    depth: u32,
    /// Deepest point reached below the current chain, in `depth` units.
    peak: u32,
    in_function: bool,
    loop_depth: u32,
    block_depth: u32,
    /// Start positions of parenthesized expressions.
    paren_starts: HashSet<(u32, u32)>,
    func_names: HashSet<String>,
}

impl<'f> Parser<'f> {
    fn new(file: &'f str, mut toks: Vec<Token>) -> Self {
        if !matches!(toks.last().map(|t| &t.kind), Some(Tok::End)) {
            toks.push(Token { kind: Tok::End, span: Span::point(1, 1) });
        }
        Parser {
            file,
            toks,
            pos: 0,
            diags: Vec::new(),
            last_span: Span::point(1, 1),
            depth: 0,
            peak: 0,
            in_function: false,
            loop_depth: 0,
            block_depth: 0,
            paren_starts: HashSet::new(),
            func_names: HashSet::new(),
        }
    }

    // ----- token helpers -------------------------------------------------

    fn kind(&self) -> &Tok {
        &self.toks[self.pos].kind
    }

    fn peek(&self, n: usize) -> &Tok {
        &self.toks[(self.pos + n).min(self.toks.len() - 1)].kind
    }

    fn span(&self) -> Span {
        self.toks[self.pos].span
    }

    fn advance(&mut self) {
        let t = &self.toks[self.pos];
        if !matches!(t.kind, Tok::Newline | Tok::Indent | Tok::Dedent | Tok::End) {
            self.last_span = t.span;
        }
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
        }
    }

    fn is_op(&self, s: &str) -> bool {
        matches!(self.kind(), Tok::Op(o) if *o == s)
    }

    fn is_kw(&self, s: &str) -> bool {
        matches!(self.kind(), Tok::Kw(k) if *k == s)
    }

    fn eat_op(&mut self, s: &str) -> bool {
        let hit = self.is_op(s);
        if hit {
            self.advance();
        }
        hit
    }

    fn eat_kw(&mut self, s: &str) -> bool {
        let hit = self.is_kw(s);
        if hit {
            self.advance();
        }
        hit
    }

    fn expect_op(&mut self, s: &str) -> PResult<Span> {
        if self.is_op(s) {
            let sp = self.span();
            self.advance();
            Ok(sp)
        } else {
            let q = format!("`{s}`");
            self.unexpected(&q, &q);
            Err(())
        }
    }

    fn expect_kw(&mut self, s: &str) -> PResult<()> {
        if self.eat_kw(s) {
            Ok(())
        } else {
            let q = format!("`{s}`");
            self.unexpected(&q, &q);
            Err(())
        }
    }

    fn expect_name(&mut self, ja: &str, en: &str) -> PResult<Ident> {
        if let Tok::Name(n) = self.kind() {
            let id = Ident { name: n.clone(), span: self.span() };
            self.advance();
            Ok(id)
        } else {
            self.unexpected(ja, en);
            Err(())
        }
    }

    // ----- diagnostics ---------------------------------------------------

    fn err(&mut self, code: &str, span: Span, ja: impl Into<String>, en: impl Into<String>) {
        self.diags.push(Diagnostic::error(code, self.file, span, ja, en));
    }

    fn describe(&self) -> (String, String) {
        match self.kind() {
            Tok::Name(n) => (format!("名前`{n}`"), format!("name `{n}`")),
            Tok::Kw(k) => (format!("`{k}`"), format!("`{k}`")),
            Tok::Int(_) | Tok::Float(_) => ("数値".into(), "a number".into()),
            Tok::Str(_) | Tok::FStr(_) => ("文字列".into(), "a string".into()),
            Tok::Op(o) => (format!("`{o}`"), format!("`{o}`")),
            Tok::Newline => ("行末".into(), "end of line".into()),
            Tok::Indent => ("字下げ".into(), "an indent".into()),
            Tok::Dedent => ("字下げ戻し".into(), "a dedent".into()),
            Tok::End => ("ファイル末尾".into(), "end of file".into()),
            Tok::Bad => ("不正な字句".into(), "an invalid token".into()),
        }
    }

    /// Reports the current token as unexpected, with specific guidance when
    /// it is a Python construct Carat does not support.
    fn unexpected(&mut self, exp_ja: &str, exp_en: &str) {
        let span = self.span();
        let un = match self.kind() {
            Tok::Bad => return,
            Tok::Kw(k) if UNSUPPORTED_KEYWORDS.contains(k) => Some(match *k {
                "class" => Un::Class,
                "lambda" => Un::Lambda,
                "with" => Un::With,
                "async" | "await" => Un::Async,
                "yield" => Un::Yield,
                "nonlocal" => Un::Nonlocal,
                _ => Un::Match,
            }),
            Tok::Op(o) => match *o {
                ";" => Some(Un::Semicolon),
                ":=" => Some(Un::Walrus),
                "*" | "**" => Some(Un::StarUnpack),
                "@" | "@=" => Some(Un::MatMul),
                "..." => Some(Un::Ellipsis),
                "<>" => Some(Un::DiamondNe),
                "&" | "|" | "^" | "~" | "<<" | ">>" | "&=" | "|=" | "^=" | "<<=" | ">>=" => Some(Un::Bitwise),
                _ => None,
            },
            _ => None,
        };
        if let Some(u) = un {
            self.un(u, span);
            return;
        }
        let (fja, fen) = self.describe();
        self.err(
            "E_SYNTAX",
            span,
            format!("{exp_ja}が必要な位置に{fja}があります"),
            format!("Expected {exp_en}, found {fen}"),
        );
    }

    /// Pushes `E_UNSUPPORTED_SYNTAX` with the guidance for `u`.
    fn un(&mut self, u: Un, span: Span) {
        // (message ja, message en, hint ja, hint en, example)
        let (ja, en, hja, hen, example): (&str, &str, &str, &str, Option<&str>) = match u {
            Un::Class => (
                "`class`は使えません",
                "`class` is not supported",
                "dictと関数で表してください",
                "Represent the data with a dict and plain functions",
                Some("point = {\"x\": 1, \"y\": 2}"),
            ),
            Un::Lambda => (
                "`lambda`は使えません",
                "`lambda` is not supported",
                "`def`で定義して名前で直接呼んでください。並べ替えは`sorted(items, by=\"key\")`",
                "Define a function with `def` and call it by name; for sorting use `sorted(items, by=\"key\")`",
                Some("sorted(items, by=\"key\")"),
            ),
            Un::With => (
                "`with`は使えません",
                "`with` is not supported",
                "ファイルは`FILE.READ` / `FILE.WRITE`で読み書きしてください",
                "Read and write files with `FILE.READ` / `FILE.WRITE`",
                Some("text = FILE.READ(\"input.txt\")"),
            ),
            Un::Async => (
                "`async` / `await`は使えません",
                "`async` / `await` are not supported",
                "逐次処理で書いてください。並列推論は`AI.PARALLEL`を使います",
                "Write sequential code; use `AI.PARALLEL` for parallel inference",
                None,
            ),
            Un::Yield => (
                "`yield`は使えません",
                "`yield` is not supported",
                "逐次処理で書き、結果はlistに集めて返してください。並列推論は`AI.PARALLEL`を使います",
                "Write sequential code and return a list; use `AI.PARALLEL` for parallel inference",
                None,
            ),
            Un::Nonlocal => (
                "`nonlocal`は使えません",
                "`nonlocal` is not supported",
                "関数の入れ子はありません。モジュール変数には`global`を使ってください",
                "There are no nested functions; use `global` for module variables",
                None,
            ),
            Un::Match => (
                "`match` / `case`は使えません（予約語のため名前にも使えません）",
                "`match` / `case` are not supported (reserved words, not usable as names)",
                "`if` / `elif`で書いてください",
                "Use `if` / `elif`",
                Some("if kind == \"a\":\n    pass\nelif kind == \"b\":\n    pass"),
            ),
            Un::Tuple => (
                "tuple（`(a, b)`やカンマ区切りの値）は使えません",
                "Tuples (`(a, b)` or comma-separated values) are not supported",
                "listを使ってください",
                "Use a list",
                Some("[a, b]"),
            ),
            Un::ReturnTuple => (
                "`return a, b`は使えません（tupleなし）",
                "`return a, b` is not supported (no tuples)",
                "listで返してください",
                "Return a list",
                Some("return [a, b]"),
            ),
            Un::Set => (
                "集合リテラル`{a, b}`は使えません",
                "Set literals `{a, b}` are not supported",
                "list、またはdictのキーを使ってください",
                "Use a list, or the keys of a dict",
                Some("[a, b]"),
            ),
            Un::DictComp => (
                "辞書内包表記は使えません",
                "Dict comprehensions are not supported",
                "`for`ループでdictへ代入してください",
                "Fill the dict in a `for` loop",
                Some("d = {}\nfor k in keys:\n    d[k] = value"),
            ),
            Un::SetComp => (
                "集合内包表記は使えません",
                "Set comprehensions are not supported",
                "リスト内包表記、またはdictのキーを使ってください",
                "Use a list comprehension, or the keys of a dict",
                Some("[x for x in items]"),
            ),
            Un::Generator => (
                "ジェネレータ式は使えません",
                "Generator expressions are not supported",
                "リスト内包表記を使ってください",
                "Use a list comprehension",
                Some("[x for x in items]"),
            ),
            Un::LoopElse => (
                "`for` / `while`の`else`節は使えません",
                "`else` on `for` / `while` is not supported",
                "フラグ変数を使ってください",
                "Use a flag variable",
                Some("found = False\nfor x in items:\n    if x == target:\n        found = True\n        break\nif not found:\n    pass"),
            ),
            Un::BareExcept => (
                "型なしの`except:`は使えません",
                "Bare `except:` is not supported",
                "`except Exception:`と書いてください",
                "Write `except Exception:`",
                Some("except Exception:"),
            ),
            Un::IsNonNone => (
                "`is` / `is not`の右辺は`None`だけです",
                "`is` / `is not` only accept `None` on the right side",
                "`==` / `!=`で比較してください",
                "Compare with `==` / `!=`",
                Some("x == y"),
            ),
            Un::StarParams => (
                "`*args` / `**kwargs` / `*` / `/`は使えません",
                "`*args` / `**kwargs` / `*` / `/` parameters are not supported",
                "既定値付き引数、またはlist/dict引数を使ってください",
                "Use parameters with defaults, or a list/dict parameter",
                Some("def f(items: list, sep: str = \",\"):"),
            ),
            Un::StarUnpack => (
                "`*` / `**`による展開は使えません",
                "`*` / `**` unpacking is not supported",
                "要素を明示的に書くか、listの`+`で連結してください",
                "Write the elements explicitly or concatenate lists with `+`",
                Some("items = a + b"),
            ),
            Un::NestedDef => (
                "`def`はモジュールのトップレベルにだけ書けます",
                "`def` is only allowed at the top level of a module",
                "トップレベルの`def`に移してください",
                "Move it to a top-level `def`",
                None,
            ),
            Un::Decorator => (
                "デコレータ（`@`）は使えません",
                "Decorators (`@`) are not supported",
                "トップレベルの`def`だけを書き、必要な処理は関数の中で呼んでください",
                "Write a plain top-level `def` and call what you need inside it",
                None,
            ),
            Un::Walrus => (
                "代入式`:=`は使えません",
                "Assignment expressions `:=` are not supported",
                "代入文を分けてください",
                "Use a separate assignment statement",
                Some("n = len(items)\nif n > 0:\n    pass"),
            ),
            Un::DelName => (
                "変数の削除`del x`は使えません",
                "`del x` on a variable is not supported",
                "不要です（スコープを抜ければ消えます）。要素の削除は`del d[\"k\"]`",
                "It is unnecessary (variables vanish with their scope); to delete an element write `del d[\"k\"]`",
                None,
            ),
            Un::DelOther => (
                "`del`は添字要素1つの削除（`del d[\"k\"]`、`del items[0]`）だけです",
                "`del` only deletes one subscripted element (`del d[\"k\"]`, `del items[0]`)",
                "要素を1つずつ`del x[i]`で削除してください",
                "Delete elements one at a time with `del x[i]`",
                Some("del items[0]"),
            ),
            Un::Semicolon => (
                "`;`で複数の文を1行に並べることはできません",
                "Multiple statements on one line with `;` are not supported",
                "1行に1文ずつ書いてください",
                "Write one statement per line",
                None,
            ),
            Un::OneLineBody => (
                "`:`と同じ行にブロックの本体は書けません",
                "A block body on the same line as `:` is not supported",
                "改行して字下げしてください",
                "Put the body on the next line, indented",
                Some("if x:\n    pass"),
            ),
            Un::RaiseFrom => (
                "`raise X from Y`は使えません",
                "`raise X from Y` is not supported",
                "`raise X`だけを書いてください",
                "Write just `raise X`",
                Some("raise ValueError(\"message\")"),
            ),
            Un::NestedImport => (
                "`import`はモジュールのトップレベルにだけ書けます",
                "`import` is only allowed at the top level of a module",
                "ファイルの先頭に移してください",
                "Move it to the top of the file",
                None,
            ),
            Un::RelativeImport => (
                "相対importは使えません",
                "Relative imports are not supported",
                "モジュール名を単一の識別子で書いてください",
                "Write the module name as a single identifier",
                Some("from helper import run"),
            ),
            Un::DottedImport => (
                "ドット付きのモジュール名は使えません",
                "Dotted module names are not supported",
                "モジュール名を単一の識別子で書いてください",
                "Write the module name as a single identifier",
                Some("import helper"),
            ),
            Un::StarImport => (
                "`from m import *`は使えません",
                "`from m import *` is not supported",
                "使う名前を列挙してください",
                "List the names you need",
                Some("from helper import run, load"),
            ),
            Un::Bitwise => (
                "ビット演算子（`&` `|` `^` `~` `<<` `>>`）は使えません",
                "Bitwise operators (`&`, `|`, `^`, `~`, `<<`, `>>`) are not supported",
                "論理演算は`and` / `or` / `not`、数値は算術演算で書いてください（`|`は型注釈の中だけ）",
                "Use `and` / `or` / `not` for logic and arithmetic for numbers (`|` is only for type annotations)",
                None,
            ),
            Un::MatMul => (
                "`@`演算子は使えません",
                "The `@` operator is not supported",
                "算術演算と関数で書いてください",
                "Use arithmetic and functions",
                None,
            ),
            Un::Ellipsis => (
                "`...`は使えません",
                "`...` is not supported",
                "空のブロックには`pass`を書いてください",
                "Use `pass` for an empty block",
                Some("pass"),
            ),
            Un::DiamondNe => (
                "`<>`は使えません",
                "`<>` is not supported",
                "`!=`を使ってください",
                "Use `!=`",
                Some("a != b"),
            ),
            Un::AttrAssign => (
                "属性への代入（`x.y = 1`）はできません",
                "Assignment to an attribute (`x.y = 1`) is not supported",
                "dictの要素として持たせてください",
                "Keep the value as a dict item",
                Some("x[\"y\"] = 1"),
            ),
            Un::SliceAssign => (
                "スライスへの代入はできません",
                "Assignment to a slice is not supported",
                "新しいlistを作って代入してください",
                "Build a new list and assign it",
                Some("a = a[:1] + new_items + a[2:]"),
            ),
            Un::NestedTarget => (
                "代入先の入れ子（`a, [b, c] = ...`）はできません",
                "Nested assignment targets (`a, [b, c] = ...`) are not supported",
                "段階的に取り出してください",
                "Unpack in separate steps",
                Some("a, rest = value\nb, c = rest"),
            ),
            Un::SingleUnpack => (
                "要素1つのアンパック（`a, = x`）はできません",
                "Single-element unpacking (`a, = x`) is not supported",
                "添字で取り出すか、`[a] = x`と書いてください",
                "Use an index, or write `[a] = x`",
                Some("a = x[0]"),
            ),
            Un::CompExtra => (
                "内包表記の`for`と`if`はそれぞれ1つまでです",
                "A comprehension may have only one `for` and one `if`",
                "条件は`and`でまとめ、入れ子の反復は`for`ループで書いてください",
                "Combine conditions with `and`; write nested iteration as `for` loops",
                Some("[x for x in items if x > 0 and x < 10]"),
            ),
            Un::DefaultValue => (
                "引数の既定値に書けるのは数値・文字列・True・False・Noneのリテラルだけです",
                "A parameter default must be a number, string, True, False or None literal",
                "既定値を`None`にして、関数の中で値を作ってください",
                "Default to `None` and build the value inside the function",
                Some("def f(items: list | None = None):\n    if items is None:\n        items = []"),
            ),
            Un::TypeUnsupported => (
                "この型注釈は使えません（使える型: int float str bool None list[T] dict[str, T]、`|`で併記）",
                "This type annotation is not supported (available: int float str bool None list[T] dict[str, T], joined with `|`)",
                "`Optional[T]`は`T | None`、`Union[A, B]`は`A | B`、`Any`は注釈なし、`tuple[...]`は`list[...]`にしてください",
                "Write `T | None` for `Optional[T]`, `A | B` for `Union[A, B]`, no annotation for `Any`, `list[...]` for `tuple[...]`",
                Some("int | None"),
            ),
            Un::DictKeyType => (
                "dictのキーの型は`str`だけです",
                "dict keys must be `str`",
                "`dict[str, T]`と書いてください",
                "Write `dict[str, T]`",
                Some("dict[str, int]"),
            ),
            Un::AnnTarget => (
                "型注釈を付けられるのは単独の変数名だけです",
                "Only a plain variable name can be annotated",
                "注釈を外すか、変数に代入してから使ってください",
                "Drop the annotation, or annotate a plain variable",
                Some("x: int = 0"),
            ),
        };
        let mut d = Diagnostic::error("E_UNSUPPORTED_SYNTAX", self.file, span, ja, en).with_hint(hja, hen);
        if let Some(e) = example {
            d = d.with_example(e);
        }
        self.diags.push(d);
    }

    fn check_reserved(&mut self, id: &Ident) -> bool {
        if RESERVED_NAMESPACES.contains(&id.name.as_str()) {
            let n = &id.name;
            self.err(
                "E_RESERVED_NAMESPACE",
                id.span,
                format!("予約名前空間`{n}`は`{n}.NAME(...)`の形でだけ使えます"),
                format!("Reserved namespace `{n}` can only be used as `{n}.NAME(...)`"),
            );
            return true;
        }
        false
    }

    fn forbidden_hint(name: &str) -> Option<(&'static str, &'static str)> {
        Some(match name {
            "open" => ("`FILE.READ` / `FILE.WRITE`を使ってください", "Use `FILE.READ` / `FILE.WRITE`"),
            "input" => ("`RUNTIME.STDIN`または`UI.ASK`を使ってください", "Use `RUNTIME.STDIN` or `UI.ASK`"),
            "exit" | "quit" => ("`RUNTIME.EXIT`を使ってください", "Use `RUNTIME.EXIT`"),
            "tuple" | "set" | "frozenset" => ("listを使ってください", "Use a list"),
            "map" | "filter" => ("リスト内包表記を使ってください", "Use a list comprehension"),
            _ => return None,
        })
    }

    fn forbidden(&mut self, id: &Ident) {
        let n = &id.name;
        let mut d = Diagnostic::error(
            "E_FORBIDDEN_NAME",
            self.file,
            id.span,
            format!("`{n}`はCaratでは利用できない名前です（呼び出しも定義もできません）"),
            format!("`{n}` is not available in Carat (it can be neither called nor defined)"),
        );
        if let Some((ja, en)) = Self::forbidden_hint(n) {
            d = d.with_hint(ja, en);
        }
        self.diags.push(d);
    }

    /// Checks a name that is being bound (def, parameter, assignment target,
    /// loop variable, import, `as`, `global`).
    fn check_binding(&mut self, id: &Ident, reserved_too: bool) {
        if reserved_too && self.check_reserved(id) {
            return;
        }
        if FORBIDDEN_NAMES.contains(&id.name.as_str()) {
            self.forbidden(id);
        } else if TYPE_NAMES.contains(&id.name.as_str()) {
            let n = &id.name;
            self.err(
                "E_FORBIDDEN_NAME",
                id.span,
                format!("型名`{n}`は再定義できません"),
                format!("The type name `{n}` cannot be redefined"),
            );
        }
    }

    // ----- depth accounting ----------------------------------------------

    fn enter(&mut self) -> PResult<()> {
        if self.depth >= MAX_NESTING_DEPTH {
            let span = self.span();
            self.err(
                "E_SYNTAX",
                span,
                format!("入れ子が深すぎます（上限{MAX_NESTING_DEPTH}）"),
                format!("Nesting is too deep (limit {MAX_NESTING_DEPTH})"),
            );
            return Err(());
        }
        self.depth += 1;
        if self.depth > self.peak {
            self.peak = self.depth;
        }
        Ok(())
    }

    /// Starts a left-associative chain; returns the peak to restore later.
    fn chain_begin(&mut self) -> u32 {
        let outer = self.peak;
        self.peak = self.depth;
        outer
    }

    /// Accounts for one more node on top of the chain built so far.
    fn chain_step(&mut self, chain_peak: &mut u32) -> PResult<()> {
        *chain_peak = (*chain_peak + 1).max(self.peak + 1);
        self.peak = self.depth;
        if *chain_peak > MAX_EXPR_HEIGHT {
            let span = self.last_span;
            self.err(
                "E_SYNTAX",
                span,
                "式が長すぎるか深すぎます。途中の結果を変数に分けてください",
                "Expression is too long or too deeply nested; split it using intermediate variables",
            );
            return Err(());
        }
        Ok(())
    }

    fn chain_end(&mut self, outer: u32, chain_peak: u32) {
        self.peak = outer.max(chain_peak);
    }

    // ----- statements ----------------------------------------------------

    fn parse_module(&mut self) -> Module {
        let mut body = Vec::new();
        loop {
            match self.kind() {
                Tok::End => break,
                Tok::Newline | Tok::Dedent => {
                    self.advance();
                    continue;
                }
                _ => {}
            }
            self.statement_or_recover(&mut body);
        }
        Module { body }
    }

    /// Parses one statement into `body`; on failure skips it and restores
    /// the nesting depth (inner parsers only undo it on success).
    fn statement_or_recover(&mut self, body: &mut Vec<Stmt>) {
        let before = self.pos;
        let depth = self.depth;
        match self.parse_statement() {
            Ok(s) => push_stmt(body, s),
            Err(()) => {
                self.depth = depth;
                self.sync(before);
                if self.pos == before {
                    self.advance();
                }
            }
        }
    }

    /// Skips the rest of a failed statement: to the end of its logical line,
    /// plus an indented block that follows.
    fn sync(&mut self, before: usize) {
        let at_line_start = self.pos > before
            && matches!(self.toks[self.pos - 1].kind, Tok::Newline | Tok::Indent | Tok::Dedent);
        if !at_line_start {
            loop {
                match self.kind() {
                    Tok::End | Tok::Indent | Tok::Dedent => break,
                    Tok::Newline => {
                        self.advance();
                        break;
                    }
                    _ => self.advance(),
                }
            }
        }
        if matches!(self.kind(), Tok::Indent) {
            self.advance();
            self.skip_block_rest();
        }
    }

    /// Skips to just after the `Dedent` matching an already consumed `Indent`.
    fn skip_block_rest(&mut self) {
        let mut open = 1u32;
        while open > 0 {
            match self.kind() {
                Tok::End => break,
                Tok::Indent => open += 1,
                Tok::Dedent => open -= 1,
                _ => {}
            }
            self.advance();
        }
    }

    fn statements_until_dedent(&mut self) -> Vec<Stmt> {
        let mut body = Vec::new();
        loop {
            match self.kind() {
                Tok::Dedent => {
                    self.advance();
                    break;
                }
                Tok::End => break,
                Tok::Newline => {
                    self.advance();
                    continue;
                }
                _ => {}
            }
            self.statement_or_recover(&mut body);
        }
        body
    }

    /// Parses `NEWLINE INDENT statement+ DEDENT` after a `:`.
    fn parse_block(&mut self) -> PResult<Vec<Stmt>> {
        if !matches!(self.kind(), Tok::Newline) {
            if matches!(self.kind(), Tok::End | Tok::Bad) {
                self.unexpected("ブロック", "a block");
            } else {
                let span = self.span();
                self.un(Un::OneLineBody, span);
            }
            return Err(());
        }
        self.advance();
        if !matches!(self.kind(), Tok::Indent) {
            let span = self.span();
            self.err(
                "E_INDENT",
                span,
                "`:`の次の行は字下げしたブロックが必要です",
                "Expected an indented block after `:`",
            );
            return Err(());
        }
        self.advance();
        if self.enter().is_err() {
            self.skip_block_rest();
            return Err(());
        }
        self.block_depth += 1;
        let body = self.statements_until_dedent();
        self.block_depth -= 1;
        self.depth -= 1;
        Ok(body)
    }

    fn parse_statement(&mut self) -> PResult<Box<Stmt>> {
        self.peak = self.depth;
        let start = self.span();
        let kw = if let Tok::Kw(k) = self.kind() { Some(*k) } else { None };
        let kind = match kw {
            Some("if") => self.parse_if()?,
            Some("while") => self.parse_while()?,
            Some("for") => self.parse_for()?,
            Some("try") => self.parse_try()?,
            Some("def") => self.parse_def()?,
            _ => return self.parse_simple_statement(kw),
        };
        Ok(mk_stmt(kind, start.to(self.last_span)))
    }

    fn parse_simple_statement(&mut self, kw: Option<&'static str>) -> PResult<Box<Stmt>> {
        let start = self.span();
        if let Some(k @ ("elif" | "else" | "except" | "finally")) = kw {
            self.err(
                "E_SYNTAX",
                start,
                format!("対応する文のない`{k}`です"),
                format!("`{k}` without a matching statement"),
            );
            return Err(());
        }
        if matches!(self.kind(), Tok::Indent) {
            self.err("E_INDENT", start, "ここで字下げはできません", "Unexpected indent");
            self.advance();
            self.block_depth += 1;
            self.statements_until_dedent();
            self.block_depth -= 1;
            return Err(());
        }
        if self.is_op("@") {
            self.un(Un::Decorator, start);
            return Err(());
        }
        let kind = self.parse_simple(kw)?;
        let span = start.to(self.last_span);
        match self.kind() {
            Tok::Newline => self.advance(),
            Tok::End => {}
            _ => {
                self.unexpected("行末", "end of line");
                return Err(());
            }
        }
        Ok(mk_stmt(kind, span))
    }

    fn at_statement_end(&self) -> bool {
        matches!(self.kind(), Tok::Newline | Tok::End)
    }

    fn parse_simple(&mut self, kw: Option<&'static str>) -> PResult<Box<StmtKind>> {
        let start = self.span();
        match kw {
            Some("pass") => {
                self.advance();
                Ok(Box::new(StmtKind::Pass))
            }
            Some(k @ ("break" | "continue")) => {
                self.advance();
                if self.loop_depth == 0 {
                    self.err(
                        "E_SYNTAX",
                        start,
                        format!("`{k}`はループの中でだけ使えます"),
                        format!("`{k}` is only allowed inside a loop"),
                    );
                }
                Ok(Box::new(if k == "break" { StmtKind::Break } else { StmtKind::Continue }))
            }
            Some("return") => {
                self.advance();
                if !self.in_function {
                    self.err(
                        "E_SYNTAX",
                        start,
                        "`return`は関数の中でだけ使えます",
                        "`return` is only allowed inside a function",
                    );
                }
                if self.at_statement_end() {
                    return Ok(Box::new(StmtKind::Return(None)));
                }
                let value = self.parse_expression()?;
                if self.is_op(",") {
                    self.un(Un::ReturnTuple, value.span.to(self.span()));
                    return Err(());
                }
                Ok(Box::new(StmtKind::Return(Some(*value))))
            }
            Some("raise") => {
                self.advance();
                if self.at_statement_end() {
                    return Ok(Box::new(StmtKind::Raise(None)));
                }
                let value = self.parse_expression()?;
                if self.is_kw("from") {
                    let span = self.span();
                    self.un(Un::RaiseFrom, span);
                    return Err(());
                }
                Ok(Box::new(StmtKind::Raise(Some(*value))))
            }
            Some("assert") => {
                self.advance();
                let test = self.parse_expression()?;
                let msg = if self.eat_op(",") { Some(*self.parse_expression()?) } else { None };
                Ok(Box::new(StmtKind::Assert { test: *test, msg }))
            }
            Some("del") => self.parse_del(),
            Some("import") => self.parse_import(),
            Some("from") => self.parse_from(),
            Some("global") => {
                self.advance();
                if !self.in_function {
                    self.err(
                        "E_SYNTAX",
                        start,
                        "`global`は関数の中でだけ使えます",
                        "`global` is only allowed inside a function",
                    );
                }
                let mut names = Vec::new();
                loop {
                    let id = self.expect_name("変数名", "a variable name")?;
                    self.check_binding(&id, true);
                    names.push(id);
                    if !self.eat_op(",") {
                        break;
                    }
                }
                Ok(Box::new(StmtKind::Global(names)))
            }
            _ => self.parse_expr_or_assign(),
        }
    }

    fn parse_del(&mut self) -> PResult<Box<StmtKind>> {
        self.advance();
        let e = self.parse_expression()?;
        if self.is_op(",") {
            let span = self.span();
            self.un(Un::DelOther, span);
            return Err(());
        }
        let span = e.span;
        match e.kind {
            ExprKind::Index { object, index } => Ok(Box::new(StmtKind::Del { object: *object, index: *index })),
            ExprKind::Name(_) => {
                self.un(Un::DelName, span);
                Err(())
            }
            ExprKind::Slice { .. } | ExprKind::Attribute { .. } | ExprKind::List(_) => {
                self.un(Un::DelOther, span);
                Err(())
            }
            _ => {
                self.err("E_SYNTAX", span, "この式は`del`の対象にできません", "Cannot delete this expression");
                Err(())
            }
        }
    }

    fn import_alias(&mut self, what_ja: &str, what_en: &str) -> PResult<ImportAlias> {
        let name = self.expect_name(what_ja, what_en)?;
        if self.is_op(".") {
            let span = self.span();
            self.un(Un::DottedImport, span);
            return Err(());
        }
        let reserved = self.check_reserved(&name);
        let alias = if self.eat_kw("as") {
            let a = self.expect_name("別名", "an alias")?;
            self.check_binding(&a, true);
            Some(a)
        } else {
            if !reserved {
                self.check_binding(&name, false);
            }
            None
        };
        Ok(ImportAlias { name, alias })
    }

    fn parse_import(&mut self) -> PResult<Box<StmtKind>> {
        let start = self.span();
        if self.block_depth > 0 {
            self.un(Un::NestedImport, start);
        }
        self.advance();
        let mut names = Vec::new();
        loop {
            names.push(self.import_alias("モジュール名", "a module name")?);
            if !self.eat_op(",") {
                break;
            }
        }
        Ok(Box::new(StmtKind::Import(names)))
    }

    fn parse_from(&mut self) -> PResult<Box<StmtKind>> {
        let start = self.span();
        if self.block_depth > 0 {
            self.un(Un::NestedImport, start);
        }
        self.advance();
        if self.is_op(".") || self.is_op("...") {
            let span = self.span();
            self.un(Un::RelativeImport, span);
            return Err(());
        }
        let module = self.expect_name("モジュール名", "a module name")?;
        if self.is_op(".") {
            let span = self.span();
            self.un(Un::DottedImport, span);
            return Err(());
        }
        self.check_reserved(&module);
        self.expect_kw("import")?;
        if self.is_op("*") {
            let span = self.span();
            self.un(Un::StarImport, span);
            return Err(());
        }
        let paren = self.eat_op("(");
        let mut names = Vec::new();
        loop {
            names.push(self.import_alias("取り込む名前", "a name to import")?);
            if !self.eat_op(",") {
                break;
            }
            if (paren && self.is_op(")")) || (!paren && self.at_statement_end()) {
                break;
            }
        }
        if paren {
            self.expect_op(")")?;
        }
        Ok(Box::new(StmtKind::FromImport { module, names }))
    }

    fn aug_op(&self) -> Option<BinOp> {
        match self.kind() {
            Tok::Op("+=") => Some(BinOp::Add),
            Tok::Op("-=") => Some(BinOp::Sub),
            Tok::Op("*=") => Some(BinOp::Mul),
            Tok::Op("/=") => Some(BinOp::Div),
            Tok::Op("//=") => Some(BinOp::FloorDiv),
            Tok::Op("%=") => Some(BinOp::Mod),
            Tok::Op("**=") => Some(BinOp::Pow),
            _ => None,
        }
    }

    /// `expression (',' expression)* ','?` — returns the items and whether a
    /// trailing comma was present.
    fn parse_expr_list(&mut self) -> PResult<(Vec<Expr>, bool)> {
        let mut items = Vec::new();
        push_expr(&mut items, self.parse_expression()?);
        let mut trailing = false;
        while self.eat_op(",") {
            if self.at_statement_end() || self.is_op("=") {
                trailing = true;
                break;
            }
            push_expr(&mut items, self.parse_expression()?);
        }
        Ok((items, trailing))
    }

    fn list_span(items: &[Expr]) -> Span {
        match (items.first(), items.last()) {
            (Some(a), Some(b)) => a.span.to(b.span),
            _ => Span::default(),
        }
    }

    fn parse_expr_or_assign(&mut self) -> PResult<Box<StmtKind>> {
        let (mut first, trailing) = self.parse_expr_list()?;
        if self.is_op("=") {
            let mut segments = vec![(first, trailing)];
            while self.eat_op("=") {
                segments.push(self.parse_expr_list()?);
            }
            let (mut values, value_trailing) = segments.pop().ok_or(())?;
            let mut targets = Vec::new();
            let mut all_unpack = true;
            for (items, trail) in segments {
                let t = self.assign_target_from(items, trail)?;
                if matches!(*t, AssignTarget::Single(_)) {
                    all_unpack = false;
                }
                targets.push(*t);
            }
            let span = Self::list_span(&values);
            let value = if values.len() == 1 && !value_trailing {
                values.pop().ok_or(())?
            } else {
                if !all_unpack || value_trailing {
                    self.un(Un::Tuple, span);
                    return Err(());
                }
                Expr { kind: ExprKind::List(values), span }
            };
            return Ok(Box::new(StmtKind::Assign { targets, value }));
        }
        if let Some(op) = self.aug_op() {
            if first.len() != 1 || trailing {
                let span = self.span();
                self.err(
                    "E_SYNTAX",
                    span,
                    "複合代入のターゲットは1つだけです",
                    "Augmented assignment takes exactly one target",
                );
                return Err(());
            }
            let target = self.expr_to_target(first.pop().ok_or(())?)?;
            self.advance();
            let value = self.parse_expression()?;
            if self.is_op(",") {
                self.un(Un::Tuple, value.span.to(self.span()));
                return Err(());
            }
            return Ok(Box::new(StmtKind::AugAssign { target, op, value: *value }));
        }
        if self.is_op(":") && first.len() == 1 && !trailing {
            let e = first.pop().ok_or(())?;
            let name = match e.kind {
                ExprKind::Name(n) if !self.starts_paren(e.span) => Ident { name: n, span: e.span },
                _ => {
                    self.un(Un::AnnTarget, e.span);
                    return Err(());
                }
            };
            self.check_binding(&name, false);
            self.advance();
            let ty = self.parse_type()?;
            let value = if self.eat_op("=") { Some(*self.parse_expression()?) } else { None };
            if self.is_op(",") {
                let span = self.span();
                self.un(Un::Tuple, span);
                return Err(());
            }
            return Ok(Box::new(StmtKind::AnnAssign { name, ty, value }));
        }
        if first.len() > 1 || trailing {
            self.un(Un::Tuple, Self::list_span(&first));
            return Err(());
        }
        Ok(Box::new(StmtKind::Expr(first.pop().ok_or(())?)))
    }

    fn starts_paren(&self, span: Span) -> bool {
        self.paren_starts.contains(&(span.line, span.column))
    }

    fn assign_target_from(&mut self, mut items: Vec<Expr>, trailing: bool) -> PResult<Box<AssignTarget>> {
        let span = Self::list_span(&items);
        if items.len() == 1 {
            if trailing {
                self.un(Un::SingleUnpack, span);
                return Err(());
            }
            let e = items.pop().ok_or(())?;
            if let ExprKind::List(elts) = e.kind {
                if self.starts_paren(e.span) {
                    self.err(
                        "E_SYNTAX",
                        e.span,
                        "括弧で囲んだ式には代入できません",
                        "Cannot assign to a parenthesized expression",
                    );
                    return Err(());
                }
                if elts.is_empty() {
                    self.err("E_SYNTAX", e.span, "空の`[]`には代入できません", "Cannot assign to an empty `[]`");
                    return Err(());
                }
                let mut targets = Vec::new();
                for x in elts {
                    targets.push(self.expr_to_target(x)?);
                }
                return Ok(Box::new(AssignTarget::Unpack(targets, e.span)));
            }
            return Ok(Box::new(AssignTarget::Single(self.expr_to_target(e)?)));
        }
        let mut targets = Vec::new();
        for x in items {
            targets.push(self.expr_to_target(x)?);
        }
        Ok(Box::new(AssignTarget::Unpack(targets, span)))
    }

    fn expr_to_target(&mut self, e: Expr) -> PResult<Target> {
        let span = e.span;
        let parenthesized = match &e.kind {
            ExprKind::Name(_) => self.starts_paren(span),
            ExprKind::Index { object, .. } => (object.span.line, object.span.column) != (span.line, span.column),
            _ => false,
        };
        if parenthesized {
            self.err(
                "E_SYNTAX",
                span,
                "括弧で囲んだ式には代入できません",
                "Cannot assign to a parenthesized expression",
            );
            return Err(());
        }
        match e.kind {
            ExprKind::Name(name) => {
                let id = Ident { name, span };
                // Reserved namespaces were already reported when the name was parsed.
                self.check_binding(&id, false);
                Ok(Target { kind: TargetKind::Name(id.name), span })
            }
            ExprKind::Index { object, index } => {
                Ok(Target { kind: TargetKind::Index { object: *object, index: *index }, span })
            }
            ExprKind::Slice { .. } => {
                self.un(Un::SliceAssign, span);
                Err(())
            }
            ExprKind::Attribute { .. } => {
                self.un(Un::AttrAssign, span);
                Err(())
            }
            ExprKind::List(_) => {
                self.un(Un::NestedTarget, span);
                Err(())
            }
            _ => {
                self.err("E_SYNTAX", span, "この式には代入できません", "Cannot assign to this expression");
                Err(())
            }
        }
    }

    /// Targets of `for` (statement or comprehension), up to but excluding `in`.
    fn parse_for_targets(&mut self) -> PResult<Box<AssignTarget>> {
        let mut items = Vec::new();
        push_expr(&mut items, self.parse_primary()?);
        let mut trailing = false;
        while self.eat_op(",") {
            if self.is_kw("in") {
                trailing = true;
                break;
            }
            push_expr(&mut items, self.parse_primary()?);
        }
        self.assign_target_from(items, trailing)
    }

    fn parse_if(&mut self) -> PResult<Box<StmtKind>> {
        self.advance();
        let mut branches = Vec::new();
        let test = self.parse_expression()?;
        self.expect_op(":")?;
        let body = self.parse_block()?;
        push_branch(&mut branches, test, body);
        let mut orelse = None;
        while self.eat_kw("elif") {
            let test = self.parse_expression()?;
            self.expect_op(":")?;
            let body = self.parse_block()?;
            push_branch(&mut branches, test, body);
        }
        if self.eat_kw("else") {
            self.expect_op(":")?;
            orelse = Some(self.parse_block()?);
        }
        Ok(mk_if(branches, orelse))
    }

    fn loop_body(&mut self) -> PResult<Vec<Stmt>> {
        self.loop_depth += 1;
        let body = self.parse_block();
        self.loop_depth -= 1;
        let body = body?;
        if self.is_kw("else") {
            let span = self.span();
            self.un(Un::LoopElse, span);
            self.advance();
            self.expect_op(":")?;
            self.parse_block()?;
        }
        Ok(body)
    }

    fn parse_while(&mut self) -> PResult<Box<StmtKind>> {
        self.advance();
        let test = self.parse_expression()?;
        self.expect_op(":")?;
        let body = self.loop_body()?;
        Ok(mk_while(test, body))
    }

    fn parse_for(&mut self) -> PResult<Box<StmtKind>> {
        self.advance();
        let target = self.parse_for_targets()?;
        self.expect_kw("in")?;
        let iter = self.parse_expression()?;
        if self.is_op(",") {
            self.un(Un::Tuple, iter.span.to(self.span()));
            return Err(());
        }
        self.expect_op(":")?;
        let body = self.loop_body()?;
        Ok(mk_for(target, iter, body))
    }

    /// Parses the header of one `except` clause up to and including `:`.
    fn parse_except_header(&mut self) -> PResult<(Vec<Ident>, Option<Ident>)> {
        let start = self.span();
        self.advance();
        let mut types = Vec::new();
        if self.is_op(":") {
            self.un(Un::BareExcept, start);
        } else if self.eat_op("(") {
            loop {
                let id = self.expect_name("例外型名", "an exception type name")?;
                self.check_reserved(&id);
                types.push(id);
                if !self.eat_op(",") || self.is_op(")") {
                    break;
                }
            }
            self.expect_op(")")?;
        } else {
            let id = self.expect_name("例外型名", "an exception type name")?;
            self.check_reserved(&id);
            types.push(id);
        }
        let name = if self.eat_kw("as") {
            let id = self.expect_name("変数名", "a variable name")?;
            self.check_binding(&id, true);
            Some(id)
        } else {
            None
        };
        self.expect_op(":")?;
        Ok((types, name))
    }

    fn parse_try(&mut self) -> PResult<Box<StmtKind>> {
        let try_span = self.span();
        self.advance();
        self.expect_op(":")?;
        let body = self.parse_block()?;
        let mut handlers = Vec::new();
        while self.is_kw("except") {
            let start = self.span();
            let header = Box::new(self.parse_except_header()?);
            let body = self.parse_block()?;
            push_handler(&mut handlers, header, body, start.to(self.last_span));
        }
        let mut orelse = None;
        if self.is_kw("else") {
            if handlers.is_empty() {
                let span = self.span();
                self.err(
                    "E_SYNTAX",
                    span,
                    "`try`の`else`は`except`の後にだけ書けます",
                    "`else` on `try` requires at least one `except`",
                );
            }
            self.advance();
            self.expect_op(":")?;
            orelse = Some(self.parse_block()?);
        }
        let mut finalbody = None;
        if self.eat_kw("finally") {
            self.expect_op(":")?;
            finalbody = Some(self.parse_block()?);
        }
        if handlers.is_empty() && finalbody.is_none() && orelse.is_none() {
            self.err(
                "E_SYNTAX",
                try_span,
                "`try`には`except`か`finally`が必要です",
                "`try` needs an `except` or `finally` clause",
            );
        }
        Ok(mk_try(body, handlers, orelse, finalbody))
    }

    /// Parses `def NAME ( params ) [-> type] :` (everything before the body).
    fn parse_def_header(&mut self) -> PResult<Box<FuncDef>> {
        let def_span = self.span();
        let nested = self.block_depth > 0;
        if nested {
            self.un(Un::NestedDef, def_span);
        }
        self.advance();
        let name = self.expect_name("関数名", "a function name")?;
        self.check_binding(&name, true);
        if !nested && !self.func_names.insert(name.name.clone()) {
            let n = &name.name;
            self.err(
                "E_SYNTAX",
                name.span,
                format!("関数`{n}`はすでに定義されています"),
                format!("Function `{n}` is already defined"),
            );
        }
        self.expect_op("(")?;
        let mut params: Vec<Param> = Vec::new();
        let mut param_names: HashSet<String> = HashSet::new();
        let mut seen_default = false;
        while !self.is_op(")") {
            if self.is_op("*") || self.is_op("**") || self.is_op("/") {
                let span = self.span();
                self.un(Un::StarParams, span);
                self.advance();
                if matches!(self.kind(), Tok::Name(_)) {
                    self.advance();
                    if self.eat_op(":") {
                        self.parse_type()?;
                    }
                }
            } else {
                let pname = self.expect_name("引数名", "a parameter name")?;
                self.check_binding(&pname, true);
                if !param_names.insert(pname.name.clone()) {
                    let n = &pname.name;
                    self.err(
                        "E_SYNTAX",
                        pname.span,
                        format!("引数名`{n}`が重複しています"),
                        format!("Duplicate parameter name `{n}`"),
                    );
                }
                let ty = if self.eat_op(":") { Some(self.parse_type()?) } else { None };
                let default = if self.eat_op("=") { Some(self.parse_default()?) } else { None };
                if default.is_some() {
                    seen_default = true;
                } else if seen_default {
                    self.err(
                        "E_SYNTAX",
                        pname.span,
                        "既定値を持つ引数の後ろに既定値なしの引数は置けません",
                        "A parameter without a default cannot follow one with a default",
                    );
                }
                let span = pname.span.to(self.last_span);
                params.push(Param { name: pname, ty, default, span });
            }
            if !self.eat_op(",") {
                break;
            }
        }
        self.expect_op(")")?;
        let returns = if self.eat_op("->") { Some(self.parse_type()?) } else { None };
        self.expect_op(":")?;
        Ok(Box::new(FuncDef { name, params, returns, body: Vec::new() }))
    }

    fn parse_def(&mut self) -> PResult<Box<StmtKind>> {
        let mut def = self.parse_def_header()?;
        let saved = (self.in_function, self.loop_depth);
        self.in_function = true;
        self.loop_depth = 0;
        let body = self.parse_block();
        (self.in_function, self.loop_depth) = saved;
        def.body = body?;
        Ok(mk_def(def))
    }

    fn parse_default(&mut self) -> PResult<Expr> {
        let e = *self.parse_expression()?;
        let span = e.span;
        if !self.starts_paren(span) {
            match &e.kind {
                ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::None => {
                    return Ok(e);
                }
                ExprKind::Unary { op: UnaryOp::Neg, operand } if !self.starts_paren(operand.span) => {
                    match operand.kind {
                        ExprKind::Int(v) => return Ok(Expr { kind: ExprKind::Int(v.wrapping_neg()), span }),
                        ExprKind::Float(v) => return Ok(Expr { kind: ExprKind::Float(-v), span }),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        self.un(Un::DefaultValue, span);
        Ok(e)
    }

    // ----- types ---------------------------------------------------------

    fn parse_type(&mut self) -> PResult<TypeExpr> {
        self.enter()?;
        let start = self.span();
        let mut alternatives = vec![self.parse_type_atom()?];
        while self.eat_op("|") {
            alternatives.push(self.parse_type_atom()?);
        }
        self.depth -= 1;
        Ok(TypeExpr { alternatives, span: start.to(self.last_span) })
    }

    fn parse_type_atom(&mut self) -> PResult<TypeAtom> {
        let start = self.span();
        let name = match self.kind() {
            Tok::Kw("None") => {
                self.advance();
                return Ok(TypeAtom { kind: TypeAtomKind::None, span: start });
            }
            Tok::Name(n) => n.clone(),
            Tok::Str(_) | Tok::FStr(_) => {
                self.un(Un::TypeUnsupported, start);
                return Err(());
            }
            _ => {
                self.unexpected("型", "a type");
                return Err(());
            }
        };
        let kind = match name.as_str() {
            "int" => TypeAtomKind::Int,
            "float" => TypeAtomKind::Float,
            "str" => TypeAtomKind::Str,
            "bool" => TypeAtomKind::Bool,
            "list" => {
                self.advance();
                let mut inner = None;
                if self.eat_op("[") {
                    inner = Some(Box::new(self.parse_type()?));
                    self.expect_op("]")?;
                }
                return Ok(TypeAtom { kind: TypeAtomKind::List(inner), span: start.to(self.last_span) });
            }
            "dict" => {
                self.advance();
                let mut inner = None;
                if self.eat_op("[") {
                    if matches!(self.kind(), Tok::Name(n) if n == "str") {
                        self.advance();
                    } else if matches!(self.kind(), Tok::Name(_) | Tok::Kw("None")) {
                        let span = self.span();
                        self.un(Un::DictKeyType, span);
                        return Err(());
                    } else {
                        self.unexpected("`str`", "`str`");
                        return Err(());
                    }
                    self.expect_op(",")?;
                    inner = Some(Box::new(self.parse_type()?));
                    self.expect_op("]")?;
                }
                return Ok(TypeAtom { kind: TypeAtomKind::Dict(inner), span: start.to(self.last_span) });
            }
            _ => {
                self.un(Un::TypeUnsupported, start);
                return Err(());
            }
        };
        self.advance();
        Ok(TypeAtom { kind, span: start })
    }

    // ----- expressions ---------------------------------------------------
    //
    // Expression parsers return boxed nodes and build them through the small
    // `mk_*` functions at the end of this file. That keeps the stack frames of
    // the mutually recursive functions small enough for the nesting limit to
    // fit comfortably in a 1 MiB stack, unoptimized builds included.

    fn parse_expression(&mut self) -> PExpr {
        self.enter()?;
        let body = self.parse_binary(PREC_OR)?;
        if !self.eat_kw("if") {
            self.depth -= 1;
            return Ok(body);
        }
        let test = self.parse_binary(PREC_OR)?;
        self.expect_kw("else")?;
        let orelse = self.parse_expression()?;
        self.depth -= 1;
        Ok(mk_ifexp(test, body, orelse))
    }

    /// The infix operator at the current token, with its precedence (§3.1).
    fn infix(&self) -> Option<(u8, Infix)> {
        Some(match self.kind() {
            Tok::Kw("or") => (PREC_OR, Infix::Or),
            Tok::Kw("and") => (PREC_AND, Infix::And),
            Tok::Op("==" | "!=" | "<" | "<=" | ">" | ">=") | Tok::Kw("in" | "is") => (PREC_CMP, Infix::Cmp),
            Tok::Kw("not") if matches!(self.peek(1), Tok::Kw("in")) => (PREC_CMP, Infix::Cmp),
            Tok::Op("+") => (PREC_ADD, Infix::Bin(BinOp::Add)),
            Tok::Op("-") => (PREC_ADD, Infix::Bin(BinOp::Sub)),
            Tok::Op("*") => (PREC_MUL, Infix::Bin(BinOp::Mul)),
            Tok::Op("/") => (PREC_MUL, Infix::Bin(BinOp::Div)),
            Tok::Op("//") => (PREC_MUL, Infix::Bin(BinOp::FloorDiv)),
            Tok::Op("%") => (PREC_MUL, Infix::Bin(BinOp::Mod)),
            _ => return None,
        })
    }

    /// Precedence climbing over `or`, `and`, `not`, comparisons, `+ -` and
    /// `* / // %`. `min` is the weakest precedence this call may consume.
    fn parse_binary(&mut self, min: u8) -> PExpr {
        let outer = self.chain_begin();
        let mut left = if min <= PREC_NOT && self.is_kw("not") { self.parse_not()? } else { self.parse_factor()? };
        let mut chain_peak = self.peak;
        while let Some((prec, op)) = self.infix() {
            if prec < min {
                break;
            }
            self.peak = self.depth;
            left = match op {
                Infix::Cmp => self.parse_comparison_rest(left)?,
                Infix::Or | Infix::And => {
                    self.advance();
                    let right = self.parse_binary(prec + 1)?;
                    mk_bool(if matches!(op, Infix::Or) { BoolOp::Or } else { BoolOp::And }, left, right)
                }
                Infix::Bin(op) => {
                    self.advance();
                    let right = self.parse_binary(prec + 1)?;
                    mk_binary(op, left, right)
                }
            };
            self.chain_step(&mut chain_peak)?;
        }
        self.chain_end(outer, chain_peak);
        Ok(left)
    }

    fn parse_not(&mut self) -> PExpr {
        let start = self.span();
        self.enter()?;
        self.advance();
        let operand = self.parse_binary(PREC_NOT)?;
        self.depth -= 1;
        Ok(mk_unary(UnaryOp::Not, start, operand))
    }

    fn comp_op(&mut self) -> Option<CmpOp> {
        let op = match self.kind() {
            Tok::Op("==") => CmpOp::Eq,
            Tok::Op("!=") => CmpOp::Ne,
            Tok::Op("<") => CmpOp::Lt,
            Tok::Op("<=") => CmpOp::Le,
            Tok::Op(">") => CmpOp::Gt,
            Tok::Op(">=") => CmpOp::Ge,
            Tok::Kw("in") => CmpOp::In,
            Tok::Kw("not") if matches!(self.peek(1), Tok::Kw("in")) => {
                self.advance();
                CmpOp::NotIn
            }
            Tok::Kw("is") => {
                if matches!(self.peek(1), Tok::Kw("not")) {
                    self.advance();
                    CmpOp::IsNot
                } else {
                    CmpOp::Is
                }
            }
            _ => return None,
        };
        self.advance();
        Some(op)
    }

    /// Parses `(comp_op arith)+` after `left`; the current token is a comp_op.
    fn parse_comparison_rest(&mut self, left: Box<Expr>) -> PExpr {
        let mut ops = Vec::new();
        let mut comparators: Vec<Expr> = Vec::new();
        loop {
            let op_span = self.span();
            let Some(op) = self.comp_op() else { break };
            let right = self.parse_binary(PREC_CMP + 1)?;
            if matches!(op, CmpOp::Is | CmpOp::IsNot) && !matches!(right.kind, ExprKind::None) {
                self.un(Un::IsNonNone, op_span.to(right.span));
            }
            ops.push(op);
            push_expr(&mut comparators, right);
        }
        Ok(mk_compare(left, ops, comparators))
    }

    /// `factor = ('+' | '-') factor | primary ('**' factor)?`
    fn parse_factor(&mut self) -> PExpr {
        let op = match self.kind() {
            Tok::Op("-") => UnaryOp::Neg,
            Tok::Op("+") => UnaryOp::Pos,
            _ => {
                let base = self.parse_primary()?;
                if !self.is_op("**") {
                    return Ok(base);
                }
                self.enter()?;
                self.advance();
                let exp = self.parse_factor()?;
                self.depth -= 1;
                return Ok(mk_binary(BinOp::Pow, base, exp));
            }
        };
        let start = self.span();
        if op == UnaryOp::Neg && self.at_min_int() {
            return Ok(self.min_int(start));
        }
        self.enter()?;
        self.advance();
        let operand = self.parse_factor()?;
        self.depth -= 1;
        Ok(mk_unary(op, start, operand))
    }

    /// True at `-9223372036854775808`, the one literal whose magnitude exceeds
    /// `i64::MAX` (only when the literal is the whole operand of the minus).
    fn at_min_int(&self) -> bool {
        matches!(self.peek(1), Tok::Int(v) if *v == 1u64 << 63)
            && !matches!(self.peek(2), Tok::Op("**" | "." | "(" | "["))
    }

    fn min_int(&mut self, start: Span) -> Box<Expr> {
        self.advance();
        let span = start.to(self.span());
        self.advance();
        mk_leaf(ExprKind::Int(i64::MIN), span)
    }

    /// `primary = atom trailer*`
    fn parse_primary(&mut self) -> PExpr {
        let outer = self.chain_begin();
        let mut e = match self.kind() {
            Tok::Op("(") => self.parse_paren()?,
            Tok::Op("[") => self.parse_list()?,
            Tok::Op("{") => self.parse_dict()?,
            Tok::Str(_) | Tok::FStr(_) => self.parse_strings(),
            _ => self.parse_leaf()?,
        };
        let mut chain_peak = self.peak;
        loop {
            self.peak = self.depth;
            e = match self.kind() {
                Tok::Op("(") => self.parse_call(e)?,
                Tok::Op("[") => self.parse_subscript(e)?,
                Tok::Op(".") => self.parse_attribute(e)?,
                _ => break,
            };
            self.chain_step(&mut chain_peak)?;
        }
        self.chain_end(outer, chain_peak);
        Ok(e)
    }

    fn parse_attribute(&mut self, object: Box<Expr>) -> PExpr {
        self.advance();
        // `match` / `case` are reserved as statement words but are valid attribute
        // names: `re.match(...)` is part of the standard library contract.
        if let Tok::Kw(k @ ("match" | "case")) = self.kind() {
            let name = Ident { name: (*k).to_string(), span: self.span() };
            self.advance();
            return Ok(mk_attr(object, name));
        }
        let name = self.expect_name("属性名", "an attribute name")?;
        Ok(mk_attr(object, name))
    }

    /// Parses `( arguments )` after the callee.
    fn parse_call(&mut self, func: Box<Expr>) -> PExpr {
        self.advance();
        let mut args = Vec::new();
        let mut keywords: Vec<Keyword> = Vec::new();
        while !self.is_op(")") {
            if matches!(self.kind(), Tok::Name(_)) && matches!(self.peek(1), Tok::Op("=")) {
                let name = self.expect_name("引数名", "an argument name")?;
                self.advance();
                let value = self.parse_expression()?;
                push_keyword(&mut keywords, name, value);
            } else {
                let value = self.parse_expression()?;
                if self.is_kw("for") {
                    let span = self.span();
                    self.un(Un::Generator, span);
                    return Err(());
                }
                if !keywords.is_empty() {
                    self.err(
                        "E_SYNTAX",
                        value.span,
                        "位置引数は名前付き引数より前に書いてください",
                        "Positional arguments must come before keyword arguments",
                    );
                }
                push_expr(&mut args, value);
            }
            if !self.eat_op(",") {
                break;
            }
        }
        self.expect_op(")")?;
        self.check_forbidden_call(&func);
        Ok(mk_call(func, args, keywords, self.last_span))
    }

    fn check_forbidden_call(&mut self, func: &Expr) {
        if let ExprKind::Name(n) = &func.kind
            && FORBIDDEN_NAMES.contains(&n.as_str())
        {
            let id = Ident { name: n.clone(), span: func.span };
            self.forbidden(&id);
        }
    }

    /// Parses `[ subscript ]` after the object.
    fn parse_subscript(&mut self, object: Box<Expr>) -> PExpr {
        self.advance();
        let lower = if self.is_op(":") { None } else { Some(self.parse_expression()?) };
        if !self.is_op(":") {
            if self.is_op(",") {
                let span = self.span();
                self.un(Un::Tuple, span);
                return Err(());
            }
            self.expect_op("]")?;
            let Some(index) = lower else { return Err(()) };
            return Ok(mk_index(object, index, self.last_span));
        }
        self.advance();
        let upper = if self.is_op(":") || self.is_op("]") { None } else { Some(self.parse_expression()?) };
        let mut step = None;
        if self.eat_op(":") && !self.is_op("]") {
            step = Some(self.parse_expression()?);
        }
        if self.is_op(",") {
            let span = self.span();
            self.un(Un::Tuple, span);
            return Err(());
        }
        self.expect_op("]")?;
        Ok(mk_slice(object, lower, upper, step, self.last_span))
    }

    fn parse_leaf(&mut self) -> PExpr {
        let start = self.span();
        let kind = match self.kind() {
            Tok::Name(n) => {
                let id = Ident { name: n.clone(), span: start };
                self.advance();
                if RESERVED_NAMESPACES.contains(&id.name.as_str()) {
                    let api_call = self.is_op(".")
                        && matches!(self.peek(1), Tok::Name(_))
                        && matches!(self.peek(2), Tok::Op("("));
                    if !api_call {
                        self.check_reserved(&id);
                    }
                }
                return Ok(mk_leaf(ExprKind::Name(id.name), start));
            }
            Tok::Int(v) => match i64::try_from(*v) {
                Ok(x) => ExprKind::Int(x),
                Err(_) => {
                    self.err(
                        "E_CONST_OVERFLOW",
                        start,
                        "整数リテラルが符号付き64bitの範囲を超えています",
                        "Integer literal does not fit in a signed 64-bit integer",
                    );
                    ExprKind::Int(0)
                }
            },
            Tok::Float(v) => ExprKind::Float(*v),
            Tok::Kw("True") => ExprKind::Bool(true),
            Tok::Kw("False") => ExprKind::Bool(false),
            Tok::Kw("None") => ExprKind::None,
            _ => {
                self.unexpected("式", "an expression");
                return Err(());
            }
        };
        self.advance();
        Ok(mk_leaf(kind, start))
    }

    /// One or more adjacent string literals, concatenated.
    fn parse_strings(&mut self) -> Box<Expr> {
        let start = self.span();
        let mut parts: Vec<FStrPart> = Vec::new();
        let mut is_f = false;
        fn push_lit(parts: &mut Vec<FStrPart>, s: String) {
            if let Some(FStrPart::Literal(prev)) = parts.last_mut() {
                prev.push_str(&s);
            } else {
                parts.push(FStrPart::Literal(s));
            }
        }
        loop {
            match self.kind().clone() {
                Tok::Str(s) => {
                    self.advance();
                    push_lit(&mut parts, s);
                }
                Tok::FStr(pieces) => {
                    is_f = true;
                    self.advance();
                    for p in pieces {
                        match p {
                            FPiece::Lit(s) => push_lit(&mut parts, s),
                            FPiece::Expr(fe) => {
                                let expr = *self.parse_embedded(fe.tokens, fe.span);
                                parts.push(FStrPart::Expr { expr, spec: fe.spec, span: fe.span });
                            }
                        }
                    }
                }
                _ => break,
            }
        }
        let span = start.to(self.last_span);
        if is_f {
            return mk_leaf(ExprKind::FStr(parts), span);
        }
        let text = match parts.pop() {
            Some(FStrPart::Literal(s)) => s,
            _ => String::new(),
        };
        mk_leaf(ExprKind::Str(text), span)
    }

    /// Parses the token list of one f-string replacement field.
    fn parse_embedded(&mut self, mut tokens: Vec<Token>, field_span: Span) -> Box<Expr> {
        if !matches!(tokens.last().map(|t| &t.kind), Some(Tok::End)) {
            tokens.push(Token { kind: Tok::End, span: field_span });
        }
        let saved_toks = std::mem::replace(&mut self.toks, tokens);
        let saved_pos = std::mem::replace(&mut self.pos, 0);
        let saved_last = self.last_span;
        let saved_depth = self.depth;
        let mut result = self.parse_expression().ok();
        if result.is_some() && !matches!(self.kind(), Tok::End) {
            self.unexpected("f-stringの式の終わり", "the end of the f-string expression");
            result = None;
        }
        self.toks = saved_toks;
        self.pos = saved_pos;
        self.last_span = saved_last;
        self.depth = saved_depth;
        result.unwrap_or_else(|| mk_leaf(ExprKind::None, field_span))
    }

    fn parse_paren(&mut self) -> PExpr {
        let start = self.span();
        self.advance();
        if self.is_op(")") {
            self.advance();
            let span = start.to(self.last_span);
            self.un(Un::Tuple, span);
            return Ok(mk_leaf(ExprKind::List(Vec::new()), span));
        }
        let mut e = self.parse_expression()?;
        if self.is_kw("for") {
            let span = self.span();
            self.un(Un::Generator, span);
            return Err(());
        }
        if self.is_op(",") {
            return self.parse_tuple_rest(start, e);
        }
        self.expect_op(")")?;
        e.span = start.to(self.last_span);
        self.paren_starts.insert((start.line, start.column));
        Ok(e)
    }

    /// Reports a tuple once, then keeps parsing it as a list.
    fn parse_tuple_rest(&mut self, start: Span, first: Box<Expr>) -> PExpr {
        let mut items = Vec::new();
        push_expr(&mut items, first);
        while self.eat_op(",") {
            if self.is_op(")") {
                break;
            }
            push_expr(&mut items, self.parse_expression()?);
        }
        self.expect_op(")")?;
        let span = start.to(self.last_span);
        self.un(Un::Tuple, span);
        Ok(mk_leaf(ExprKind::List(items), span))
    }

    fn parse_list(&mut self) -> PExpr {
        let start = self.span();
        self.advance();
        let mut items = Vec::new();
        if !self.is_op("]") {
            let first = self.parse_expression()?;
            if self.is_kw("for") {
                return self.parse_comprehension_rest(start, first);
            }
            push_expr(&mut items, first);
            while self.eat_op(",") {
                if self.is_op("]") {
                    break;
                }
                let item = self.parse_expression()?;
                push_expr(&mut items, item);
            }
        }
        self.expect_op("]")?;
        Ok(mk_list(items, start.to(self.last_span)))
    }

    /// Parses the rest of a list comprehension; the current token is `for`.
    fn parse_comprehension_rest(&mut self, start: Span, elt: Box<Expr>) -> PExpr {
        self.advance();
        let target = self.parse_for_targets()?;
        self.expect_kw("in")?;
        let iter = self.parse_binary(PREC_OR)?;
        let cond = if self.eat_kw("if") { Some(self.parse_binary(PREC_OR)?) } else { None };
        if self.is_kw("for") || self.is_kw("if") {
            let span = self.span();
            self.un(Un::CompExtra, span);
            return Err(());
        }
        self.expect_op("]")?;
        Ok(mk_leaf(ExprKind::ListComp { elt, target, iter, cond }, start.to(self.last_span)))
    }

    fn parse_dict(&mut self) -> PExpr {
        let start = self.span();
        self.advance();
        let mut items = Vec::new();
        while !self.is_op("}") {
            let key = self.parse_expression()?;
            if items.is_empty() {
                if self.is_op(",") || self.is_op("}") {
                    self.un(Un::Set, start);
                    return Err(());
                }
                if self.is_kw("for") {
                    let span = self.span();
                    self.un(Un::SetComp, span);
                    return Err(());
                }
            }
            self.expect_op(":")?;
            let value = self.parse_expression()?;
            if self.is_kw("for") {
                let span = self.span();
                self.un(Un::DictComp, span);
                return Err(());
            }
            push_pair(&mut items, key, value);
            if !self.eat_op(",") || self.is_op("}") {
                break;
            }
        }
        self.expect_op("}")?;
        Ok(mk_dict(items, start.to(self.last_span)))
    }
}

// ----- node constructors ---------------------------------------------------
//
// Deliberately not inlined: the node being built then lives in the stack frame
// of the constructor, not in the frame of a recursive parsing function.

#[inline(never)]
fn mk_leaf(kind: ExprKind, span: Span) -> Box<Expr> {
    Box::new(Expr { kind, span })
}

#[inline(never)]
fn mk_list(items: Vec<Expr>, span: Span) -> Box<Expr> {
    Box::new(Expr { kind: ExprKind::List(items), span })
}

#[inline(never)]
fn mk_dict(items: Vec<(Expr, Expr)>, span: Span) -> Box<Expr> {
    Box::new(Expr { kind: ExprKind::Dict(items), span })
}

#[inline(never)]
fn mk_binary(op: BinOp, left: Box<Expr>, right: Box<Expr>) -> Box<Expr> {
    let span = left.span.to(right.span);
    Box::new(Expr { kind: ExprKind::Binary { op, left, right }, span })
}

#[inline(never)]
fn mk_bool(op: BoolOp, left: Box<Expr>, right: Box<Expr>) -> Box<Expr> {
    let span = left.span.to(right.span);
    Box::new(Expr { kind: ExprKind::BoolOp { op, left, right }, span })
}

#[inline(never)]
fn mk_unary(op: UnaryOp, start: Span, operand: Box<Expr>) -> Box<Expr> {
    let span = start.to(operand.span);
    Box::new(Expr { kind: ExprKind::Unary { op, operand }, span })
}

#[inline(never)]
fn mk_ifexp(test: Box<Expr>, body: Box<Expr>, orelse: Box<Expr>) -> Box<Expr> {
    let span = body.span.to(orelse.span);
    Box::new(Expr { kind: ExprKind::IfExp { test, body, orelse }, span })
}

#[inline(never)]
fn mk_compare(left: Box<Expr>, ops: Vec<CmpOp>, comparators: Vec<Expr>) -> Box<Expr> {
    let span = comparators.last().map_or(left.span, |last| left.span.to(last.span));
    Box::new(Expr { kind: ExprKind::Compare { left, ops, comparators }, span })
}

#[inline(never)]
fn mk_call(func: Box<Expr>, args: Vec<Expr>, keywords: Vec<Keyword>, end: Span) -> Box<Expr> {
    let span = func.span.to(end);
    Box::new(Expr { kind: ExprKind::Call { func, args, keywords }, span })
}

#[inline(never)]
fn mk_index(object: Box<Expr>, index: Box<Expr>, end: Span) -> Box<Expr> {
    let span = object.span.to(end);
    Box::new(Expr { kind: ExprKind::Index { object, index }, span })
}

#[inline(never)]
fn mk_slice(
    object: Box<Expr>,
    lower: Option<Box<Expr>>,
    upper: Option<Box<Expr>>,
    step: Option<Box<Expr>>,
    end: Span,
) -> Box<Expr> {
    let span = object.span.to(end);
    Box::new(Expr { kind: ExprKind::Slice { object, lower, upper, step }, span })
}

#[inline(never)]
fn mk_attr(object: Box<Expr>, name: Ident) -> Box<Expr> {
    let span = object.span.to(name.span);
    Box::new(Expr { kind: ExprKind::Attribute { object, name }, span })
}

#[inline(never)]
fn push_expr(items: &mut Vec<Expr>, e: Box<Expr>) {
    items.push(*e);
}

#[inline(never)]
fn push_pair(items: &mut Vec<(Expr, Expr)>, key: Box<Expr>, value: Box<Expr>) {
    items.push((*key, *value));
}

#[inline(never)]
fn push_keyword(items: &mut Vec<Keyword>, name: Ident, value: Box<Expr>) {
    items.push(Keyword { name, value: *value });
}

#[inline(never)]
fn mk_stmt(kind: Box<StmtKind>, span: Span) -> Box<Stmt> {
    Box::new(Stmt { kind: *kind, span })
}

#[inline(never)]
fn push_stmt(body: &mut Vec<Stmt>, s: Box<Stmt>) {
    body.push(*s);
}

#[inline(never)]
fn push_branch(branches: &mut Vec<(Expr, Vec<Stmt>)>, test: Box<Expr>, body: Vec<Stmt>) {
    branches.push((*test, body));
}

#[inline(never)]
fn mk_if(branches: Vec<(Expr, Vec<Stmt>)>, orelse: Option<Vec<Stmt>>) -> Box<StmtKind> {
    Box::new(StmtKind::If { branches, orelse })
}

#[inline(never)]
fn mk_while(test: Box<Expr>, body: Vec<Stmt>) -> Box<StmtKind> {
    Box::new(StmtKind::While { test: *test, body })
}

#[inline(never)]
fn mk_for(target: Box<AssignTarget>, iter: Box<Expr>, body: Vec<Stmt>) -> Box<StmtKind> {
    Box::new(StmtKind::For { target: *target, iter: *iter, body })
}

#[inline(never)]
fn push_handler(
    handlers: &mut Vec<ExceptHandler>,
    header: Box<(Vec<Ident>, Option<Ident>)>,
    body: Vec<Stmt>,
    span: Span,
) {
    let (types, name) = *header;
    handlers.push(ExceptHandler { types, name, body, span });
}

#[inline(never)]
fn mk_try(
    body: Vec<Stmt>,
    handlers: Vec<ExceptHandler>,
    orelse: Option<Vec<Stmt>>,
    finalbody: Option<Vec<Stmt>>,
) -> Box<StmtKind> {
    Box::new(StmtKind::Try { body, handlers, orelse, finalbody })
}

#[inline(never)]
fn mk_def(def: Box<FuncDef>) -> Box<StmtKind> {
    Box::new(StmtKind::FuncDef(*def))
}
