//! Tree-walking evaluator: statements, expressions, functions, exceptions, modules
//! (`docs/GRAMMAR_EBNF.md` §2, §3, §5).
//!
//! Robustness rules kept here:
//! - every statement, expression node and loop iteration costs fuel;
//! - evaluation is recursive, so the native stack use is measured on every
//!   statement and expression and turned into `E_LIMIT_DEPTH` long before the
//!   stack could run out (see [`run_on_big_stack`]);
//! - frames, the handler stack and comprehension scopes are popped on every
//!   path, so an `Interp` stays usable (REPL) after any kind of stop.

use std::cell::Cell;
use std::collections::HashMap;
use std::hash::BuildHasherDefault;
use std::rc::Rc;

use carat_core::Span;
use carat_core::ast::{
    AssignTarget, BinOp, BoolOp, CmpOp, ExceptHandler, Expr, ExprKind, FStrPart, FuncDef, Keyword, Module,
    RESERVED_NAMESPACES, Stmt, StmtKind, Target, TargetKind,
};
use carat_core::program::Program;

use crate::builtins;
use crate::error::{ExcKind, ExcValue, LimitKind, Stop, TraceFrame, VmResult};
use crate::host::{ApiRequest, Host};
use crate::limits::{Limits, Meter};
use crate::methods;
use crate::ops::{self, arg_err, attr_err, type_err, value_err};
use crate::stdlib::{self, Args, StdCtx};
use crate::value::{DictMap, DictObj, FxLikeHasher, Key, ListObj, StrObj, Value};

type VarMap = HashMap<String, Value, BuildHasherDefault<FxLikeHasher>>;

// ---- native stack budget ----------------------------------------------------------------

/// Stack reserved for the evaluator thread by [`run_on_big_stack`].
pub const BIG_STACK_BYTES: usize = 1 << 30;
/// Left unused at the end of the stack for the bounded, non-metered recursion of
/// leaf operations (repr / comparison of nested values, standard modules).
const STACK_MARGIN_BYTES: usize = 16 << 20;
/// Budget when the evaluator runs on a thread of unknown size (e.g. a 1 MiB main thread).
const UNKNOWN_THREAD_BUDGET_BYTES: usize = 384 << 10;
/// Maximum number of frames recorded in one traceback.
const MAX_TRACE_FRAMES: usize = 4096;

thread_local! {
    /// (address near the stack base, usable bytes) of a `run_on_big_stack` thread.
    static STACK: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}

#[inline(always)]
fn stack_address() -> usize {
    let probe = 0u8;
    std::hint::black_box(&probe) as *const u8 as usize
}

/// Run `f` on a new thread with a large stack (Value is !Send, so everything is built inside `f`).
pub fn run_on_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let spawned = std::thread::Builder::new().name("carat-eval".to_string()).stack_size(BIG_STACK_BYTES).spawn(move || {
        STACK.with(|s| s.set((stack_address(), BIG_STACK_BYTES - STACK_MARGIN_BYTES)));
        f()
    });
    match spawned {
        Ok(handle) => match handle.join() {
            Ok(v) => v,
            Err(panic) => std::panic::resume_unwind(panic),
        },
        Err(e) => panic!("cannot start the evaluator thread: {e}"),
    }
}

// ---- program structures -----------------------------------------------------------------

struct FuncInfo {
    def: FuncDef,
    module: usize,
    /// Names declared `global` anywhere in the body.
    globals: Vec<String>,
}

