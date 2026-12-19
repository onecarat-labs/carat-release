//! Loads the Carat v0.1 contract files and cross-checks them.
//!
//! Everything here inspects files only. Passing these checks means the
//! contract files are internally consistent; it says nothing about a working
//! Runtime.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use carat_core::Diagnostic;
use carat_schema::{Mode, check_schema, check_schema_with_root, validate, validate_with_root};
use serde_json::{Map, Value, json};

pub const CATALOG_JSON: &str = include_str!("../../../api/catalog.json");
pub const ERRORS_JSON: &str = include_str!("../../../api/errors.json");
pub const STDLIB_JSON: &str = include_str!("../../../api/stdlib.json");
pub const CLI_JSON: &str = include_str!("../../../api/cli.json");
pub const MANIFEST_SCHEMA_JSON: &str = include_str!("../../../api/manifest.schema.json");
pub const SKILL_MANIFEST_SCHEMA_JSON: &str = include_str!("../../../api/skill_manifest.schema.json");

pub const EXPECTED_API_COUNT: usize = 52;
pub const EXPECTED_NAMESPACE_COUNTS: &[(&str, usize)] =
    &[("FILE", 9), ("DIR", 4), ("UI", 5), ("RUNTIME", 9), ("AI", 15), ("SKILL", 4), ("WINDOW", 6)];

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().expect("repo root")
}

pub fn parse_json(text: &str, label: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|e| panic!("{label} is not valid JSON: {e}"))
}

pub fn catalog() -> Value {
    parse_json(CATALOG_JSON, "api/catalog.json")
}

pub fn errors_contract() -> Value {
    parse_json(ERRORS_JSON, "api/errors.json")
}

pub fn stdlib() -> Value {
    parse_json(STDLIB_JSON, "api/stdlib.json")
}

pub fn cli_contract() -> Value {
    parse_json(CLI_JSON, "api/cli.json")
}

pub fn read_text(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Parse a TOML file into the JSON data model used by the schemas.
pub fn toml_to_json(path: &Path) -> Result<Value, String> {
    let text = read_text(path)?;
    toml::from_str::<Value>(&text).map_err(|e| format!("{}: {e}", path.display()))
}

fn strs(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default()
}

fn keys(v: Option<&Value>) -> BTreeSet<String> {
    v.and_then(Value::as_object).map(|o| o.keys().cloned().collect()).unwrap_or_default()
}

pub fn api_entries(catalog: &Value) -> &[Value] {
    catalog["api"].as_array().map(Vec::as_slice).unwrap_or(&[])
}

pub fn find_api<'a>(catalog: &'a Value, id: &str) -> Option<&'a Value> {
    api_entries(catalog).iter().find(|a| a["id"] == id)
}

