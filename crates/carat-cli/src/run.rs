//! `carat check` / `carat run` / `carat repl` plumbing: target resolution, static
//! analysis, the host (stdout, clock, RUNTIME APIs) and error reporting.
//!
//! Capability-gated APIs go through `crate::gate` (`SKILL.*` in `crate::skill`).
//! An API that this build does not implement stops the run with exit code 106 ("not
//! implemented in this build") instead of pretending to work.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use carat_analyze::{Contracts, SourceLoader};
use carat_contract as cc;
use carat_core::program::Program;
use carat_core::{Diagnostic, Span};
use carat_vm::error::{ExcKind, ExcValue, Stop};
use carat_vm::host::{ApiRequest, Host};
use carat_vm::limits::{Limits, Meter};
use carat_vm::value::Value;
use carat_vm::VmResult;
use serde_json::{Value as Json, json};

pub const EXIT_OK: u8 = 0;
pub const EXIT_UNCAUGHT: u8 = 100;
pub const EXIT_MANIFEST: u8 = 102;
pub const EXIT_HEADLESS: u8 = 103;
pub const EXIT_LIMIT: u8 = 104;
pub const EXIT_USAGE: u8 = 105;
pub const EXIT_NOT_IMPLEMENTED: u8 = 106;
pub const EXIT_DENIED: u8 = 108;
pub const EXIT_INTERNAL: u8 = 120;

pub fn label(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

/// A resolved `carat check` / `carat run` target.
pub struct Target {
    pub entry: PathBuf,
    pub manifest_path: Option<PathBuf>,
    pub manifest: Option<Json>,
    /// Exact bytes of carat.toml that `manifest` was parsed from (part of the program hash).
    pub manifest_bytes: Vec<u8>,
}

/// `target` may be a .carat file, a program directory or a carat.toml path.
pub fn resolve_target(target: &Path) -> Result<Target, (u8, String)> {
    let manifest_path = if target.is_dir() {
        Some(target.join("carat.toml"))
    } else if target.file_name().is_some_and(|n| n == "carat.toml") {
        Some(target.to_path_buf())
    } else {
        None
    };
    match manifest_path {
        Some(mp) => {
            let manifest_bytes = std::fs::read(&mp).map_err(|e| (EXIT_MANIFEST, format!("{}: {e}", label(&mp))))?;
            let text = std::str::from_utf8(&manifest_bytes).map_err(|_| (EXIT_MANIFEST, format!("{}: carat.toml is not valid UTF-8", label(&mp))))?;
            let manifest: Json = toml::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| (EXIT_MANIFEST, format!("{}: {e}", label(&mp))))?;
            let entry = manifest["program"]["entry"].as_str().unwrap_or("main.carat").to_string();
            // The schema restricts `entry` to a relative path without `..`; never follow it
            // outside the program directory even if the schema check is reported separately.
            if entry.contains("..") || Path::new(&entry).is_absolute() || entry.contains(':') {
                return Err((EXIT_MANIFEST, format!("{}: program.entry must be a relative path inside the program directory", label(&mp))));
            }
            let entry = mp.parent().unwrap_or(Path::new(".")).join(entry);
            Ok(Target { entry, manifest_path: Some(mp), manifest: Some(manifest), manifest_bytes })
        }
        None => Ok(Target { entry: target.to_path_buf(), manifest_path: None, manifest: None, manifest_bytes: Vec::new() }),
    }
}

/// Loads `<name>.carat` from the directory of the entry file, and nothing else.
struct DirLoader {
    dir: PathBuf,
    /// Every module source handed to the analyzer, for the program hash.
    loaded: std::cell::RefCell<Vec<(String, Vec<u8>)>>,
}

const WINDOWS_DEVICE_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt1", "lpt2", "lpt3", "lpt4",
    "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