enum Binding {
    StdModule(String),
    LocalModule(usize),
    LocalFunc(Rc<FuncInfo>),
    StdFunc(String, String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ModStatus {
    NotStarted,
    Running,
    Done,
    Failed,
}

struct ModuleState {
    name: String,
    file: Rc<str>,
    ast: Rc<Module>,
    globals: VarMap,
    funcs: HashMap<String, Rc<FuncInfo>>,
    imports: HashMap<String, Binding>,
    status: ModStatus,
}

struct Frame {
    module: usize,
    func: Option<Rc<FuncInfo>>,
    locals: VarMap,
    /// Comprehension variables (innermost last); they never leak into `locals`.
    comp: Vec<(String, Value)>,
    /// Span of the statement being executed (for tracebacks).
    cur_span: Span,
}

enum Flow {
    Normal,
    Break,
    Continue,
    Return(Value),
}

/// What a called name refers to.
enum Callee {
    User(Rc<FuncInfo>),
    Std(String, String),
}

fn collect_globals(stmts: &[Stmt], out: &mut Vec<String>) {
    for s in stmts {
        match &s.kind {
            StmtKind::Global(names) => {
                for n in names {
                    if !out.contains(&n.name) {
                        out.push(n.name.clone());
                    }
                }
            }
            StmtKind::If { branches, orelse } => {
                for (_, b) in branches {
                    collect_globals(b, out);
                }
                if let Some(b) = orelse {
                    collect_globals(b, out);
                }
            }
            StmtKind::While { body, .. } | StmtKind::For { body, .. } => collect_globals(body, out),
            StmtKind::Try { body, handlers, orelse, finalbody } => {
                collect_globals(body, out);
                for h in handlers {
                    collect_globals(&h.body, out);
                }
                for b in [orelse, finalbody].into_iter().flatten() {
                    collect_globals(b, out);
                }
            }
            _ => {}
        }
    }
}

// ---- lazy iteration ---------------------------------------------------------------------

/// Source of a `for` loop or comprehension. Lists and dicts are marked as
/// "being iterated" for as long as the iterator lives (also on break, return
/// and errors, through `Drop`).
enum Iter {
    List { list: Rc<ListObj>, i: usize },
    Str { s: Rc<StrObj>, pos: usize },
    Dict { dict: Rc<DictObj>, i: usize },
    Range { cur: i64, stop: i64, step: i64, done: bool },
    Enumerate { inner: Box<Iter>, n: i64 },
    Zip(Vec<Iter>),
}

impl Drop for Iter {
    fn drop(&mut self) {
        match self {
            Iter::List { list, .. } => list.end_iteration(),
            Iter::Dict { dict, .. } => dict.end_iteration(),
            _ => {}
        }
    }
}

impl Iter {
    fn from_value(v: &Value) -> VmResult<Iter> {
        match v {
            Value::List(l) => {
                l.begin_iteration();
                Ok(Iter::List { list: l.clone(), i: 0 })
            }
            Value::Str(s) => Ok(Iter::Str { s: s.clone(), pos: 0 }),
            Value::Dict(d) => {
                d.begin_iteration();
                Ok(Iter::Dict { dict: d.clone(), i: 0 })
            }
            other => Err(type_err(format!("a '{}' value cannot be iterated (need list, str or dict)", other.type_name()))),
        }
    }

    fn next(&mut self) -> VmResult<Option<Value>> {
        match self {
            Iter::List { list, i } => {
                let v = list.borrow().get(*i).cloned();
                *i += 1;
                Ok(v)
            }
            Iter::Str { s, pos } => match s.as_str().get(*pos..).and_then(|rest| rest.chars().next()) {
                Some(c) => {
                    *pos += c.len_utf8();
                    let mut buf = [0u8; 4];
                    Ok(Some(Value::str(&*c.encode_utf8(&mut buf))))
                }
                None => Ok(None),
            },
            Iter::Dict { dict, i } => {
                let v = dict.borrow().get_index(*i).map(|(k, _)| k.to_value());
                *i += 1;
                Ok(v)
            }
            Iter::Range { cur, stop, step, done } => {
                if *done || (*step > 0 && *cur >= *stop) || (*step < 0 && *cur <= *stop) {
                    return Ok(None);
                }
                let v = *cur;
                match cur.checked_add(*step) {
                    Some(n) => *cur = n,
                    None => *done = true,
                }
                Ok(Some(Value::Int(v)))
            }
            Iter::Enumerate { inner, n } => match inner.next()? {
                None => Ok(None),
                Some(v) => {
                    let idx = *n;
                    *n = n
                        .checked_add(1)
                        .ok_or_else(|| ops::overflow("enumerate() index is outside the signed 64-bit range"))?;
                    Ok(Some(Value::list(vec![Value::Int(idx), v])))
                }
            },
            Iter::Zip(parts) => {
                if parts.is_empty() {
                    return Ok(None);
                }
                let mut row = Vec::with_capacity(parts.len());
                for p in parts.iter_mut() {
                    match p.next()? {
                        Some(v) => row.push(v),
                        None => return Ok(None),
                    }
                }
                Ok(Some(Value::list(row)))
            }
        }
    }
}

// ---- interpreter ------------------------------------------------------------------------

pub struct Interp<'h> {
    host: &'h mut dyn Host,
    meter: Meter,
    modules: Vec<ModuleState>,
    by_name: HashMap<String, usize>,
    frames: Vec<Frame>,
    /// Number of active user-function frames.
    depth: u32,
    /// A RecursionError was raised and the depth has not dropped below the
    /// catchable limit since; deeper calls run until the hard limit.
    recursion_tripped: bool,
    /// Exceptions being handled by the enclosing `except` blocks (for bare `raise`).
    handling: Vec<Rc<ExcValue>>,
    stack_base: usize,
    stack_budget: usize,
}

fn name_err(name: &str) -> Stop {
    Stop::raise(ExcKind::NameError, "E_NAME", format!("name '{name}' is not defined"))
}

fn no_exc_args(what: &str, args: &Args) -> VmResult<()> {
    if args.positional.iter().any(|v| matches!(v, Value::Exc(_)))
        || args.keywords.iter().any(|(_, v)| matches!(v, Value::Exc(_)))
    {
        return Err(type_err(format!(
            "an exception value cannot be passed to {what} (use str(e), e.code or e.message)"
        )));
    }
    Ok(())
}

impl<'h> Interp<'h> {
    pub fn new(program: Program, host: &'h mut dyn Host, limits: Limits) -> Self {
        let (stack_base, stack_budget) = match STACK.with(Cell::get) {
            (0, _) => (stack_address(), UNKNOWN_THREAD_BUDGET_BYTES),
            known => known,
        };
        let mut interp = Interp {
            host,
            meter: Meter::new(limits),
            modules: Vec::new(),
            by_name: HashMap::new(),
            frames: Vec::new(),
            depth: 0,
            recursion_tripped: false,
            handling: Vec::new(),
            stack_base,
            stack_budget,
        };
        let Program { entry, modules } = program;
        interp.add_module("__main__".to_string(), entry.file, entry.ast);
        for (name, unit) in modules {
            let idx = interp.add_module(name.clone(), unit.file, unit.ast);
            interp.by_name.insert(name, idx);
        }
        interp
    }

    fn add_module(&mut self, name: String, file: String, ast: Module) -> usize {
        let idx = self.modules.len();
        let mut state = ModuleState {
            name: name.clone(),
            file: Rc::from(file.as_str()),
            ast: Rc::new(ast),
            globals: VarMap::default(),
            funcs: HashMap::new(),
            imports: HashMap::new(),
            status: ModStatus::NotStarted,
        };
        state.globals.insert("__name__".to_string(), Value::str(name.as_str()));
        let ast = state.ast.clone();
        self.modules.push(state);
        self.register_functions(idx, &ast.body);
        idx
    }

    /// Top-level `def`s are callable from the whole module (forward references).
    fn register_functions(&mut self, module: usize, body: &[Stmt]) {
        for s in body {
            if let StmtKind::FuncDef(def) = &s.kind {
                let mut globals = Vec::new();
                collect_globals(&def.body, &mut globals);
                let info = Rc::new(FuncInfo { def: def.clone(), module, globals });
                self.modules[module].funcs.insert(def.name.name.clone(), info);
            }
        }
    }

    pub fn meter(&self) -> &Meter {
        &self.meter
    }

    pub fn meter_mut(&mut self) -> &mut Meter {
        &mut self.meter
    }

    /// Run the entry module's top level (imports execute their module top level once, on first import).
    pub fn run(&mut self) -> Result<(), Stop> {
        self.run_module(0).map_err(finish_trace)
    }

    /// Call a top-level function of the entry module by name with positional arguments
    /// (the entry point of a Carat Skill). Run the module top level first with `run`.
    pub fn call_entry_function(&mut self, name: &str, args: Vec<Value>) -> Result<Value, Stop> {
        let Some(f) = self.modules[0].funcs.get(name).cloned() else { return Err(name_err(name)) };
        self.call_user(&f, Args { positional: args, keywords: Vec::new() }, Span::default()).map_err(finish_trace)
    }

    /// REPL: execute a parsed snippet in the entry module's global scope. If the last statement is an
    /// expression statement, return its value (Some) so the REPL can echo it; otherwise None.
    pub fn exec_snippet(&mut self, snippet: &Module) -> Result<Option<Value>, Stop> {
        self.register_functions(0, &snippet.body);
        self.frames.push(Frame {
            module: 0,
            func: None,
            locals: VarMap::default(),
            comp: Vec::new(),
            cur_span: Span::default(),
        });
        let result = self.exec_snippet_body(&snippet.body);
        let frame = self.frames.pop();
        result.map_err(|stop| {
            if let (Stop::Raise(exc), Some(frame)) = (&stop, &frame) {
                self.push_trace(exc, 0, "<module>", frame.cur_span);
            }
            finish_trace(stop)
        })
    }