/// Structural and cross-reference checks of `api/catalog.json` against `api/errors.json`.
pub fn check_catalog(catalog: &Value, errors: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    let apis = api_entries(catalog);
    if apis.len() != EXPECTED_API_COUNT {
        problems.push(format!("expected {EXPECTED_API_COUNT} APIs, found {}", apis.len()));
    }
    let namespaces = strs(catalog.get("reserved_namespaces"));
    for (ns, expected) in EXPECTED_NAMESPACE_COUNTS {
        let prefix = format!("{ns}.");
        let n = apis.iter().filter(|a| a["id"].as_str().is_some_and(|id| id.starts_with(&prefix))).count();
        if n != *expected {
            problems.push(format!("namespace {ns}: expected {expected} APIs, found {n}"));
        }
        if !namespaces.iter().any(|x| x == ns) {
            problems.push(format!("namespace {ns} missing from reserved_namespaces"));
        }
    }
    let deferred = strs(catalog.get("deferred"));
    let capability_names = keys(catalog.get("capabilities"));
    let effect_names = keys(catalog.get("effects"));
    let approval_names = keys(catalog.get("approval_modes"));
    let exception_names = keys(errors.get("exceptions"));
    for (name, def) in catalog["$defs"].as_object().into_iter().flatten() {
        for e in check_schema_with_root(catalog, def, Mode::Internal) {
            problems.push(format!("$defs/{name}: {e}"));
        }
    }

    let mut seen = BTreeSet::new();
    for api in apis {
        let id = api["id"].as_str().unwrap_or("<missing id>").to_string();
        let mut bad = |m: String| problems.push(format!("{id}: {m}"));
        if !seen.insert(id.clone()) {
            bad("duplicate id".into());
        }
        if deferred.contains(&id) {
            bad("deferred API must not be in the catalog".into());
        }
        let mut parts = id.splitn(2, '.');
        let (ns, name) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        if !namespaces.iter().any(|x| x == ns) || name.is_empty() || !name.chars().all(|c| c.is_ascii_uppercase() || c == '_') {
            bad("id must be NAMESPACE.UPPER_NAME in a reserved namespace".into());
        }
        for key in ["summary_ja", "contract", "return_type"] {
            if !api[key].as_str().is_some_and(|s| !s.trim().is_empty()) {
                bad(format!("`{key}` must be a non-empty string"));
            }
        }
        for key in ["positive", "negative"] {
            if !api["smoke"][key].as_str().is_some_and(|s| s.len() >= 20) {
                bad(format!("smoke.{key} must be a specific description"));
            }
        }

        // Schemas.
        let request = &api["request_schema"];
        for e in check_schema_with_root(catalog, request, Mode::Internal) {
            bad(format!("request_schema {e}"));
        }
        for e in check_schema_with_root(catalog, &api["response_schema"], Mode::Internal) {
            bad(format!("response_schema {e}"));
        }
        if request["type"] != "object" || request["additionalProperties"] != false {
            bad("request_schema must be a closed object".into());
        }
        let props = request["properties"].as_object().cloned().unwrap_or_default();
        let required = strs(request.get("required"));
        for r in &required {
            if !props.contains_key(r) {
                bad(format!("required `{r}` is not a property"));
            }
        }
        // Positional contract.
        let positional = strs(api.get("positional"));
        if !api["positional"].is_array() {
            bad("`positional` array is required".into());
        }
        let mut optional_seen = false;
        let mut pos_set = BTreeSet::new();
        for p in &positional {
            if !props.contains_key(p) {
                bad(format!("positional `{p}` is not a property"));
            }
            if !pos_set.insert(p.clone()) {
                bad(format!("positional `{p}` listed twice"));
            }
            if required.contains(p) {
                if optional_seen {
                    bad(format!("required positional `{p}` follows an optional positional"));
                }
            } else {
                optional_seen = true;
            }
        }
        // Defaults: every optional parameter has one (unless documented as absent-sensitive) and it validates.
        for (pname, pschema) in &props {
            match pschema.get("default") {
                Some(default) => {
                    for e in validate_with_root(catalog, pschema, default) {
                        bad(format!("default of `{pname}` violates its own schema: {e}"));
                    }
                    if required.contains(pname) {
                        bad(format!("required parameter `{pname}` must not have a default"));
                    }
                }
                None => {
                    let absent_sensitive = pschema["description"].as_str().is_some_and(|d| d.contains("When absent"));
                    if !required.contains(pname) && !absent_sensitive {
                        bad(format!("optional parameter `{pname}` has no default"));
                    }
                }
            }
        }
        // Vocabulary.
        match api["capabilities"].as_array() {
            Some(list) => {
                for c in list.iter().filter_map(Value::as_str) {
                    if !capability_names.contains(c) {
                        bad(format!("unknown capability `{c}`"));
                    }
                }
            }
            None => bad("`capabilities` array is required".into()),
        }
        for cc in api["conditional_capabilities"].as_array().into_iter().flatten() {
            let c = cc["capability"].as_str().unwrap_or("");
            if !capability_names.contains(c) && !c.starts_with('(') {
                bad(format!("unknown conditional capability `{c}`"));
            }
            if !cc["when"].as_str().is_some_and(|w| !w.is_empty()) {
                bad("conditional capability needs `when`".into());
            }
        }
        if !api["effect"].as_str().is_some_and(|e| effect_names.contains(e)) {
            bad(format!("unknown effect {}", api["effect"]));
        }
        if !api["approval"].as_str().is_some_and(|a| approval_names.contains(a)) {
            bad(format!("unknown approval mode {}", api["approval"]));
        }
        let no_caps = api["capabilities"].as_array().is_some_and(Vec::is_empty);
        if no_caps != (api["approval"] == "none") {
            bad("approval must be `none` exactly when no capability is required".into());
        }
        match api["errors"].as_array() {
            Some(list) => {
                for e in list {
                    let t = e["type"].as_str().unwrap_or("");
                    if !exception_names.contains(t) {
                        bad(format!("error type `{t}` is not defined in api/errors.json"));
                    }
                    if !e["when"].as_str().is_some_and(|w| w.len() >= 5) {
                        bad(format!("error `{t}` needs a `when` condition"));
                    }
                }
            }
            None => bad("`errors` array is required".into()),
        }
    }
    for e in catalog["conventions"]["common_errors"].as_array().into_iter().flatten() {
        if !exception_names.contains(e["type"].as_str().unwrap_or("")) {
            problems.push(format!("common_errors: unknown type {}", e["type"]));
        }
    }
    problems
}

