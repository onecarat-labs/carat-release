//! Abstract syntax tree of Carat (`docs/GRAMMAR_EBNF.md` §2–§4).
//!
//! Every node carries a [`Span`] (1-based line/column in Unicode code points,
//! end exclusive). Identifiers are stored NFKC-normalized. A parenthesized
//! expression has no node of its own: the inner node's span is widened to
//! include the parentheses.

use crate::diag::Span;

/// Reserved API namespaces (§1.4). Only `NAMESPACE.NAME(...)` is allowed.
pub const RESERVED_NAMESPACES: &[&str] = &["FILE", "DIR", "UI", "RUNTIME", "AI", "SKILL", "WINDOW"];

/// Names that may be neither called nor defined (`api/stdlib.json` →
/// `not_available.builtins`). Keep identical to that list.
pub const FORBIDDEN_NAMES: &[&str] = &[
    "eval",
    "exec",
    "compile",
    "__import__",
    "open",
    "input",
    "getattr",
    "setattr",
    "delattr",
    "hasattr",
    "globals",
    "locals",
    "vars",
    "dir",
    "type",
    "id",
    "callable",
    "iter",
    "next",
    "map",
    "filter",
    "tuple",
    "set",
    "frozenset",
    "bytes",
    "bytearray",
    "memoryview",
    "object",
    "super",
    "classmethod",
    "staticmethod",
    "property",
    "breakpoint",
    "exit",
    "quit",
    "help",
];

/// Built-in type names; they cannot be redefined (§1.4).
pub const TYPE_NAMES: &[&str] = &["int", "float", "str", "bool", "list", "dict"];

