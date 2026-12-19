//! Tables built from `api/stdlib.json` and `api/errors.json`. Missing or
//! malformed entries are skipped; nothing here panics on unexpected JSON.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use serde_json::Value;

use crate::types::{ALL, DICT, LIST, STR, parse_contract_type};

#[derive(Debug)]
pub struct ParamSig {
    pub name: String,
    pub required: bool,
    pub kw_only: bool,
    /// Kinds accepted ([`ALL`] when unannotated / `any`).
    pub accept: u8,
    /// Annotation text for messages.
    pub ty_text: String,
}

/// Call signature of a user function, built-in, method or module function.
#[derive(Debug)]
pub struct Sig {
    /// Name as written in a call (`f`, `len`, `math.sqrt`, `str.split`).
    pub name: String,
    pub params: Vec<ParamSig>,
    /// Name of the parameter collecting any number of positional values.
    pub variadic: Option<String>,
    /// Arbitrary keyword arguments are accepted (`str.format`).
    pub any_keywords: bool,
    pub returns: u8,
    pub returns_annotated: bool,
    /// Defined with `def` in Carat source.
    pub user: bool,
}

impl Sig {
    /// `f(a, b=..., *, key=...)` style text for hints.
    pub fn usage(&self) -> String {
        let mut parts = Vec::new();
        if let Some(v) = &self.variadic {
            parts.push(format!("{v}, ..."));
        }
        for p in &self.params {
            let mut s = p.name.clone();
            if p.kw_only || !p.required {
                s.push_str("=...");
            }
            parts.push(s);
        }
        format!("{}({})", self.name, parts.join(", "))
    }
}

#[derive(Debug, Default)]
pub struct StdModule {
    pub functions: BTreeMap<String, Rc<Sig>>,
    pub constants: BTreeMap<String, u8>,
}

/// Kind bit, type name and methods of one basic type.
pub type MethodTable = (u8, &'static str, BTreeMap<String, Rc<Sig>>);

#[derive(Debug, Default)]
pub struct Std {
    pub builtins: BTreeMap<String, Rc<Sig>>,
    /// (kind, type name, methods) for str, list and dict.
    pub methods: Vec<MethodTable>,
    pub modules: BTreeMap<String, StdModule>,
    pub exceptions: BTreeSet<String>,
    /// Read-only attributes of exception values (`code`, `message`, ...).
    pub exception_attrs: BTreeSet<String>,
}

fn sig_from(display: String, v: &Value) -> Sig {
    let kw_only: Vec<&str> =
        v.get("kw_only").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let mut params = Vec::new();
    if let Some(list) = v.get("params").and_then(Value::as_array) {
        for p in list {
            let Some(arr) = p.as_array() else { continue };
            let Some(name) = arr.first().and_then(Value::as_str) else { continue };
            let ty_text = arr.get(1).and_then(Value::as_str).unwrap_or("any").to_string();
            params.push(ParamSig {
                name: name.to_string(),
                required: arr.len() < 3,
                kw_only: kw_only.contains(&name),
                accept: parse_contract_type(&ty_text),
                ty_text,
            });
        }
    }
    let variadic = v.get("variadic").and_then(Value::as_str).map(str::to_string);
    let returns = v.get("returns").and_then(Value::as_str).map(parse_contract_type).unwrap_or(ALL);
    Sig { any_keywords: false, name: display, params, variadic, returns, returns_annotated: true, user: false }
}

fn sigs(prefix: &str, v: Option<&Value>) -> BTreeMap<String, Rc<Sig>> {
    let mut out = BTreeMap::new();
    if let Some(obj) = v.and_then(Value::as_object) {
        for (name, spec) in obj {
            let display = if prefix.is_empty() { name.clone() } else { format!("{prefix}.{name}") };
            let mut sig = sig_from(display, spec);
            // `"{name}".format(name=...)` takes free keyword arguments.
            if prefix == "str" && name == "format" {
                sig.any_keywords = true;
            }
            out.insert(name.clone(), Rc::new(sig));
        }
    }
    out
}

impl Std {
    pub fn from_contracts(stdlib: &Value, errors: &Value) -> Std {
        let mut std = Std { builtins: sigs("", stdlib.get("builtins")), ..Std::default() };
        let methods = stdlib.get("methods");
        for (kind, name) in [(STR, "str"), (LIST, "list"), (DICT, "dict")] {
            std.methods.push((kind, name, sigs(name, methods.and_then(|m| m.get(name)))));
        }
        if let Some(mods) = stdlib.get("pure_modules").and_then(Value::as_object) {
            for (mname, spec) in mods {
                let mut module = StdModule { functions: sigs(mname, spec.get("functions")), ..StdModule::default() };
                if let Some(consts) = spec.get("constants").and_then(Value::as_object) {
                    for (c, ty) in consts {
                        module.constants.insert(c.clone(), ty.as_str().map(parse_contract_type).unwrap_or(ALL));
                    }
                }
                std.modules.insert(mname.clone(), module);
            }
        }
        if let Some(excs) = errors.get("exceptions").and_then(Value::as_object) {
            for (name, spec) in excs {
                std.exceptions.insert(name.clone());
                if let Some(attrs) = spec.get("attributes").and_then(Value::as_array) {
                    std.exception_attrs.extend(attrs.iter().filter_map(Value::as_str).map(str::to_string));
                }
            }
        }
        std.exception_attrs.insert("code".to_string());
        std.exception_attrs.insert("message".to_string());
        std
    }

    /// True when some basic type has a method of this name.
    pub fn is_method_name(&self, name: &str) -> bool {
        self.methods.iter().any(|(_, _, t)| t.contains_key(name))
    }
}