    fn exec_snippet_body(&mut self, body: &[Stmt]) -> VmResult<Option<Value>> {
        let Some((last, init)) = body.split_last() else { return Ok(None) };
        self.exec_block(init)?;
        if let StmtKind::Expr(e) = &last.kind {
            self.meter.tick()?;
            self.set_span(last.span);
            return self.eval(e).map(Some);
        }
        self.exec_stmt(last)?;
        Ok(None)
    }

    fn run_module(&mut self, idx: usize) -> VmResult<()> {
        self.modules[idx].status = ModStatus::Running;
        self.frames.push(Frame {
            module: idx,
            func: None,
            locals: VarMap::default(),
            comp: Vec::new(),
            cur_span: Span::default(),
        });
        let ast = self.modules[idx].ast.clone();
        let result = self.exec_block(&ast.body);
        let frame = self.frames.pop();
        match result {
            Ok(_) => {
                self.modules[idx].status = ModStatus::Done;
                Ok(())
            }
            Err(stop) => {
                self.modules[idx].status = ModStatus::Failed;
                if let (Stop::Raise(exc), Some(frame)) = (&stop, &frame) {
                    self.push_trace(exc, idx, "<module>", frame.cur_span);
                }
                Err(stop)
            }
        }
    }

    fn push_trace(&self, exc: &ExcValue, module: usize, function: &str, span: Span) {
        let mut trace = exc.trace.borrow_mut();
        if trace.len() < MAX_TRACE_FRAMES {
            trace.push(TraceFrame { file: self.modules[module].file.to_string(), function: function.to_string(), span });
        }
    }

    // ---- small helpers ------------------------------------------------------------------

    #[inline]
    fn check_stack(&self) -> VmResult<()> {
        if self.stack_base.abs_diff(stack_address()) > self.stack_budget {
            return Err(Stop::limit(LimitKind::Depth, "evaluation is nested too deeply (native stack budget exhausted)"));
        }
        Ok(())
    }

    #[inline]
    fn frame(&self) -> &Frame {
        // `frames` is never empty while code runs.
        &self.frames[self.frames.len() - 1]
    }

    #[inline]
    fn frame_mut(&mut self) -> &mut Frame {
        let last = self.frames.len() - 1;
        &mut self.frames[last]
    }

    #[inline]
    fn set_span(&mut self, span: Span) {
        self.frame_mut().cur_span = span;
    }

    fn try_load(&self, name: &str) -> Option<Value> {
        let f = self.frame();
        if !f.comp.is_empty()
            && let Some((_, v)) = f.comp.iter().rev().find(|(n, _)| n == name)
        {
            return Some(v.clone());
        }
        if f.func.is_some()
            && let Some(v) = f.locals.get(name)
        {
            return Some(v.clone());
        }
        self.modules[f.module].globals.get(name).cloned()
    }

    fn load_name(&self, name: &str) -> VmResult<Value> {
        match self.try_load(name) {
            Some(v) => Ok(v),
            None => Err(self.unbound_name(name)),
        }
    }

    #[cold]
    fn unbound_name(&self, name: &str) -> Stop {
        let module = &self.modules[self.frame().module];
        let imported_function = matches!(module.imports.get(name), Some(Binding::LocalFunc(_) | Binding::StdFunc(..)));
        if module.funcs.contains_key(name) || builtins::is_builtin(name) || imported_function {
            type_err(format!("function '{name}' cannot be used as a value; call it directly"))
        } else if module.imports.contains_key(name) {
            type_err(format!("module '{name}' cannot be used as a value"))
        } else if RESERVED_NAMESPACES.contains(&name) {
            type_err(format!("namespace '{name}' cannot be used as a value; call {name}.NAME(...) directly"))
        } else if ExcKind::from_name(name).is_some() {
            type_err(format!("exception type '{name}' cannot be used as a value; write {name}(\"message\")"))
        } else {
            name_err(name)
        }
    }

    fn is_global_in_frame(f: &Frame, name: &str) -> bool {
        match &f.func {
            None => true,
            Some(info) => info.globals.iter().any(|g| g == name),
        }
    }

    fn set_var(&mut self, name: &str, value: Value) {
        let last = self.frames.len() - 1;
        let f = &mut self.frames[last];
        let map = if Self::is_global_in_frame(f, name) { &mut self.modules[f.module].globals } else { &mut f.locals };
        let old = match map.get_mut(name) {
            Some(slot) => Some(std::mem::replace(slot, value)),
            None => map.insert(name.to_string(), value),
        };
        drop(old);
    }

    fn unset_var(&mut self, name: &str) {
        let last = self.frames.len() - 1;
        let f = &mut self.frames[last];
        let map = if Self::is_global_in_frame(f, name) { &mut self.modules[f.module].globals } else { &mut f.locals };
        map.remove(name);
    }

    // ---- statements ---------------------------------------------------------------------

    fn exec_block(&mut self, stmts: &[Stmt]) -> VmResult<Flow> {
        for s in stmts {
            match self.exec_stmt(s)? {
                Flow::Normal => {}
                other => return Ok(other),
            }
        }
        Ok(Flow::Normal)
    }

    fn exec_stmt(&mut self, s: &Stmt) -> VmResult<Flow> {
        self.meter.tick()?;
        self.check_stack()?;
        match &s.kind {
            StmtKind::Expr(e) => {
                self.set_span(s.span);
                self.eval(e)?;
            }
            StmtKind::Assign { targets, value } => {
                self.set_span(s.span);
                self.exec_assign(targets, value)?;
            }
            StmtKind::AugAssign { target, op, value } => {
                self.set_span(s.span);
                self.exec_aug_assign(target, *op, value)?;
            }
            StmtKind::AnnAssign { name, value, .. } => {
                self.set_span(s.span);
                // The annotation is never evaluated, converted or checked at run time.
                if let Some(v) = value {
                    let v = self.eval(v)?;
                    self.set_var(&name.name, v);
                }
            }
            StmtKind::Return(e) => {
                self.set_span(s.span);
                let v = match e {
                    Some(e) => self.eval(e)?,
                    None => Value::None,
                };
                return Ok(Flow::Return(v));
            }
            StmtKind::Raise(e) => {
                self.set_span(s.span);
                return Err(self.exec_raise(e.as_ref()));
            }
            StmtKind::Assert { test, msg } => {
                self.set_span(s.span);
                self.exec_assert(test, msg.as_ref())?;
            }
            StmtKind::Del { object, index } => {
                self.set_span(s.span);
                let o = self.eval(object)?;
                let i = self.eval(index)?;
                ops::index_del(&o, &i, &mut self.meter)?;
            }
            StmtKind::Pass | StmtKind::Global(_) | StmtKind::FuncDef(_) => {}
            StmtKind::Break => return Ok(Flow::Break),
            StmtKind::Continue => return Ok(Flow::Continue),
            StmtKind::Import(names) => {
                self.set_span(s.span);
                for alias in names {
                    let bound = alias.alias.as_ref().unwrap_or(&alias.name).name.clone();
                    self.exec_import(&alias.name.name, bound)?;
                }
            }
            StmtKind::FromImport { module, names } => {
                self.set_span(s.span);
                for alias in names {
                    let bound = alias.alias.as_ref().unwrap_or(&alias.name).name.clone();
                    self.exec_from_import(&module.name, &alias.name.name, bound)?;
                }
            }
            StmtKind::If { branches, orelse } => return self.exec_if(branches, orelse.as_deref()),
            StmtKind::While { test, body } => return self.exec_while(test, body),
            StmtKind::For { target, iter, body } => return self.exec_for(target, iter, body),
            StmtKind::Try { body, handlers, orelse, finalbody } => {
                return self.exec_try(body, handlers, orelse.as_deref(), finalbody.as_deref());
            }
        }
        Ok(Flow::Normal)
    }

