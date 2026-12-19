//! Carat static analyzer (`docs/GRAMMAR_EBNF.md` §6 items 2, 3 and 6, plus
//! call binding for user functions, built-ins and standard modules).
//!
//! Runs in `carat check` and before `carat run`. It resolves imports, builds
//! module and function scopes and reports what is certain to be wrong:
//! unknown or forbidden imports, import cycles, undefined names, functions
//! used as values, forbidden redefinitions, missing `global`, bad call
//! bindings, evident type mismatches and constant int overflow.
//!
//! Not checked here: `NAMESPACE.NAME(...)` calls (API catalog, capabilities,
//! manifest) — those expressions are accepted with unknown type.
//!
//! Passing these checks grants nothing: the runtime re-checks every side
//! effect, and this is not a sandbox.

mod check;
mod contract;
mod suggest;
mod types;

use std::collections::{BTreeMap, HashMap, HashSet};

use carat_core::ast::{Module, StmtKind};
use carat_core::program::{ModuleUnit, Program};
use carat_core::{Diagnostic, Span, parse_source};

use check::{ModRef, ModuleTable};
use contract::Std;

/// Gives access to local modules next to the entry file. `name` is the module name in `import name`.
/// Returns (file label for diagnostics, raw bytes) or None if `<name>.carat` does not exist.
pub trait SourceLoader {
    fn load(&self, name: &str) -> Option<(String, Vec<u8>)>;
}

/// The parsed contract files `api/stdlib.json` and `api/errors.json`.
pub struct Contracts<'a> {
    pub stdlib: &'a serde_json::Value,
    pub errors: &'a serde_json::Value,
}

pub struct Analysis {
    /// Present when no error-severity diagnostic was produced in any module.
    pub program: Option<Program>,
    /// Sorted by (file, line, column); includes the parser's diagnostics for every loaded file.
    pub diagnostics: Vec<Diagnostic>,
}

struct Loaded {
    /// `"__main__"` for the entry, the import name otherwise.
    name: String,
    file: String,
    ast: Option<Module>,
    /// Resolution of every module name this file imports.
    resolved: HashMap<String, ModRef>,
    done: bool,
}

struct Frame {
    idx: usize,
    imports: Vec<(String, Span)>,
    next: usize,
}

fn import_list(ast: &Module) -> Vec<(String, Span)> {
    let mut out = Vec::new();
    for s in &ast.body {
        match &s.kind {
            StmtKind::Import(names) => out.extend(names.iter().map(|a| (a.name.name.clone(), a.name.span))),
            StmtKind::FromImport { module, .. } => out.push((module.name.clone(), module.span)),
            _ => {}
        }
    }
    out
}

fn frame(idx: usize, ast: &Module) -> Frame {
    Frame { idx, imports: import_list(ast), next: 0 }
}

fn unresolved_import(std: &Std, file: &str, name: &str, span: Span) -> Diagnostic {
    if let Some((ja, en)) = suggest::python_module_hint(name) {
        return Diagnostic::error(
            "E_IMPORT_FORBIDDEN",
            file,
            span,
            format!("Pythonのモジュール`{name}`はCaratではimportできません"),
            format!("The Python module `{name}` cannot be imported in Carat"),
        )
        .with_hint(ja, en);
    }
    let std_names: Vec<&str> = std.modules.keys().map(String::as_str).collect();
    let list = std_names.join(" ");
    let d = Diagnostic::error(
        "E_IMPORT_UNKNOWN",
        file,
        span,
        format!("モジュール`{name}`が見つかりません（標準モジュールでも、エントリと同じフォルダの`{name}.carat`でもありません）"),
        format!("Module `{name}` was not found (neither a standard module nor `{name}.carat` next to the entry file)"),
    );
    match suggest::closest(name, std_names.iter().copied()) {
        Some(c) => d
            .with_hint(format!("`{c}`のことですか？（標準モジュール: {list}）"), format!("Did you mean `{c}`? (standard modules: {list})"))
            .with_example(format!("import {c}")),
        None => d.with_hint(
            format!("標準モジュールは {list} です。自作モジュールはエントリと同じフォルダに`{name}.carat`として置いてください"),
            format!("Standard modules are {list}. Put your own module next to the entry file as `{name}.carat`"),
        ),
    }
}

/// Stack of the checking thread. Only touched pages are committed.
const CHECK_STACK_BYTES: usize = 64 * 1024 * 1024;

/// Runs the semantic checks module by module, dependencies first.
fn check_all(mods: &[Loaded], order: &[usize], contracts: &Contracts<'_>) -> Vec<Diagnostic> {
    let std = Std::from_contracts(contracts.stdlib, contracts.errors);
    let mut diagnostics = Vec::new();
    let mut tables: HashMap<String, ModuleTable> = HashMap::new();
    for &idx in order {
        let m = &mods[idx];
        let Some(ast) = &m.ast else { continue };
        let (diags, table) = check::check_module(&m.file, ast, &std, &m.resolved, &tables);
        diagnostics.extend(diags);
        if idx != 0 {
            tables.insert(m.name.clone(), table);
        }
    }
    diagnostics
}

