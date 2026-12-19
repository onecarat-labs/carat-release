//! Semantic checks of one module (`docs/GRAMMAR_EBNF.md` §1.4, §2.4–§2.6,
//! §3.2, §4, §5). Import resolution itself is done by the driver in `lib.rs`;
//! this pass receives the result per imported module name.
//!
//! Recursion follows the AST, whose depth the parser bounds (nesting 200,
//! expression height 300).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use carat_core::ast::*;
use carat_core::{Diagnostic, Span};

use crate::contract::{ParamSig, Sig, Std};
use crate::suggest;
use crate::types::*;

/// What an imported module name resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModRef {
    /// A pure standard module (real name, not the alias).
    Std(String),
    /// A local module that was loaded; its table may be missing if it did not parse.
    Local(String),
    /// The import itself was reported; uses of the name are not checked.
    Broken,
}

pub enum Export {
    Func(Rc<Sig>),
    Var,
}

/// Names another module can take with `from m import x` or read as `m.x`.
#[derive(Default)]
pub struct ModuleTable {
    pub exports: HashMap<String, Export>,
}

enum Binding {
    Module(ModRef),
    Func(Rc<Sig>),
    /// A from-imported variable or constant with its static type.
    Var(u8),
    /// From a broken import: anything goes.
    Unknown,
}

enum Res {
    Local,
    Var(u8),
    Func(Rc<Sig>),
    Builtin(Rc<Sig>),
    Module(ModRef),
    Exception,
    Unknown,
    Undefined,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Site {
    Assign,
    For,
    Except,
    Param,
    Comp,
    Def,
}

/// Static knowledge about an expression: possible kinds and int constant value.
#[derive(Clone, Copy)]
struct Info {
    mask: u8,
    konst: Option<i64>,
    /// Part of an operation that was already reported; enclosing operators stay silent.
    tainted: bool,
}

const UNKNOWN: Info = Info { mask: ALL, konst: None, tainted: false };
const TAINTED: Info = Info { mask: ALL, konst: None, tainted: true };

fn of(mask: u8) -> Info {
    Info { mask, konst: None, tainted: false }
}

struct FnScope {
    name: String,
    params: HashSet<String>,
    locals: HashSet<String>,
    globals: HashSet<String>,
    /// Parameters, loop variables and `except ... as` names: evidently local.
    evident: HashSet<String>,
    /// Accepted kinds and text of the return annotation.
    ret: Option<(u8, String)>,
}

enum Fold {
    Value(i64),
    Overflow,
    NotConst,
}

fn fold(op: BinOp, a: i64, b: i64) -> Fold {
    let checked = |v: Option<i64>| v.map_or(Fold::Overflow, Fold::Value);
    match op {
        BinOp::Add => checked(a.checked_add(b)),
        BinOp::Sub => checked(a.checked_sub(b)),
        BinOp::Mul => checked(a.checked_mul(b)),
        BinOp::Div => Fold::NotConst,
        BinOp::FloorDiv => {
            if b == 0 {
                return Fold::NotConst;
            }
            let Some(q) = a.checked_div(b) else { return Fold::Overflow };
            // Floor toward negative infinity.
            let floor = if a % b != 0 && ((a < 0) != (b < 0)) { q - 1 } else { q };
            Fold::Value(floor)
        }
        BinOp::Mod => {
            if b == 0 {
                return Fold::NotConst;
            }
            let r = a.checked_rem(b).unwrap_or(0);
            Fold::Value(if r != 0 && ((r < 0) != (b < 0)) { r + b } else { r })
        }
        BinOp::Pow => {
            if b < 0 {
                return Fold::NotConst;
            }
            let (mut result, mut base, mut exp) = (1i64, a, b);
            while exp > 0 {
                if exp & 1 == 1 {
                    let Some(v) = result.checked_mul(base) else { return Fold::Overflow };
                    result = v;
                }
                exp >>= 1;
                if exp > 0 {
                    let Some(v) = base.checked_mul(base) else { return Fold::Overflow };
                    base = v;
                }
            }
            Fold::Value(result)
        }
    }
}

fn op_text(op: BinOp) -> &'static str {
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

fn target_names(t: &AssignTarget, site: Site, out: &mut Vec<(String, Site)>) {
    let mut one = |t: &Target| {
        if let TargetKind::Name(n) = &t.kind {
            out.push((n.clone(), site));
        }
    };
    match t {
        AssignTarget::Single(t) => one(t),
        AssignTarget::Unpack(ts, _) => ts.iter().for_each(one),
    }
}

/// Names bound by statements of one scope (not descending into `def`).
fn collect_bound(stmts: &[Stmt], out: &mut Vec<(String, Site)>) {
    for s in stmts {
        match &s.kind {
            StmtKind::Assign { targets, .. } => targets.iter().for_each(|t| target_names(t, Site::Assign, out)),
            StmtKind::AugAssign { target, .. } => {
                if let TargetKind::Name(n) = &target.kind {
                    out.push((n.clone(), Site::Assign));
                }
            }
            StmtKind::AnnAssign { name, value: Some(_), .. } => out.push((name.name.clone(), Site::Assign)),
            StmtKind::For { target, body, .. } => {
                target_names(target, Site::For, out);
                collect_bound(body, out);
            }
            StmtKind::While { body, .. } => collect_bound(body, out),
            StmtKind::If { branches, orelse } => {
                branches.iter().for_each(|(_, b)| collect_bound(b, out));
                if let Some(b) = orelse {
                    collect_bound(b, out);
                }
            }
            StmtKind::Try { body, handlers, orelse, finalbody } => {
                collect_bound(body, out);
                for h in handlers {
                    if let Some(n) = &h.name {
                        out.push((n.name.clone(), Site::Except));
                    }
                    collect_bound(&h.body, out);
                }
                for b in [orelse, finalbody].into_iter().flatten() {
                    collect_bound(b, out);
                }
            }
            _ => {}
        }
    }
}

fn collect_globals(stmts: &[Stmt], out: &mut HashSet<String>) {
    for s in stmts {
        match &s.kind {
            StmtKind::Global(names) => out.extend(names.iter().map(|n| n.name.clone())),
            StmtKind::For { body, .. } | StmtKind::While { body, .. } => collect_globals(body, out),
            StmtKind::If { branches, orelse } => {
                branches.iter().for_each(|(_, b)| collect_globals(b, out));
                if let Some(b) = orelse {
                    collect_globals(b, out);
                }
            }
            StmtKind::Try { body, handlers, orelse, finalbody } => {
                collect_globals(body, out);
                handlers.iter().for_each(|h| collect_globals(&h.body, out));
                for b in [orelse, finalbody].into_iter().flatten() {
                    collect_globals(b, out);
                }
            }
            _ => {}
        }
    }
}

fn user_sig(d: &FuncDef) -> Sig {
    Sig {
        name: d.name.name.clone(),
        params: d
            .params
            .iter()
            .map(|p| ParamSig {
                name: p.name.name.clone(),
                required: p.default.is_none(),
                kw_only: false,
                accept: p.ty.as_ref().map_or(ALL, accept_of),
                ty_text: p.ty.as_ref().map_or_else(|| "any".to_string(), type_text),
            })
            .collect(),
        variadic: None,
        any_keywords: false,
        returns: d.returns.as_ref().map_or(ALL, accept_of),
        returns_annotated: d.returns.is_some(),
        user: true,
    }
}

fn rename_example(name: &str) -> String {
    match name {
        "sum" => "total".to_string(),
        "max" => "largest".to_string(),
        "min" => "smallest".to_string(),
        "len" => "length".to_string(),
        "all" => "all_items".to_string(),
        "any" => "any_item".to_string(),
        "range" => "span".to_string(),
        "round" => "rounded".to_string(),
        "abs" => "magnitude".to_string(),
        "path" => "file_path".to_string(),
        "time" => "timestamp".to_string(),
        "json" => "json_text".to_string(),
        "re" => "pattern".to_string(),
        "csv" => "csv_text".to_string(),
        _ => format!("{name}_value"),
    }
}

struct Checker<'a> {
    file: &'a str,
    std: &'a Std,
    resolved: &'a HashMap<String, ModRef>,
    tables: &'a HashMap<String, ModuleTable>,
    diags: Vec<Diagnostic>,
    funcs: HashMap<String, Rc<Sig>>,
    imports: HashMap<String, Binding>,
    /// Module variables (assigned at top level or through `global`).
    vars: HashSet<String>,
    /// Top-level `except ... as` names: readable, but not module variables.
    soft: HashSet<String>,
    func: Option<FnScope>,
    comp: Vec<Vec<String>>,
    handler_depth: u32,
    /// Names whose binding was reported; later uses are not reported again.
    poisoned: HashSet<String>,
    reported_undefined: HashSet<String>,
    reported_bind: HashSet<(Option<String>, String)>,
}