impl SourceLoader for DirLoader {
    fn load(&self, name: &str) -> Option<(String, Vec<u8>)> {
        if WINDOWS_DEVICE_NAMES.contains(&name.to_ascii_lowercase().as_str()) {
            return None;
        }
        let file_name = format!("{name}.carat");
        // Exact-case match against the directory listing: NTFS is case-insensitive, Carat
        // module names are not, and this also keeps the lookup to plain files in `dir`.
        let entry = std::fs::read_dir(&self.dir).ok()?.flatten().find(|e| e.file_name().to_str() == Some(file_name.as_str()))?;
        let meta = entry.metadata().ok()?;
        if !meta.is_file() {
            return None;
        }
        let path = self.dir.join(&file_name);
        let bytes = std::fs::read(&path).ok()?;
        self.loaded.borrow_mut().push((file_name, bytes.clone()));
        Some((label(&path), bytes))
    }
}

pub struct Checked {
    pub diagnostics: Vec<Diagnostic>,
    pub program: Option<Program>,
    /// True when the manifest itself is invalid (exit code 102 for `run`).
    pub manifest_invalid: bool,
    /// SHA-256 (hex) over carat.toml and every source file that was analyzed. A grant
    /// remembered for one hash never applies to another.
    pub program_hash: String,
}

/// Every static check this build performs.
pub fn check(target: &Target) -> Result<Checked, (u8, String)> {
    let catalog = cc::catalog();
    let stdlib = cc::stdlib();
    let errors = cc::errors_contract();
    let mut diagnostics = Vec::new();
    let mut manifest_invalid = false;
    let mut requested: Option<Vec<String>> = None;
    if let (Some(mp), Some(manifest)) = (&target.manifest_path, &target.manifest) {
        let schema = cc::parse_json(cc::MANIFEST_SCHEMA_JSON, "manifest schema");
        for e in carat_schema::validate(&schema, manifest) {
            manifest_invalid = true;
            diagnostics.push(Diagnostic::error(
                "E_MANIFEST",
                &label(mp),
                Span::point(1, 1),
                format!("carat.toml が契約に合いません: {e}"),
                format!("carat.toml violates the manifest contract: {e}"),
            ));
        }
        requested = Some(manifest["capabilities"]["requested"].as_array().into_iter().flatten().filter_map(Json::as_str).map(str::to_string).collect());
    }
    let file = label(&target.entry);
    let bytes = std::fs::read(&target.entry).map_err(|e| (EXIT_USAGE, format!("{file}: {e}")))?;
    let loader = DirLoader { dir: target.entry.parent().map(Path::to_path_buf).filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| PathBuf::from(".")), loaded: Default::default() };
    let analysis = carat_analyze::analyze(&file, &bytes, &loader, &Contracts { stdlib: &stdlib, errors: &errors });
    diagnostics.extend(analysis.diagnostics);

    // Reserved-namespace calls: catalog membership, positional/keyword binding, capability declaration.
    let mut units: Vec<(String, carat_core::ast::Module)> = Vec::new();
    match &analysis.program {
        Some(program) => {
            units.push((program.entry.file.clone(), program.entry.ast.clone()));
            units.extend(program.modules.values().map(|m| (m.file.clone(), m.ast.clone())));
        }
        None => {
            // Still report API-usage problems of the entry file when it parses.
            if let Some(module) = carat_core::parse_source(&file, &bytes).module {
                units.push((file.clone(), module));
            }
        }
    }
    for (unit_file, module) in &units {
        diagnostics.extend(cc::api_usage_diagnostics(unit_file, module, &catalog));
        let Some(requested) = &requested else { continue };
        for call in carat_core::ast::collect_api_calls(module) {
            let id = format!("{}.{}", call.namespace, call.name);
            let Some(api) = cc::find_api(&catalog, &id) else { continue };
            for cap in api["capabilities"].as_array().into_iter().flatten().filter_map(Json::as_str) {
                if !requested.iter().any(|r| r == cap) {
                    diagnostics.push(
                        Diagnostic::error(
                            "E_CAPABILITY_UNDECLARED",
                            unit_file,
                            call.span,
                            format!("{id} には権限 `{cap}` が必要ですが、carat.toml の capabilities.requested にありません"),
                            format!("{id} needs capability `{cap}`, which carat.toml does not request"),
                        )
                        .with_hint(format!("carat.toml の requested に \"{cap}\" を追加します"), format!("add \"{cap}\" to capabilities.requested in carat.toml")),
                    );
                }
            }
        }
    }
    diagnostics.sort_by(|a, b| (a.file.as_str(), a.span.line, a.span.column).cmp(&(b.file.as_str(), b.span.line, b.span.column)));
    diagnostics.dedup();
    let has_error = diagnostics.iter().any(Diagnostic::is_error);
    let program_hash = {
        use sha2::{Digest, Sha256};
        let mut parts: Vec<(String, Vec<u8>)> = loader.loaded.into_inner();
        parts.sort();
        parts.dedup();
        let mut hasher = Sha256::new();
        let mut feed = |name: &str, bytes: &[u8]| {
            hasher.update((name.len() as u64).to_le_bytes());
            hasher.update(name.as_bytes());
            hasher.update((bytes.len() as u64).to_le_bytes());
            hasher.update(bytes);
        };
        feed("carat.toml", &target.manifest_bytes);
        feed("<entry>", &bytes);
        for (name, content) in &parts {
            feed(name, content);
        }
        hasher.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>()
    };
    Ok(Checked { program: if has_error { None } else { analysis.program }, diagnostics, manifest_invalid, program_hash })
}