/// Parses the entry file and every local module it reaches, then runs the
/// semantic checks on each of them.
pub fn analyze(entry_file: &str, entry_source: &[u8], loader: &dyn SourceLoader, contracts: &Contracts<'_>) -> Analysis {
    let std = Std::from_contracts(contracts.stdlib, contracts.errors);
    let mut diagnostics: Vec<Diagnostic> = Vec::new();

    let entry = parse_source(entry_file, entry_source);
    diagnostics.extend(entry.diagnostics);
    let mut mods =
        vec![Loaded { name: "__main__".to_string(), file: entry_file.replace('\\', "/"), ast: entry.module, resolved: HashMap::new(), done: false }];

    // Phase 1: load the module graph depth-first with an explicit stack.
    // `order` receives modules after all their imports (dependencies first).
    let mut by_name: HashMap<String, usize> = HashMap::new();
    let mut shadow_checked: HashSet<String> = HashSet::new();
    let mut order: Vec<usize> = Vec::new();
    let mut stack: Vec<Frame> = Vec::new();
    if let Some(ast) = &mods[0].ast {
        stack.push(frame(0, ast));
    }
    while let Some(top) = stack.last_mut() {
        let idx = top.idx;
        if top.next >= top.imports.len() {
            stack.pop();
            mods[idx].done = true;
            order.push(idx);
            continue;
        }
        let (name, span) = top.imports[top.next].clone();
        top.next += 1;
        if mods[idx].resolved.contains_key(&name) {
            continue;
        }
        let file = mods[idx].file.clone();
        let resolution = if std.modules.contains_key(&name) {
            if shadow_checked.insert(name.clone()) && loader.load(&name).is_some() {
                diagnostics.push(
                    Diagnostic::error(
                        "E_IMPORT_FORBIDDEN",
                        &file,
                        span,
                        format!("標準モジュール`{name}`と同じ名前のローカルファイル`{name}.carat`があります（すり替え防止のため使えません）"),
                        format!("A local file `{name}.carat` has the same name as the standard module `{name}` (not allowed, to prevent substitution)"),
                    )
                    .with_hint(
                        format!("`{name}.carat`を別の名前（例: `my_{name}.carat`）に変えてください"),
                        format!("Rename `{name}.carat` (for example to `my_{name}.carat`)"),
                    ),
                );
            }
            ModRef::Std(name.clone())
        } else if let Some(&target) = by_name.get(&name) {
            if mods[target].done {
                ModRef::Local(name.clone())
            } else {
                let mut chain: Vec<&str> =
                    stack.iter().skip_while(|f| f.idx != target).map(|f| mods[f.idx].name.as_str()).collect();
                chain.push(&name);
                let chain = chain.join(" → ");
                diagnostics.push(
                    Diagnostic::error(
                        "E_IMPORT_CYCLE",
                        &file,
                        span,
                        format!("importが循環しています（{chain}）"),
                        format!("Circular import ({chain})"),
                    )
                    .with_hint(
                        "共通で使う関数や変数を別のモジュールに分け、両方からそれをimportしてください",
                        "Move the shared functions and variables into a separate module and import that from both",
                    ),
                );
                ModRef::Broken
            }
        } else if suggest::python_module_hint(&name).is_some() {
            // A Python module name stays forbidden even if `<name>.carat` exists next to
            // the entry: a local `os.carat` must not make `import os` look legitimate.
            diagnostics.push(unresolved_import(&std, &file, &name, span));
            ModRef::Broken
        } else if let Some((label, bytes)) = loader.load(&name) {
            let parsed = parse_source(&label, &bytes);
            diagnostics.extend(parsed.diagnostics);
            let target = mods.len();
            by_name.insert(name.clone(), target);
            if let Some(ast) = &parsed.module {
                stack.push(frame(target, ast));
            }
            mods.push(Loaded {
                name: name.clone(),
                file: label.replace('\\', "/"),
                done: parsed.module.is_none(),
                ast: parsed.module,
                resolved: HashMap::new(),
            });
            ModRef::Local(name.clone())
        } else {
            diagnostics.push(unresolved_import(&std, &file, &name, span));
            ModRef::Broken
        };
        mods[idx].resolved.insert(name, resolution);
    }

    // Phase 2: check each module once all the modules it imports are finished.
    // The checks recurse over the AST (depth bounded by the parser), so they
    // run on a thread with a stack sized for the deepest accepted program
    // instead of depending on the caller's stack.
    let checked = std::thread::scope(|scope| {
        let spawned = std::thread::Builder::new()
            .name("carat-analyze".to_string())
            .stack_size(CHECK_STACK_BYTES)
            .spawn_scoped(scope, || check_all(&mods, &order, contracts));
        match spawned {
            Ok(handle) => handle.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
            // No thread available: run on the caller's stack.
            Err(_) => check_all(&mods, &order, contracts),
        }
    });
    diagnostics.extend(checked);

    diagnostics.sort_by(|a, b| (&a.file, a.span.line, a.span.column).cmp(&(&b.file, b.span.line, b.span.column)));
    diagnostics.dedup();

    let failed = diagnostics.iter().any(Diagnostic::is_error);
    let mut program = None;
    if !failed {
        let mut units = mods.into_iter();
        if let Some(Loaded { name, file, ast: Some(ast), .. }) = units.next() {
            let mut modules = BTreeMap::new();
            for m in units {
                if let Some(ast) = m.ast {
                    modules.insert(m.name.clone(), ModuleUnit { name: m.name, file: m.file, ast });
                }
            }
            program = Some(Program { entry: ModuleUnit { name, file, ast }, modules });
        }
    }
    Analysis { program, diagnostics }
}