/// Checks one parsed module. `resolved` maps every module name imported by
/// this file to its resolution; `tables` holds the finished local modules.
pub fn check_module(
    file: &str,
    ast: &Module,
    std: &Std,
    resolved: &HashMap<String, ModRef>,
    tables: &HashMap<String, ModuleTable>,
) -> (Vec<Diagnostic>, ModuleTable) {
    let mut c = Checker {
        file,
        std,
        resolved,
        tables,
        diags: Vec::new(),
        funcs: HashMap::new(),
        imports: HashMap::new(),
        vars: HashSet::new(),
        soft: HashSet::new(),
        func: None,
        comp: Vec::new(),
        handler_depth: 0,
        poisoned: HashSet::new(),
        reported_undefined: HashSet::new(),
        reported_bind: HashSet::new(),
    };
    c.collect(ast);
    c.bind_imports(ast);
    for s in &ast.body {
        match &s.kind {
            StmtKind::FuncDef(d) => c.funcdef(d),
            _ => c.stmt(s),
        }
    }
    let mut table = ModuleTable::default();
    for (n, b) in &c.imports {
        match b {
            Binding::Func(sig) => {
                table.exports.insert(n.clone(), Export::Func(sig.clone()));
            }
            Binding::Var(_) => {
                table.exports.insert(n.clone(), Export::Var);
            }
            Binding::Module(_) | Binding::Unknown => {}
        }
    }
    for n in &c.vars {
        table.exports.insert(n.clone(), Export::Var);
    }
    for (n, sig) in &c.funcs {
        table.exports.insert(n.clone(), Export::Func(sig.clone()));
    }
    (c.diags, table)
}

impl<'a> Checker<'a> {
    fn e(&self, code: &str, span: Span, ja: String, en: String) -> Diagnostic {
        Diagnostic::error(code, self.file, span, ja, en)
    }

    // ----- module scope ----------------------------------------------------

    fn collect(&mut self, ast: &Module) {
        let mut top: Vec<(String, Site)> = Vec::new();
        for s in &ast.body {
            if let StmtKind::FuncDef(d) = &s.kind {
                self.funcs.entry(d.name.name.clone()).or_insert_with(|| Rc::new(user_sig(d)));
                let mut globals = HashSet::new();
                collect_globals(&d.body, &mut globals);
                if !globals.is_empty() {
                    let mut bound = Vec::new();
                    collect_bound(&d.body, &mut bound);
                    for (n, _) in bound {
                        if globals.contains(&n) {
                            self.vars.insert(n);
                        }
                    }
                }
            }
        }
        collect_bound(&ast.body, &mut top);
        for (n, site) in top {
            if site == Site::Except {
                self.soft.insert(n);
            } else {
                self.vars.insert(n);
            }
        }
    }

    /// Binds import names (top level only; the parser rejects nested imports).
    fn bind_imports(&mut self, ast: &Module) {
        for s in &ast.body {
            match &s.kind {
                StmtKind::Import(names) => {
                    for a in names {
                        let target = self.resolved.get(&a.name.name).cloned().unwrap_or(ModRef::Broken);
                        let bound = a.alias.as_ref().unwrap_or(&a.name);
                        if a.alias.is_some() && self.import_name_forbidden(bound) {
                            continue;
                        }
                        let same = match self.imports.get(&bound.name) {
                            Some(Binding::Module(prev)) => Some(*prev == target || target == ModRef::Broken),
                            Some(_) => Some(false),
                            None => None,
                        };
                        match same {
                            Some(true) => {}
                            Some(false) => self.import_rebinds(bound),
                            None => {
                                self.imports.insert(bound.name.clone(), Binding::Module(target));
                            }
                        }
                    }
                }
                StmtKind::FromImport { module, names } => {
                    let target = self.resolved.get(&module.name).cloned().unwrap_or(ModRef::Broken);
                    for a in names {
                        let binding = self.resolve_from_import(&target, &a.name);
                        let bound = a.alias.as_ref().unwrap_or(&a.name);
                        if self.import_name_forbidden(bound) {
                            continue;
                        }
                        if matches!(self.imports.get(&bound.name), Some(Binding::Module(_))) {
                            self.import_rebinds(bound);
                            continue;
                        }
                        if self.funcs.contains_key(&bound.name) {
                            let n = &bound.name;
                            let d = self
                                .e(
                                    "E_SYNTAX",
                                    bound.span,
                                    format!("`{n}`はこのファイルで関数として定義されています。同じ名前では取り込めません"),
                                    format!("`{n}` is defined as a function in this file; it cannot also be imported under that name"),
                                )
                                .with_hint(
                                    format!("`from {} import {} as 別名`のように別名を付けてください", module.name, a.name.name),
                                    format!("Give it another name: `from {} import {} as other_name`", module.name, a.name.name),
                                );
                            self.diags.push(d);
                            self.poisoned.insert(n.clone());
                            continue;
                        }
                        self.imports.insert(bound.name.clone(), binding);
                    }
                }
                _ => {}
            }
        }
    }

    /// An import (alias) name may not be a built-in, exception or standard module name.
    fn import_name_forbidden(&mut self, id: &Ident) -> bool {
        let n = &id.name;
        let (ja, en) = if TYPE_NAMES.contains(&n.as_str()) || FORBIDDEN_NAMES.contains(&n.as_str()) {
            return false; // reported by the parser
        } else if self.std.builtins.contains_key(n) {
            ("組込み関数名", "built-in function name")
        } else if self.std.exceptions.contains(n) {
            ("例外型名", "exception type name")
        } else if self.std.modules.contains_key(n) {
            ("標準モジュール名", "standard module name")
        } else {
            return false;
        };
        let d = self
            .e(
                "E_FORBIDDEN_NAME",
                id.span,
                format!("{ja}`{n}`は別のものの名前にできません"),
                format!("The {en} `{n}` cannot be used as the name of something else"),
            )
            .with_hint("別の名前を付けてください", "Choose another name");
        self.diags.push(d);
        self.poisoned.insert(n.clone());
        true
    }

    fn import_rebinds(&mut self, id: &Ident) {
        let n = &id.name;
        let d = self
            .e(
                "E_FORBIDDEN_NAME",
                id.span,
                format!("`{n}`はすでに別のimportで使われている名前です"),
                format!("`{n}` is already bound by another import"),
            )
            .with_hint("`as`で別の名前を付けてください", "Give it another name with `as`");
        self.diags.push(d);
        self.poisoned.insert(n.clone());
    }

    fn resolve_from_import(&mut self, target: &ModRef, name: &Ident) -> Binding {
        match target {
            ModRef::Std(m) => {
                let std = self.std;
                let Some(module) = std.modules.get(m) else { return Binding::Unknown };
                if let Some(sig) = module.functions.get(&name.name) {
                    Binding::Func(sig.clone())
                } else if let Some(mask) = module.constants.get(&name.name) {
                    Binding::Var(*mask)
                } else {
                    self.std_member_undefined(m, name);
                    Binding::Unknown
                }
            }
            ModRef::Local(m) => {
                let tables = self.tables;
                let Some(table) = tables.get(m) else { return Binding::Unknown };
                match table.exports.get(&name.name) {
                    Some(Export::Func(sig)) => Binding::Func(sig.clone()),
                    Some(Export::Var) => Binding::Var(ALL),
                    None => {
                        self.local_member_undefined(m, table, name);
                        Binding::Unknown
                    }
                }
            }
            ModRef::Broken => Binding::Unknown,
        }
    }

    fn std_member_undefined(&mut self, module: &str, name: &Ident) {
        let std = self.std;
        let Some(m) = std.modules.get(module) else { return };
        let n = &name.name;
        let members: Vec<&str> = m.functions.keys().chain(m.constants.keys()).map(String::as_str).collect();
        let list = members.join(", ");
        let mut d = self.e(
            "E_NAME_UNDEFINED",
            name.span,
            format!("標準モジュール`{module}`に`{n}`はありません"),
            format!("Standard module `{module}` has no `{n}`"),
        );
        d = if let Some((ja, en)) = suggest::foreign_member_hint(module, n) {
            d.with_hint(format!("{ja}（`{module}`にあるもの: {list}）"), format!("{en} (`{module}` provides: {list})"))
        } else if let Some(c) = suggest::closest(n, members.iter().copied()) {
            d.with_hint(
                format!("`{c}`のことですか？（`{module}`にあるもの: {list}）"),
                format!("Did you mean `{c}`? (`{module}` provides: {list})"),
            )
            .with_example(format!("{module}.{c}"))
        } else {
            d.with_hint(format!("`{module}`にあるもの: {list}"), format!("`{module}` provides: {list}"))
        };
        self.diags.push(d);
    }

