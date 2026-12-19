//! Offline JSON Schema subset validator.
//!
//! Used for Carat API arguments (`api/catalog.json`), manifests and Skill
//! schemas. By construction it can only follow local references
//! (`#/...`); there is no code path that fetches anything.
//!
//! Two keyword sets exist:
//! - [`Mode::User`]: the subset allowed in user-supplied schemas
//!   (`api/errors.json#json_schema_subset`).
//! - [`Mode::Internal`]: additionally `oneOf`, `anyOf`, `allOf`, `not`,
//!   `if`/`then`/`else`, used by the contract files themselves.
//!
//! Unknown keywords are errors in both modes, never ignored.

use regex::Regex;
use serde_json::Value;

/// Maximum schema/instance recursion depth (also bounds `$ref` cycles).
const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    User,
    Internal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaError {
    /// JSON-pointer-like location in the instance (or in the schema for `check_schema`).
    pub path: String,
    pub message: String,
}

impl std::fmt::Display for SchemaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let path = if self.path.is_empty() { "/" } else { &self.path };
        write!(f, "{path}: {}", self.message)
    }
}

const USER_KEYWORDS: &[&str] = &[
    "type", "properties", "required", "additionalProperties", "items", "minItems", "maxItems", "uniqueItems", "enum",
    "const", "minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum", "minLength", "maxLength", "pattern",
    "description", "title", "default", "$defs", "$ref",
];
const INTERNAL_EXTRA: &[&str] = &["oneOf", "anyOf", "allOf", "not", "if", "then", "else", "$schema"];
const TYPE_NAMES: &[&str] = &["object", "array", "string", "integer", "number", "boolean", "null"];

/// Check that `schema` only uses supported keywords and well-formed values.
pub fn check_schema(schema: &Value, mode: Mode) -> Vec<SchemaError> {
    check_schema_with_root(schema, schema, mode)
}

/// Like [`check_schema`] for a sub-schema whose `$ref`s resolve against `root`.
pub fn check_schema_with_root(root: &Value, schema: &Value, mode: Mode) -> Vec<SchemaError> {
    let mut errors = Vec::new();
    check_node(root, schema, mode, "", 0, &mut errors);
    errors
}

fn check_node(root: &Value, node: &Value, mode: Mode, path: &str, depth: usize, errors: &mut Vec<SchemaError>) {
    let mut err = |p: &str, m: String| errors.push(SchemaError { path: p.to_string(), message: m });
    if depth > MAX_DEPTH {
        err(path, "schema nesting too deep".into());
        return;
    }
    let obj = match node {
        Value::Bool(_) if mode == Mode::Internal => return,
        Value::Object(o) => o,
        _ => {
            err(path, "schema must be an object".into());
            return;
        }
    };
    for (key, value) in obj {
        let here = format!("{path}/{key}");
        let known = USER_KEYWORDS.contains(&key.as_str()) || (mode == Mode::Internal && INTERNAL_EXTRA.contains(&key.as_str()));
        if !known {
            errors.push(SchemaError { path: here, message: format!("unsupported keyword `{key}`") });
            continue;
        }
        match key.as_str() {
            "type" => {
                let names: Vec<&Value> = match value {
                    Value::Array(a) => a.iter().collect(),
                    v => vec![v],
                };
                for n in names {
                    if !n.as_str().is_some_and(|s| TYPE_NAMES.contains(&s)) {
                        errors.push(SchemaError { path: here.clone(), message: format!("unknown type {n}") });
                    }
                }
            }
            "properties" | "$defs" => match value {
                Value::Object(map) => {
                    for (name, sub) in map {
                        check_node(root, sub, mode, &format!("{here}/{name}"), depth + 1, errors);
                    }
                }
                _ => errors.push(SchemaError { path: here, message: "must be an object".into() }),
            },
            "items" | "not" | "if" | "then" | "else" => check_node(root, value, mode, &here, depth + 1, errors),
            "additionalProperties" => {
                if !value.is_boolean() {
                    check_node(root, value, mode, &here, depth + 1, errors);
                }
            }
            "oneOf" | "anyOf" | "allOf" => match value {
                Value::Array(list) if !list.is_empty() => {
                    for (i, sub) in list.iter().enumerate() {
                        check_node(root, sub, mode, &format!("{here}/{i}"), depth + 1, errors);
                    }
                }
                _ => errors.push(SchemaError { path: here, message: "must be a non-empty array".into() }),
            },
            "required" => {
                if !value.as_array().is_some_and(|a| a.iter().all(Value::is_string)) {
                    errors.push(SchemaError { path: here, message: "must be an array of strings".into() });
                }
            }
            "enum" => {
                if !value.is_array() {
                    errors.push(SchemaError { path: here, message: "must be an array".into() });
                }
            }
            "pattern" => match value.as_str().map(Regex::new) {
                Some(Ok(_)) => {}
                Some(Err(e)) => errors.push(SchemaError { path: here, message: format!("invalid or unsupported pattern: {e}") }),
                None => errors.push(SchemaError { path: here, message: "must be a string".into() }),
            },
            "$ref" => match value.as_str() {
                Some(r) => {
                    let allowed = if mode == Mode::User { r.starts_with("#/$defs/") } else { r.starts_with("#/") };
                    if !allowed {
                        errors.push(SchemaError { path: here, message: format!("only local references are supported, got `{r}`") });
                    } else if resolve(root, r).is_none() {
                        errors.push(SchemaError { path: here, message: format!("unresolved reference `{r}`") });
                    }
                }
                None => errors.push(SchemaError { path: here, message: "must be a string".into() }),
            },
            "minItems" | "maxItems" | "minLength" | "maxLength" => {
                if value.as_u64().is_none() {
                    errors.push(SchemaError { path: here, message: "must be a non-negative integer".into() });
                }
            }
            "minimum" | "maximum" | "exclusiveMinimum" | "exclusiveMaximum" => {
                if !value.is_number() {
                    errors.push(SchemaError { path: here, message: "must be a number".into() });
                }
            }
            "uniqueItems" => {
                if !value.is_boolean() {
                    errors.push(SchemaError { path: here, message: "must be a boolean".into() });
                }
            }
            _ => {}
        }
    }
}

