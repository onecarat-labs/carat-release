//! Carat run-time values (`docs/GRAMMAR_EBNF.md` §3.3, language spec §2).
//!
//! Seven program-visible types plus the internal exception value. Lists and dicts
//! are shared, mutable reference objects (`Rc`); everything else is immutable.
//!
//! Invariants every producer of values must keep:
//! - `StrObj::chars` is the exact number of Unicode code points.
//! - Containers are only resized through the methods here, so that a mutation
//!   during iteration is detected (`E_MUTATED_DURING_ITERATION`).
//! - Dropping a deeply nested value must not recurse on the native stack
//!   (see the `Drop` impls).

use std::cell::{Cell, Ref, RefCell, RefMut};
use std::rc::Rc;

use indexmap::IndexMap;

use crate::error::ExcValue;

#[derive(Clone)]
pub enum Value {
    None,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(Rc<StrObj>),
    List(Rc<ListObj>),
    Dict(Rc<DictObj>),
    /// Exception value. Not one of the seven basic types: it can be bound to a
    /// variable, re-raised, read (`e.code`) and printed, but not stored in a
    /// container, compared or passed to a user function (TypeError).
    Exc(Rc<ExcValue>),
}

/// Immutable text with its code point count cached.
pub struct StrObj {
    text: Box<str>,
    chars: usize,
}

impl StrObj {
    pub fn new(text: impl Into<Box<str>>) -> Self {
        let text = text.into();
        let chars = if text.is_ascii() { text.len() } else { text.chars().count() };
        StrObj { text, chars }
    }
    pub fn as_str(&self) -> &str {
        &self.text
    }
    /// Length in Unicode code points (what `len()` returns).
    pub fn char_len(&self) -> usize {
        self.chars
    }
    /// True when byte offsets equal code point offsets (O(1) indexing).
    pub fn is_ascii(&self) -> bool {
        self.chars == self.text.len()
    }
}

pub struct ListObj {
    items: RefCell<Vec<Value>>,
    /// Number of active `for` loops / comprehensions iterating this list.
    iterating: Cell<u32>,
}

pub struct DictObj {
    map: RefCell<DictMap>,
    iterating: Cell<u32>,
}

/// Insertion-ordered map. Look up with `map.get("key")`; insert with `Key`.
pub type DictMap = IndexMap<Key, Value, std::hash::BuildHasherDefault<FxLikeHasher>>;

impl std::hash::Hash for StrObj {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.text.hash(state)
    }
}
impl PartialEq for StrObj {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
    }
}
impl Eq for StrObj {}

/// Dict key: a shared str that can be looked up by `&str`.
#[derive(Clone, PartialEq, Eq)]
pub struct Key(pub Rc<StrObj>);

impl Key {
    pub fn new(text: &str) -> Key {
        Key(Rc::new(StrObj::new(text)))
    }
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
    pub fn to_value(&self) -> Value {
        Value::Str(self.0.clone())
    }
}
impl std::hash::Hash for Key {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.as_str().hash(state)
    }
}
impl std::borrow::Borrow<str> for Key {
    fn borrow(&self) -> &str {
        self.0.as_str()
    }
}

/// Deterministic, seed-free string hasher (FNV-1a 64). Iteration order of a dict
/// never depends on it (IndexMap keeps insertion order); it only has to be fast
/// and reproducible. Not DoS-hardened: total work is bounded by fuel instead.
#[derive(Default)]
pub struct FxLikeHasher(u64);
impl std::hash::Hasher for FxLikeHasher {
    fn write(&mut self, bytes: &[u8]) {
        let mut h = if self.0 == 0 { 0xcbf29ce484222325 } else { self.0 };
        for b in bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x100000001b3);
        }
        self.0 = h;
    }
    fn finish(&self) -> u64 {
        self.0
    }
}

/// Error returned when a container is resized while it is being iterated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MutatedDuringIteration;

impl ListObj {
    pub fn new(items: Vec<Value>) -> Self {
        ListObj { items: RefCell::new(items), iterating: Cell::new(0) }
    }
    pub fn borrow(&self) -> Ref<'_, Vec<Value>> {
        self.items.borrow()
    }
    pub fn len(&self) -> usize {
        self.items.borrow().len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// For operations that keep the length (index assignment, sort, reverse).
    pub fn borrow_mut_same_len(&self) -> RefMut<'_, Vec<Value>> {
        self.items.borrow_mut()
    }
    /// For operations that may change the length (append, pop, insert, clear, extend, remove, del).
    pub fn borrow_mut_resize(&self) -> Result<RefMut<'_, Vec<Value>>, MutatedDuringIteration> {
        if self.iterating.get() > 0 { Err(MutatedDuringIteration) } else { Ok(self.items.borrow_mut()) }
    }
    pub fn begin_iteration(&self) {
        self.iterating.set(self.iterating.get() + 1);
    }
    pub fn end_iteration(&self) {
        self.iterating.set(self.iterating.get().saturating_sub(1));
    }
}

