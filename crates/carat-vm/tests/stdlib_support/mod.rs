//! Shared helpers of the `stdlib_*` integration tests: a tiny Host and value
//! constructors. The tests call `carat_vm::stdlib::call` directly.
#![allow(dead_code)]

use carat_vm::stdlib::{self, Args, StdCtx};
use carat_vm::value::{DictMap, Key};
use carat_vm::{ApiRequest, Host, LimitKind, Limits, Meter, Stop, Value, VmResult};

pub struct TestHost {
    pub now: f64,
    pub offset: i32,
}

impl Host for TestHost {
    fn write_stdout(&mut self, _text: &str) -> VmResult<()> {
        Ok(())
    }
    fn unix_time(&mut self) -> f64 {
        self.now
    }
    fn local_utc_offset_seconds(&mut self, _unix_seconds: f64) -> i32 {
        self.offset
    }
    fn call_api(&mut self, request: ApiRequest<'_>, _meter: &mut Meter) -> VmResult<Value> {
        Err(Stop::NotImplemented(format!("{}.{}", request.namespace, request.name)))
    }
}

pub struct Env {
    pub meter: Meter,
    pub host: TestHost,
}

impl Env {
    pub fn new() -> Env {
        Env::with_limits(Limits::default())
    }
    pub fn with_limits(limits: Limits) -> Env {
        // 2026-12-08T10:12:15.5Z, local time UTC+9.
        Env { meter: Meter::new(limits), host: TestHost { now: 1_796_724_735.5, offset: 9 * 3600 } }
    }
    pub fn call_kw(&mut self, module: &str, function: &str, positional: Vec<Value>, keywords: Vec<(&str, Value)>) -> VmResult<Value> {
        let args = Args { positional, keywords: keywords.into_iter().map(|(k, v)| (k.to_string(), v)).collect() };
        let mut ctx = StdCtx { meter: &mut self.meter, host: &mut self.host };
        stdlib::call(module, function, args, &mut ctx)
    }
    pub fn call(&mut self, module: &str, function: &str, positional: Vec<Value>) -> VmResult<Value> {
        self.call_kw(module, function, positional, Vec::new())
    }
}

pub fn s(text: &str) -> Value {
    Value::str(text)
}
pub fn i(n: i64) -> Value {
    Value::Int(n)
}
pub fn f(x: f64) -> Value {
    Value::Float(x)
}
pub fn b(x: bool) -> Value {
    Value::Bool(x)
}
pub fn none() -> Value {
    Value::None
}
pub fn list(items: Vec<Value>) -> Value {
    Value::list(items)
}
pub fn dict(items: Vec<(&str, Value)>) -> Value {
    let mut map = DictMap::default();
    for (k, v) in items {
        map.insert(Key::new(k), v);
    }
    Value::dict(map)
}

pub fn describe(stop: &Stop) -> String {
    match stop {
        Stop::Raise(e) => format!("{} [{}] {}", e.kind.name(), e.code, e.message),
        Stop::Limit { kind, detail } => format!("limit {} {detail}", kind.code()),
        Stop::Exit(code) => format!("exit {code}"),
        Stop::NotImplemented(what) => format!("not implemented {what}"),
        Stop::Internal(what) => format!("INTERNAL {what}"),
    }
}

/// Unwrap a successful result.
#[track_caller]
pub fn ok(result: VmResult<Value>) -> Value {
    match result {
        Ok(v) => v,
        Err(stop) => panic!("expected a value, got {}", describe(&stop)),
    }
}

/// Python `repr` of a successful result (exact comparison of type and value).
#[track_caller]
pub fn show(result: VmResult<Value>) -> String {
    let v = ok(result);
    let mut meter = Meter::new(Limits::default());
    match carat_vm::fmt::to_repr(&v, &mut meter) {
        Ok(text) => text,
        Err(stop) => panic!("repr failed: {}", describe(&stop)),
    }
}

/// The text of a successful str result.
#[track_caller]
pub fn text(result: VmResult<Value>) -> String {
    match ok(result) {
        Value::Str(s) => s.as_str().to_string(),
        other => panic!("expected a str, got {}", other.type_name()),
    }
}

/// Assert a catchable exception of the given type and code; returns the message.
#[track_caller]
pub fn raises(result: VmResult<Value>, kind: &str, code: &str) -> String {
    match result {
        Err(Stop::Raise(e)) => {
            assert_eq!((e.kind.name(), e.code.as_str()), (kind, code), "message: {}", e.message);
            assert!(!e.message.is_empty());
            e.message.clone()
        }
        Err(other) => panic!("expected {kind} [{code}], got {}", describe(&other)),
        Ok(_) => panic!("expected {kind} [{code}], got a value"),
    }
}

/// Assert an uncatchable limit stop.
#[track_caller]
pub fn limit(result: VmResult<Value>, wanted: LimitKind) {
    match result {
        Err(Stop::Limit { kind, .. }) => assert_eq!(kind, wanted),
        Err(other) => panic!("expected limit {}, got {}", wanted.code(), describe(&other)),
        Ok(_) => panic!("expected limit {}, got a value", wanted.code()),
    }
}