pub fn print_diagnostics_text(diags: &[Diagnostic], out: &mut dyn Write) {
    for d in diags {
        let sev = if d.is_error() { "error" } else { "warning" };
        let _ = writeln!(out, "{}:{}:{}: {sev}[{}]: {}", d.file, d.span.line, d.span.column, d.code, d.message_ja);
        let _ = writeln!(out, "    {}", d.message_en);
        if let (Some(ja), Some(en)) = (&d.hint_ja, &d.hint_en) {
            let _ = writeln!(out, "    ヒント: {ja} / hint: {en}");
        }
        if let Some(example) = &d.example {
            let _ = writeln!(out, "    例: {example}");
        }
    }
}

/// Limits of a run: defaults, tightened (never loosened) by the manifest and the command line.
pub fn effective_limits(manifest: Option<&Json>, max_seconds: Option<u64>) -> Limits {
    let mut limits = Limits::default();
    if let Some(l) = manifest.map(|m| &m["limits"]) {
        if let Some(v) = l["fuel_instructions"].as_u64() {
            limits.fuel_instructions = limits.fuel_instructions.min(v);
        }
        if let Some(v) = l["wall_clock_seconds"].as_u64() {
            limits.wall_clock = limits.wall_clock.min(Duration::from_secs(v));
        }
        if let Some(v) = l["max_total_memory_bytes"].as_u64() {
            limits.max_total_memory_bytes = limits.max_total_memory_bytes.min(v);
        }
    }
    if let Some(v) = max_seconds {
        limits.wall_clock = limits.wall_clock.min(Duration::from_secs(v));
    }
    limits
}

// ---- Host ----------------------------------------------------------------------

/// The basic host: console output, clock, and the RUNTIME APIs that need no capability.
pub struct CliHost {
    out: std::io::Stdout,
    buffer: Vec<u8>,
    line_buffered: bool,
    args: Vec<String>,
    catalog: Json,
    gate: Option<crate::gate::Gate>,
}

impl CliHost {
    pub fn new(args: Vec<String>, gate: Option<crate::gate::Gate>) -> Self {
        let out = std::io::stdout();
        let line_buffered = out.is_terminal();
        CliHost { out, buffer: Vec::with_capacity(8192), line_buffered, args, catalog: cc::catalog(), gate }
    }

    pub fn flush(&mut self) -> std::io::Result<()> {
        let mut lock = self.out.lock();
        lock.write_all(&self.buffer)?;
        self.buffer.clear();
        lock.flush()
    }
}