    fn local_member_undefined(&mut self, module: &str, table: &ModuleTable, name: &Ident) {
        let n = &name.name;
        let mut d = self.e(
            "E_NAME_UNDEFINED",
            name.span,
            format!("モジュール`{module}`に関数またはトップレベル変数`{n}`はありません"),
            format!("Module `{module}` has no function or top-level variable `{n}`"),
        );
        if let Some(c) = suggest::closest(n, table.exports.keys().map(String::as_str)) {
            d = d.with_hint(format!("`{c}`のことですか？"), format!("Did you mean `{c}`?")).with_example(c);
        }
        self.diags.push(d);
    }

    // ----- names -------------------------------------------------------------

    fn resolve(&self, n: &str) -> Res {
        if self.comp.iter().any(|scope| scope.iter().any(|x| x == n)) {
            return Res::Local;
        }
        if let Some(f) = &self.func
            && !f.globals.contains(n)
            && f.locals.contains(n)
        {
            return Res::Local;
        }
        if self.vars.contains(n) || self.soft.contains(n) {
            return Res::Var(ALL);
        }
        if let Some(sig) = self.funcs.get(n) {
            return Res::Func(sig.clone());
        }
        match self.imports.get(n) {
            Some(Binding::Module(m)) => return Res::Module(m.clone()),
            Some(Binding::Func(sig)) => return Res::Func(sig.clone()),
            Some(Binding::Var(mask)) => return Res::Var(*mask),
            Some(Binding::Unknown) => return Res::Unknown,
            None => {}
        }
        if n == "__name__" {
            return Res::Var(STR);
        }
        if self.poisoned.contains(n) {
            return Res::Unknown;
        }
        if let Some(sig) = self.std.builtins.get(n) {
            return Res::Builtin(sig.clone());
        }
        if self.std.exceptions.contains(n) {
            return Res::Exception;
        }
        Res::Undefined
    }

    fn is_module_var(&self, n: &str) -> bool {
        self.vars.contains(n) || matches!(self.imports.get(n), Some(Binding::Var(_)))
    }

    fn visible_names(&self) -> Vec<&str> {
        let mut v: Vec<&str> = Vec::new();
        v.extend(self.comp.iter().flatten().map(String::as_str));
        if let Some(f) = &self.func {
            v.extend(f.locals.iter().map(String::as_str));
        }
        v.extend(self.vars.iter().map(String::as_str));
        v.extend(self.soft.iter().map(String::as_str));
        v.extend(self.funcs.keys().map(String::as_str));
        v.extend(self.imports.keys().map(String::as_str));
        v.extend(self.std.builtins.keys().map(String::as_str));
        v.extend(self.std.exceptions.iter().map(String::as_str));
        v
    }

    fn undefined(&mut self, name: &str, span: Span) {
        if !self.reported_undefined.insert(name.to_string()) {
            return;
        }
        if FORBIDDEN_NAMES.contains(&name) {
            let d = self.e(
                "E_FORBIDDEN_NAME",
                span,
                format!("`{name}`はCaratでは利用できない名前です（呼び出しも定義もできません）"),
                format!("`{name}` is not available in Carat (it can be neither called nor defined)"),
            );
            self.diags.push(d);
            return;
        }
        let mut d = self.e(
            "E_NAME_UNDEFINED",
            span,
            format!("名前`{name}`はどこにも定義されていません"),
            format!("Name `{name}` is not defined anywhere"),
        );
        if self.std.modules.contains_key(name) {
            d = d
                .with_hint(
                    format!("標準モジュール`{name}`を使うには、ファイルの先頭に`import {name}`を書いてください"),
                    format!("Add `import {name}` at the top of the file to use the standard module `{name}`"),
                )
                .with_example(format!("import {name}"));
        } else if let Some((ja, en)) = suggest::foreign_name_hint(name) {
            d = d.with_hint(ja, en);
        } else if let Some(c) = suggest::closest(name, self.visible_names()) {
            d = d.with_hint(format!("`{c}`のことですか？"), format!("Did you mean `{c}`?")).with_example(c);
        }
        self.diags.push(d);
    }

    fn unknown_exception(&mut self, id: &Ident) {
        let n = &id.name;
        if !self.reported_undefined.insert(n.clone()) {
            return;
        }
        let list: Vec<&str> = self.std.exceptions.iter().map(String::as_str).collect();
        let mut d = self.e(
            "E_NAME_UNDEFINED",
            id.span,
            format!("例外型`{n}`はありません"),
            format!("There is no exception type `{n}`"),
        );
        d = if let Some((ja, en)) = suggest::foreign_name_hint(n) {
            d.with_hint(ja, en)
        } else if let Some(c) = suggest::closest(n, list.iter().copied()) {
            d.with_hint(format!("`{c}`のことですか？"), format!("Did you mean `{c}`?")).with_example(format!("except {c}:"))
        } else {
            let all = list.join(", ");
            d.with_hint(format!("使える例外型: {all}"), format!("Available exception types: {all}"))
        };
        self.diags.push(d);
    }

    /// Reports a forbidden redefinition; true when reported (now or earlier).
    fn forbidden_bind(&mut self, name: &str, span: Span, scope: &Option<String>) -> bool {
        let (ja, en) = if TYPE_NAMES.contains(&name) || FORBIDDEN_NAMES.contains(&name) {
            return false; // reported by the parser
        } else if self.std.builtins.contains_key(name) {
            ("組込み関数名", "built-in function name")
        } else if self.std.exceptions.contains(name) {
            ("例外型名", "exception type name")
        } else if matches!(self.imports.get(name), Some(Binding::Module(_))) {
            ("importしたモジュール名", "imported module name")
        } else {
            return false;
        };
        self.poisoned.insert(name.to_string());
        if self.reported_bind.insert((scope.clone(), name.to_string())) {
            let ex = rename_example(name);
            let d = self
                .e(
                    "E_FORBIDDEN_NAME",
                    span,
                    format!("{ja}`{name}`は再定義できません（変数・引数・関数の名前に使えません）"),
                    format!("The {en} `{name}` cannot be redefined (not usable as a variable, parameter or function name)"),
                )
                .with_hint(format!("`{ex}`のような別の名前にしてください"), format!("Use another name such as `{ex}`"))
                .with_example(ex);
            self.diags.push(d);
        }
        true
    }

    fn bind(&mut self, name: &str, span: Span, site: Site) {
        let scope = self.func.as_ref().map(|f| f.name.clone());
        let fn_local = self.func.as_ref().is_some_and(|f| !f.globals.contains(name));
        if fn_local
            && site == Site::Assign
            && let Some(f) = &self.func
            && !f.evident.contains(name)
            && self.is_module_var(name)
        {
            if self.reported_bind.insert((scope, format!("global {name}"))) {
                let fname = &f.name;
                let d = self
                    .e(
                        "E_GLOBAL_REQUIRED",
                        span,
                        format!("関数`{fname}`の中で、モジュール変数`{name}`と同じ名前へ`global`宣言なしに代入しています"),
                        format!("Function `{fname}` assigns to `{name}`, which is a module variable, without `global`"),
                    )
                    .with_hint(
                        format!("モジュール変数を書き換えるなら関数の先頭に`global {name}`を書き、関数内だけの変数なら別の名前にしてください"),
                        format!("Add `global {name}` at the top of the function to update the module variable, or rename the local variable"),
                    )
                    .with_example(format!("global {name}"));
                self.diags.push(d);
            }
            return;
        }
        if self.forbidden_bind(name, span, &scope) {
            return;
        }
        let module_level = !fn_local && !matches!(site, Site::Comp | Site::Param | Site::Def);
        if module_level
            && (self.funcs.contains_key(name) || matches!(self.imports.get(name), Some(Binding::Func(_))))
            && self.reported_bind.insert((None, name.to_string()))
        {
            let d = self
                .e(
                    "E_SYNTAX",
                    span,
                    format!("`{name}`は関数の名前です。同じ名前の変数は作れません"),
                    format!("`{name}` is the name of a function; a variable cannot have the same name"),
                )
                .with_hint("変数を別の名前にしてください", "Rename the variable");
            self.diags.push(d);
            self.poisoned.insert(name.to_string());
        }
    }

    // ----- statements --------------------------------------------------------

    fn stmts(&mut self, body: &[Stmt]) {
        for s in body {
            self.stmt(s);
        }
    }