    fn exec_assign(&mut self, targets: &[AssignTarget], value: &Expr) -> VmResult<()> {
        let v = self.eval(value)?;
        match targets {
            [only] => self.assign_target(only, v),
            many => {
                for t in many {
                    self.assign_target(t, v.clone())?;
                }
                Ok(())
            }
        }
    }

    fn assign_target(&mut self, target: &AssignTarget, value: Value) -> VmResult<()> {
        match target {
            AssignTarget::Single(t) => self.assign_one(t, value),
            AssignTarget::Unpack(targets, _) => {
                let items = self.unpack(&value, targets.len())?;
                for (t, v) in targets.iter().zip(items) {
                    self.assign_one(t, v)?;
                }
                Ok(())
            }
        }
    }

    fn unpack(&mut self, value: &Value, want: usize) -> VmResult<Vec<Value>> {
        let Value::List(l) = value else {
            return Err(type_err(format!(
                "cannot unpack a '{}' value into {want} targets (a list is required)",
                value.type_name()
            )));
        };
        let items = l.borrow();
        if items.len() != want {
            return Err(Stop::value_error(
                "E_UNPACK",
                format!("cannot unpack a list of {} items into {want} targets", items.len()),
            ));
        }
        self.meter.charge(want as u64)?;
        Ok(items.clone())
    }

    fn assign_one(&mut self, target: &Target, value: Value) -> VmResult<()> {
        match &target.kind {
            TargetKind::Name(name) => {
                self.set_var(name, value);
                Ok(())
            }
            TargetKind::Index { object, index } => {
                let o = self.eval(object)?;
                let i = self.eval(index)?;
                ops::index_set(&o, &i, value, &mut self.meter)
            }
        }
    }

    /// The single place that defines what `x op= y` computes (§9 #12, open question):
    /// currently always `x op y`, so `a += [1]` binds a NEW list and other names
    /// for the old list do not see the change. To switch to Python's in-place
    /// extension, special-case `(BinOp::Add, Value::List, Value::List)` here.
    fn augmented_value(&mut self, op: BinOp, old: &Value, rhs: &Value) -> VmResult<Value> {
        ops::binary(op, old, rhs, &mut self.meter)
    }

    fn exec_aug_assign(&mut self, target: &Target, op: BinOp, value: &Expr) -> VmResult<()> {
        match &target.kind {
            TargetKind::Name(name) => {
                let old = self.load_name(name)?;
                let rhs = self.eval(value)?;
                let new = self.augmented_value(op, &old, &rhs)?;
                drop(old);
                self.set_var(name, new);
                Ok(())
            }
            TargetKind::Index { object, index } => {
                let o = self.eval(object)?;
                let i = self.eval(index)?;
                let old = ops::index_get(&o, &i, &mut self.meter)?;
                let rhs = self.eval(value)?;
                let new = self.augmented_value(op, &old, &rhs)?;
                ops::index_set(&o, &i, new, &mut self.meter)
            }
        }
    }

    fn exec_raise(&mut self, e: Option<&Expr>) -> Stop {
        let Some(e) = e else {
            return match self.handling.last() {
                Some(exc) => Stop::Raise(exc.clone()),
                None => value_err("bare 'raise' outside an 'except' block: there is no exception to re-raise"),
            };
        };
        // `raise ValueError` is the same as `raise ValueError()`.
        if let ExprKind::Name(name) = &e.kind
            && let Some(kind) = ExcKind::from_name(name)
            && self.try_load(name).is_none()
        {
            if let Err(stop) = self.meter.tick() {
                return stop;
            }
            return Stop::Raise(ExcValue::new(kind, "E_USER", ""));
        }
        match self.eval(e) {
            Err(stop) => stop,
            Ok(Value::Exc(exc)) => {
                let rehandled = self.handling.last().is_some_and(|h| Rc::ptr_eq(h, &exc));
                if !rehandled {
                    exc.trace.borrow_mut().clear();
                }
                Stop::Raise(exc)
            }
            Ok(other) => type_err(format!(
                "'raise' needs an exception such as ValueError(\"message\"), not a '{}' value",
                other.type_name()
            )),
        }
    }

    fn exec_assert(&mut self, test: &Expr, msg: Option<&Expr>) -> VmResult<()> {
        if self.eval(test)?.truthy() {
            return Ok(());
        }
        let message = match msg {
            Some(m) => {
                let v = self.eval(m)?;
                crate::fmt::to_str(&v, &mut self.meter)?
            }
            None => "assertion failed".to_string(),
        };
        Err(Stop::raise(ExcKind::AssertionError, "E_ASSERT", message))
    }

    fn exec_if(&mut self, branches: &[(Expr, Vec<Stmt>)], orelse: Option<&[Stmt]>) -> VmResult<Flow> {
        for (test, body) in branches {
            self.set_span(test.span);
            if self.eval(test)?.truthy() {
                return self.exec_block(body);
            }
        }
        match orelse {
            Some(body) => self.exec_block(body),
            None => Ok(Flow::Normal),
        }
    }

    fn exec_while(&mut self, test: &Expr, body: &[Stmt]) -> VmResult<Flow> {
        loop {
            self.meter.tick()?;
            self.set_span(test.span);
            if !self.eval(test)?.truthy() {
                return Ok(Flow::Normal);
            }
            match self.exec_block(body)? {
                Flow::Break => return Ok(Flow::Normal),
                Flow::Return(v) => return Ok(Flow::Return(v)),
                Flow::Normal | Flow::Continue => {}
            }
        }
    }