pub(crate) fn value_to_json(v: &Value, depth: u32) -> Result<Json, String> {
    if depth > 64 {
        return Err("argument is nested too deeply".to_string());
    }
    Ok(match v {
        Value::None => Json::Null,
        Value::Bool(b) => Json::Bool(*b),
        Value::Int(i) => json!(i),
        Value::Float(f) => serde_json::Number::from_f64(*f).map(Json::Number).ok_or("NaN and infinite floats cannot be passed to an API")?,
        Value::Str(s) => Json::String(s.as_str().to_string()),
        Value::List(l) => Json::Array(l.borrow().iter().map(|x| value_to_json(x, depth + 1)).collect::<Result<_, _>>()?),
        Value::Dict(d) => {
            let mut map = serde_json::Map::new();
            for (k, x) in d.borrow().iter() {
                map.insert(k.as_str().to_string(), value_to_json(x, depth + 1)?);
            }
            Json::Object(map)
        }
        Value::Exc(_) => return Err("an exception value cannot be passed to an API".to_string()),
    })
}

/// Bind positional/keyword arguments to the API's request schema and validate them
/// (catalog `conventions.argument_validation`). Returns the argument object.
pub(crate) fn bind_api_arguments(api: &Json, catalog: &Json, id: &str, request: &ApiRequest<'_>) -> VmResult<serde_json::Map<String, Json>> {
    let positional: Vec<&str> = api["positional"].as_array().into_iter().flatten().filter_map(Json::as_str).collect();
    if request.positional.len() > positional.len() {
        return Err(Stop::type_error(
            "E_ARG_BINDING",
            format!("{id} takes at most {} positional argument(s) ({}), got {}", positional.len(), positional.join(", "), request.positional.len()),
        ));
    }
    let mut object = serde_json::Map::new();
    // Checkpoint data that is not JSON-compatible is a ValueError by contract.
    let unusable = |name: &str, m: String| {
        if id == "RUNTIME.CHECKPOINT_SAVE" && name == "data" {
            Stop::value_error("E_CHECKPOINT_DATA", format!("{id}: data: {m}"))
        } else {
            Stop::type_error("E_ARG_TYPE", format!("{id}: {name}: {m}"))
        }
    };
    for (name, value) in positional.iter().zip(&request.positional) {
        object.insert((*name).to_string(), value_to_json(value, 0).map_err(|m| unusable(name, m))?);
    }
    for (name, value) in &request.keywords {
        if object.contains_key(name) {
            return Err(Stop::type_error("E_ARG_BINDING", format!("{id}: argument `{name}` given twice")));
        }
        object.insert(name.clone(), value_to_json(value, 0).map_err(|m| unusable(name, m))?);
    }
    let instance = Json::Object(object);
    if let Some(e) = carat_schema::validate_with_root(catalog, &api["request_schema"], &instance).into_iter().next() {
        let text = format!("{id}: {e}");
        return Err(if e.message.starts_with("expected type") {
            Stop::type_error("E_ARG_TYPE", text)
        } else if e.message.starts_with("missing required property") || e.message == "unknown property" {
            Stop::type_error("E_ARG_BINDING", text)
        } else {
            Stop::value_error("E_ARG_VALUE", text)
        });
    }
    match instance {
        Json::Object(map) => Ok(map),
        _ => unreachable!("built as an object"),
    }
}

impl Host for CliHost {
    fn write_stdout(&mut self, text: &str) -> VmResult<()> {
        self.buffer.extend_from_slice(text.as_bytes());
        if self.buffer.len() >= 8192 || (self.line_buffered && text.contains('\n')) {
            self.flush().map_err(|e| Stop::Internal(format!("cannot write to stdout: {e}")))?;
        }
        Ok(())
    }