    fn funcdef(&mut self, d: &FuncDef) {
        self.bind(&d.name.name, d.name.span, Site::Def);
        let mut globals = HashSet::new();
        collect_globals(&d.body, &mut globals);
        let mut bound = Vec::new();
        collect_bound(&d.body, &mut bound);
        let params: HashSet<String> = d.params.iter().map(|p| p.name.name.clone()).collect();
        let mut locals = params.clone();
        let mut evident = params.clone();
        for (n, site) in bound {
            if matches!(site, Site::For | Site::Except) {
                evident.insert(n.clone());
            }
            if !globals.contains(&n) {
                locals.insert(n);
            }
        }
        self.func = Some(FnScope {
            name: d.name.name.clone(),
            params,
            locals,
            globals,
            evident,
            ret: d.returns.as_ref().map(|t| (accept_of(t), type_text(t))),
        });
        for p in &d.params {
            self.bind(&p.name.name, p.name.span, Site::Param);
            if let (Some(ty), Some(default)) = (&p.ty, &p.default) {
                let info = self.expr(default);
                let n = &p.name.name;
                self.check_value(
                    "E_TYPE_MISMATCH",
                    info,
                    accept_of(ty),
                    &type_text(ty),
                    default.span,
                    &format!("引数`{n}`の既定値"),
                    &format!("the default of parameter `{n}`"),
                );
            } else if let Some(default) = &p.default {
                self.expr(default);
            }
        }
        let saved = std::mem::replace(&mut self.handler_depth, 0);
        self.stmts(&d.body);
        self.handler_depth = saved;
        self.func = None;
    }

    fn stmt(&mut self, s: &Stmt) {
        match &s.kind {
            StmtKind::Assign { targets, value } => {
                self.expr(value);
                for t in targets {
                    self.assign_target(t, Site::Assign);
                }
            }
            StmtKind::AugAssign { target, value, .. } => {
                self.expr(value);
                self.target(target, Site::Assign);
            }
            StmtKind::AnnAssign { name, ty, value } => {
                let Some(v) = value else { return };
                let info = self.expr(v);
                let n = &name.name;
                let ann = type_text(ty);
                let ok = self.check_value(
                    "E_TYPE_MISMATCH",
                    info,
                    accept_of(ty),
                    &ann,
                    v.span,
                    &format!("変数`{n}`"),
                    &format!("variable `{n}`"),
                );
                if ok
                    && info.mask == ALL
                    && let Some(f) = self.unannotated_user_call(v)
                {
                    let d = Diagnostic::warning(
                        "W_TYPE_UNKNOWN",
                        self.file,
                        v.span,
                        format!("関数`{f}`に戻り値の型注釈がないため、`{n}: {ann}`に合うかを実行前に確認できません（実行時に検査されます）"),
                        format!("Function `{f}` has no return annotation, so `{n}: {ann}` cannot be verified before running (checked at run time)"),
                    )
                    .with_hint(
                        format!("`def {f}(...) -> {ann}:`のように戻り値の型を書いてください"),
                        format!("Annotate the return type, e.g. `def {f}(...) -> {ann}:`"),
                    );
                    self.diags.push(d);
                }
                self.bind(n, name.span, Site::Assign);
            }
            StmtKind::Expr(e) => {
                self.expr(e);
            }
            StmtKind::Return(value) => {
                let info = value.as_ref().map(|v| self.expr(v));
                let Some((accept, ann, fname)) =
                    self.func.as_ref().and_then(|f| f.ret.as_ref().map(|(a, t)| (*a, t.clone(), f.name.clone())))
                else {
                    return;
                };
                match (value, info) {
                    (Some(v), Some(info)) => {
                        self.check_value(
                            "E_TYPE_MISMATCH",
                            info,
                            accept,
                            &ann,
                            v.span,
                            &format!("関数`{fname}`の戻り値"),
                            &format!("the return value of function `{fname}`"),
                        );
                    }
                    _ => {
                        if accept & NONE == 0 {
                            let d = self
                                .e(
                                    "E_TYPE_MISMATCH",
                                    s.span,
                                    format!("関数`{fname}`の戻り値の型は`{ann}`ですが、値のない`return`は`None`を返します"),
                                    format!("Function `{fname}` is annotated `-> {ann}` but a bare `return` returns `None`"),
                                )
                                .with_hint(
                                    format!("値を返すか、注釈を`{ann} | None`にしてください"),
                                    format!("Return a value, or annotate `{ann} | None`"),
                                );
                            self.diags.push(d);
                        }
                    }
                }
            }
            StmtKind::Raise(None) => {
                if self.handler_depth == 0 {
                    let d = self
                        .e(
                            "E_SYNTAX",
                            s.span,
                            "引数なしの`raise`は`except`ブロックの中でだけ使えます".to_string(),
                            "A bare `raise` is only allowed inside an `except` block".to_string(),
                        )
                        .with_hint(
                            "送出する例外を書いてください",
                            "Name the exception to raise",
                        )
                        .with_example("raise ValueError(\"message\")");
                    self.diags.push(d);
                }
            }
            StmtKind::Raise(Some(e)) => {
                if let ExprKind::Name(n) = &e.kind
                    && matches!(self.resolve(n), Res::Exception)
                {
                    return;
                }
                let info = self.expr(e);
                if info.mask != ALL {
                    let got = mask_name(info.mask);
                    let d = self
                        .e(
                            "E_TYPE_MISMATCH",
                            e.span,
                            format!("`raise`できるのは例外だけです（`{got}`の値は送出できません）"),
                            format!("Only exceptions can be raised (a `{got}` value cannot)"),
                        )
                        .with_hint("`raise ValueError(\"説明\")`のように例外型を使ってください", "Use an exception type, e.g. `raise ValueError(\"message\")`")
                        .with_example("raise ValueError(\"message\")");
                    self.diags.push(d);
                }
            }
            StmtKind::Assert { test, msg } => {
                self.expr(test);
                if let Some(m) = msg {
                    self.expr(m);
                }
            }
            StmtKind::Del { object, index } => {
                let o = self.expr(object);
                let i = self.expr(index);
                self.index_check(o, i, object.span, index.span);
            }
            StmtKind::Pass | StmtKind::Break | StmtKind::Continue => {}
            // Bound in `imports`; resolution was reported by the driver.
            StmtKind::Import(_) | StmtKind::FromImport { .. } => {}
            StmtKind::Global(names) => {
                for id in names {
                    if self.func.as_ref().is_some_and(|f| f.params.contains(&id.name)) {
                        let n = &id.name;
                        let d = self
                            .e(
                                "E_SYNTAX",
                                id.span,
                                format!("`{n}`はこの関数の引数です。`global`にはできません"),
                                format!("`{n}` is a parameter of this function; it cannot be declared `global`"),
                            )
                            .with_hint("引数かモジュール変数のどちらかを別の名前にしてください", "Rename the parameter or the module variable");
                        self.diags.push(d);
                    }
                }
            }
            StmtKind::If { branches, orelse } => {
                for (test, body) in branches {
                    self.expr(test);
                    self.stmts(body);
                }
                if let Some(b) = orelse {
                    self.stmts(b);
                }
            }
            StmtKind::While { test, body } => {
                self.expr(test);
                self.stmts(body);
            }
            StmtKind::For { target, iter, body } => {
                let it = self.expr(iter);
                self.iterable_check(it, iter.span);
                self.assign_target(target, Site::For);
                self.stmts(body);
            }
            StmtKind::Try { body, handlers, orelse, finalbody } => {
                self.stmts(body);
                for h in handlers {
                    for t in &h.types {
                        if !self.std.exceptions.contains(&t.name) {
                            self.unknown_exception(t);
                        }
                    }
                    if let Some(n) = &h.name {
                        self.bind(&n.name, n.span, Site::Except);
                    }
                    self.handler_depth += 1;
                    self.stmts(&h.body);
                    self.handler_depth -= 1;
                }
                for b in [orelse, finalbody].into_iter().flatten() {
                    self.stmts(b);
                }
            }
            // Nested `def` is a parse error; nothing to do if it ever appears.
            StmtKind::FuncDef(_) => {}
        }
    }

    fn assign_target(&mut self, t: &AssignTarget, site: Site) {
        match t {
            AssignTarget::Single(t) => self.target(t, site),
            AssignTarget::Unpack(ts, _) => {
                for t in ts {
                    self.target(t, site);
                }
            }
        }
    }

    fn target(&mut self, t: &Target, site: Site) {
        match &t.kind {
            TargetKind::Name(n) => self.bind(n, t.span, site),
            TargetKind::Index { object, index } => {
                let o = self.expr(object);
                let i = self.expr(index);
                self.index_check(o, i, object.span, index.span);
            }
        }
    }