/// All `E_...`/`W_...` tokens appearing anywhere in a JSON document's strings.
pub fn collect_codes(value: &Value, out: &mut BTreeSet<String>) {
    match value {
        Value::String(s) => {
            let bytes: Vec<char> = s.chars().collect();
            let mut i = 0;
            while i + 1 < bytes.len() {
                let boundary = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == '_');
                if boundary && (bytes[i] == 'E' || bytes[i] == 'W') && bytes[i + 1] == '_' {
                    let mut j = i + 2;
                    while j < bytes.len() && (bytes[j].is_ascii_uppercase() || bytes[j].is_ascii_digit() || bytes[j] == '_') {
                        j += 1;
                    }
                    let token: String = bytes[i..j].iter().collect();
                    let token = token.trim_end_matches('_').to_string();
                    if token.len() > 2 {
                        out.insert(token);
                    }
                    i = j;
                } else {
                    i += 1;
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|v| collect_codes(v, out)),
        Value::Object(o) => o.iter().for_each(|(k, v)| {
            collect_codes(&Value::String(k.clone()), out);
            collect_codes(v, out)
        }),
        _ => {}
    }
}

pub fn check_errors_contract(errors: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    let exceptions = errors["exceptions"].as_object().cloned().unwrap_or_default();
    for (name, def) in &exceptions {
        match def["parent"].as_str() {
            Some(parent) if !exceptions.contains_key(parent) => problems.push(format!("{name}: unknown parent {parent}")),
            None if name != "Exception" => problems.push(format!("{name}: missing parent")),
            _ => {}
        }
        if !def["description"].as_str().is_some_and(|d| !d.is_empty()) {
            problems.push(format!("{name}: missing description"));
        }
    }
    for required in [
        "TypeError", "ValueError", "KeyError", "IndexError", "ZeroDivisionError", "OverflowError", "RecursionError", "ImportError",
        "FileError", "FileNotFoundError", "FileExistsError", "PermissionError", "TimeoutError", "CancelledError", "HeadlessError",
        "ModelError", "SkillError",
    ] {
        if !exceptions.contains_key(required) {
            problems.push(format!("exception {required} required by docs/01_LANGUAGE_SPEC.md §5.1 is missing"));
        }
    }
    for code in errors["static_codes"].as_object().into_iter().flatten().map(|(k, _)| k).chain(
        errors["uncatchable"].as_object().into_iter().flatten().map(|(k, _)| k).filter(|k| k.starts_with("E_")),
    ) {
        if !carat_core::diag::is_valid_code(code) {
            problems.push(format!("code `{code}` violates code_format"));
        }
    }
    for e in check_schema(&errors["diagnostics"]["schema"], Mode::Internal) {
        problems.push(format!("diagnostics.schema {e}"));
    }
    problems
}

pub fn check_stdlib(stdlib: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    let mut check_fn = |label: String, f: &Value| {
        if !f["params"].is_array() {
            problems.push(format!("{label}: missing params"));
        }
        if !f["returns"].as_str().is_some_and(|r| !r.is_empty()) {
            problems.push(format!("{label}: missing returns"));
        }
        let names: Vec<&str> = f["params"].as_array().into_iter().flatten().filter_map(|p| p[0].as_str()).collect();
        let mut default_seen = false;
        for p in f["params"].as_array().into_iter().flatten() {
            let arr = p.as_array().map(Vec::len).unwrap_or(0);
            if !(2..=3).contains(&arr) || !p[0].is_string() || !p[1].is_string() {
                problems.push(format!("{label}: malformed param {p}"));
            }
            let kw_only = f["kw_only"].as_array().is_some_and(|k| k.contains(&p[0]));
            if arr == 3 {
                default_seen = true;
            } else if default_seen && !kw_only {
                problems.push(format!("{label}: required param {} after a defaulted one", p[0]));
            }
        }
        for k in f["kw_only"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if !names.contains(&k) {
                problems.push(format!("{label}: kw_only `{k}` is not a parameter"));
            }
        }
    };
    for (name, f) in stdlib["builtins"].as_object().into_iter().flatten() {
        check_fn(format!("builtin {name}"), f);
    }
    for (ty, methods) in stdlib["methods"].as_object().into_iter().flatten() {
        for (name, f) in methods.as_object().into_iter().flatten() {
            check_fn(format!("{ty}.{name}"), f);
        }
    }
    for (module, def) in stdlib["pure_modules"].as_object().into_iter().flatten() {
        for (name, f) in def["functions"].as_object().into_iter().flatten() {
            check_fn(format!("{module}.{name}"), f);
        }
    }
    // The language specification fixes these names.
    for b in [
        "print", "len", "range", "int", "float", "str", "bool", "list", "dict", "abs", "min", "max", "sum", "round", "sorted", "reversed",
        "enumerate", "zip", "any", "all", "repr", "isinstance",
    ] {
        if stdlib["builtins"].get(b).is_none() {
            problems.push(format!("builtin {b} required by the language spec is missing"));
        }
    }
    for m in ["math", "json", "time", "path", "re"] {
        if stdlib["pure_modules"].get(m).is_none() {
            problems.push(format!("pure module {m} required by the language spec is missing"));
        }
    }
    problems
}

pub fn check_cli(cli: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    let codes = keys(cli.get("exit_codes"));
    let mut names = BTreeSet::new();
    for c in cli["commands"].as_array().into_iter().flatten() {
        let name = c["name"].as_str().unwrap_or("<missing>");
        if !names.insert(name.to_string()) {
            problems.push(format!("command `{name}` listed twice"));
        }
        if !c["usage"].as_str().is_some_and(|u| u.starts_with(&format!("carat {name}"))) {
            problems.push(format!("command `{name}`: usage must start with `carat {name}`"));
        }
        for code in strs(c.get("exit")) {
            if !codes.contains(&code) {
                problems.push(format!("command `{name}`: exit code {code} is not defined"));
            }
        }
    }
    for required in ["check", "run", "repl", "doctor", "approve", "approve list", "approve revoke", "skill register", "skill list", "skill status", "skill resolve"] {
        if !names.contains(required) {
            problems.push(format!("command `{required}` (Q-B09 / verification plan §5) is missing"));
        }
    }
    problems
}

/// Flat list of leaf command paths, e.g. ["check"], ["approve", "list"].
pub fn cli_command_names(cli: &Value) -> Vec<String> {
    cli["commands"].as_array().into_iter().flatten().filter_map(|c| c["name"].as_str()).map(str::to_string).collect()
}

/// One checked Carat source file of a sample or Skill.
#[derive(Debug, Default)]
pub struct SourceReport {
    pub file: String,
    pub problems: Vec<String>,
    pub api_ids: BTreeSet<String>,
    pub capabilities: BTreeSet<String>,
}

/// Parse a Carat source file and check every `NAMESPACE.NAME(...)` call against the catalog.
pub fn check_source_against_catalog(path: &Path, catalog: &Value, stdlib: &Value) -> SourceReport {
    let label = path.strip_prefix(repo_root()).unwrap_or(path).display().to_string().replace('\\', "/");
    let mut report = SourceReport { file: label.clone(), ..Default::default() };
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            report.problems.push(format!("{label}: {e}"));
            return report;
        }
    };
    let outcome = carat_core::parse_source(&label, &bytes);
    for d in &outcome.diagnostics {
        report.problems.push(format!("{label}:{}:{}: {} {}", d.span.line, d.span.column, d.code, d.message_en));
    }
    let Some(module) = outcome.module else {
        if report.problems.is_empty() {
            report.problems.push(format!("{label}: parser returned no module and no diagnostic"));
        }
        return report;
    };
    let dir = path.parent().unwrap_or(Path::new("."));
    for import in carat_core::ast::collect_imports(&module) {
        let is_std = stdlib["pure_modules"].get(&import).is_some();
        if !is_std && !dir.join(format!("{import}.carat")).is_file() {
            report.problems.push(format!("{label}: import `{import}` is neither a pure standard module nor a local module"));
        }
    }
    for call in carat_core::ast::collect_api_calls(&module) {
        let id = format!("{}.{}", call.namespace, call.name);
        if let Some(api) = find_api(catalog, &id) {
            report.api_ids.insert(id);
            report.capabilities.extend(strs(api.get("capabilities")));
        }
    }
    for d in api_usage_diagnostics(&label, &module, catalog) {
        report.problems.push(format!("{label}:{}:{}: {} {}", d.span.line, d.span.column, d.code, d.message_en));
    }
    report
}