#[derive(Debug, Clone, PartialEq)]
pub struct Module {
    pub body: Vec<Stmt>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StmtKind {
    /// `t1 = t2 = value`. `a, b = b, a` stores the right side as an
    /// [`ExprKind::List`] (the spec defines it as building a list in place).
    Assign { targets: Vec<AssignTarget>, value: Expr },
    AugAssign { target: Target, op: BinOp, value: Expr },
    AnnAssign { name: Ident, ty: TypeExpr, value: Option<Expr> },
    Expr(Expr),
    Return(Option<Expr>),
    Raise(Option<Expr>),
    Assert { test: Expr, msg: Option<Expr> },
    /// `del object[index]`
    Del { object: Expr, index: Expr },
    Pass,
    Break,
    Continue,
    Import(Vec<ImportAlias>),
    FromImport { module: Ident, names: Vec<ImportAlias> },
    Global(Vec<Ident>),
    /// `branches` holds the `if` and every `elif` in order.
    If { branches: Vec<(Expr, Vec<Stmt>)>, orelse: Option<Vec<Stmt>> },
    While { test: Expr, body: Vec<Stmt> },
    For { target: AssignTarget, iter: Expr, body: Vec<Stmt> },
    Try { body: Vec<Stmt>, handlers: Vec<ExceptHandler>, orelse: Option<Vec<Stmt>>, finalbody: Option<Vec<Stmt>> },
    FuncDef(FuncDef),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImportAlias {
    pub name: Ident,
    pub alias: Option<Ident>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExceptHandler {
    /// One name for `except A`, several for `except (A, B)`.
    pub types: Vec<Ident>,
    pub name: Option<Ident>,
    pub body: Vec<Stmt>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FuncDef {
    pub name: Ident,
    pub params: Vec<Param>,
    pub returns: Option<TypeExpr>,
    pub body: Vec<Stmt>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub name: Ident,
    pub ty: Option<TypeExpr>,
    /// Always a literal: `Int`, `Float`, `Str`, `Bool` or `None` (a leading
    /// `-` is folded into the number).
    pub default: Option<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AssignTarget {
    Single(Target),
    /// `a, b` or `[a, b]`
    Unpack(Vec<Target>, Span),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub kind: TargetKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TargetKind {
    Name(String),
    Index { object: Expr, index: Expr },
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypeExpr {
    /// The `|`-separated alternatives (at least one).
    pub alternatives: Vec<TypeAtom>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypeAtom {
    pub kind: TypeAtomKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeAtomKind {
    Int,
    Float,
    Str,
    Bool,
    None,
    /// `list` or `list[T]`
    List(Option<Box<TypeExpr>>),
    /// `dict` or `dict[str, T]`
    Dict(Option<Box<TypeExpr>>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    Name(String),
    Int(i64),
    Float(f64),
    /// Decoded text; adjacent literals are already concatenated.
    Str(String),
    FStr(Vec<FStrPart>),
    Bool(bool),
    None,
    List(Vec<Expr>),
    Dict(Vec<(Expr, Expr)>),
    ListComp { elt: Box<Expr>, target: Box<AssignTarget>, iter: Box<Expr>, cond: Option<Box<Expr>> },
    Unary { op: UnaryOp, operand: Box<Expr> },
    Binary { op: BinOp, left: Box<Expr>, right: Box<Expr> },
    BoolOp { op: BoolOp, left: Box<Expr>, right: Box<Expr> },
    /// `left ops[0] comparators[0] ops[1] comparators[1] ...`
    Compare { left: Box<Expr>, ops: Vec<CmpOp>, comparators: Vec<Expr> },
    /// `body if test else orelse`
    IfExp { test: Box<Expr>, body: Box<Expr>, orelse: Box<Expr> },
    Call { func: Box<Expr>, args: Vec<Expr>, keywords: Vec<Keyword> },
    Index { object: Box<Expr>, index: Box<Expr> },
    Slice { object: Box<Expr>, lower: Option<Box<Expr>>, upper: Option<Box<Expr>>, step: Option<Box<Expr>> },
    Attribute { object: Box<Expr>, name: Ident },
}

#[derive(Debug, Clone, PartialEq)]
pub enum FStrPart {
    Literal(String),
    /// `spec` is the raw format spec text after `:` (validated against §1.7).
    Expr { expr: Expr, spec: Option<String>, span: Span },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Keyword {
    pub name: Ident,
    pub value: Expr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Not,
    Neg,
    Pos,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Mod,
    Pow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoolOp {
    And,
    Or,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    NotIn,
    Is,
    IsNot,
}

/// A call of the form `NAMESPACE.NAME(...)` on a reserved namespace.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiCall {
    pub namespace: String,
    pub name: String,
    /// Number of positional arguments.
    pub positional: usize,
    /// Keyword argument names in source order.
    pub keywords: Vec<String>,
    /// Span of the whole call expression.
    pub span: Span,
}

/// Calls `f` on every expression in `stmts` (parents before children,
/// including expressions inside f-strings, comprehensions and targets).
pub fn walk_exprs(stmts: &[Stmt], f: &mut dyn FnMut(&Expr)) {
    for s in stmts {
        walk_stmt(s, f);
    }
}

fn walk_target(t: &Target, f: &mut dyn FnMut(&Expr)) {
    if let TargetKind::Index { object, index } = &t.kind {
        walk_expr(object, f);
        walk_expr(index, f);
    }
}

fn walk_assign_target(t: &AssignTarget, f: &mut dyn FnMut(&Expr)) {
    match t {
        AssignTarget::Single(t) => walk_target(t, f),
        AssignTarget::Unpack(ts, _) => ts.iter().for_each(|t| walk_target(t, f)),
    }
}

fn walk_stmt(s: &Stmt, f: &mut dyn FnMut(&Expr)) {
    match &s.kind {
        StmtKind::Assign { targets, value } => {
            targets.iter().for_each(|t| walk_assign_target(t, f));
            walk_expr(value, f);
        }
        StmtKind::AugAssign { target, value, .. } => {
            walk_target(target, f);
            walk_expr(value, f);
        }
        StmtKind::AnnAssign { value, .. } => {
            if let Some(v) = value {
                walk_expr(v, f);
            }
        }
        StmtKind::Expr(e) => walk_expr(e, f),
        StmtKind::Return(e) | StmtKind::Raise(e) => {
            if let Some(e) = e {
                walk_expr(e, f);
            }
        }
        StmtKind::Assert { test, msg } => {
            walk_expr(test, f);
            if let Some(m) = msg {
                walk_expr(m, f);
            }
        }
        StmtKind::Del { object, index } => {
            walk_expr(object, f);
            walk_expr(index, f);
        }
        StmtKind::Pass
        | StmtKind::Break
        | StmtKind::Continue
        | StmtKind::Import(_)
        | StmtKind::FromImport { .. }
        | StmtKind::Global(_) => {}
        StmtKind::If { branches, orelse } => {
            for (test, body) in branches {
                walk_expr(test, f);
                walk_exprs(body, f);
            }
            if let Some(b) = orelse {
                walk_exprs(b, f);
            }
        }
        StmtKind::While { test, body } => {
            walk_expr(test, f);
            walk_exprs(body, f);
        }
        StmtKind::For { target, iter, body } => {
            walk_assign_target(target, f);
            walk_expr(iter, f);
            walk_exprs(body, f);
        }
        StmtKind::Try { body, handlers, orelse, finalbody } => {
            walk_exprs(body, f);
            for h in handlers {
                walk_exprs(&h.body, f);
            }
            if let Some(b) = orelse {
                walk_exprs(b, f);
            }
            if let Some(b) = finalbody {
                walk_exprs(b, f);
            }
        }
        StmtKind::FuncDef(d) => {
            for p in &d.params {
                if let Some(e) = &p.default {
                    walk_expr(e, f);
                }
            }
            walk_exprs(&d.body, f);
        }
    }
}

/// Calls `f` on `e` and then on every sub-expression, in source order.
pub fn walk_expr(e: &Expr, f: &mut dyn FnMut(&Expr)) {
    f(e);
    match &e.kind {
        ExprKind::Name(_)
        | ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Str(_)
        | ExprKind::Bool(_)
        | ExprKind::None => {}
        ExprKind::FStr(parts) => {
            for p in parts {
                if let FStrPart::Expr { expr, .. } = p {
                    walk_expr(expr, f);
                }
            }
        }
        ExprKind::List(items) => items.iter().for_each(|x| walk_expr(x, f)),
        ExprKind::Dict(items) => {
            for (k, v) in items {
                walk_expr(k, f);
                walk_expr(v, f);
            }
        }
        ExprKind::ListComp { elt, target, iter, cond } => {
            walk_expr(elt, f);
            walk_assign_target(target, f);
            walk_expr(iter, f);
            if let Some(c) = cond {
                walk_expr(c, f);
            }
        }
        ExprKind::Unary { operand, .. } => walk_expr(operand, f),
        ExprKind::Binary { left, right, .. } | ExprKind::BoolOp { left, right, .. } => {
            walk_expr(left, f);
            walk_expr(right, f);
        }
        ExprKind::Compare { left, comparators, .. } => {
            walk_expr(left, f);
            comparators.iter().for_each(|x| walk_expr(x, f));
        }
        ExprKind::IfExp { test, body, orelse } => {
            walk_expr(body, f);
            walk_expr(test, f);
            walk_expr(orelse, f);
        }
        ExprKind::Call { func, args, keywords } => {
            walk_expr(func, f);
            args.iter().for_each(|x| walk_expr(x, f));
            keywords.iter().for_each(|k| walk_expr(&k.value, f));
        }
        ExprKind::Index { object, index } => {
            walk_expr(object, f);
            walk_expr(index, f);
        }
        ExprKind::Slice { object, lower, upper, step } => {
            walk_expr(object, f);
            for x in [lower, upper, step].into_iter().flatten() {
                walk_expr(x, f);
            }
        }
        ExprKind::Attribute { object, .. } => walk_expr(object, f),
    }
}

/// Every `NAMESPACE.NAME(...)` call on a reserved namespace, in source order.
pub fn collect_api_calls(module: &Module) -> Vec<ApiCall> {
    let mut out: Vec<ApiCall> = Vec::new();
    walk_exprs(&module.body, &mut |e| {
        let ExprKind::Call { func, args, keywords } = &e.kind else { return };
        let ExprKind::Attribute { object, name } = &func.kind else { return };
        let ExprKind::Name(ns) = &object.kind else { return };
        if RESERVED_NAMESPACES.contains(&ns.as_str()) {
            out.push(ApiCall {
                namespace: ns.clone(),
                name: name.name.clone(),
                positional: args.len(),
                keywords: keywords.iter().map(|k| k.name.name.clone()).collect(),
                span: e.span,
            });
        }
    });
    out.sort_by_key(|c| (c.span.line, c.span.column));
    out
}

/// Imported module names in source order (`import m` and `from m import x`).
pub fn collect_imports(module: &Module) -> Vec<String> {
    fn go(stmts: &[Stmt], out: &mut Vec<String>) {
        for s in stmts {
            match &s.kind {
                StmtKind::Import(names) => out.extend(names.iter().map(|a| a.name.name.clone())),
                StmtKind::FromImport { module, .. } => out.push(module.name.clone()),
                StmtKind::If { branches, orelse } => {
                    branches.iter().for_each(|(_, b)| go(b, out));
                    if let Some(b) = orelse {
                        go(b, out);
                    }
                }
                StmtKind::While { body, .. } | StmtKind::For { body, .. } => go(body, out),
                StmtKind::Try { body, handlers, orelse, finalbody } => {
                    go(body, out);
                    handlers.iter().for_each(|h| go(&h.body, out));
                    for b in [orelse, finalbody].into_iter().flatten() {
                        go(b, out);
                    }
                }
                StmtKind::FuncDef(d) => go(&d.body, out),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    go(&module.body, &mut out);
    out
}