    fn unannotated_user_call(&self, v: &Expr) -> Option<String> {
        let ExprKind::Call { func, .. } = &v.kind else { return None };
        let sig = match &func.kind {
            ExprKind::Name(n) => match self.resolve(n) {
                Res::Func(sig) => sig,
                _ => return None,
            },
            ExprKind::Attribute { object, name } => {
                let ExprKind::Name(m) = &object.kind else { return None };
                let Res::Module(ModRef::Local(lm)) = self.resolve(m) else { return None };
                match self.tables.get(&lm)?.exports.get(&name.name)? {
                    Export::Func(sig) => sig.clone(),
                    Export::Var => return None,
                }
            }
            _ => return None,
        };
        (sig.user && !sig.returns_annotated).then(|| sig.name.clone())
    }

    // ----- type helpers ------------------------------------------------------

    /// Reports when `info` can never be a value accepted by `accept`.
    #[allow(clippy::too_many_arguments)]
    fn check_value(&mut self, code: &str, info: Info, accept: u8, ann: &str, span: Span, what_ja: &str, what_en: &str) -> bool {
        if info.mask & accept != 0 {
            return true;
        }
        let got = mask_name(info.mask);
        let mut d = self.e(
            code,
            span,
            format!("{what_ja}の型は`{ann}`ですが、`{got}`の値が指定されています"),
            format!("The type of {what_en} is `{ann}` but a `{got}` value is given"),
        );
        if info.mask == NONE {
            d = d.with_hint(
                format!("`None`を許すなら型を`{ann} | None`にしてください"),
                format!("To allow `None`, make the type `{ann} | None`"),
            );
        } else if info.mask == BOOL && accept & NUM != 0 {
            d = d.with_hint(
                "boolは数値ではありません。`int(True)`のように変換するか、数値を書いてください",
                "bool is not a number. Convert with `int(True)` or write a number",
            );
        } else if info.mask == STR && accept & INT != 0 {
            d = d.with_hint("文字列を数値にするには`int(...)` / `float(...)`を使ってください", "Use `int(...)` / `float(...)` to convert a string to a number");
        } else if accept == STR {
            d = d.with_hint("`str(...)`で文字列に変換してください", "Convert with `str(...)`");
        } else if info.mask == FLOAT && accept == INT {
            d = d.with_hint("`int(...)`（切り捨て）か`round(...)`で整数にしてください", "Make it an integer with `int(...)` (truncates) or `round(...)`");
        }
        self.diags.push(d);
        false
    }

    fn mismatch(&mut self, span: Span, ja: String, en: String, hint: Option<(&str, &str)>) {
        let mut d = self.e("E_TYPE_MISMATCH", span, ja, en);
        if let Some((hja, hen)) = hint {
            d = d.with_hint(hja, hen);
        }
        self.diags.push(d);
    }

    fn iterable_check(&mut self, it: Info, span: Span) {
        if it.mask & (STR | LIST | DICT) == 0 {
            let got = mask_name(it.mask);
            self.mismatch(
                span,
                format!("`{got}`の値は繰り返せません（繰り返せるのはlist・str・dict）"),
                format!("A `{got}` value is not iterable (only list, str and dict are)"),
                (it.mask == INT).then_some(("回数で繰り返すなら`range(n)`を使ってください", "Use `range(n)` to repeat n times")),
            );
        }
    }

    fn index_check(&mut self, o: Info, i: Info, object_span: Span, index_span: Span) -> Info {
        if o.mask & (STR | LIST | DICT) == 0 {
            let got = mask_name(o.mask);
            self.mismatch(
                object_span,
                format!("`{got}`の値に添字は使えません（使えるのはlist・str・dict）"),
                format!("A `{got}` value cannot be subscripted (only list, str and dict can)"),
                None,
            );
            return UNKNOWN;
        }
        if o.mask == DICT && i.mask & STR == 0 {
            let got = mask_name(i.mask);
            self.mismatch(
                index_span,
                format!("dictのキーはstrだけです（`{got}`は使えません）"),
                format!("dict keys must be str (not `{got}`)"),
                Some(("`str(...)`でキーを文字列にしてください", "Convert the key with `str(...)`")),
            );
        } else if o.mask & DICT == 0 && i.mask & INT == 0 {
            let got = mask_name(i.mask);
            self.mismatch(
                index_span,
                format!("list・strの添字はintだけです（`{got}`は使えません）"),
                format!("list and str indices must be int (not `{got}`)"),
                None,
            );
        }
        if o.mask == STR { of(STR) } else { UNKNOWN }
    }

    // ----- expressions -------------------------------------------------------

    fn expr(&mut self, e: &Expr) -> Info {
        match &e.kind {
            ExprKind::Name(n) => self.name_value(n, e.span),
            ExprKind::Int(v) => Info { mask: INT, konst: Some(*v), tainted: false },
            ExprKind::Float(_) => of(FLOAT),
            ExprKind::Str(_) => of(STR),
            ExprKind::Bool(_) => of(BOOL),
            ExprKind::None => of(NONE),
            ExprKind::FStr(parts) => {
                for p in parts {
                    if let FStrPart::Expr { expr, .. } = p {
                        self.expr(expr);
                    }
                }
                of(STR)
            }
            ExprKind::List(items) => {
                for i in items {
                    self.expr(i);
                }
                of(LIST)
            }
            ExprKind::Dict(items) => {
                for (k, v) in items {
                    let ki = self.expr(k);
                    if ki.mask & STR == 0 {
                        let got = mask_name(ki.mask);
                        self.mismatch(
                            k.span,
                            format!("dictのキーはstrだけです（`{got}`は使えません）"),
                            format!("dict keys must be str (not `{got}`)"),
                            Some(("キーを`\"1\"`のように文字列で書いてください", "Write the key as a string such as `\"1\"`")),
                        );
                    }
                    self.expr(v);
                }
                of(DICT)
            }
            ExprKind::ListComp { elt, target, iter, cond } => {
                let it = self.expr(iter);
                self.iterable_check(it, iter.span);
                let mut names = Vec::new();
                target_names(target, Site::Comp, &mut names);
                self.comp.push(names.into_iter().map(|(n, _)| n).collect());
                self.assign_target(target, Site::Comp);
                self.expr(elt);
                if let Some(c) = cond {
                    self.expr(c);
                }
                self.comp.pop();
                of(LIST)
            }
            ExprKind::Unary { op, operand } => {
                let o = self.expr(operand);
                if o.tainted {
                    return TAINTED;
                }
                match op {
                    UnaryOp::Not => of(BOOL),
                    UnaryOp::Neg | UnaryOp::Pos => {
                        if o.mask & NUM == 0 {
                            let got = mask_name(o.mask);
                            let sign = if *op == UnaryOp::Neg { "-" } else { "+" };
                            self.mismatch(
                                e.span,
                                format!("`{got}`の値に単項`{sign}`は使えません（数値だけ）"),
                                format!("Unary `{sign}` cannot be applied to a `{got}` value (numbers only)"),
                                (o.mask == BOOL).then_some(("boolは数値ではありません。`int(True)`のように変換してください", "bool is not a number; convert with `int(True)`")),
                            );
                            return TAINTED;
                        }
                        let konst = match (op, o.konst) {
                            (UnaryOp::Neg, Some(v)) => match v.checked_neg() {
                                Some(x) => Some(x),
                                None => {
                                    self.const_overflow(e.span);
                                    return TAINTED;
                                }
                            },
                            (_, k) => k,
                        };
                        Info { mask: o.mask & NUM, konst, tainted: false }
                    }
                }
            }
            ExprKind::Binary { op, left, right } => {
                let l = self.expr(left);
                let r = self.expr(right);
                if l.tainted || r.tainted {
                    return TAINTED;
                }
                let mask = binary(*op, l.mask, r.mask);
                if mask == 0 {
                    let (lt, rt, sym) = (mask_name(l.mask), mask_name(r.mask), op_text(*op));
                    let hint = if l.mask == BOOL || r.mask == BOOL {
                        Some(("boolは数値ではありません。`int(True)`のように変換してください", "bool is not a number; convert with `int(True)`"))
                    } else if l.mask == STR || r.mask == STR {
                        Some(("文字列とつなぐなら`str(...)`で変換するか、f-string（`f\"{x}\"`）を使ってください", "To build text, convert with `str(...)` or use an f-string (`f\"{x}\"`)"))
                    } else if l.mask == NONE || r.mask == NONE {
                        Some(("`None`は演算できません。先に`is None`で確かめてください", "`None` cannot be used in arithmetic; test with `is None` first"))
                    } else {
                        None
                    };
                    self.mismatch(
                        e.span,
                        format!("`{lt}`と`{rt}`は`{sym}`で演算できません"),
                        format!("`{sym}` cannot be applied to `{lt}` and `{rt}`"),
                        hint,
                    );
                    return TAINTED;
                }
                let konst = match (l.konst, r.konst) {
                    (Some(a), Some(b)) => match fold(*op, a, b) {
                        Fold::Value(v) => Some(v),
                        Fold::Overflow => {
                            self.const_overflow(e.span);
                            return TAINTED;
                        }
                        Fold::NotConst => None,
                    },
                    _ => None,
                };
                Info { mask: if konst.is_some() { INT } else { mask }, konst, tainted: false }
            }
            ExprKind::BoolOp { left, right, .. } => {
                let l = self.expr(left);
                let r = self.expr(right);
                of(l.mask | r.mask)
            }
            ExprKind::Compare { left, ops, comparators } => {
                let mut prev = self.expr(left);
                let mut prev_span = left.span;
                for (op, c) in ops.iter().zip(comparators) {
                    let cur = self.expr(c);
                    match op {
                        CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge if !prev.tainted && !cur.tainted && !orderable(prev.mask, cur.mask) => {
                            let (lt, rt) = (mask_name(prev.mask), mask_name(cur.mask));
                            self.mismatch(
                                prev_span.to(c.span),
                                format!("`{lt}`と`{rt}`は大小比較できません（数値同士・str同士・list同士だけ）"),
                                format!("`{lt}` and `{rt}` cannot be ordered (only numbers, str with str, list with list)"),
                                (prev.mask == BOOL || cur.mask == BOOL)
                                    .then_some(("boolは数値ではありません。`int(True)`のように変換してください", "bool is not a number; convert with `int(True)`")),
                            );
                        }
                        CmpOp::In | CmpOp::NotIn if cur.mask & (STR | LIST | DICT) == 0 => {
                            let rt = mask_name(cur.mask);
                            self.mismatch(
                                c.span,
                                format!("`in`の右辺に`{rt}`は使えません（list・str・dictだけ）"),
                                format!("The right side of `in` cannot be `{rt}` (only list, str or dict)"),
                                None,
                            );
                        }
                        _ => {}
                    }
                    prev = cur;
                    prev_span = c.span;
                }
                of(BOOL)
            }
            ExprKind::IfExp { test, body, orelse } => {
                self.expr(test);
                let a = self.expr(body);
                let b = self.expr(orelse);
                of(a.mask | b.mask)
            }
            ExprKind::Call { func, args, keywords } => self.call(e, func, args, keywords),
            ExprKind::Index { object, index } => {
                let o = self.expr(object);
                let i = self.expr(index);
                self.index_check(o, i, object.span, index.span)
            }
            ExprKind::Slice { object, lower, upper, step } => {
                let o = self.expr(object);
                for x in [lower, upper, step].into_iter().flatten() {
                    let i = self.expr(x);
                    if i.mask & (INT | NONE) == 0 {
                        let got = mask_name(i.mask);
                        self.mismatch(
                            x.span,
                            format!("スライスの位置はintだけです（`{got}`は使えません）"),
                            format!("Slice positions must be int (not `{got}`)"),
                            None,
                        );
                    }
                }
                if o.mask & (STR | LIST) == 0 {
                    let got = mask_name(o.mask);
                    self.mismatch(
                        object.span,
                        format!("`{got}`の値はスライスできません（list・strだけ）"),
                        format!("A `{got}` value cannot be sliced (only list and str can)"),
                        None,
                    );
                    return UNKNOWN;
                }
                of(o.mask & (STR | LIST))
            }
            ExprKind::Attribute { object, name } => self.attr_value(object, name),
        }
    }