/// Check every `NAMESPACE.NAME(...)` call of a parsed module against the catalog:
/// unknown API (E_UNKNOWN_API) and argument binding (E_ARG_BINDING, the positional rule).
pub fn api_usage_diagnostics(file: &str, module: &carat_core::ast::Module, catalog: &Value) -> Vec<carat_core::Diagnostic> {
    use carat_core::Diagnostic;
    let deferred = strs(catalog.get("deferred"));
    let mut out = Vec::new();
    for call in carat_core::ast::collect_api_calls(module) {
        let id = format!("{}.{}", call.namespace, call.name);
        let Some(api) = find_api(catalog, &id) else {
            let d = if deferred.contains(&id) {
                Diagnostic::error("E_UNKNOWN_API", file, call.span, format!("{id} はv0.1では保留中のAPIで、利用できません"), format!("{id} is deferred and not available in v0.1"))
            } else {
                Diagnostic::error("E_UNKNOWN_API", file, call.span, format!("{id} はAPIカタログにありません"), format!("{id} is not in the API catalog"))
                    .with_hint("`carat api` で利用できるAPIの一覧を確認できます", "run `carat api` to list the available APIs")
            };
            out.push(d);
            continue;
        };
        let positional = strs(api.get("positional"));
        let props = keys(api["request_schema"].get("properties"));
        let required = strs(api["request_schema"].get("required"));
        let binding = |ja: String, en: String| Diagnostic::error("E_ARG_BINDING", file, call.span, format!("{id}: {ja}"), format!("{id}: {en}"));
        if call.positional > positional.len() {
            out.push(
                binding(
                    format!("位置引数は最大{}個です（{}個渡されています）", positional.len(), call.positional),
                    format!("{} positional arguments given, at most {} allowed", call.positional, positional.len()),
                )
                .with_hint(format!("位置で渡せる引数: [{}]。それ以外は名前付きで渡します", positional.join(", ")), format!("positional parameters: [{}]; pass the others by keyword", positional.join(", "))),
            );
            continue;
        }
        let mut bound: BTreeSet<String> = positional.iter().take(call.positional).cloned().collect();
        for kw in &call.keywords {
            if !props.contains(kw) {
                out.push(binding(format!("未知の名前付き引数 `{kw}`"), format!("unknown keyword `{kw}`")));
            } else if !bound.insert(kw.clone()) {
                out.push(binding(format!("引数 `{kw}` が二重に指定されています"), format!("argument `{kw}` given twice")));
            }
        }
        for r in &required {
            if !bound.contains(r) {
                out.push(binding(format!("必須引数 `{r}` がありません"), format!("required argument `{r}` is missing")));
            }
        }
    }
    out.extend(api_literal_argument_diagnostics(file, module, catalog));
    out
}