    fn unix_time(&mut self) -> f64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
    }

    fn local_utc_offset_seconds(&mut self, unix_seconds: f64) -> i32 {
        crate::winsys::local_utc_offset_seconds(unix_seconds)
    }

    fn call_api(&mut self, request: ApiRequest<'_>, meter: &mut Meter) -> VmResult<Value> {
        let id = format!("{}.{}", request.namespace, request.name);
        let Some(api) = cc::find_api(&self.catalog, &id).cloned() else {
            return Err(Stop::raise(ExcKind::NameError, "E_UNKNOWN_API", format!("{id} is not in the API catalog")));
        };
        let args = bind_api_arguments(&api, &self.catalog, &id, &request)?;
        match id.as_str() {
            "RUNTIME.ARGS" => {
                meter.charge(self.args.len() as u64)?;
                Ok(Value::list(self.args.iter().map(|a| Value::str(a.as_str())).collect()))
            }
            "RUNTIME.EXIT" => Err(Stop::Exit(args.get("code").and_then(Json::as_i64).unwrap_or(0) as i32)),
            "RUNTIME.CAPABILITIES" => {
                let caps = self.gate.as_mut().map(|g| g.effective_capabilities()).unwrap_or_default();
                Ok(Value::list(caps.iter().map(|c| Value::str(c.as_str())).collect()))
            }
            "RUNTIME.INFO" => match &self.gate {
                Some(gate) => Ok(gate.runtime_info()),
                None => Err(Stop::NotImplemented("RUNTIME.INFO outside carat run".to_string())),
            },
            "RUNTIME.STDIN" => {
                let Some(gate) = self.gate.as_mut() else { return Err(Stop::NotImplemented("RUNTIME.STDIN outside `carat run`".to_string())) };
                gate.require_stdin(meter)?;
                self.buffer.extend_from_slice(args.get("prompt").and_then(Json::as_str).unwrap_or("").as_bytes());
                self.flush().map_err(|e| Stop::Internal(format!("cannot write to stdout: {e}")))?;
                // Standard input is program data only. It is read here and nowhere else in
                // the Runtime: no approval is ever taken from it.
                let mut line = Vec::new();
                let waited = Instant::now();
                let read = std::io::BufRead::read_until(&mut std::io::Read::take(std::io::stdin().lock(), (1 << 20) + 2), b'\n', &mut line);
                meter.extend_deadline(waited.elapsed());
                match read {
                    Ok(0) => Err(Stop::raise(ExcKind::HeadlessError, "E_STDIN_EOF", "standard input is closed or at end of input")),
                    Ok(_) => {
                        let ended = line.last() == Some(&b'\n');
                        if ended {
                            line.pop();
                            if line.last() == Some(&b'\r') {
                                line.pop();
                            }
                        }
                        if line.len() > 1 << 20 || (!ended && line.len() >= (1 << 20)) {
                            return Err(Stop::value_error("E_LINE_TOO_LONG", "the input line is longer than 1 MiB"));
                        }
                        match String::from_utf8(line) {
                            Ok(text) => Ok(Value::str(text)),
                            Err(_) => Err(Stop::value_error("E_DECODE", "the input line is not valid UTF-8")),
                        }
                    }
                    Err(e) => Err(Stop::raise(ExcKind::HeadlessError, "E_STDIN_EOF", format!("standard input cannot be read: {e}"))),
                }
            }
            "RUNTIME.SLEEP" => {
                let seconds = args.get("seconds").and_then(Json::as_f64).unwrap_or(0.0);
                let wanted = Duration::from_secs_f64(seconds.clamp(0.0, 86_400.0));
                let _ = self.flush();
                let start = Instant::now();
                loop {
                    let left = wanted.saturating_sub(start.elapsed());
                    if left.is_zero() {
                        return Ok(Value::None);
                    }
                    let budget = meter.remaining_wall_clock();
                    if budget.is_zero() || meter.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                        return Err(meter.deadline_stop());
                    }
                    std::thread::sleep(left.min(budget).min(Duration::from_millis(100)));
                }
            }
            _ => {
                // Dialogs and long operations must not hide output printed before them.
                let namespace = request.namespace;
                if matches!(namespace, "UI" | "WINDOW") {
                    let _ = self.flush();
                }
                match self.gate.as_mut().and_then(|g| g.call(&id, &args, meter)) {
                    Some(result) => result,
                    None => Err(Stop::NotImplemented(id.to_string())),
                }
            }
        }
    }
}

/// Everything needed to build the permission gate on the interpreter thread.
pub struct GateSetup {
    pub manifest: Option<Json>,
    pub manifest_path: Option<PathBuf>,
    pub program_hash: String,
    pub headless: bool,
}