    fn exec_for(&mut self, target: &AssignTarget, iter: &Expr, body: &[Stmt]) -> VmResult<Flow> {
        self.set_span(iter.span);
        let mut it = self.make_iter(iter)?;
        loop {
            self.meter.tick()?;
            self.set_span(iter.span);
            let Some(item) = it.next()? else { return Ok(Flow::Normal) };
            self.assign_target(target, item)?;
            match self.exec_block(body)? {
                Flow::Break => return Ok(Flow::Normal),
                Flow::Return(v) => return Ok(Flow::Return(v)),
                Flow::Normal | Flow::Continue => {}
            }
        }
    }

    /// Iterator for the source of a `for` or comprehension. `range`, `enumerate`
    /// and `zip` written directly here are not materialized.
    fn make_iter(&mut self, e: &Expr) -> VmResult<Iter> {
        self.check_stack()?;
        if let ExprKind::Call { func, args, keywords } = &e.kind
            && let ExprKind::Name(name) = &func.kind
        {
            match name.as_str() {
                "range" => {
                    self.meter.tick()?;
                    let a = self.eval_args(args, keywords)?;
                    let (start, stop, step) = builtins::range_args(a)?;
                    return Ok(Iter::Range { cur: start, stop, step, done: false });
                }
                "enumerate" if keywords.is_empty() && (args.len() == 1 || args.len() == 2) => {
                    self.meter.tick()?;
                    let inner = self.make_iter(&args[0])?;
                    let n = match args.get(1) {
                        None => 0,
                        Some(start) => {
                            let v = self.eval(start)?;
                            builtins::want_int("enumerate", "start", &v)?
                        }
                    };
                    return Ok(Iter::Enumerate { inner: Box::new(inner), n });
                }
                "zip" if keywords.is_empty() => {
                    self.meter.tick()?;
                    let mut parts = Vec::with_capacity(args.len());
                    for a in args {
                        parts.push(self.make_iter(a)?);
                    }
                    return Ok(Iter::Zip(parts));
                }
                _ => {}
            }
        }
        let v = self.eval(e)?;
        Iter::from_value(&v)
    }

    fn exec_try(
        &mut self,
        body: &[Stmt],
        handlers: &[ExceptHandler],
        orelse: Option<&[Stmt]>,
        finalbody: Option<&[Stmt]>,
    ) -> VmResult<Flow> {
        let mut result = self.exec_block(body);
        match &result {
            Ok(Flow::Normal) => {
                if let Some(b) = orelse {
                    result = self.exec_block(b);
                }
            }
            Err(Stop::Raise(exc)) => {
                let exc = exc.clone();
                match Self::find_handler(handlers, &exc) {
                    Ok(Some(h)) => result = self.run_handler(h, exc),
                    Ok(None) => {}
                    Err(stop) => result = Err(stop),
                }
            }
            _ => {}
        }
        if let Some(fb) = finalbody {
            // Limit stops and runtime failures bypass `finally`; RUNTIME.EXIT does not.
            if matches!(result, Err(Stop::Limit { .. } | Stop::NotImplemented(_) | Stop::Internal(_))) {
                return result;
            }
            let saved = self.frame().cur_span;
            match self.exec_block(fb)? {
                Flow::Normal => self.set_span(saved),
                other => return Ok(other),
            }
        }
        result
    }