/// A literal expression as JSON, or None when the value is only known at run time.
fn literal_json(e: &carat_core::ast::Expr) -> Option<Value> {
    use carat_core::ast::{ExprKind, UnaryOp};
    Some(match &e.kind {
        ExprKind::Int(i) => json!(i),
        ExprKind::Float(f) => serde_json::Number::from_f64(*f).map(Value::Number)?,
        ExprKind::Str(s) => json!(s),
        ExprKind::Bool(b) => json!(b),
        ExprKind::None => Value::Null,
        ExprKind::Unary { op: UnaryOp::Neg, operand } => match &operand.kind {
            ExprKind::Int(i) => json!(i.checked_neg()?),
            ExprKind::Float(f) => serde_json::Number::from_f64(-*f).map(Value::Number)?,
            _ => return None,
        },
        ExprKind::List(items) => Value::Array(items.iter().map(literal_json).collect::<Option<Vec<_>>>()?),
        _ => return None,
    })
}

/// Literal arguments of `NAMESPACE.NAME(...)` calls checked against the parameter's
/// schema: wrong type -> E_ARG_TYPE, outside enum/range/pattern -> E_ARG_VALUE.
fn api_literal_argument_diagnostics(file: &str, module: &carat_core::ast::Module, catalog: &Value) -> Vec<Diagnostic> {
    use carat_core::ast::ExprKind;
    let mut out = Vec::new();
    carat_core::ast::walk_exprs(&module.body, &mut |e| {
        let ExprKind::Call { func, args, keywords } = &e.kind else { return };
        let ExprKind::Attribute { object, name } = &func.kind else { return };
        let ExprKind::Name(ns) = &object.kind else { return };
        if !carat_core::ast::RESERVED_NAMESPACES.contains(&ns.as_str()) {
            return;
        }
        let id = format!("{ns}.{}", name.name);
        let Some(api) = find_api(catalog, &id) else { return };
        let positional = strs(api.get("positional"));
        let named = args.iter().zip(positional.iter().map(String::as_str)).chain(keywords.iter().map(|k| (&k.value, k.name.name.as_str())));
        for (value, param) in named {
            let Some(schema) = api["request_schema"]["properties"].get(param) else { continue };
            let Some(literal) = literal_json(value) else { continue };
            let Some(problem) = validate_with_root(catalog, schema, &literal).into_iter().next() else { continue };
            let (code, ja) = if problem.message.starts_with("expected type") { ("E_ARG_TYPE", "型が合いません") } else { ("E_ARG_VALUE", "値が許される範囲にありません") };
            out.push(Diagnostic::error(
                code,
                file,
                value.span,
                format!("{id} の引数 `{param}` の{ja}（{}）", problem.message),
                format!("{id}: argument `{param}`: {}", problem.message),
            ));
        }
    });
    out
}
#[derive(Debug, Default)]
pub struct SampleReport {
    pub name: String,
    pub problems: Vec<String>,
    pub api_ids: BTreeSet<String>,
}

