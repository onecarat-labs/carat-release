//! Exceptions and the ways execution can stop (`api/errors.json`).

use std::rc::Rc;

use carat_core::Span;

use crate::value::Value;

macro_rules! exc_kinds {
    ($( $name:ident => $parent:expr ),* $(,)?) => {
        /// Exception types of `api/errors.json#exceptions`. Keep identical to that list
        /// (a test in `tests/` compares them).
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum ExcKind { $( $name ),* }
        impl ExcKind {
            pub const ALL: &'static [ExcKind] = &[ $( ExcKind::$name ),* ];
            pub fn name(self) -> &'static str {
                match self { $( ExcKind::$name => stringify!($name) ),* }
            }
            pub fn parent(self) -> Option<ExcKind> {
                match self { $( ExcKind::$name => $parent ),* }
            }
            pub fn from_name(name: &str) -> Option<ExcKind> {
                match name { $( stringify!($name) => Some(ExcKind::$name), )* _ => None }
            }
        }
    };
}

exc_kinds! {
    Exception => None,
    TypeError => Some(ExcKind::Exception),
    ValueError => Some(ExcKind::Exception),
    KeyError => Some(ExcKind::Exception),
    IndexError => Some(ExcKind::Exception),
    NameError => Some(ExcKind::Exception),
    AttributeError => Some(ExcKind::Exception),
    ZeroDivisionError => Some(ExcKind::Exception),
    OverflowError => Some(ExcKind::Exception),
    RecursionError => Some(ExcKind::Exception),
    AssertionError => Some(ExcKind::Exception),
    ImportError => Some(ExcKind::Exception),
    FileError => Some(ExcKind::Exception),
    FileNotFoundError => Some(ExcKind::FileError),
    FileExistsError => Some(ExcKind::FileError),
    PermissionError => Some(ExcKind::Exception),
    TimeoutError => Some(ExcKind::Exception),
    CancelledError => Some(ExcKind::Exception),
    HeadlessError => Some(ExcKind::Exception),
    ModelError => Some(ExcKind::Exception),
    SkillError => Some(ExcKind::Exception),
    CheckpointError => Some(ExcKind::Exception),
    WindowError => Some(ExcKind::Exception),
}

impl ExcKind {
    /// True when `except <handler>` catches an exception of kind `self`.
    pub fn is_a(self, handler: ExcKind) -> bool {
        let mut k = Some(self);
        while let Some(cur) = k {
            if cur == handler {
                return true;
            }
            k = cur.parent();
        }
        false
    }

    /// Extra read-only attributes besides `code` and `message` (`api/errors.json`).
    pub fn extra_attributes(self) -> &'static [&'static str] {
        match self {
            ExcKind::ModelError => &["model", "job_index"],
            // Set only when one job of AI.PARALLEL caused the error; None otherwise.
            ExcKind::PermissionError | ExcKind::TimeoutError => &["job_index"],
            ExcKind::SkillError => &["skill_id", "execution_id", "state"],
            ExcKind::CheckpointError => &["key", "saved_version"],
            _ => &[],
        }
    }
}

/// One line of a traceback, innermost last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceFrame {
    pub file: String,
    pub function: String,
    pub span: Span,
}

/// A catchable exception value.
pub struct ExcValue {
    pub kind: ExcKind,
    /// Stable code such as `E_ZERO_DIVISION`; `E_USER` for `raise X("...")` in a program.
    pub code: String,
    pub message: String,
    /// Values of `kind.extra_attributes()`; missing ones read as None.
    pub attrs: Vec<(&'static str, Value)>,
    /// Where it was raised (filled by the interpreter when it first propagates).
    pub trace: std::cell::RefCell<Vec<TraceFrame>>,
}

impl ExcValue {
    pub fn new(kind: ExcKind, code: impl Into<String>, message: impl Into<String>) -> Rc<ExcValue> {
        Rc::new(ExcValue { kind, code: code.into(), message: message.into(), attrs: Vec::new(), trace: Default::default() })
    }
    pub fn attr(&self, name: &str) -> Option<Value> {
        match name {
            "code" => Some(Value::str(self.code.as_str())),
            "message" => Some(Value::str(self.message.as_str())),
            _ if self.kind.extra_attributes().contains(&name) => {
                Some(self.attrs.iter().find(|(k, _)| *k == name).map(|(_, v)| v.clone()).unwrap_or(Value::None))
            }
            _ => None,
        }
    }
}

/// Uncatchable limit stops (`api/errors.json#uncatchable`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitKind {
    Fuel,
    Deadline,
    Memory,
    Depth,
}

impl LimitKind {
    pub fn code(self) -> &'static str {
        match self {
            LimitKind::Fuel => "E_LIMIT_FUEL",
            LimitKind::Deadline => "E_LIMIT_DEADLINE",
            LimitKind::Memory => "E_LIMIT_MEMORY",
            LimitKind::Depth => "E_LIMIT_DEPTH",
        }
    }
}

/// Why evaluation stopped abnormally. Only `Raise` can be caught by `except`.
pub enum Stop {
    Raise(Rc<ExcValue>),
    /// Uncatchable. `finally` blocks do NOT run.
    Limit { kind: LimitKind, detail: String },
    /// `RUNTIME.EXIT(code)`. Uncatchable; `finally` blocks DO run while unwinding.
    Exit(i32),
    /// The program called something this build does not implement yet
    /// (a reserved-namespace API before its gate). Uncatchable; process exit code 106.
    NotImplemented(String),
    /// Runtime bug. Uncatchable; process exit code 120.
    Internal(String),
}

pub type VmResult<T> = Result<T, Stop>;

impl Stop {
    pub fn raise(kind: ExcKind, code: &str, message: impl Into<String>) -> Stop {
        Stop::Raise(ExcValue::new(kind, code, message))
    }
    pub fn type_error(code: &str, message: impl Into<String>) -> Stop {
        Stop::raise(ExcKind::TypeError, code, message)
    }
    pub fn value_error(code: &str, message: impl Into<String>) -> Stop {
        Stop::raise(ExcKind::ValueError, code, message)
    }
    pub fn limit(kind: LimitKind, detail: impl Into<String>) -> Stop {
        Stop::Limit { kind, detail: detail.into() }
    }
}