impl GateSetup {
    pub fn build(self) -> Result<crate::gate::Gate, (u8, String)> {
        let dirs = crate::state::StateDirs::locate().map_err(|e| (EXIT_INTERNAL, e))?;
        // Create the state directory first so that its physical location is known (and
        // protected) before any program code runs.
        std::fs::create_dir_all(&dirs.state).map_err(|e| (EXIT_INTERNAL, format!("cannot create the Runtime state directory: {e}")))?;
        // An unreadable policy or grant store stops the run: the Runtime never guesses.
        let policy = crate::state::Policy::load(&dirs.policy_file()).map_err(|e| (EXIT_MANIFEST, e))?;
        let ctx = match (&self.manifest, &self.manifest_path) {
            (Some(manifest), Some(path)) => Some(crate::gate::ProgramContext::from_manifest(manifest, path, self.program_hash, &dirs, &policy).map_err(|e| (EXIT_MANIFEST, e))?),
            _ => None,
        };
        let source = policy.source.clone();
        let mut gate = crate::gate::Gate::new(ctx, &dirs, policy, self.headless).map_err(|e| (EXIT_INTERNAL, e))?;
        if let crate::state::PolicySource::Unprotected { reason, ignored } = &source {
            let _ = reason;
            gate.audit.record("policy_unprotected", serde_json::json!({"reason": "policy_location_not_protected", "ignored": ignored}));
        }
        if let Some(warning) = source.warning() {
            eprintln!("carat: {warning}");
        }
        Ok(gate)
    }
}

// ---- Running -------------------------------------------------------------------

fn exception_ja(kind: ExcKind) -> &'static str {
    match kind {
        ExcKind::Exception => "エラー",
        ExcKind::TypeError => "型が合いません",
        ExcKind::ValueError => "値が不正です",
        ExcKind::KeyError => "dictにそのキーがありません",
        ExcKind::IndexError => "添字が範囲外です",
        ExcKind::NameError => "名前がまだ代入されていません",
        ExcKind::AttributeError => "その属性・メソッドはありません",
        ExcKind::ZeroDivisionError => "ゼロで割ることはできません",
        ExcKind::OverflowError => "整数が64ビットの範囲を超えました",
        ExcKind::RecursionError => "再帰が深すぎます",
        ExcKind::AssertionError => "assertの条件が偽でした",
        ExcKind::ImportError => "モジュールの読み込み中にエラーが起きました",
        ExcKind::FileError | ExcKind::FileNotFoundError | ExcKind::FileExistsError => "ファイル操作のエラー",
        ExcKind::PermissionError => "権限がありません",
        ExcKind::TimeoutError => "時間切れ",
        ExcKind::CancelledError => "取り消されました",
        ExcKind::HeadlessError => "対話が必要ですが無人実行です",
        ExcKind::ModelError => "AIモデルのエラー",
        ExcKind::SkillError => "Skillのエラー",
        ExcKind::CheckpointError => "チェックポイントのエラー",
        ExcKind::WindowError => "ウィンドウ操作のエラー",
    }
}

/// How a run ended, in a form that can cross the interpreter thread boundary.
pub struct RunReport {
    pub exit_code: u8,
    /// JSON object describing the stop (None on success).
    pub error: Option<Json>,
    /// Human-readable lines for stderr (empty on success).
    pub text: Vec<String>,
    pub fuel_used: u64,
    pub peak_memory_bytes: usize,
}

fn traceback_json(exc: &ExcValue) -> Vec<Json> {
    exc.trace.borrow().iter().map(|f| json!({"file": f.file, "line": f.span.line, "column": f.span.column, "function": f.function})).collect()
}