/// Check one sample directory: manifest schema, sources, capabilities, Skills, expected.json.
pub fn check_sample(dir: &Path, catalog: &Value, stdlib: &Value) -> SampleReport {
    let name = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let mut report = SampleReport { name: name.clone(), ..Default::default() };
    let manifest_schema = parse_json(MANIFEST_SCHEMA_JSON, "api/manifest.schema.json");
    let skill_schema = parse_json(SKILL_MANIFEST_SCHEMA_JSON, "api/skill_manifest.schema.json");

    let manifest = match toml_to_json(&dir.join("carat.toml")) {
        Ok(m) => m,
        Err(e) => {
            report.problems.push(e);
            return report;
        }
    };
    for e in validate(&manifest_schema, &manifest) {
        report.problems.push(format!("{name}/carat.toml {e}"));
    }
    let entry = manifest["program"]["entry"].as_str().unwrap_or("main.carat");
    let source = check_source_against_catalog(&dir.join(entry), catalog, stdlib);
    report.problems.extend(source.problems);
    report.api_ids = source.api_ids;

    let requested: BTreeSet<String> = strs(manifest["capabilities"].get("requested")).into_iter().collect();
    for cap in &source.capabilities {
        if !requested.contains(cap) {
            report.problems.push(format!("{name}: uses capability `{cap}` that carat.toml does not request"));
        }
    }
    for cap in &requested {
        if !source.capabilities.contains(cap) {
            report.problems.push(format!("{name}: requests capability `{cap}` that no API call in the entry uses"));
        }
    }
    // Section/capability coherence.
    let models = strs(manifest["ai"].get("models"));
    for key in ["default_model", "embedding_model"] {
        if let Some(m) = manifest["ai"][key].as_str() {
            if !models.iter().any(|x| x == m) {
                report.problems.push(format!("{name}: ai.{key} `{m}` is not listed in ai.models"));
            }
        }
    }
    let needs = |prefix: &str| requested.iter().any(|c| c.starts_with(prefix));
    if needs("ai.") && models.is_empty() {
        report.problems.push(format!("{name}: ai capability requested but [ai].models is empty"));
    }
    if needs("rag.") && strs(manifest["rag"].get("knowledge_bases")).is_empty() {
        report.problems.push(format!("{name}: rag capability requested but [rag].knowledge_bases is empty"));
    }
    if needs("window.") && manifest["window"]["targets"].as_array().is_none_or(Vec::is_empty) {
        report.problems.push(format!("{name}: window capability requested but no [[window.targets]]"));
    }
    let allowed_skills = strs(manifest["skills"].get("allow"));
    if needs("skill.") && allowed_skills.is_empty() {
        report.problems.push(format!("{name}: skill capability requested but [skills].allow is empty"));
    }

    // Bundled Skills.
    let skills_dir = dir.join("skills");
    if skills_dir.is_dir() {
        let mut bundled = BTreeSet::new();
        for entry in std::fs::read_dir(&skills_dir).into_iter().flatten().flatten() {
            let sdir = entry.path();
            let label = format!("{name}/skills/{}", entry.file_name().to_string_lossy());
            let skill = match toml_to_json(&sdir.join("skill.toml")) {
                Ok(s) => s,
                Err(e) => {
                    report.problems.push(e);
                    continue;
                }
            };
            for e in validate(&skill_schema, &skill) {
                report.problems.push(format!("{label}/skill.toml {e}"));
            }
            for key in ["input_schema", "output_schema"] {
                for e in check_schema(&skill[key], Mode::User) {
                    report.problems.push(format!("{label}/skill.toml {key} {e}"));
                }
            }
            if let Some(id) = skill["id"].as_str() {
                bundled.insert(id.to_string());
                if entry.file_name().to_string_lossy() != id {
                    report.problems.push(format!("{label}: directory name must equal the Skill id `{id}`"));
                }
            }
            if let Some(module) = skill["carat"]["module"].as_str() {
                let src = check_source_against_catalog(&sdir.join(module), catalog, stdlib);
                report.problems.extend(src.problems);
                let declared: BTreeSet<String> = strs(skill.get("capabilities")).into_iter().collect();
                for cap in &src.capabilities {
                    if !declared.contains(cap) {
                        report.problems.push(format!("{label}: Skill code uses capability `{cap}` not declared in skill.toml"));
                    }
                }
            }
        }
        for id in &bundled {
            if !allowed_skills.contains(id) {
                report.problems.push(format!("{name}: bundled Skill `{id}` is not in [skills].allow"));
            }
        }
    }

    match read_text(&dir.join("expected.json")).and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| format!("{name}/expected.json: {e}"))) {
        Ok(expected) => {
            if expected["status"] != "NOT_RUN" && !expected["evidence"].is_string() {
                report.problems.push(format!("{name}/expected.json: status other than NOT_RUN requires an `evidence` path"));
            }
            for fixture in keys(expected.get("fixtures")) {
                if !dir.join(&fixture).exists() {
                    report.problems.push(format!("{name}/expected.json: fixture `{fixture}` does not exist"));
                }
            }
        }
        Err(e) => report.problems.push(e),
    }
    report
}