    fn const_overflow(&mut self, span: Span) {
        let d = self
            .e(
                "E_CONST_OVERFLOW",
                span,
                "定数式の結果がintの範囲（符号付き64bit）を超えます".to_string(),
                "The constant expression exceeds the int range (signed 64-bit)".to_string(),
            )
            .with_hint(
                "intは-9223372036854775808〜9223372036854775807です。大きな値が必要ならfloat（例: `2.0 ** 63`）を使ってください",
                "int ranges from -9223372036854775808 to 9223372036854775807. Use float (e.g. `2.0 ** 63`) for larger values",
            );
        self.diags.push(d);
    }

    fn function_value(&mut self, span: Span, ja: String, en: String, hint: (String, String)) {
        let d = self.e("E_FUNCTION_VALUE", span, ja, en).with_hint(hint.0, hint.1);
        self.diags.push(d);
    }

    fn name_value(&mut self, n: &str, span: Span) -> Info {
        match self.resolve(n) {
            Res::Local | Res::Unknown | Res::Module(ModRef::Broken) => UNKNOWN,
            Res::Var(m) => of(m),
            Res::Func(_) | Res::Builtin(_) => {
                let hint = if TYPE_NAMES.contains(&n) {
                    (
                        format!("型で分けるなら`isinstance(x, {n})`、変換するなら`{n}(x)`と書いてください"),
                        format!("Write `isinstance(x, {n})` to test the type or `{n}(x)` to convert"),
                    )
                } else {
                    (
                        format!("呼び出すなら`{n}(...)`と書いてください。関数を渡す代わりに、`if`で分けて直接呼び出します（並べ替えは`sorted(items, by=\"key\")`）"),
                        format!("Write `{n}(...)` to call it. Instead of passing a function, branch with `if` and call directly (sorting: `sorted(items, by=\"key\")`)"),
                    )
                };
                self.function_value(
                    span,
                    format!("関数`{n}`は値として使えません（代入・引数渡し・return・格納・比較はできません）"),
                    format!("Function `{n}` cannot be used as a value (it cannot be assigned, passed, returned, stored or compared)"),
                    hint,
                );
                UNKNOWN
            }
            Res::Exception => {
                self.function_value(
                    span,
                    format!("例外型`{n}`は値として使えません"),
                    format!("Exception type `{n}` cannot be used as a value"),
                    (
                        format!("`raise {n}(\"説明\")`または`except {n} as e:`の形で使ってください"),
                        format!("Use it as `raise {n}(\"message\")` or `except {n} as e:`"),
                    ),
                );
                UNKNOWN
            }
            Res::Module(_) => {
                self.function_value(
                    span,
                    format!("モジュール`{n}`は値として使えません"),
                    format!("Module `{n}` cannot be used as a value"),
                    (
                        format!("`{n}.関数名(...)`または`{n}.変数名`の形で使ってください"),
                        format!("Use it as `{n}.function(...)` or `{n}.NAME`"),
                    ),
                );
                UNKNOWN
            }
            Res::Undefined => {
                self.undefined(n, span);
                UNKNOWN
            }
        }
    }

    /// `object.name` without a call.
    fn attr_value(&mut self, object: &Expr, name: &Ident) -> Info {
        let n = &name.name;
        if let ExprKind::Name(m) = &object.kind {
            match self.resolve(m) {
                Res::Module(ModRef::Std(sm)) => {
                    let std = self.std;
                    let Some(module) = std.modules.get(&sm) else { return UNKNOWN };
                    if let Some(mask) = module.constants.get(n) {
                        return of(*mask);
                    }
                    if module.functions.contains_key(n) {
                        self.function_value(
                            object.span.to(name.span),
                            format!("関数`{sm}.{n}`は値として使えません"),
                            format!("Function `{sm}.{n}` cannot be used as a value"),
                            (format!("呼び出すなら`{m}.{n}(...)`と書いてください"), format!("Write `{m}.{n}(...)` to call it")),
                        );
                    } else {
                        self.std_member_undefined(&sm, name);
                    }
                    return UNKNOWN;
                }
                Res::Module(ModRef::Local(lm)) => {
                    let tables = self.tables;
                    let Some(table) = tables.get(&lm) else { return UNKNOWN };
                    match table.exports.get(n) {
                        Some(Export::Var) => {}
                        Some(Export::Func(_)) => self.function_value(
                            object.span.to(name.span),
                            format!("関数`{m}.{n}`は値として使えません"),
                            format!("Function `{m}.{n}` cannot be used as a value"),
                            (format!("呼び出すなら`{m}.{n}(...)`と書いてください"), format!("Write `{m}.{n}(...)` to call it")),
                        ),
                        None => self.local_member_undefined(&lm, table, name),
                    }
                    return UNKNOWN;
                }
                Res::Module(ModRef::Broken) | Res::Unknown => return UNKNOWN,
                Res::Undefined => {
                    self.undefined(m, object.span);
                    return UNKNOWN;
                }
                _ => {}
            }
        }
        let recv = self.expr(object);
        if self.std.exception_attrs.contains(n) && recv.mask == ALL {
            return UNKNOWN;
        }
        if self.std.is_method_name(n) {
            self.function_value(
                object.span.to(name.span),
                format!("メソッド`{n}`は値として使えません（呼び出しの`()`がありません）"),
                format!("Method `{n}` cannot be used as a value (the call parentheses are missing)"),
                (format!("`.{n}(...)`のように呼び出してください"), format!("Call it: `.{n}(...)`")),
            );
        } else if recv.mask != ALL {
            let got = mask_name(recv.mask);
            let d = self
                .e(
                    "E_NAME_UNDEFINED",
                    name.span,
                    format!("`{got}`の値に属性`{n}`はありません"),
                    format!("A `{got}` value has no attribute `{n}`"),
                )
                .with_hint(
                    "属性を読めるのはモジュール（`math.pi`）と例外値（`e.code` `e.message`）だけです。dictの値は`d[\"key\"]`、長さは`len(x)`で取ります",
                    "Only modules (`math.pi`) and exception values (`e.code`, `e.message`) have attributes. Use `d[\"key\"]` for dict values and `len(x)` for lengths",
                );
            self.diags.push(d);
        }
        UNKNOWN
    }