pub fn describe_stop(stop: &Stop) -> (u8, Option<Json>, Vec<String>) {
    match stop {
        Stop::Exit(code) => ((*code).clamp(0, 99) as u8, None, Vec::new()),
        Stop::Raise(exc) => {
            let trace = traceback_json(exc);
            let mut text = vec!["Traceback (most recent call last):".to_string()];
            for f in exc.trace.borrow().iter() {
                text.push(format!("  {}:{}:{} in {}", f.file, f.span.line, f.span.column, f.function));
            }
            text.push(format!("{}[{}]: {}", exc.kind.name(), exc.code, exc.message));
            text.push(format!("  {}（捕捉されなかった例外。`try` / `except {}` で処理できます）", exception_ja(exc.kind), exc.kind.name()));
            let last = exc.trace.borrow().last().cloned();
            let error = json!({
                "type": exc.kind.name(), "code": exc.code, "uncatchable": false,
                "message_en": exc.message, "message_ja": format!("{}: {}", exception_ja(exc.kind), exc.message),
                "file": last.as_ref().map(|f| f.file.clone()), "line": last.as_ref().map(|f| f.span.line), "column": last.as_ref().map(|f| f.span.column),
                "traceback": trace,
            });
            // An approval or interaction was needed and the run is headless (api/cli.json: 103).
            (if exc.kind == ExcKind::HeadlessError { EXIT_HEADLESS } else { EXIT_UNCAUGHT }, Some(error), text)
        }
        Stop::Limit { kind, detail } => {
            let ja = match kind.code() {
                "E_LIMIT_FUEL" => "実行命令数の上限に達したため停止しました（無限ループの可能性があります）",
                "E_LIMIT_DEADLINE" => "実行時間の上限に達したため停止しました",
                "E_LIMIT_MEMORY" => "メモリまたは値の大きさの上限を超えるため停止しました",
                _ => "呼び出しまたは入れ子が深すぎるため停止しました",
            };
            let error = json!({"type": null, "code": kind.code(), "uncatchable": true, "message_en": detail, "message_ja": ja});
            (EXIT_LIMIT, Some(error), vec![format!("{}: {detail}", kind.code()), format!("  {ja}（この停止は `except` で捕捉できません）")])
        }
        Stop::NotImplemented(what) => {
            let error = json!({"type": null, "code": "E_NOT_IMPLEMENTED", "uncatchable": true,
                "message_en": format!("{what} is not implemented in this build"), "message_ja": format!("{what} はこの版では未実装です")});
            (EXIT_NOT_IMPLEMENTED, Some(error), vec![format!("E_NOT_IMPLEMENTED: {what} is not implemented in this build / この版では未実装です")])
        }
        Stop::Internal(detail) => {
            let error = json!({"type": null, "code": "E_INTERNAL", "uncatchable": true, "message_en": detail, "message_ja": "Runtime内部エラー（Runtimeの不具合です）"});
            (EXIT_INTERNAL, Some(error), vec![format!("E_INTERNAL: {detail}")])
        }
    }
}

/// Execute a checked program on the interpreter thread.
pub fn execute(program: Program, limits: Limits, args: Vec<String>, gate: GateSetup) -> RunReport {
    carat_vm::interp::run_on_big_stack(move || {
        // The gate owns COM objects and windows: it is created and used on this thread only.
        let gate = match gate.build() {
            Ok(g) => g,
            Err((exit_code, message)) => {
                return RunReport {
                    exit_code,
                    error: Some(json!({"type": null, "code": "E_RUNTIME_STATE", "uncatchable": true, "message_en": message, "message_ja": "Runtimeの状態またはmanifestの確認で実行を中止しました"})),
                    text: vec![format!("carat run: {message}")],
                    fuel_used: 0,
                    peak_memory_bytes: 0,
                };
            }
        };
        let mut host = CliHost::new(args, Some(gate));
        let (result, fuel_used, peak) = {
            let mut interp = carat_vm::interp::Interp::new(program, &mut host, limits);
            // Ctrl+C / Ctrl+Break / console close: stop at the next check, so that a
            // running Skill is asked to stop and its state is stored.
            crate::winsys::cancel_on_console_signal(interp.meter().cancel.clone());
            let result = interp.run();
            let _ = interp.meter_mut().check_memory();
            (result, interp.meter().fuel_used(), interp.meter().peak_bytes)
        };
        let flushed = host.flush();
        // Give a just-queued notification a moment, then remove the tray icon.
        carat_winui::notify_shutdown(Duration::from_millis(1500));
        let (exit_code, error, text) = match &result {
            Ok(()) => (EXIT_OK, None, Vec::new()),
            Err(stop) => describe_stop(stop),
        };
        match flushed {
            Err(e) if exit_code == EXIT_OK => RunReport {
                exit_code: EXIT_INTERNAL,
                error: Some(json!({"type": null, "code": "E_INTERNAL", "uncatchable": true, "message_en": format!("cannot write to stdout: {e}"), "message_ja": "標準出力に書き込めません"})),
                text: vec![format!("E_INTERNAL: cannot write to stdout: {e}")],
                fuel_used,
                peak_memory_bytes: peak,
            },
            _ => RunReport { exit_code, error, text, fuel_used, peak_memory_bytes: peak },
        }
    })
}

