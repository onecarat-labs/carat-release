//! Shared helpers for the `interp_*` integration tests: a capturing Host and
//! runners that parse Carat source and execute it on the big evaluator stack.
#![allow(dead_code)]

use std::collections::BTreeMap;

use carat_core::program::{ModuleUnit, Program};
use carat_vm::error::TraceFrame;
use carat_vm::value::DictMap;
use carat_vm::{ApiRequest, ExcKind, ExcValue, Host, Interp, LimitKind, Limits, Meter, Stop, Value, VmResult};

/// Captures stdout and implements a few fake APIs to exercise every kind of stop.
#[derive(Default)]
pub struct TestHost {
    pub out: String,
    pub api_calls: Vec<String>,
}

impl Host for TestHost {
    fn write_stdout(&mut self, text: &str) -> VmResult<()> {
        self.out.push_str(text);
        Ok(())
    }
    fn unix_time(&mut self) -> f64 {
        1_800_000_000.0
    }
    fn local_utc_offset_seconds(&mut self, _unix_seconds: f64) -> i32 {
        9 * 3600
    }
    fn call_api(&mut self, request: ApiRequest<'_>, _meter: &mut Meter) -> VmResult<Value> {
        self.api_calls.push(format!("{}.{}", request.namespace, request.name));
        match (request.namespace, request.name) {
            ("RUNTIME", "EXIT") => {
                let code = match request.positional.first() {
                    Some(Value::Int(i)) => *i as i32,
                    _ => 0,
                };
                Err(Stop::Exit(code))
            }
            // Echo: [positional list, keyword dict, file label, line]
            ("RUNTIME", "ARGS") => {
                let mut kw = DictMap::default();
                for (k, v) in request.keywords {
                    kw.insert(carat_vm::value::Key::new(&k), v);
                }
                Ok(Value::list(vec![
                    Value::list(request.positional),
                    Value::dict(kw),
                    Value::str(request.file),
                    Value::Int(i64::from(request.span.line)),
                ]))
            }
            ("FILE", "READ") => Err(Stop::raise(ExcKind::FileNotFoundError, "E_FILE_NOT_FOUND", "no such file")),
            ("SKILL", "RUN") => Err(Stop::Raise(std::rc::Rc::new(ExcValue {
                kind: ExcKind::SkillError,
                code: "E_SKILL_UNKNOWN".to_string(),
                message: "state unknown".to_string(),
                attrs: vec![("execution_id", Value::str("exec-1")), ("state", Value::str("unknown"))],
                trace: Default::default(),
            }))),
            ("AI", "ASK") => Err(Stop::NotImplemented("AI.ASK".to_string())),
            ("UI", "MESSAGE") => Err(Stop::Internal("test internal error".to_string())),
            _ => Err(Stop::NotImplemented(format!("{}.{}", request.namespace, request.name))),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Ok,
    Raise { kind: ExcKind, code: String, message: String, trace: Vec<TraceFrame> },
    Limit(LimitKind),
    Exit(i32),
    NotImplemented(String),
    Internal(String),
}

impl Outcome {
    pub fn from_stop(stop: Stop) -> Outcome {
        match stop {
            Stop::Raise(e) => Outcome::Raise {
                kind: e.kind,
                code: e.code.clone(),
                message: e.message.clone(),
                trace: e.trace.borrow().clone(),
            },
            Stop::Limit { kind, .. } => Outcome::Limit(kind),
            Stop::Exit(c) => Outcome::Exit(c),
            Stop::NotImplemented(s) => Outcome::NotImplemented(s),
            Stop::Internal(s) => Outcome::Internal(s),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Run {
    pub out: String,
    pub outcome: Outcome,
    pub fuel_used: u64,
}

pub fn parse(file: &str, src: &str) -> carat_core::ast::Module {
    let outcome = carat_core::parse_source(file, src.as_bytes());
    if !outcome.ok() {
        panic!("test source does not parse:\n{src}\n{:#?}", outcome.diagnostics);
    }
    outcome.module.expect("module")
}

pub fn program(src: &str, modules: &[(&str, &str)]) -> Program {
    let mut map = BTreeMap::new();
    for (name, text) in modules {
        let file = format!("{name}.carat");
        map.insert(name.to_string(), ModuleUnit { name: name.to_string(), file: file.clone(), ast: parse(&file, text) });
    }
    Program {
        entry: ModuleUnit { name: "__main__".to_string(), file: "main.carat".to_string(), ast: parse("main.carat", src) },
        modules: map,
    }
}

/// Limits for ordinary tests: small fuel so that a runaway test fails quickly.
pub fn test_limits() -> Limits {
    Limits { fuel_instructions: 50_000_000, ..Limits::default() }
}

pub fn run_full(src: &str, modules: &[(&str, &str)], limits: Limits) -> Run {
    let src = src.to_string();
    let modules: Vec<(String, String)> = modules.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    carat_vm::run_on_big_stack(move || {
        let refs: Vec<(&str, &str)> = modules.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let program = program(&src, &refs);
        let mut host = TestHost::default();
        let (outcome, fuel_used) = {
            let mut interp = Interp::new(program, &mut host, limits);
            let r = interp.run();
            let fuel = interp.meter().fuel_used();
            (
                match r {
                    Ok(()) => Outcome::Ok,
                    Err(stop) => Outcome::from_stop(stop),
                },
                fuel,
            )
        };
        Run { out: host.out, outcome, fuel_used }
    })
}

pub fn run(src: &str) -> Run {
    run_full(src, &[], test_limits())
}

pub fn run_limits(src: &str, limits: Limits) -> Run {
    run_full(src, &[], limits)
}

/// Run and require normal completion; returns stdout.
#[track_caller]
pub fn out(src: &str) -> String {
    let r = run(src);
    assert_eq!(r.outcome, Outcome::Ok, "program failed:\n{src}\nstdout so far:\n{}", r.out);
    r.out
}

/// Run and require stdout to be exactly `expected` (a trailing newline is added to `expected`).
#[track_caller]
pub fn check(src: &str, expected: &str) {
    let got = out(src);
    let mut want = expected.to_string();
    if !want.is_empty() {
        want.push('\n');
    }
    assert_eq!(got, want, "unexpected output for:\n{src}");
}

/// `print(<expr>)` for each (expr, expected text) pair.
#[track_caller]
pub fn check_exprs(cases: &[(&str, &str)]) {
    for (expr, expected) in cases {
        let r = run(&format!("print({expr})\n"));
        assert_eq!(r.outcome, Outcome::Ok, "expression failed: {expr}");
        assert_eq!(r.out, format!("{expected}\n"), "expression: {expr}");
    }
}

/// Run and require an uncaught exception of this kind and code; returns the run.
#[track_caller]
pub fn raises(src: &str, kind: ExcKind, code: &str) -> Run {
    let r = run(src);
    match &r.outcome {
        Outcome::Raise { kind: k, code: c, .. } if *k == kind && c == code => {}
        other => panic!("expected {kind:?}/{code}, got {other:?}\nsource:\n{src}\nstdout:\n{}", r.out),
    }
    r
}

/// Each expression statement must raise the given kind/code.
#[track_caller]
pub fn exprs_raise(cases: &[&str], kind: ExcKind, code: &str) {
    for expr in cases {
        raises(&format!("x = {expr}\n"), kind, code);
    }
}

#[track_caller]
pub fn limit(src: &str, limits: Limits, kind: LimitKind) -> Run {
    let r = run_limits(src, limits);
    assert_eq!(r.outcome, Outcome::Limit(kind), "source:\n{src}\nstdout:\n{}", r.out);
    r
}