fn resolve<'a>(root: &'a Value, reference: &str) -> Option<&'a Value> {
    let pointer = reference.strip_prefix('#')?;
    root.pointer(pointer)
}

/// Validate `instance` against `schema`. `$ref` is resolved against `schema` itself.
pub fn validate(schema: &Value, instance: &Value) -> Vec<SchemaError> {
    validate_with_root(schema, schema, instance)
}

/// Validate `instance` against `schema`, resolving `$ref` against `root`
/// (for sub-schemas that live inside a larger document such as the catalog).
pub fn validate_with_root(root: &Value, schema: &Value, instance: &Value) -> Vec<SchemaError> {
    let mut errors = Vec::new();
    walk(root, schema, instance, "", 0, &mut errors);
    errors
}

fn type_matches(name: &str, v: &Value) -> bool {
    match name {
        "object" => v.is_object(),
        "array" => v.is_array(),
        "string" => v.is_string(),
        "boolean" => v.is_boolean(),
        "null" => v.is_null(),
        "integer" => v.is_i64() || v.is_u64(),
        "number" => v.is_number(),
        _ => false,
    }
}

fn walk(root: &Value, schema: &Value, inst: &Value, path: &str, depth: usize, errors: &mut Vec<SchemaError>) {
    let mut fail = |m: String| errors.push(SchemaError { path: path.to_string(), message: m });
    if depth > MAX_DEPTH {
        fail("nesting too deep".into());
        return;
    }
    let obj = match schema {
        Value::Bool(true) => return,
        Value::Bool(false) => {
            fail("no value is allowed here".into());
            return;
        }
        Value::Object(o) => o,
        _ => {
            fail("invalid schema node".into());
            return;
        }
    };

    if let Some(r) = obj.get("$ref").and_then(Value::as_str) {
        match resolve(root, r) {
            Some(target) => walk(root, target, inst, path, depth + 1, errors),
            None => errors.push(SchemaError { path: path.to_string(), message: format!("unresolved reference `{r}`") }),
        }
    }
    if let Some(t) = obj.get("type") {
        let ok = match t {
            Value::String(s) => type_matches(s, inst),
            Value::Array(a) => a.iter().filter_map(Value::as_str).any(|s| type_matches(s, inst)),
            _ => false,
        };
        if !ok {
            errors.push(SchemaError { path: path.to_string(), message: format!("expected type {t}") });
            return;
        }
    }
    if let Some(c) = obj.get("const") {
        if c != inst {
            errors.push(SchemaError { path: path.to_string(), message: format!("must equal {c}") });
        }
    }
    if let Some(Value::Array(options)) = obj.get("enum") {
        if !options.contains(inst) {
            errors.push(SchemaError { path: path.to_string(), message: format!("must be one of {}", Value::Array(options.clone())) });
        }
    }
    if let Some(n) = inst.as_f64() {
        let checks: [(&str, fn(f64, f64) -> bool, &str); 4] = [
            ("minimum", |n, b| n >= b, ">="),
            ("maximum", |n, b| n <= b, "<="),
            ("exclusiveMinimum", |n, b| n > b, ">"),
            ("exclusiveMaximum", |n, b| n < b, "<"),
        ];
        for (key, ok, sym) in checks {
            if let Some(bound) = obj.get(key).and_then(Value::as_f64) {
                if !ok(n, bound) {
                    errors.push(SchemaError { path: path.to_string(), message: format!("must be {sym} {bound}") });
                }
            }
        }
    }
    if let Some(s) = inst.as_str() {
        let len = s.chars().count() as u64;
        if obj.get("minLength").and_then(Value::as_u64).is_some_and(|m| len < m) {
            errors.push(SchemaError { path: path.to_string(), message: "string is too short".into() });
        }
        if obj.get("maxLength").and_then(Value::as_u64).is_some_and(|m| len > m) {
            errors.push(SchemaError { path: path.to_string(), message: "string is too long".into() });
        }
        if let Some(p) = obj.get("pattern").and_then(Value::as_str) {
            match Regex::new(p) {
                Ok(re) if re.is_match(s) => {}
                Ok(_) => errors.push(SchemaError { path: path.to_string(), message: format!("does not match pattern {p}") }),
                Err(e) => errors.push(SchemaError { path: path.to_string(), message: format!("invalid pattern in schema: {e}") }),
            }
        }
    }
    if let Some(items) = inst.as_array() {
        let len = items.len() as u64;
        if obj.get("minItems").and_then(Value::as_u64).is_some_and(|m| len < m) {
            errors.push(SchemaError { path: path.to_string(), message: "too few items".into() });
        }
        if obj.get("maxItems").and_then(Value::as_u64).is_some_and(|m| len > m) {
            errors.push(SchemaError { path: path.to_string(), message: "too many items".into() });
        }
        if obj.get("uniqueItems") == Some(&Value::Bool(true)) {
            for (i, a) in items.iter().enumerate() {
                if items[..i].contains(a) {
                    errors.push(SchemaError { path: format!("{path}/{i}"), message: "duplicate item".into() });
                }
            }
        }
        if let Some(item_schema) = obj.get("items") {
            for (i, item) in items.iter().enumerate() {
                walk(root, item_schema, item, &format!("{path}/{i}"), depth + 1, errors);
            }
        }
    }
    if let Some(map) = inst.as_object() {
        let props = obj.get("properties").and_then(Value::as_object);
        if let Some(Value::Array(required)) = obj.get("required") {
            for name in required.iter().filter_map(Value::as_str) {
                if !map.contains_key(name) {
                    errors.push(SchemaError { path: path.to_string(), message: format!("missing required property `{name}`") });
                }
            }
        }
        for (name, value) in map {
            let sub_path = format!("{path}/{name}");
            match props.and_then(|p| p.get(name)) {
                Some(sub) => walk(root, sub, value, &sub_path, depth + 1, errors),
                None => match obj.get("additionalProperties") {
                    Some(Value::Bool(false)) => errors.push(SchemaError { path: sub_path, message: "unknown property".into() }),
                    Some(extra @ Value::Object(_)) => walk(root, extra, value, &sub_path, depth + 1, errors),
                    _ => {}
                },
            }
        }
    }

    let matches = |sub: &Value| {
        let mut scratch = Vec::new();
        walk(root, sub, inst, path, depth + 1, &mut scratch);
        scratch.is_empty()
    };
    if let Some(Value::Array(list)) = obj.get("allOf") {
        for sub in list {
            walk(root, sub, inst, path, depth + 1, errors);
        }
    }
    if let Some(Value::Array(list)) = obj.get("anyOf") {
        if !list.iter().any(&matches) {
            errors.push(SchemaError { path: path.to_string(), message: "does not match any allowed form".into() });
        }
    }
    if let Some(Value::Array(list)) = obj.get("oneOf") {
        let count = list.iter().filter(|s| matches(s)).count();
        if count != 1 {
            errors.push(SchemaError { path: path.to_string(), message: format!("must match exactly one allowed form (matched {count})") });
        }
    }
    if let Some(sub) = obj.get("not") {
        if matches(sub) {
            errors.push(SchemaError { path: path.to_string(), message: "matches a forbidden form".into() });
        }
    }
    if let Some(cond) = obj.get("if") {
        let branch = if matches(cond) { obj.get("then") } else { obj.get("else") };
        if let Some(sub) = branch {
            walk(root, sub, inst, path, depth + 1, errors);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn basic_types_and_ranges() {
        let s = json!({"type": "object", "required": ["a"], "additionalProperties": false,
            "properties": {"a": {"type": "integer", "minimum": 1, "maximum": 3}, "b": {"type": ["string", "null"], "maxLength": 2}}});
        assert!(validate(&s, &json!({"a": 2, "b": "日本"})).is_empty());
        assert!(validate(&s, &json!({"a": 2, "b": null})).is_empty());
        assert_eq!(validate(&s, &json!({"a": 4})).len(), 1);
        assert_eq!(validate(&s, &json!({"a": 1.5})).len(), 1);
        assert_eq!(validate(&s, &json!({"b": "x"})).len(), 1);
        assert_eq!(validate(&s, &json!({"a": 1, "c": 0})).len(), 1);
        assert_eq!(validate(&s, &json!({"a": 1, "b": "日本語"})).len(), 1);
    }

    #[test]
    fn arrays_enum_pattern() {
        let s = json!({"type": "array", "minItems": 1, "uniqueItems": true, "items": {"type": "string", "pattern": "^[a-z]+$", "enum": ["a", "b", "zz"]}});
        assert!(validate(&s, &json!(["a", "zz"])).is_empty());
        assert!(!validate(&s, &json!([])).is_empty());
        assert!(!validate(&s, &json!(["a", "a"])).is_empty());
        assert!(!validate(&s, &json!(["c"])).is_empty());
    }

    #[test]
    fn local_refs_and_combinators() {
        let s = json!({"$defs": {"id": {"type": "string", "minLength": 1}},
            "type": "object", "properties": {"x": {"$ref": "#/$defs/id"}, "y": {"oneOf": [{"type": "null"}, {"$ref": "#/$defs/id"}]}},
            "allOf": [{"if": {"properties": {"x": {"const": "k"}}, "required": ["x"]}, "then": {"required": ["y"]}}],
            "not": {"required": ["z"]}});
        assert!(check_schema(&s, Mode::Internal).is_empty());
        assert!(validate(&s, &json!({"x": "a"})).is_empty());
        assert!(!validate(&s, &json!({"x": ""})).is_empty());
        assert!(!validate(&s, &json!({"x": "k"})).is_empty());
        assert!(validate(&s, &json!({"x": "k", "y": null})).is_empty());
        assert!(!validate(&s, &json!({"z": 1})).is_empty());
    }

    #[test]
    fn user_mode_rejects_remote_refs_and_unknown_keywords() {
        let remote = json!({"type": "object", "properties": {"a": {"$ref": "https://example.com/s.json"}}});
        assert!(!check_schema(&remote, Mode::User).is_empty());
        assert!(!check_schema(&remote, Mode::Internal).is_empty());
        for kw in ["oneOf", "format", "patternProperties", "$id", "$dynamicRef"] {
            let s = json!({"type": "object", kw: []});
            assert!(!check_schema(&s, Mode::User).is_empty(), "{kw} must be rejected in user mode");
        }
        let ok = json!({"type": "object", "$defs": {"t": {"type": "string"}}, "properties": {"a": {"$ref": "#/$defs/t"}}});
        assert!(check_schema(&ok, Mode::User).is_empty());
    }

    #[test]
    fn backtracking_patterns_are_rejected() {
        let s = json!({"type": "string", "pattern": "(a)\\1"});
        assert!(!check_schema(&s, Mode::User).is_empty());
        let s = json!({"type": "string", "pattern": "(?=a)a"});
        assert!(!check_schema(&s, Mode::User).is_empty());
    }

    #[test]
    fn cyclic_ref_terminates() {
        let s = json!({"$defs": {"a": {"$ref": "#/$defs/a"}}, "$ref": "#/$defs/a"});
        assert!(!validate(&s, &json!(1)).is_empty());
    }
}