// ---- REPL ----------------------------------------------------------------------

fn snippet_is_incomplete(buffer: &str) -> bool {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut triple = false;
    let chars: Vec<char> = buffer.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match quote {
            Some(q) => {
                if c == '\\' {
                    i += 1;
                } else if triple {
                    if c == q && chars.get(i + 1) == Some(&q) && chars.get(i + 2) == Some(&q) {
                        quote = None;
                        i += 2;
                    }
                } else if c == q || c == '\n' {
                    quote = None;
                }
            }
            None => match c {
                '#' => {
                    while i < chars.len() && chars[i] != '\n' {
                        i += 1;
                    }
                    continue;
                }
                '\'' | '"' => {
                    triple = chars.get(i + 1) == Some(&c) && chars.get(i + 2) == Some(&c);
                    quote = Some(c);
                    if triple {
                        i += 2;
                    }
                }
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                _ => {}
            },
        }
        i += 1;
    }
    if depth > 0 || (quote.is_some() && triple) {
        return true;
    }
    // A block header: keep reading until the user enters an empty line.
    let first_is_block = buffer.lines().next().is_some_and(|l| l.split('#').next().unwrap_or("").trim_end().ends_with(':'));
    first_is_block && !buffer.ends_with("\n\n")
}

/// Interactive session for the pure language. No manifest, no workspace.
pub fn repl() -> u8 {
    let interactive = std::io::stdin().is_terminal();
    if interactive {
        println!("Carat {} REPL（言語 0.1・純粋言語のみ）。終了は Ctrl+Z → Enter、または RUNTIME.EXIT()", env!("CARGO_PKG_VERSION"));
    }
    carat_vm::interp::run_on_big_stack(move || {
        let mut host = CliHost::new(Vec::new(), None);
        host.line_buffered = true;
        let empty = carat_core::parse_source("<repl>", b"").module.expect("empty module parses");
        let mut interp = carat_vm::interp::Interp::new(Program::single("<repl>", empty), &mut host, Limits::default());
        let stdin = std::io::stdin();
        let mut buffer = String::new();
        loop {
            if interactive {
                print!("{}", if buffer.is_empty() { ">>> " } else { "... " });
                let _ = std::io::stdout().flush();
            }
            let mut line = String::new();
            match stdin.read_line(&mut line) {
                Ok(0) => {
                    if buffer.trim().is_empty() {
                        return EXIT_OK;
                    }
                    buffer.push('\n'); // run what was entered before end of input
                }
                Ok(_) => {
                    buffer.push_str(line.trim_end_matches(['\r', '\n']));
                    buffer.push('\n');
                    if snippet_is_incomplete(&buffer) {
                        continue;
                    }
                }
                Err(e) => {
                    eprintln!("carat repl: {e}");
                    return EXIT_INTERNAL;
                }
            }
            let source = std::mem::take(&mut buffer);
            if source.trim().is_empty() {
                continue;
            }
            let outcome = carat_core::parse_source("<repl>", source.as_bytes());
            let Some(module) = outcome.module.filter(|_| !outcome.diagnostics.iter().any(Diagnostic::is_error)) else {
                print_diagnostics_text(&outcome.diagnostics, &mut std::io::stderr());
                continue;
            };
            interp.meter_mut().restart();
            match interp.exec_snippet(&module) {
                Ok(Some(value)) if !matches!(value, Value::None) => match carat_vm::fmt::to_repr(&value, interp.meter_mut()) {
                    Ok(text) => println!("{text}"),
                    Err(stop) => describe_stop(&stop).2.iter().for_each(|l| eprintln!("{l}")),
                },
                Ok(_) => {}
                Err(Stop::Exit(code)) => return code.clamp(0, 99) as u8,
                Err(stop) => describe_stop(&stop).2.iter().for_each(|l| eprintln!("{l}")),
            }
        }
    })
}