impl DictObj {
    pub fn new(map: DictMap) -> Self {
        DictObj { map: RefCell::new(map), iterating: Cell::new(0) }
    }
    pub fn borrow(&self) -> Ref<'_, DictMap> {
        self.map.borrow()
    }
    pub fn len(&self) -> usize {
        self.map.borrow().len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Replace the value of an existing key (never changes the size).
    pub fn replace_existing(&self, key: &str, value: Value) -> bool {
        match self.map.borrow_mut().get_mut(key) {
            Some(slot) => {
                *slot = value;
                true
            }
            None => false,
        }
    }
    /// For operations that may add or remove keys.
    pub fn borrow_mut_resize(&self) -> Result<RefMut<'_, DictMap>, MutatedDuringIteration> {
        if self.iterating.get() > 0 { Err(MutatedDuringIteration) } else { Ok(self.map.borrow_mut()) }
    }
    pub fn begin_iteration(&self) {
        self.iterating.set(self.iterating.get() + 1);
    }
    pub fn end_iteration(&self) {
        self.iterating.set(self.iterating.get().saturating_sub(1));
    }
}

// ---- Non-recursive drop -------------------------------------------------------
// `x = []` then `x = [x]` a million times builds a chain a million levels deep.
// The default recursive drop would overflow the native stack, so containers hand
// their uniquely-owned children to an explicit work list.

fn drain_into(worklist: &mut Vec<Value>, v: Value) {
    match v {
        Value::List(rc) => {
            if let Ok(obj) = Rc::try_unwrap(rc) {
                worklist.append(&mut obj.items.borrow_mut());
            }
        }
        Value::Dict(rc) => {
            if let Ok(obj) = Rc::try_unwrap(rc) {
                worklist.extend(std::mem::take(&mut *obj.map.borrow_mut()).into_values());
            }
        }
        _ => {}
    }
}

fn drop_iteratively(mut worklist: Vec<Value>) {
    while let Some(v) = worklist.pop() {
        drain_into(&mut worklist, v);
    }
}

impl Drop for ListObj {
    fn drop(&mut self) {
        let items = std::mem::take(self.items.get_mut());
        if items.iter().any(|v| matches!(v, Value::List(_) | Value::Dict(_))) {
            drop_iteratively(items);
        }
    }
}

impl Drop for DictObj {
    fn drop(&mut self) {
        let map = std::mem::take(self.map.get_mut());
        if map.values().any(|v| matches!(v, Value::List(_) | Value::Dict(_))) {
            drop_iteratively(map.into_values().collect());
        }
    }
}

// ---- Constructors and small helpers --------------------------------------------

impl Value {
    pub fn str(text: impl Into<Box<str>>) -> Value {
        Value::Str(Rc::new(StrObj::new(text)))
    }
    pub fn list(items: Vec<Value>) -> Value {
        Value::List(Rc::new(ListObj::new(items)))
    }
    pub fn dict(map: DictMap) -> Value {
        Value::Dict(Rc::new(DictObj::new(map)))
    }
    pub fn empty_dict() -> Value {
        Value::dict(DictMap::default())
    }

    /// Program-visible type name (`int`, `float`, `str`, `bool`, `list`, `dict`, `NoneType`),
    /// or the exception type name for an exception value.
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::None => "NoneType",
            Value::Bool(_) => "bool",
            Value::Int(_) => "int",
            Value::Float(_) => "float",
            Value::Str(_) => "str",
            Value::List(_) => "list",
            Value::Dict(_) => "dict",
            Value::Exc(e) => e.kind.name(),
        }
    }

    /// §3.3: None, False, 0, 0.0, "", [], {} are falsy.
    pub fn truthy(&self) -> bool {
        match self {
            Value::None => false,
            Value::Bool(b) => *b,
            Value::Int(i) => *i != 0,
            Value::Float(f) => *f != 0.0,
            Value::Str(s) => s.char_len() != 0,
            Value::List(l) => !l.is_empty(),
            Value::Dict(d) => !d.is_empty(),
            Value::Exc(_) => true,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }
}