    fn find_handler<'a>(handlers: &'a [ExceptHandler], exc: &ExcValue) -> VmResult<Option<&'a ExceptHandler>> {
        for h in handlers {
            for ty in &h.types {
                let Some(kind) = ExcKind::from_name(&ty.name) else {
                    return Err(name_err(&ty.name));
                };
                if exc.kind.is_a(kind) {
                    return Ok(Some(h));
                }
            }
        }
        Ok(None)
    }

    fn run_handler(&mut self, h: &ExceptHandler, exc: Rc<ExcValue>) -> VmResult<Flow> {
        if let Some(name) = &h.name {
            self.set_var(&name.name, Value::Exc(exc.clone()));
        }
        self.handling.push(exc);
        let result = self.exec_block(&h.body);
        self.handling.pop();
        if let Some(name) = &h.name {
            // As in Python, the name is unbound when the handler ends.
            self.unset_var(&name.name);
        }
        result
    }

    // ---- modules ------------------------------------------------------------------------

    fn import_err(msg: String) -> Stop {
        Stop::raise(ExcKind::ImportError, "E_IMPORT", msg)
    }

    /// Make sure a local module's top level has run; returns its index.
    fn load_local_module(&mut self, name: &str) -> VmResult<usize> {
        let Some(&idx) = self.by_name.get(name) else {
            return Err(Self::import_err(format!("module '{name}' is not part of this program")));
        };
        match self.modules[idx].status {
            ModStatus::Done => Ok(idx),
            ModStatus::Running => Err(Self::import_err(format!("circular import of module '{name}'"))),
            ModStatus::Failed => Err(Self::import_err(format!("module '{name}' failed when it was first imported"))),
            ModStatus::NotStarted => match self.run_module(idx) {
                Ok(()) => Ok(idx),
                Err(Stop::Raise(orig)) => {
                    let exc = ExcValue::new(
                        ExcKind::ImportError,
                        "E_IMPORT",
                        format!("module '{name}' failed during import: {}: {}", orig.kind.name(), orig.message),
                    );
                    // Keep the frames of the original failure (innermost first while unwinding).
                    *exc.trace.borrow_mut() = orig.trace.borrow().clone();
                    Err(Stop::Raise(exc))
                }
                Err(other) => Err(other),
            },
        }
    }

    fn exec_import(&mut self, module: &str, bound: String) -> VmResult<()> {
        let binding = if stdlib::is_module(module) {
            Binding::StdModule(module.to_string())
        } else {
            Binding::LocalModule(self.load_local_module(module)?)
        };
        let cur = self.frame().module;
        self.modules[cur].imports.insert(bound, binding);
        Ok(())
    }

    fn exec_from_import(&mut self, module: &str, name: &str, bound: String) -> VmResult<()> {
        let cur = self.frame().module;
        if stdlib::is_module(module) {
            if stdlib::has_function(module, name) {
                self.modules[cur].imports.insert(bound, Binding::StdFunc(module.to_string(), name.to_string()));
            } else if let Some(v) = stdlib::constant(module, name) {
                self.modules[cur].globals.insert(bound, v);
            } else {
                return Err(Self::import_err(format!("module '{module}' has no name '{name}'")));
            }
            return Ok(());
        }
        let idx = self.load_local_module(module)?;
        if let Some(f) = self.modules[idx].funcs.get(name) {
            let f = f.clone();
            self.modules[cur].imports.insert(bound, Binding::LocalFunc(f));
        } else if let Some(v) = self.modules[idx].globals.get(name) {
            let v = v.clone();
            self.modules[cur].imports.remove(&bound);
            self.modules[cur].globals.insert(bound, v);
        } else {
            return Err(Self::import_err(format!("module '{module}' has no name '{name}'")));
        }
        Ok(())
    }

    // ---- expressions --------------------------------------------------------------------

    fn eval(&mut self, e: &Expr) -> VmResult<Value> {
        self.meter.tick()?;
        self.check_stack()?;
        match &e.kind {
            ExprKind::Name(name) => self.load_name(name),
            ExprKind::Int(i) => Ok(Value::Int(*i)),
            ExprKind::Float(f) => Ok(Value::Float(*f)),
            ExprKind::Str(s) => Ok(Value::str(s.as_str())),
            ExprKind::Bool(b) => Ok(Value::Bool(*b)),
            ExprKind::None => Ok(Value::None),
            ExprKind::FStr(parts) => self.eval_fstr(parts),
            ExprKind::List(items) => self.eval_list(items),
            ExprKind::Dict(items) => self.eval_dict(items),
            ExprKind::ListComp { elt, target, iter, cond } => self.eval_list_comp(elt, target, iter, cond.as_deref()),
            ExprKind::Unary { op, operand } => {
                let v = self.eval(operand)?;
                ops::unary(*op, &v)
            }
            ExprKind::Binary { op, left, right } => {
                let a = self.eval(left)?;
                let b = self.eval(right)?;
                ops::binary(*op, &a, &b, &mut self.meter)
            }
            ExprKind::BoolOp { op, left, right } => {
                let a = self.eval(left)?;
                if a.truthy() == (*op == BoolOp::Or) { Ok(a) } else { self.eval(right) }
            }
            ExprKind::Compare { left, ops, comparators } => self.eval_compare(left, ops, comparators),
            ExprKind::IfExp { test, body, orelse } => {
                if self.eval(test)?.truthy() { self.eval(body) } else { self.eval(orelse) }
            }
            ExprKind::Call { func, args, keywords } => self.eval_call(e, func, args, keywords),
            ExprKind::Index { object, index } => {
                let o = self.eval(object)?;
                let i = self.eval(index)?;
                ops::index_get(&o, &i, &mut self.meter)
            }
            ExprKind::Slice { object, lower, upper, step } => {
                self.eval_slice(object, lower.as_deref(), upper.as_deref(), step.as_deref())
            }
            ExprKind::Attribute { object, name } => self.eval_attribute(object, &name.name),
        }
    }

    fn eval_fstr(&mut self, parts: &[FStrPart]) -> VmResult<Value> {
        let limit_bytes = self.meter.limits.max_str_code_points.saturating_mul(4);
        let mut out = String::new();
        for p in parts {
            match p {
                FStrPart::Literal(text) => out.push_str(text),
                FStrPart::Expr { expr, spec, .. } => {
                    let v = self.eval(expr)?;
                    match (spec, &v) {
                        (None, Value::Str(s)) => out.push_str(s.as_str()),
                        (None, _) => out.push_str(&crate::fmt::to_str(&v, &mut self.meter)?),
                        (Some(spec), _) => out.push_str(&crate::format::format_value(&v, spec, &mut self.meter)?),
                    }
                }
            }
            if out.len() as u64 > limit_bytes {
                self.meter.check_str_len(out.chars().count() as u64)?;
            }
        }
        ops::charge_bytes(&mut self.meter, out.len())?;
        ops::new_str(out, &mut self.meter)
    }

    fn eval_list(&mut self, items: &[Expr]) -> VmResult<Value> {
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let v = self.eval(item)?;
            if matches!(v, Value::Exc(_)) {
                return Err(ops::exc_misuse("stored in a list or dict"));
            }
            out.push(v);
        }
        Ok(Value::list(out))
    }

    fn eval_dict(&mut self, items: &[(Expr, Expr)]) -> VmResult<Value> {
        let mut map = DictMap::default();
        for (k, v) in items {
            let key = self.eval(k)?;
            let key = ops::as_key(&key)?;
            let value = self.eval(v)?;
            if matches!(value, Value::Exc(_)) {
                return Err(ops::exc_misuse("stored in a list or dict"));
            }
            map.insert(Key(key), value);
        }
        Ok(Value::dict(map))
    }

    fn eval_list_comp(
        &mut self,
        elt: &Expr,
        target: &AssignTarget,
        iter: &Expr,
        cond: Option<&Expr>,
    ) -> VmResult<Value> {
        // The source is evaluated in the enclosing scope, like Python.
        let mut it = self.make_iter(iter)?;
        let base = self.frame().comp.len();
        let result = self.list_comp_loop(&mut it, base, elt, target, cond);
        self.frame_mut().comp.truncate(base);
        drop(it);
        ops::new_list(result?, &mut self.meter)
    }

    fn list_comp_loop(
        &mut self,
        it: &mut Iter,
        base: usize,
        elt: &Expr,
        target: &AssignTarget,
        cond: Option<&Expr>,
    ) -> VmResult<Vec<Value>> {
        let mut out: Vec<Value> = Vec::new();
        loop {
            self.meter.tick()?;
            let Some(item) = it.next()? else { return Ok(out) };
            match target {
                AssignTarget::Single(t) => self.assign_comp(t, item, base)?,
                AssignTarget::Unpack(targets, _) => {
                    let items = self.unpack(&item, targets.len())?;
                    for (t, v) in targets.iter().zip(items) {
                        self.assign_comp(t, v, base)?;
                    }
                }
            }
            if let Some(c) = cond
                && !self.eval(c)?.truthy()
            {
                continue;
            }
            let v = self.eval(elt)?;
            if matches!(v, Value::Exc(_)) {
                return Err(ops::exc_misuse("stored in a list or dict"));
            }
            if out.len() as u64 >= self.meter.limits.max_list_items {
                self.meter.check_list_len(out.len() as u64 + 1)?;
            }
            out.push(v);
        }
    }

    /// Bind a comprehension variable in the comprehension's own scope.
    fn assign_comp(&mut self, target: &Target, value: Value, base: usize) -> VmResult<()> {
        match &target.kind {
            TargetKind::Name(name) => {
                let comp = &mut self.frame_mut().comp;
                match comp[base..].iter_mut().find(|(n, _)| n == name) {
                    Some(slot) => slot.1 = value,
                    None => comp.push((name.clone(), value)),
                }
                Ok(())
            }
            TargetKind::Index { .. } => self.assign_one(target, value),
        }
    }

    fn eval_compare(&mut self, left: &Expr, cmp_ops: &[CmpOp], comparators: &[Expr]) -> VmResult<Value> {
        let mut lhs = self.eval(left)?;
        for (op, right) in cmp_ops.iter().zip(comparators) {
            let rhs = self.eval(right)?;
            if !ops::compare(*op, &lhs, &rhs, &mut self.meter)? {
                return Ok(Value::Bool(false));
            }
            lhs = rhs;
        }
        Ok(Value::Bool(true))
    }

    fn eval_slice(
        &mut self,
        object: &Expr,
        lower: Option<&Expr>,
        upper: Option<&Expr>,
        step: Option<&Expr>,
    ) -> VmResult<Value> {
        let o = self.eval(object)?;
        let lo = match lower {
            Some(e) => Some(self.eval(e)?),
            None => None,
        };
        let hi = match upper {
            Some(e) => Some(self.eval(e)?),
            None => None,
        };
        let st = match step {
            Some(e) => Some(self.eval(e)?),
            None => None,
        };
        ops::slice_get(&o, lo, hi, st, &mut self.meter)
    }

    fn value_attribute(v: &Value, name: &str) -> VmResult<Value> {
        match v {
            Value::Exc(e) => e.attr(name).ok_or_else(|| {
                attr_err(format!("a '{}' exception has no attribute '{name}'", e.kind.name()))
            }),
            other => Err(attr_err(format!(
                "a '{}' value has no attribute '{name}' (methods must be called: x.{name}(...))",
                other.type_name()
            ))),
        }
    }

    fn eval_attribute(&mut self, object: &Expr, name: &str) -> VmResult<Value> {
        if let ExprKind::Name(obj_name) = &object.kind {
            self.meter.tick()?;
            if let Some(v) = self.try_load(obj_name) {
                return Self::value_attribute(&v, name);
            }
            let cur = self.frame().module;
            return match self.modules[cur].imports.get(obj_name) {
                Some(Binding::StdModule(m)) => stdlib::constant(m, name)
                    .ok_or_else(|| attr_err(format!("module '{m}' has no constant '{name}'"))),
                Some(Binding::LocalModule(idx)) => self.modules[*idx].globals.get(name).cloned().ok_or_else(|| {
                    attr_err(format!("module '{}' has no variable '{name}'", self.modules[*idx].name))
                }),
                _ => Err(self.unbound_name(obj_name)),
            };
        }
        let v = self.eval(object)?;
        Self::value_attribute(&v, name)
    }

    // ---- calls --------------------------------------------------------------------------

    fn eval_args(&mut self, args: &[Expr], keywords: &[Keyword]) -> VmResult<Args> {
        let mut positional = Vec::with_capacity(args.len());
        for a in args {
            positional.push(self.eval(a)?);
        }
        let mut kw: Vec<(String, Value)> = Vec::with_capacity(keywords.len());
        for k in keywords {
            if kw.iter().any(|(n, _)| *n == k.name.name) {
                return Err(arg_err(format!("keyword argument '{}' is given more than once", k.name.name)));
            }
            let v = self.eval(&k.value)?;
            kw.push((k.name.name.clone(), v));
        }
        Ok(Args { positional, keywords: kw })
    }

    fn lookup_callee(&self, name: &str) -> Option<Callee> {
        let module = &self.modules[self.frame().module];
        if let Some(f) = module.funcs.get(name) {
            return Some(Callee::User(f.clone()));
        }
        match module.imports.get(name) {
            Some(Binding::LocalFunc(f)) => Some(Callee::User(f.clone())),
            Some(Binding::StdFunc(m, f)) => Some(Callee::Std(m.clone(), f.clone())),
            _ => None,
        }
    }

    fn eval_call(&mut self, e: &Expr, func: &Expr, args: &[Expr], keywords: &[Keyword]) -> VmResult<Value> {
        match &func.kind {
            ExprKind::Name(name) => self.call_name(e, name, args, keywords),
            ExprKind::Attribute { object, name } => self.call_attribute(e, object, &name.name, args, keywords),
            _ => Err(type_err("only functions, methods and NAMESPACE.NAME can be called; functions are not values")),
        }
    }

    fn call_name(&mut self, e: &Expr, name: &str, args: &[Expr], keywords: &[Keyword]) -> VmResult<Value> {
        if let Some(callee) = self.lookup_callee(name) {
            let a = self.eval_args(args, keywords)?;
            return match callee {
                Callee::User(f) => self.call_user(&f, a, e.span),
                Callee::Std(m, f) => self.call_std(&m, &f, a),
            };
        }
        if name == "isinstance" {
            return self.eval_isinstance(args, keywords);
        }
        if builtins::is_builtin(name) {
            let a = self.eval_args(args, keywords)?;
            if !builtins::accepts_exception(name) {
                no_exc_args(&format!("{name}()"), &a)?;
            }
            return builtins::call(name, a, &mut self.meter, &mut *self.host);
        }
        if let Some(kind) = ExcKind::from_name(name)
            && self.try_load(name).is_none()
        {
            let a = self.eval_args(args, keywords)?;
            return Self::make_exception(kind, a);
        }
        match self.try_load(name) {
            Some(v) => Err(type_err(format!("'{name}' is a '{}' value, not a function", v.type_name()))),
            None => Err(name_err(name)),
        }
    }

    fn make_exception(kind: ExcKind, a: Args) -> VmResult<Value> {
        if let Some((k, _)) = a.keywords.first() {
            return Err(arg_err(format!("{}() takes no keyword arguments (got '{k}')", kind.name())));
        }
        let message = match a.positional.as_slice() {
            [] => String::new(),
            [Value::Str(s)] => s.as_str().to_string(),
            [other] => {
                return Err(type_err(format!(
                    "{}() needs a str message, not '{}'",
                    kind.name(),
                    other.type_name()
                )));
            }
            many => {
                return Err(arg_err(format!(
                    "{}() takes at most 1 argument but {} were given",
                    kind.name(),
                    many.len()
                )));
            }
        };
        Ok(Value::Exc(ExcValue::new(kind, "E_USER", message)))
    }

    fn eval_isinstance(&mut self, args: &[Expr], keywords: &[Keyword]) -> VmResult<Value> {
        if !keywords.is_empty() || args.len() != 2 {
            return Err(arg_err("isinstance() takes exactly 2 positional arguments: a value and a type name"));
        }
        let v = self.eval(&args[0])?;
        self.meter.tick()?;
        fn type_name(e: &Expr) -> Option<&str> {
            match &e.kind {
                ExprKind::Name(n) => Some(n.as_str()),
                ExprKind::None => Some("None"),
                _ => None,
            }
        }
        let bad = || {
            type_err(
                "isinstance(): the second argument must be written as int, float, str, bool, list, dict, None \
                 or a list of them such as [int, float]",
            )
        };
        let check = |e: &Expr| -> VmResult<bool> {
            type_name(e).and_then(|n| builtins::isinstance_check(&v, n)).ok_or_else(bad)
        };
        match &args[1].kind {
            ExprKind::List(names) => {
                let mut any = false;
                for n in names {
                    // Check every name so that a bad one is always reported.
                    any |= check(n)?;
                }
                Ok(Value::Bool(any))
            }
            _ => check(&args[1]).map(Value::Bool),
        }
    }

    fn call_attribute(
        &mut self,
        e: &Expr,
        object: &Expr,
        attr: &str,
        args: &[Expr],
        keywords: &[Keyword],
    ) -> VmResult<Value> {
        if let ExprKind::Name(obj_name) = &object.kind {
            self.meter.tick()?;
            if let Some(recv) = self.try_load(obj_name) {
                return self.call_method(recv, attr, args, keywords);
            }
            if RESERVED_NAMESPACES.contains(&obj_name.as_str()) {
                return self.call_api(e, obj_name, attr, args, keywords);
            }
            let cur = self.frame().module;
            enum Target {
                Std(String),
                User(Rc<FuncInfo>),
            }
            let target = match self.modules[cur].imports.get(obj_name) {
                Some(Binding::StdModule(m)) => {
                    if !stdlib::has_function(m, attr) {
                        return Err(attr_err(format!("module '{m}' has no function '{attr}'")));
                    }
                    Target::Std(m.clone())
                }
                Some(Binding::LocalModule(idx)) => match self.modules[*idx].funcs.get(attr) {
                    Some(f) => Target::User(f.clone()),
                    None => {
                        let module = &self.modules[*idx];
                        return Err(if module.globals.contains_key(attr) {
                            type_err(format!("'{}.{attr}' is a variable, not a function", module.name))
                        } else {
                            attr_err(format!("module '{}' has no function '{attr}'", module.name))
                        });
                    }
                },
                _ => return Err(self.unbound_name(obj_name)),
            };
            let a = self.eval_args(args, keywords)?;
            return match target {
                Target::Std(m) => self.call_std(&m, attr, a),
                Target::User(f) => self.call_user(&f, a, e.span),
            };
        }
        let recv = self.eval(object)?;
        self.call_method(recv, attr, args, keywords)
    }

    fn call_method(&mut self, recv: Value, attr: &str, args: &[Expr], keywords: &[Keyword]) -> VmResult<Value> {
        let a = self.eval_args(args, keywords)?;
        no_exc_args(&format!("the method {attr}()"), &a)?;
        methods::call(&recv, attr, a, &mut self.meter)
    }

    fn call_std(&mut self, module: &str, function: &str, a: Args) -> VmResult<Value> {
        no_exc_args(&format!("{module}.{function}()"), &a)?;
        let mut ctx = StdCtx { meter: &mut self.meter, host: &mut *self.host };
        stdlib::call(module, function, a, &mut ctx)
    }

    fn call_api(
        &mut self,
        e: &Expr,
        namespace: &str,
        name: &str,
        args: &[Expr],
        keywords: &[Keyword],
    ) -> VmResult<Value> {
        let a = self.eval_args(args, keywords)?;
        no_exc_args(&format!("{namespace}.{name}()"), &a)?;
        let file = self.modules[self.frame().module].file.clone();
        let request = ApiRequest { namespace, name, positional: a.positional, keywords: a.keywords, file: &file, span: e.span };
        self.host.call_api(request, &mut self.meter)
    }

    fn bind_params(def: &FuncDef, a: Args) -> VmResult<Vec<Option<Value>>> {
        let fname = &def.name.name;
        let params = &def.params;
        if a.positional.len() > params.len() {
            return Err(arg_err(format!(
                "{fname}() takes {} argument(s) but {} positional argument(s) were given",
                params.len(),
                a.positional.len()
            )));
        }
        let mut slots: Vec<Option<Value>> = vec![None; params.len()];
        for (slot, v) in slots.iter_mut().zip(a.positional) {
            *slot = Some(v);
        }
        for (k, v) in a.keywords {
            match params.iter().position(|p| p.name.name == k) {
                None => return Err(arg_err(format!("{fname}() has no parameter named '{k}'"))),
                Some(i) => {
                    if slots[i].is_some() {
                        return Err(arg_err(format!("{fname}() got more than one value for parameter '{k}'")));
                    }
                    slots[i] = Some(v);
                }
            }
        }
        Ok(slots)
    }

    fn call_user(&mut self, f: &Rc<FuncInfo>, a: Args, call_span: Span) -> VmResult<Value> {
        let def = &f.def;
        no_exc_args(&format!("the function {}()", def.name.name), &a)?;
        let hard = self.meter.limits.recursion_depth_hard;
        let catchable = self.meter.limits.recursion_depth_catchable;
        if self.depth >= hard {
            return Err(Stop::limit(LimitKind::Depth, format!("call depth exceeded the hard limit of {hard}")));
        }
        if self.depth >= catchable && !self.recursion_tripped {
            self.recursion_tripped = true;
            return Err(Stop::raise(
                ExcKind::RecursionError,
                "E_RECURSION",
                format!("call depth exceeded {catchable} in {}()", def.name.name),
            ));
        }
        let slots = Self::bind_params(def, a)?;
        let mut locals = VarMap::default();
        for (p, slot) in def.params.iter().zip(slots) {
            let v = match slot {
                Some(v) => v,
                None => match &p.default {
                    Some(d) => self.eval(d)?,
                    None => {
                        return Err(arg_err(format!(
                            "{}() is missing the required argument '{}'",
                            def.name.name, p.name.name
                        )));
                    }
                },
            };
            locals.insert(p.name.name.clone(), v);
        }
        self.frames.push(Frame { module: f.module, func: Some(f.clone()), locals, comp: Vec::new(), cur_span: call_span });
        self.depth += 1;
        let result = self.exec_block(&def.body);
        self.depth -= 1;
        if self.depth < catchable {
            self.recursion_tripped = false;
        }
        let frame = self.frames.pop();
        match result {
            Ok(Flow::Return(v)) => Ok(v),
            Ok(_) => Ok(Value::None),
            Err(stop) => {
                if let (Stop::Raise(exc), Some(frame)) = (&stop, &frame) {
                    self.push_trace(exc, f.module, &def.name.name, frame.cur_span);
                }
                Err(stop)
            }
        }
    }
}

/// Tracebacks are collected innermost-first while unwinding; callers of the
/// public API get them outermost-first (innermost frame last).
fn finish_trace(stop: Stop) -> Stop {
    if let Stop::Raise(exc) = &stop {
        exc.trace.borrow_mut().reverse();
    }
    stop
}