pub fn sample_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(repo_root().join("samples"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs
}

/// Build `tests/api_smoke_matrix.json` from the catalog, keeping status/evidence of existing rows.
pub fn generate_smoke_matrix(catalog: &Value, existing: Option<&Value>) -> Value {
    let old_rows: Vec<&Value> = existing.and_then(|e| e["tests"].as_array()).map(|a| a.iter().collect()).unwrap_or_default();
    let tests: Vec<Value> = api_entries(catalog)
        .iter()
        .map(|api| {
            let id = api["id"].as_str().unwrap_or_default();
            let old = old_rows.iter().find(|r| r["api_id"] == id);
            let mut row = Map::new();
            row.insert("api_id".into(), json!(id));
            // The development stage of an API is a record of this table, not of the catalog.
            row.insert("gate".into(), old.map(|r| r["gate"].clone()).unwrap_or(Value::Null));
            row.insert("capabilities".into(), api["capabilities"].clone());
            row.insert("positive".into(), api["smoke"]["positive"].clone());
            row.insert("negative".into(), api["smoke"]["negative"].clone());
            row.insert("status".into(), old.map(|r| r["status"].clone()).filter(Value::is_string).unwrap_or(json!("NOT_RUN")));
            row.insert("evidence".into(), old.map(|r| r["evidence"].clone()).unwrap_or(Value::Null));
            Value::Object(row)
        })
        .collect();
    json!({
        "status": "planned_not_executed",
        "source": "api/catalog.json",
        "generated_by": "cargo run -p carat-contract --bin carat-contract -- gen-smoke",
        "note": "positive/negative/capabilities are generated from the catalog; edit them there. gate is kept from the existing row. Only status and evidence are edited here, and only after a real run.",
        "tests": tests
    })
}

pub fn render_json(value: &Value) -> String {
    let mut text = serde_json::to_string_pretty(value).expect("serializable");
    text.push('\n');
    text
}

const STATUSES: &[&str] = &["PASS", "MOCK_PASS", "NOT_RUN", "FAIL", "BLOCKED"];

pub fn check_acceptance(cases: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    let list = cases["cases"].as_array().cloned().unwrap_or_default();
    if list.len() != 40 {
        problems.push(format!("expected 40 acceptance cases, found {}", list.len()));
    }
    let mandatory = list.iter().filter(|c| c["mandatory"] == true).count();
    if mandatory != 39 {
        problems.push(format!("expected 39 mandatory cases, found {mandatory}"));
    }
    let automation = keys(cases.get("automation_definitions"));
    let mut ids = BTreeSet::new();
    for c in &list {
        let id = c["id"].as_str().unwrap_or("<missing>");
        if !ids.insert(id.to_string()) {
            problems.push(format!("{id}: duplicate id"));
        }
        let status = c["status"].as_str().unwrap_or("");
        if !STATUSES.contains(&status) {
            problems.push(format!("{id}: invalid status `{status}`"));
        }
        if status == "PASS" && !c["evidence_ref"].as_array().is_some_and(|a| !a.is_empty()) {
            problems.push(format!("{id}: PASS requires evidence_ref entries"));
        }
        if !c["automation"].as_str().is_some_and(|a| automation.contains(a)) {
            problems.push(format!("{id}: unknown automation {}", c["automation"]));
        }
        if !c["gate"].as_str().is_some_and(|g| g.len() == 2 && g.starts_with('G')) {
            problems.push(format!("{id}: bad gate"));
        }
        for key in ["acceptance", "expected_negative", "test_fixture"] {
            if !c[key].as_str().is_some_and(|s| !s.trim().is_empty()) {
                problems.push(format!("{id}: `{key}` must be a non-empty string"));
            }
        }
    }
    problems
}

pub fn check_smoke_matrix(matrix: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    for row in matrix["tests"].as_array().into_iter().flatten() {
        let id = row["api_id"].as_str().unwrap_or("<missing>");
        let status = row["status"].as_str().unwrap_or("");
        if !STATUSES.contains(&status) {
            problems.push(format!("{id}: invalid status `{status}`"));
        }
        if status == "PASS" && !row["evidence"].is_string() {
            problems.push(format!("{id}: PASS requires an evidence path"));
        }
    }
    problems
}

/// Python module names that people (and code-writing models) most often try to import.
/// Anything else that is not a Carat module is E_IMPORT_UNKNOWN; both are errors.
const PYTHON_MODULES: &[&str] = &[
    "os", "sys", "subprocess", "ctypes", "socket", "importlib", "typing", "pathlib", "shutil", "glob", "io", "datetime", "random",
    "collections", "itertools", "functools", "threading", "multiprocessing", "asyncio", "urllib", "http", "requests", "pickle",
    "sqlite3", "logging", "argparse", "string", "decimal", "fractions", "statistics", "tempfile", "platform", "builtins", "ast",
    "inspect", "signal", "struct", "codecs", "locale", "base64", "hashlib", "zipfile", "tarfile", "numpy", "pandas", "tkinter",
    "winreg", "msvcrt", "webbrowser", "copy", "enum", "dataclasses", "abc", "unicodedata", "operator", "textwrap", "uuid",
];

/// Diagnostics for `import` / `from ... import` statements: only Carat pure standard
/// modules and `<name>.carat` next to the importing file are importable.
pub fn import_diagnostics(file: &str, dir: &Path, module: &carat_core::ast::Module, stdlib: &Value) -> Vec<Diagnostic> {
    use carat_core::ast::StmtKind;
    let mut names = Vec::new();
    for stmt in &module.body {
        match &stmt.kind {
            StmtKind::Import(aliases) => names.extend(aliases.iter().map(|a| &a.name)),
            StmtKind::FromImport { module, .. } => names.push(module),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for ident in names {
        let name = ident.name.as_str();
        if stdlib["pure_modules"].get(name).is_some() {
            // A local file must not shadow a standard module (GRAMMAR_EBNF §9 #14).
            if dir.join(format!("{name}.carat")).is_file() {
                out.push(Diagnostic::error(
                    "E_IMPORT_FORBIDDEN",
                    file,
                    ident.span,
                    format!("標準モジュール `{name}` と同じ名前のローカルファイル `{name}.carat` があります"),
                    format!("a local file `{name}.carat` shadows the standard module `{name}`"),
                ).with_hint("ローカルファイルの名前を変えます".to_string(), "rename the local file".to_string()));
            }
            continue;
        }
        if dir.join(format!("{name}.carat")).is_file() {
            continue;
        }
        let available: Vec<&str> = stdlib["pure_modules"].as_object().map(|m| m.keys().map(String::as_str).collect()).unwrap_or_default();
        if PYTHON_MODULES.contains(&name) {
            out.push(Diagnostic::error(
                "E_IMPORT_FORBIDDEN",
                file,
                ident.span,
                format!("`{name}` はPythonのモジュールで、Caratでは使えません"),
                format!("`{name}` is a Python module and is not available in Carat"),
            ).with_hint(
                format!("使えるモジュールは {} です。ファイルや画面の操作は FILE / DIR / UI などの大文字APIを使います", available.join(", ")),
                format!("importable modules: {}. Use the reserved namespaces (FILE, DIR, UI, ...) for I/O", available.join(", ")),
            ));
        } else {
            out.push(Diagnostic::error(
                "E_IMPORT_UNKNOWN",
                file,
                ident.span,
                format!("モジュール `{name}` が見つかりません（標準モジュールでも、同じフォルダの `{name}.carat` でもありません）"),
                format!("module `{name}` not found (neither a standard module nor `{name}.carat` next to this file)"),
            ));
        }
    }
    out
}