    // ----- calls -------------------------------------------------------------

    fn visit_args(&mut self, args: &[Expr], kws: &[Keyword]) {
        for a in args {
            self.expr(a);
        }
        for k in kws {
            self.expr(&k.value);
        }
    }

    fn call(&mut self, call: &Expr, func: &Expr, args: &[Expr], kws: &[Keyword]) -> Info {
        match &func.kind {
            ExprKind::Name(n) => {
                match self.resolve(n) {
                    Res::Func(sig) => return self.call_sig(&sig, call, args, kws),
                    Res::Builtin(sig) => {
                        if n == "isinstance" {
                            return self.call_isinstance(call, args, kws);
                        }
                        return self.call_sig(&sig, call, args, kws);
                    }
                    Res::Exception => return self.call_exception(n, args, kws),
                    Res::Local | Res::Var(_) => {
                        if !self.poisoned.contains(n) {
                            self.function_value(
                                func.span,
                                format!("`{n}`は変数です。変数は呼び出せません（関数は値として変数に入れられません）"),
                                format!("`{n}` is a variable; variables cannot be called (functions cannot be stored in variables)"),
                                (
                                    "`def`で定義した関数名・組込み関数名を直接書いて呼び出してください".to_string(),
                                    "Call a function defined with `def`, or a built-in, directly by its name".to_string(),
                                ),
                            );
                        }
                    }
                    Res::Module(ModRef::Std(_) | ModRef::Local(_)) => {
                        self.function_value(
                            func.span,
                            format!("モジュール`{n}`は呼び出せません"),
                            format!("Module `{n}` cannot be called"),
                            (format!("`{n}.関数名(...)`の形で呼び出してください"), format!("Call a function of it: `{n}.function(...)`")),
                        );
                    }
                    Res::Unknown | Res::Module(ModRef::Broken) => {}
                    Res::Undefined => self.undefined(n, func.span),
                }
                self.visit_args(args, kws);
                UNKNOWN
            }
            ExprKind::Attribute { object, name } => {
                if let ExprKind::Name(m) = &object.kind {
                    if RESERVED_NAMESPACES.contains(&m.as_str()) {
                        // Checked against the API catalog elsewhere.
                        self.visit_args(args, kws);
                        return UNKNOWN;
                    }
                    match self.resolve(m) {
                        Res::Module(mr) => return self.call_module(&mr, m, object.span, name, call, args, kws),
                        Res::Undefined => {
                            self.undefined(m, object.span);
                            self.visit_args(args, kws);
                            return UNKNOWN;
                        }
                        Res::Unknown => {
                            self.visit_args(args, kws);
                            return UNKNOWN;
                        }
                        _ => {}
                    }
                }
                self.call_method(call, object, name, args, kws)
            }
            _ => {
                self.function_value(
                    func.span,
                    "式の結果は呼び出せません。呼び出せるのは関数名・`モジュール.関数`・値のメソッド・`NAMESPACE.NAME`・例外型だけです".to_string(),
                    "The result of an expression cannot be called. Only function names, `module.function`, methods of values, `NAMESPACE.NAME` and exception types are callable".to_string(),
                    (
                        "関数を返したりlistに入れたりはできません。`if`で分けて、関数名で直接呼び出してください".to_string(),
                        "Functions cannot be returned or stored in lists. Branch with `if` and call functions directly by name".to_string(),
                    ),
                );
                self.expr(func);
                self.visit_args(args, kws);
                UNKNOWN
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn call_module(&mut self, mr: &ModRef, m: &str, m_span: Span, name: &Ident, call: &Expr, args: &[Expr], kws: &[Keyword]) -> Info {
        let n = &name.name;
        match mr {
            ModRef::Std(sm) => {
                let std = self.std;
                if let Some(module) = std.modules.get(sm) {
                    if let Some(sig) = module.functions.get(n) {
                        return self.call_sig(sig, call, args, kws);
                    }
                    if module.constants.contains_key(n) {
                        self.function_value(
                            m_span.to(name.span),
                            format!("`{sm}.{n}`は定数です。呼び出せません"),
                            format!("`{sm}.{n}` is a constant; it cannot be called"),
                            (format!("`{m}.{n}`と書いて値を使ってください"), format!("Write `{m}.{n}` to use the value")),
                        );
                    } else {
                        self.std_member_undefined(sm, name);
                    }
                }
            }
            ModRef::Local(lm) => {
                let tables = self.tables;
                if let Some(table) = tables.get(lm) {
                    match table.exports.get(n) {
                        Some(Export::Func(sig)) => return self.call_sig(sig, call, args, kws),
                        Some(Export::Var) => self.function_value(
                            m_span.to(name.span),
                            format!("`{m}.{n}`は変数です。変数は呼び出せません"),
                            format!("`{m}.{n}` is a variable; variables cannot be called"),
                            (
                                "`def`で定義した関数だけを呼び出せます".to_string(),
                                "Only functions defined with `def` can be called".to_string(),
                            ),
                        ),
                        None => self.local_member_undefined(lm, table, name),
                    }
                }
            }
            ModRef::Broken => {}
        }
        self.visit_args(args, kws);
        UNKNOWN
    }

    fn call_method(&mut self, call: &Expr, object: &Expr, name: &Ident, args: &[Expr], kws: &[Keyword]) -> Info {
        let recv = self.expr(object);
        let n = &name.name;
        let std = self.std;
        let candidates: Vec<&Rc<Sig>> =
            std.methods.iter().filter(|(kind, _, _)| recv.mask & kind != 0).filter_map(|(_, _, t)| t.get(n)).collect();
        if candidates.is_empty() {
            let typed = recv.mask != ALL;
            let pool: Vec<&str> = std
                .methods
                .iter()
                .filter(|(kind, _, _)| recv.mask & kind != 0)
                .flat_map(|(_, _, t)| t.keys().map(String::as_str))
                .collect();
            let (ja, en) = if typed {
                let got = mask_name(recv.mask);
                (format!("`{got}`の値にメソッド`{n}`はありません"), format!("A `{got}` value has no method `{n}`"))
            } else {
                (
                    format!("メソッド`{n}`はstr・list・dictのどれにもありません"),
                    format!("None of str, list and dict has a method `{n}`"),
                )
            };
            let mut d = self.e("E_NAME_UNDEFINED", name.span, ja, en);
            if let Some(c) = suggest::closest(n, pool.iter().copied()) {
                d = d.with_hint(format!("`{c}`のことですか？"), format!("Did you mean `{c}`?")).with_example(format!(".{c}(...)"));
            } else if typed && !pool.is_empty() {
                let list = pool.join(", ");
                d = d.with_hint(format!("使えるメソッド: {list}"), format!("Available methods: {list}"));
            } else {
                d = d.with_hint(
                    "メソッドは`api/stdlib.json`のstr・list・dictの一覧にあるものだけです。関数は`def`で定義して`f(x)`の形で呼び出します",
                    "Only the str, list and dict methods listed in `api/stdlib.json` exist. Define functions with `def` and call them as `f(x)`",
                );
            }
            self.diags.push(d);
            self.visit_args(args, kws);
            return UNKNOWN;
        }
        if candidates.len() == 1 {
            return self.call_sig(candidates[0], call, args, kws);
        }
        if n == "sort"
            && let Some(k) = kws.iter().find(|k| k.name.name == "key")
        {
            self.key_unsupported(k);
        }
        self.visit_args(args, kws);
        of(candidates.iter().fold(0, |m, s| m | s.returns))
    }

    fn key_unsupported(&mut self, k: &Keyword) {
        let d = self
            .e(
                "E_UNSUPPORTED_SYNTAX",
                k.name.span,
                "`key=`は使えません（関数は値として渡せません）".to_string(),
                "`key=` is not supported (functions cannot be passed as values)".to_string(),
            )
            .with_hint(
                "並べ替えのキーは`by=`で指定します。dictのlistは`by=\"項目名\"`、listのlistは`by=位置`です",
                "Give the sort key with `by=`: `by=\"field\"` for a list of dicts, `by=index` for a list of lists",
            )
            .with_example("sorted(items, by=\"name\")");
        self.diags.push(d);
    }

    fn arg_binding(&mut self, span: Span, ja: String, en: String, sig: &Sig) {
        let usage = sig.usage();
        let d = self
            .e("E_ARG_BINDING", span, ja, en)
            .with_hint(format!("呼び出し方: `{usage}`"), format!("Usage: `{usage}`"));
        self.diags.push(d);
    }

    fn call_sig(&mut self, sig: &Sig, call: &Expr, args: &[Expr], kws: &[Keyword]) -> Info {
        let ret = of(sig.returns);
        let fname = &sig.name;
        if !sig.user
            && matches!(fname.as_str(), "sorted" | "min" | "max" | "list.sort")
            && let Some(k) = kws.iter().find(|k| k.name.name == "key")
        {
            self.key_unsupported(k);
            for a in args {
                self.expr(a);
            }
            for k in kws.iter().filter(|k| k.name.name != "key") {
                self.expr(&k.value);
            }
            return ret;
        }
        let arg_infos: Vec<Info> = args.iter().map(|a| self.expr(a)).collect();
        let kw_infos: Vec<Info> = kws.iter().map(|k| self.expr(&k.value)).collect();

        let positional: Vec<usize> = sig.params.iter().enumerate().filter(|(_, p)| !p.kw_only).map(|(i, _)| i).collect();
        let mut bound: Vec<Option<(Span, Info)>> = vec![None; sig.params.len()];
        if sig.variadic.is_none() {
            if args.len() > positional.len() {
                let (max, got) = (positional.len(), args.len());
                let kw_only: Vec<String> = sig.params.iter().filter(|p| p.kw_only).map(|p| format!("`{}=`", p.name)).collect();
                let (mut ja, mut en) = (
                    format!("`{fname}`の位置引数は最大{max}個ですが、{got}個指定されています"),
                    format!("`{fname}` takes at most {max} positional argument(s) but {got} were given"),
                );
                if !kw_only.is_empty() {
                    let list = kw_only.join(" ");
                    ja.push_str(&format!("（{list}は名前付きで指定します）"));
                    en.push_str(&format!(" ({list} must be passed by keyword)"));
                }
                self.arg_binding(args[max].span, ja, en, sig);
                return ret;
            }
            for (i, info) in arg_infos.iter().enumerate() {
                bound[positional[i]] = Some((args[i].span, *info));
            }
        }
        let mut seen: HashSet<&str> = HashSet::new();
        for (k, info) in kws.iter().zip(kw_infos) {
            let kn = k.name.name.as_str();
            let index = sig.params.iter().position(|p| p.name == kn);
            if !seen.insert(kn) || index.is_some_and(|i| bound[i].is_some()) {
                self.arg_binding(
                    k.name.span,
                    format!("`{fname}`の引数`{kn}`が二重に指定されています"),
                    format!("Argument `{kn}` of `{fname}` is given more than once"),
                    sig,
                );
                return ret;
            }
            match index {
                Some(i) => bound[i] = Some((k.value.span, info)),
                None if sig.any_keywords => {}
                None => {
                    let (mut ja, mut en) = (
                        format!("`{fname}`に`{kn}`という引数はありません"),
                        format!("`{fname}` has no parameter `{kn}`"),
                    );
                    if let Some(c) = suggest::closest(kn, sig.params.iter().map(|p| p.name.as_str())) {
                        ja.push_str(&format!("（`{c}`のことですか？）"));
                        en.push_str(&format!(" (did you mean `{c}`?)"));
                    }
                    self.arg_binding(k.name.span, ja, en, sig);
                    return ret;
                }
            }
        }
        let missing: Vec<String> =
            sig.params.iter().zip(&bound).filter(|(p, b)| p.required && b.is_none()).map(|(p, _)| format!("`{}`", p.name)).collect();
        if !missing.is_empty() {
            let list = missing.join(" ");
            self.arg_binding(
                call.span,
                format!("`{fname}`の必須引数{list}が指定されていません"),
                format!("Required argument(s) {list} of `{fname}` are missing"),
                sig,
            );
            return ret;
        }
        let code = if sig.user { "E_TYPE_MISMATCH" } else { "E_ARG_TYPE" };
        for (p, b) in sig.params.iter().zip(&bound) {
            if let Some((span, info)) = b {
                let pn = &p.name;
                self.check_value(
                    code,
                    *info,
                    p.accept,
                    &p.ty_text,
                    *span,
                    &format!("`{fname}`の引数`{pn}`"),
                    &format!("parameter `{pn}` of `{fname}`"),
                );
            }
        }
        ret
    }

    fn call_isinstance(&mut self, call: &Expr, args: &[Expr], kws: &[Keyword]) -> Info {
        if args.len() != 2 || !kws.is_empty() {
            let d = self
                .e(
                    "E_ARG_BINDING",
                    call.span,
                    "`isinstance`は位置引数2個（値、型名）で呼び出します".to_string(),
                    "`isinstance` takes exactly two positional arguments (value, type name)".to_string(),
                )
                .with_hint("呼び出し方: `isinstance(x, int)`または`isinstance(x, [int, float])`", "Usage: `isinstance(x, int)` or `isinstance(x, [int, float])`")
                .with_example("isinstance(x, [int, float])");
            self.diags.push(d);
            if let Some(a) = args.first() {
                self.expr(a);
            }
            return of(BOOL);
        }
        self.expr(&args[0]);
        let is_type = |e: &Expr| match &e.kind {
            ExprKind::Name(n) => TYPE_NAMES.contains(&n.as_str()),
            ExprKind::None => true,
            _ => false,
        };
        let bad = match &args[1].kind {
            ExprKind::List(items) if !items.is_empty() => items.iter().find(|i| !is_type(i)).map(|i| i.span),
            _ if is_type(&args[1]) => None,
            _ => Some(args[1].span),
        };
        if let Some(span) = bad {
            let d = self
                .e(
                    "E_ARG_TYPE",
                    span,
                    "`isinstance`の2番目の引数は、型名（int float str bool list dict None）か、型名を並べたリストリテラルで書きます".to_string(),
                    "The second argument of `isinstance` must be a type name (int float str bool list dict None) or a list literal of type names".to_string(),
                )
                .with_hint(
                    "例外の種類は`except 型名:`で分けます。型名を変数に入れて渡すことはできません",
                    "Distinguish exception types with `except Type:`. Type names cannot be passed through variables",
                )
                .with_example("isinstance(x, [int, float])");
            self.diags.push(d);
        }
        of(BOOL)
    }

    fn call_exception(&mut self, n: &str, args: &[Expr], kws: &[Keyword]) -> Info {
        let infos: Vec<Info> = args.iter().map(|a| self.expr(a)).collect();
        for k in kws {
            self.expr(&k.value);
        }
        let extra = kws.first().map(|k| k.name.span).or_else(|| args.get(1).map(|a| a.span));
        if let Some(span) = extra {
            let d = self
                .e(
                    "E_ARG_BINDING",
                    span,
                    format!("例外`{n}`に渡せる引数は、メッセージ（str）1個までです"),
                    format!("Exception `{n}` takes at most one argument, the message (str)"),
                )
                .with_hint("複数の情報はf-stringで1つのメッセージにまとめてください", "Combine several pieces of information into one message with an f-string")
                .with_example(format!("raise {n}(f\"{{name}}: {{reason}}\")"));
            self.diags.push(d);
        } else if let Some(info) = infos.first()
            && info.mask & STR == 0
        {
            let got = mask_name(info.mask);
            self.mismatch(
                args[0].span,
                format!("例外`{n}`のメッセージはstrですが、`{got}`の値が指定されています"),
                format!("The message of exception `{n}` must be str but a `{got}` value is given"),
                Some(("`str(...)`かf-stringで文字列にしてください", "Make it a string with `str(...)` or an f-string")),
            );
        }
        UNKNOWN
    }
}
