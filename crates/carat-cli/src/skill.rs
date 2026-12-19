//! Skills: registration, the registry, execution records and the `SKILL.*` APIs
//! (`api/skill_manifest.schema.json`).
//!
//! Three kinds: `carat` (a Carat module run by a nested interpreter whose every API
//! call goes through the caller's permission gate), `rust_builtin` (a function
//! compiled into the Runtime) and `registered_exe` (a fixed executable with a fixed
//! argument template, see `skillexe.rs`).
//!
//! Everything lives under `<state>\skills`, which no Carat file API can reach:
//! `registry.json`, the installed copy of every registered package (`store\`) and
//! one JSON file per execution (`executions\`).
//!
//! Execution states: `running` is written (and synced) before the Skill starts;
//! the final state replaces it. An execution that is still `running` although the
//! Runtime process that owns it is gone is reported as `unknown`. `unknown` is never
//! retried and becomes `success`/`failed` only through the Skill's declared
//! side-effect-free status probe or `carat skill resolve` (a person).

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use carat_analyze::SourceLoader;
use carat_contract as cc;
use carat_pkg::{Package, PackageFile, PkgError};
use carat_vm::VmResult;
use carat_vm::error::{ExcKind, ExcValue, LimitKind, Stop};
use carat_vm::host::{ApiRequest, Host};
use carat_vm::limits::Meter;
use carat_vm::value::Value;
use carat_winui::ApprovalItem;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json, json};

use crate::gate::{Gate, Need};
use crate::recovery;
use crate::skillexe;
use crate::state::{Policy, StateDirs};

/// A result larger than this is not kept in the execution record.
const RESULT_RETAIN_BYTES: usize = 64 * 1024;
const SCHEMA_MAX_BYTES: usize = 64 * 1024;
/// Longest parameter value (as JSON text) the concrete-arguments dialog shows in full.
const SHOWN_VALUE_MAX_CHARS: usize = 280;
const SHOWN_PARAMS_MAX: usize = 30;
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

// ---- Locations ---------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct SkillDirs {
    pub root: PathBuf,
}

impl SkillDirs {
    pub fn new(dirs: &StateDirs) -> SkillDirs {
        SkillDirs { root: dirs.skills_dir() }
    }
    pub fn registry_file(&self) -> PathBuf {
        self.root.join("registry.json")
    }
    pub fn store(&self) -> PathBuf {
        self.root.join("store")
    }
    pub fn executions(&self) -> PathBuf {
        self.root.join("executions")
    }
    /// One claim file per operation key: which execution holds that operation.
    pub fn operations(&self) -> PathBuf {
        self.root.join("operations")
    }
}

/// Exclusive hold on one piece of Skill state across every Runtime process of this
/// user: the lock file is opened without any sharing and released when dropped (also
/// when the process dies). The file exists only while the lock is held.
pub struct StateLock(#[allow(dead_code)] std::fs::File);

pub fn lock_state(file: &Path) -> Result<StateLock, String> {
    use std::os::windows::fs::OpenOptionsExt;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    // A lock file that its last holder is just deleting answers "access denied".
    const ERROR_ACCESS_DENIED: i32 = 5;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const DELETE: u32 = 0x0001_0000;
    const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
    let dir = file.parent().ok_or("no parent directory")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let started = std::time::Instant::now();
    loop {
        match std::fs::OpenOptions::new().write(true).access_mode(GENERIC_WRITE | DELETE).create(true).share_mode(0).custom_flags(FILE_FLAG_DELETE_ON_CLOSE).open(file) {
            Ok(f) => return Ok(StateLock(f)),
            Err(e) if matches!(e.raw_os_error(), Some(ERROR_SHARING_VIOLATION | ERROR_ACCESS_DENIED)) && started.elapsed() < Duration::from_secs(15) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(format!("cannot lock {}: {e}", file.display())),
        }
    }
}

pub(crate) fn atomic_write(file: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = file.parent().ok_or("no parent directory")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let tmp = dir.join(format!("{}.{}.tmp", file.file_name().and_then(|n| n.to_str()).unwrap_or("state"), crate::winsys::random_hex(8)));
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, file)
    };
    write().map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot write {}: {e}", file.display())
    })
}

// ---- Built-in Skills ---------------------------------------------------------------

pub struct Builtin {
    pub name: &'static str,
    pub input_schema: &'static str,
    pub output_schema: &'static str,
    pub side_effect: &'static str,
    pub run: fn(&Json) -> Result<Json, String>,
}

fn builtin_text_sha256(params: &Json) -> Result<Json, String> {
    let text = params["text"].as_str().ok_or("text must be a string")?;
    Ok(json!({"sha256": carat_pkg::sha256_hex(text.as_bytes()), "bytes": text.len()}))
}

fn builtin_text_lines(params: &Json) -> Result<Json, String> {
    let text = params["text"].as_str().ok_or("text must be a string")?;
    let lines: Vec<&str> = text.lines().collect();
    Ok(json!({"count": lines.len(), "lines": lines}))
}

/// Skills compiled into the Runtime. This table, not the registering manifest, is
/// authoritative for their schemas and side effect; they use no capability.
pub const BUILTINS: &[Builtin] = &[
    Builtin {
        name: "text.sha256",
        input_schema: r#"{"type":"object","required":["text"],"additionalProperties":false,"properties":{"text":{"type":"string","maxLength":1000000}}}"#,
        output_schema: r#"{"type":"object","required":["sha256","bytes"],"additionalProperties":false,"properties":{"sha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},"bytes":{"type":"integer","minimum":0}}}"#,
        side_effect: "read_only",
        run: builtin_text_sha256,
    },
    Builtin {
        name: "text.lines",
        input_schema: r#"{"type":"object","required":["text"],"additionalProperties":false,"properties":{"text":{"type":"string","maxLength":1000000}}}"#,
        output_schema: r#"{"type":"object","required":["count","lines"],"additionalProperties":false,"properties":{"count":{"type":"integer","minimum":0},"lines":{"type":"array","items":{"type":"string"}}}}"#,
        side_effect: "read_only",
        run: builtin_text_lines,
    },
];

pub fn find_builtin(name: &str) -> Option<&'static Builtin> {
    BUILTINS.iter().find(|b| b.name == name)
}

// ---- Manifest validation -----------------------------------------------------------

fn bad(message: impl Into<String>) -> PkgError {
    PkgError::new("E_SKILL_MANIFEST", message)
}

fn strings(v: &Json) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(Json::as_str).map(str::to_string).collect()
}

/// Loads modules of a Carat Skill from the verified in-memory package, and from
/// nowhere else.
struct MemLoader<'a> {
    files: &'a [PackageFile],
    dir: String,
}

impl SourceLoader for MemLoader<'_> {
    fn load(&self, name: &str) -> Option<(String, Vec<u8>)> {
        let path = if self.dir.is_empty() { format!("{name}.carat") } else { format!("{}/{name}.carat", self.dir) };
        self.files.iter().find(|f| f.path == path).map(|f| (path, f.data.clone()))
    }
}

fn module_path(manifest: &Json) -> String {
    manifest["carat"]["module"].as_str().unwrap_or("").replace('\\', "/")
}

/// Parse and check the module of a Carat Skill from the package files.
fn analyze_carat_skill(pkg_files: &[PackageFile], manifest: &Json) -> Result<carat_core::program::Program, String> {
    let module = module_path(manifest);
    let function = manifest["carat"]["function"].as_str().unwrap_or("");
    let entry = pkg_files.iter().find(|f| f.path == module).ok_or_else(|| format!("carat.module `{module}` is not a file of the package"))?;
    let dir = module.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default();
    let (stdlib, errors, catalog) = (cc::stdlib(), cc::errors_contract(), cc::catalog());
    let analysis = carat_analyze::analyze(&module, &entry.data, &MemLoader { files: pkg_files, dir }, &carat_analyze::Contracts { stdlib: &stdlib, errors: &errors });
    let first_error = analysis.diagnostics.iter().find(|d| d.is_error());
    let Some(program) = analysis.program else {
        let d = first_error.map(|d| format!("{}:{}: [{}] {}", d.file, d.span.line, d.code, d.message_en)).unwrap_or_default();
        return Err(format!("the Skill module does not pass the static check: {d}"));
    };
    let declared: BTreeSet<String> = strings(&manifest["capabilities"]).into_iter().collect();
    let units = std::iter::once(&program.entry).chain(program.modules.values());
    for unit in units {
        if let Some(d) = cc::api_usage_diagnostics(&unit.file, &unit.ast, &catalog).into_iter().find(|d| d.is_error()) {
            return Err(format!("{}:{}: [{}] {}", d.file, d.span.line, d.code, d.message_en));
        }
        for call in carat_core::ast::collect_api_calls(&unit.ast) {
            let id = format!("{}.{}", call.namespace, call.name);
            if !matches!(call.namespace.as_str(), "FILE" | "DIR" | "UI" | "WINDOW") {
                return Err(format!("{}:{}: a Skill cannot call {id} (only FILE, DIR, UI and WINDOW APIs are available to Skill code)", unit.file, call.span.line));
            }
            let api = cc::find_api(&catalog, &id).ok_or_else(|| format!("{id} is not in the API catalog"))?;
            for cap in strings(&api["capabilities"]) {
                if !declared.contains(&cap) {
                    return Err(format!("{}:{}: {id} needs capability `{cap}`, which skill.toml does not declare", unit.file, call.span.line));
                }
            }
        }
    }
    let defined = program.entry.ast.body.iter().any(|s| matches!(&s.kind, carat_core::ast::StmtKind::FuncDef(def) if def.name.name == function && def.params.len() == 1));
    if !defined {
        return Err(format!("carat.function `{function}` must be a top-level `def {function}(params: dict) -> dict` of the module"));
    }
    Ok(program)
}

fn check_placeholders(args: &Json, input_schema: &Json, what: &str, only_execution_id: bool) -> Result<(), PkgError> {
    let required = strings(&input_schema["required"]);
    for element in strings(args) {
        let (_, placeholder) = skillexe::split_template(&element).map_err(|e| bad(format!("{what}: {e}")))?;
        let Some(name) = placeholder else { continue };
        if name == "execution_id" {
            continue;
        }
        if only_execution_id {
            return Err(bad(format!("{what}: only {{execution_id}} may be used here")));
        }
        let ty = input_schema["properties"][name]["type"].as_str().unwrap_or("");
        if !matches!(ty, "string" | "integer" | "number" | "boolean") {
            return Err(bad(format!("{what}: placeholder {{{name}}} must name a top-level input property of type string, integer, number or boolean")));
        }
        if !required.iter().any(|r| r == name) {
            return Err(bad(format!("{what}: placeholder {{{name}}} must be a required input property (an absent value cannot fill an argument)")));
        }
    }
    Ok(())
}

/// Where the executable of an EXE Skill is, given the package or its installed copy.
pub fn exe_is_external(manifest: &Json) -> bool {
    Path::new(manifest["exe"]["path"].as_str().unwrap_or("")).is_absolute()
}

/// Validate a Skill package beyond what `carat-pkg` checked: the manifest schema,
/// the input/output schemas and the kind-specific rules. Nothing is executed.
pub fn validate_skill(pkg: &Package) -> Result<(), PkgError> {
    if pkg.kind != carat_pkg::Kind::Skill {
        return Err(PkgError::new("E_PKG_KIND", "this is a program package (carat.toml), not a Skill package (skill.toml)"));
    }
    let m = &pkg.manifest;
    let schema = cc::parse_json(cc::SKILL_MANIFEST_SCHEMA_JSON, "skill manifest schema");
    if let Some(e) = carat_schema::validate(&schema, m).into_iter().next() {
        return Err(bad(format!("skill.toml violates the Skill manifest contract: {e}")));
    }
    for key in ["input_schema", "output_schema"] {
        if m[key].to_string().len() > SCHEMA_MAX_BYTES {
            return Err(bad(format!("{key} is larger than {SCHEMA_MAX_BYTES} bytes")));
        }
        if let Some(e) = carat_schema::check_schema(&m[key], carat_schema::Mode::User).into_iter().next() {
            return Err(bad(format!("{key} is outside the supported JSON Schema subset: {e}")));
        }
    }
    if m["input_schema"]["type"] != "object" {
        return Err(bad("input_schema must have type \"object\""));
    }
    match m["kind"].as_str().unwrap_or("") {
        "carat" => {
            analyze_carat_skill(&pkg.files, m).map_err(bad)?;
        }
        "rust_builtin" => {
            let name = m["builtin"]["name"].as_str().unwrap_or("");
            let builtin = find_builtin(name).ok_or_else(|| bad(format!("this Runtime has no built-in Skill named `{name}`")))?;
            let same = |text: &str, value: &Json| serde_json::from_str::<Json>(text).is_ok_and(|v| carat_pkg::canonical_json(&v) == carat_pkg::canonical_json(value));
            if !same(builtin.input_schema, &m["input_schema"]) || !same(builtin.output_schema, &m["output_schema"]) || m["side_effect"] != builtin.side_effect || !strings(&m["capabilities"]).is_empty() {
                return Err(bad(format!("skill.toml does not match the Runtime's own definition of built-in Skill `{name}` (schemas, side_effect, capabilities)")));
            }
        }
        "registered_exe" => {
            let exe = &m["exe"];
            let path = exe["path"].as_str().unwrap_or("");
            if !path.to_ascii_lowercase().ends_with(".exe") {
                return Err(bad("exe.path must name a .exe file (scripts and batch files are not accepted)"));
            }
            if skillexe::is_interpreter_name(path) {
                return Err(bad("exe.path names a command interpreter, script host or launcher; such a program cannot be a Skill"));
            }
            let expected = exe["sha256"].as_str().unwrap_or("");
            if exe_is_external(m) {
                let file = skillexe::open_verified(Path::new(path), expected).map_err(|e| PkgError::new("E_SKILL_EXE_HASH", e))?;
                drop(file);
            } else {
                let rel = path.replace('\\', "/");
                let file = pkg.file(&rel).ok_or_else(|| bad(format!("exe.path `{path}` is not a file of the package")))?;
                if !file.data.starts_with(b"MZ") {
                    return Err(bad("exe.path is not a Windows executable"));
                }
                if carat_pkg::sha256_hex(&file.data) != expected {
                    return Err(PkgError::new("E_SKILL_EXE_HASH", "exe.sha256 does not match the executable in the package"));
                }
            }
            check_placeholders(&exe["args"], &m["input_schema"], "exe.args", false)?;
            check_placeholders(&exe["status_probe_args"], &m["input_schema"], "exe.status_probe_args", true)?;
        }
        other => return Err(bad(format!("unknown kind `{other}`"))),
    }
    Ok(())
}

// ---- Verification record and use approval ------------------------------------------

/// Version of the Runtime's own verification rules. A record made under other rules
/// does not make a Skill usable; the Skill has to be registered again.
pub const VERIFY_RULES: &str = "carat-skill-verify/1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub id: String,
    pub result: String,
}

/// What the Runtime itself examined, written by the Runtime at registration. It is
/// never read from the Skill's own manifest. All of it is static and formal: nothing
/// of the Skill is executed to produce it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Verification {
    /// Who examined it. Only "runtime" exists in v0.1; the field keeps the examiner
    /// apart from the result.
    pub verifier: String,
    pub rules_version: String,
    pub verified_utc: String,
    pub skill_id: String,
    pub skill_version: String,
    pub package_sha256: String,
    /// What the Skill needs that is not inside the package hash.
    pub dependencies: Vec<String>,
    /// The author's own statement (manifest `tested`), copied for the record.
    pub author_tested: bool,
    /// Always "static" in v0.1.
    pub scope: String,
    pub checks: Vec<Check>,
    /// What was NOT examined; shown to the person who approves.
    pub not_examined: Vec<String>,
    pub signature: Json,
    pub policy: Json,
}

/// A person's approval to use the Skill, kept apart from the verification record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UseApproval {
    /// "normal" or "development".
    pub mode: String,
    pub approver_sid: String,
    pub approved_utc: String,
    pub package_sha256: String,
    pub rules_version: String,
}

/// Things outside the package hash that the Skill depends on.
pub fn dependencies(manifest: &Json) -> Vec<String> {
    match manifest["kind"].as_str().unwrap_or("") {
        "rust_builtin" => vec![format!("runtime-builtin:{}", manifest["builtin"]["name"].as_str().unwrap_or(""))],
        "registered_exe" if exe_is_external(manifest) => vec![format!("external-exe:{}#sha256={}", manifest["exe"]["path"].as_str().unwrap_or(""), manifest["exe"]["sha256"].as_str().unwrap_or(""))],
        _ => Vec::new(),
    }
}

pub fn use_mode(manifest: &Json) -> &'static str {
    if manifest["tested"] == true { "normal" } else { "development" }
}

/// The record of a package that passed `carat_pkg` verification, the signature
/// policy and `validate_skill`. Call it only after all of them succeeded.
pub fn verification_record(pkg: &Package, signer: Option<&str>, policy: Json) -> Verification {
    let m = &pkg.manifest;
    let mut checks = vec!["package_structure", "package_content_hash", "signature_policy", "manifest_contract", "input_output_schema"];
    match m["kind"].as_str().unwrap_or("") {
        "carat" => checks.extend(["carat_static_analysis", "capability_declaration"]),
        "rust_builtin" => checks.push("builtin_definition_match"),
        _ => checks.extend(["exe_hash", "exe_not_an_interpreter", "exe_argument_definition"]),
    }
    let mut not_examined = vec!["behaviour when run (the Runtime did not run the Skill)", "correctness of the business result", "stopping and recovery"];
    if m["kind"] == "registered_exe" {
        not_examined.push("what the executable does (it runs outside the Runtime's capability control)");
    }
    Verification {
        verifier: "runtime".into(),
        rules_version: VERIFY_RULES.into(),
        verified_utc: crate::winsys::utc_now_iso(),
        skill_id: m["id"].as_str().unwrap_or("").into(),
        skill_version: m["version"].as_str().unwrap_or("").into(),
        package_sha256: pkg.content_sha256.clone(),
        dependencies: dependencies(m),
        author_tested: m["tested"] == true,
        scope: "static".into(),
        checks: checks.into_iter().map(|id| Check { id: id.into(), result: "pass".into() }).collect(),
        not_examined: not_examined.into_iter().map(String::from).collect(),
        signature: match signer {
            Some(s) => serde_json::json!({"status": "verified", "signer": s}),
            None => serde_json::json!({"status": "unsigned"}),
        },
        policy,
    }
}

/// Do the stored records make this registration eligible? The author's `tested`
/// alone never does: a Runtime verification record and a person's approval, both for
/// exactly this package, are required.
pub fn records_cover(reg: &Registered) -> Result<(), String> {
    const AGAIN: &str = "register the Skill again (carat skill register)";
    let Some(v) = &reg.verification else {
        return Err(format!("this registration has no Runtime verification record (it was made before such records existed); {AGAIN}"));
    };
    if v.rules_version != VERIFY_RULES {
        return Err(format!("the Runtime verification record was made under other rules ({}); {AGAIN}", v.rules_version));
    }
    let covers = v.verifier == "runtime" && v.skill_id == reg.id && v.skill_version == reg.version && v.package_sha256 == reg.package_sha256 && v.author_tested == (reg.manifest["tested"] == true) && v.dependencies == dependencies(&reg.manifest);
    if !covers {
        return Err(format!("the Runtime verification record is for another package, version or dependency; {AGAIN}"));
    }
    if v.checks.is_empty() || v.checks.iter().any(|c| c.result != "pass") {
        return Err(format!("the Runtime verification did not pass; {AGAIN}"));
    }
    let Some(a) = &reg.approval else {
        return Err(format!("nobody approved the use of this Skill; {AGAIN}"));
    };
    if a.package_sha256 != reg.package_sha256 || a.rules_version != v.rules_version || a.approver_sid.is_empty() {
        return Err(format!("the recorded approval is for another package; {AGAIN}"));
    }
    let want = use_mode(&reg.manifest);
    if a.mode != want {
        return Err(format!("the recorded approval was given for {} use and does not carry over to {want} use; {AGAIN}", a.mode));
    }
    Ok(())
}

// ---- Registry ----------------------------------------------------------------------

/// One registered Skill: what the user approved in the registration dialog.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Registered {
    pub id: String,
    pub version: String,
    pub kind: String,
    pub manifest: Json,
    /// Content hash of the package the user approved.
    pub package_sha256: String,
    /// Installed copy inside the Runtime state directory.
    pub install_dir: String,
    /// "zip" or "directory".
    pub source: String,
    pub signer: Option<String>,
    pub registered_utc: String,
    /// Absent in registrations made before verification records existed; such a
    /// registration is unusable until the Skill is registered again. Never guessed.
    #[serde(default)]
    pub verification: Option<Verification>,
    #[serde(default)]
    pub approval: Option<UseApproval>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct RegistryFile {
    version: u32,
    skills: Vec<Registered>,
}

pub struct Registry {
    file: PathBuf,
    pub skills: Vec<Registered>,
}

impl Registry {
    /// A missing registry is empty; a damaged one is an error, never an empty registry.
    pub fn open(dirs: &SkillDirs) -> Result<Registry, String> {
        let file = dirs.registry_file();
        let skills = match std::fs::read(&file) {
            Ok(bytes) => {
                let parsed: RegistryFile = serde_json::from_slice(&bytes).map_err(|e| format!("the Skill registry is damaged ({e}); inspect or remove {}", file.display()))?;
                if parsed.version != 1 {
                    return Err(format!("the Skill registry has unsupported version {}", parsed.version));
                }
                parsed.skills
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(format!("cannot read the Skill registry: {e}")),
        };
        Ok(Registry { file, skills })
    }

    pub fn get(&self, id: &str) -> Option<&Registered> {
        self.skills.iter().find(|s| s.id == id)
    }

    pub fn save(&mut self) -> Result<(), String> {
        self.skills.sort_by(|a, b| a.id.cmp(&b.id));
        let doc = RegistryFile { version: 1, skills: self.skills.clone() };
        atomic_write(&self.file, &serde_json::to_vec_pretty(&doc).map_err(|e| e.to_string())?)
    }
}

/// Copy a verified package into the store and return the new directory. Files are
/// created new inside a fresh directory; nothing existing is overwritten.
pub fn install(dirs: &SkillDirs, pkg: &Package, id: &str) -> Result<PathBuf, String> {
    let dir = dirs.store().join(id).join(format!("{}-{}", crate::winsys::utc_now_iso().replace([':', '-'], ""), crate::winsys::random_hex(4)));
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create the Skill store: {e}"))?;
    let write_all = || -> Result<(), String> {
        for f in &pkg.files {
            let target = dir.join(f.path.replace('/', "\\"));
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut out = std::fs::OpenOptions::new().write(true).create_new(true).open(&target).map_err(|e| format!("{}: {e}", f.path))?;
            out.write_all(&f.data).and_then(|()| out.sync_all()).map_err(|e| format!("{}: {e}", f.path))?;
        }
        Ok(())
    };
    write_all().map_err(|e| {
        let _ = std::fs::remove_dir_all(&dir);
        format!("cannot install the Skill package: {e}")
    })?;
    Ok(dir)
}

/// Is this registration usable right now? Re-reads the installed copy and compares
/// its content hash with the approved one, and applies the current administrator
/// policy. Returns the verified files.
pub fn usable(reg: &Registered, policy: &Policy) -> Result<Package, String> {
    records_cover(reg)?;
    if reg.manifest["tested"] == false && !policy.dev_mode {
        return Err("the Skill is marked untested and Runtime development mode is off".to_string());
    }
    match &reg.signer {
        None if policy.signature.require_signature => return Err("the administrator policy now requires signed packages and this Skill was registered unsigned".to_string()),
        Some(signer) if !policy.signature.trusted_signers.contains_key(signer) => return Err(format!("signer `{signer}` is no longer trusted by the administrator policy")),
        _ => {}
    }
    let pkg = carat_pkg::verify_dir(Path::new(&reg.install_dir), &carat_pkg::Limits::default()).map_err(|e| format!("the installed Skill package cannot be verified: {e}"))?;
    if pkg.content_sha256 != reg.package_sha256 {
        return Err("the installed Skill package changed after it was approved (hash mismatch)".to_string());
    }
    if carat_pkg::canonical_json(&carat_pkg::manifest_core(&pkg.manifest)) != carat_pkg::canonical_json(&carat_pkg::manifest_core(&reg.manifest)) {
        return Err("the registered manifest does not match the installed package".to_string());
    }
    if reg.kind == "rust_builtin" && find_builtin(reg.manifest["builtin"]["name"].as_str().unwrap_or("")).is_none() {
        return Err("this Runtime no longer has that built-in Skill".to_string());
    }
    Ok(pkg)
}

fn exe_path(reg: &Registered) -> PathBuf {
    let path = reg.manifest["exe"]["path"].as_str().unwrap_or("");
    if exe_is_external(&reg.manifest) { PathBuf::from(path) } else { Path::new(&reg.install_dir).join(path.replace('/', "\\")) }
}

// ---- Execution records -------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Execution {
    /// Also the idempotency key handed to the Skill (`{execution_id}`).
    pub execution_id: String,
    pub skill_id: String,
    pub skill_version: String,
    pub kind: String,
    pub idempotency: String,
    pub program_id: String,
    pub run_id: String,
    /// The Runtime process that owns the execution while it is `running`.
    pub owner_pid: u32,
    pub owner_started: u64,
    /// running | success | failed | unknown | cancelled
    pub state: String,
    pub result: Option<Json>,
    pub detail: Option<String>,
    pub params_sha256: String,
    /// How many processes the Runtime started for this execution (0 or 1).
    pub launches: u32,
    pub probe_runs: u32,
    pub started_utc: String,
    pub updated_utc: String,
    /// null | "probe" | "human"
    pub resolved_by: Option<String>,
    pub note: Option<String>,
    /// Who ran it and exactly what ran, for later authorization: the program's
    /// directory and code hash, and the content hash of the Skill package.
    #[serde(default)]
    pub program_dir: String,
    #[serde(default)]
    pub program_sha256: String,
    #[serde(default)]
    pub skill_package_sha256: String,
    /// SHA-256 over (program id, Skill id, operation key) when the caller named the
    /// business operation. The key itself is not stored.
    #[serde(default)]
    pub operation_sha256: Option<String>,
    /// A person allowed a new attempt of this operation after this execution ended
    /// `failed` or `cancelled` (`carat skill resolve --allow-retry`).
    #[serde(default)]
    pub retry_released: bool,
}

/// Does this ended execution leave its operation free for a new attempt? Only when
/// nothing can have happened (the process was never created) or a person said so.
pub fn frees_operation(e: &Execution) -> bool {
    e.retry_released || (e.state == "failed" && e.kind == "registered_exe" && e.launches == 0)
}

pub fn valid_execution_id(id: &str) -> bool {
    id.len() == 34 && id.starts_with("x-") && id[2..].bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub struct Journal {
    dir: PathBuf,
}

impl Journal {
    pub fn new(dirs: &SkillDirs) -> Journal {
        Journal { dir: dirs.executions() }
    }

    fn file(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    pub fn save(&self, e: &Execution) -> Result<(), String> {
        atomic_write(&self.file(&e.execution_id), &serde_json::to_vec_pretty(e).map_err(|e| e.to_string())?)
    }

    /// Hold this while reading a record in order to change it: a probe, a person
    /// resolving it and the owning run never overwrite each other's decision.
    pub fn lock(&self, id: &str) -> Result<StateLock, String> {
        lock_state(&self.dir.join(format!("{id}.lock")))
    }

    /// The record as stored. Ok(None): no such execution. A damaged record is an error.
    pub fn load(&self, id: &str) -> Result<Option<Execution>, String> {
        if !valid_execution_id(id) {
            return Ok(None);
        }
        match std::fs::read(self.file(id)) {
            Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| format!("execution record {id} is damaged: {e}")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("cannot read execution record {id}: {e}")),
        }
    }

    /// The record as it must be reported: `running` whose owning Runtime process no
    /// longer exists becomes `unknown` (and is stored that way). Never `failed`, never
    /// `success`, and nothing is re-run.
    pub fn observe(&self, id: &str) -> Result<Option<Execution>, String> {
        let Some(e) = self.load(id)? else { return Ok(None) };
        if e.state != "running" {
            return Ok(Some(e));
        }
        let _lock = self.lock(id)?;
        let Some(mut e) = self.load(id)? else { return Ok(None) };
        if e.state == "running" && crate::winsys::process_start_ticks(e.owner_pid) != Some(e.owner_started) {
            e.state = "unknown".to_string();
            e.detail = Some("the Runtime process that started this execution ended before a result was recorded".to_string());
            e.updated_utc = crate::winsys::utc_now_iso();
            self.save(&e)?;
        }
        Ok(Some(e))
    }
}

pub fn execution_json(e: &Execution) -> Json {
    json!({
        "execution_id": e.execution_id, "skill_id": e.skill_id, "state": e.state,
        "result": if e.state == "success" { e.result.clone() } else { None },
        "started_utc": e.started_utc, "updated_utc": e.updated_utc, "resolved_by": e.resolved_by,
    })
}

// ---- Outcomes ----------------------------------------------------------------------

#[derive(Debug)]
enum Outcome {
    Success(Json),
    Failed(String),
    Unknown(String),
    Cancelled(String),
}

fn parse_stdout(stdout: &[u8]) -> Option<Json> {
    let text = std::str::from_utf8(stdout).ok()?;
    serde_json::from_str(text.trim_start_matches('\u{feff}').trim()).ok()
}

/// A Skill that ended normally but returned something other than a result it
/// declared: whatever it did has happened, and its answer cannot confirm what. That
/// is `unknown`, never `failed` ("nothing happened") and never `success`.
fn check_output(value: Json, output_schema: &Json) -> Outcome {
    match carat_schema::validate(output_schema, &value).into_iter().next() {
        None => Outcome::Success(value),
        Some(e) => Outcome::Unknown(format!("the Skill ended normally but its output violates its output_schema, so its effect cannot be confirmed: {e}")),
    }
}

/// The failure report of an EXE Skill: a JSON object with a string `error`. When it
/// names an execution, it must be this one.
fn failure_report(report: &Json, execution_id: &str) -> Option<String> {
    let said = report.as_object()?.get("error")?.as_str()?;
    match report.get("execution_id") {
        None => {}
        Some(id) if id.as_str() == Some(execution_id) => {}
        Some(_) => return None,
    }
    Some(said.chars().take(300).collect())
}

/// Decide the state of an EXE execution from how its process ended.
///
/// `failed` needs the Skill's own word in the agreed form: a non-zero exit code
/// together with a failure report (see [`failure_report`]). Anything else after a
/// non-zero exit code — nothing parsable (a crash, a kill from outside), or JSON that
/// is not a failure report (for example a success-shaped answer) — cannot be told
/// apart from "the effect happened and the answer was lost or contradicts itself",
/// so it is `unknown`.
fn classify_exe(end: skillexe::End, output_schema: &Json, timeout: Duration, execution_id: &str) -> Outcome {
    use skillexe::{End, StopReason};
    match end {
        End::LaunchFailed(e) => Outcome::Failed(format!("the Skill process could not be started, nothing ran: {e}")),
        End::Exited { code: 0, overflow: true, .. } => Outcome::Unknown("the Skill wrote more output than the Runtime accepts".to_string()),
        End::Exited { code: 0, stdout, .. } => match parse_stdout(&stdout) {
            Some(value) => check_output(value, output_schema),
            None => Outcome::Unknown("the Skill process ended with exit code 0 but without a parsable JSON result".to_string()),
        },
        End::Exited { code, overflow: true, .. } => Outcome::Unknown(format!("the Skill process ended with exit code {code:#x} and more output than the Runtime accepts")),
        End::Exited { code, stdout, .. } => match parse_stdout(&stdout) {
            Some(report) => match failure_report(&report, execution_id) {
                Some(said) => Outcome::Failed(format!("the Skill reported failure (exit code {code}){}{said}", if said.is_empty() { "" } else { ": " })),
                None => Outcome::Unknown(format!("the Skill process ended with exit code {code:#x} and output that is not a failure report, so its effect cannot be confirmed")),
            },
            None => Outcome::Unknown(format!("the Skill process ended with exit code {code:#x} and no result (it crashed or was killed)")),
        },
        End::Stopped { reason, exit_code, stdout, signalled } => {
            let why = match reason {
                StopReason::Timeout => format!("the Skill did not finish within {} s", timeout.as_secs()),
                StopReason::RunEnding => "the run was cancelled or reached its time limit while the Skill was running".to_string(),
            };
            match (exit_code, parse_stdout(&stdout)) {
                (Some(0), Some(v)) if signalled && v == json!({"cancelled": true}) => Outcome::Cancelled(format!("{why}; the Skill confirmed that it stopped safely")),
                (Some(0), Some(v)) => match check_output(v, output_schema) {
                    Outcome::Success(v) => Outcome::Success(v),
                    _ => Outcome::Unknown(format!("{why}; its answer to the stop request was not a result")),
                },
                (Some(_), _) => Outcome::Unknown(format!("{why}; it ended without confirming a safe stop")),
                (None, _) => Outcome::Unknown(format!("{why}; the process was terminated")),
            }
        }
    }
}

// ---- Status probe ------------------------------------------------------------------

/// Run the Skill's declared side-effect-free status probe once for an `unknown`
/// execution and store what it settles. The operation itself is never run again.
///
/// The probe is the one of the package that ran: when the Skill was re-registered
/// with other content since (even under the same version), no process is started
/// and the execution stays `unknown`. A state that someone else settled while the
/// probe ran is kept.
pub fn probe_unknown(dirs: &SkillDirs, policy: &Policy, e: Execution) -> Execution {
    if e.state != "unknown" || e.kind != "registered_exe" || e.skill_package_sha256.is_empty() {
        return e;
    }
    let Ok(registry) = Registry::open(dirs) else { return e };
    let Some(reg) = registry.get(&e.skill_id).filter(|r| r.version == e.skill_version && r.package_sha256 == e.skill_package_sha256) else { return e };
    let template = strings(&reg.manifest["exe"]["status_probe_args"]);
    if template.is_empty() || usable(reg, policy).is_err() {
        return e;
    }
    let exe = exe_path(reg);
    let Ok(held) = skillexe::open_verified(&exe, reg.manifest["exe"]["sha256"].as_str().unwrap_or("")) else { return e };
    let Ok(argv) = skillexe::build_argv(&template, &Json::Null, &e.execution_id) else { return e };
    let cwd = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    let launch = skillexe::Launch { exe, argv, cwd, stdin: None, cancel_event_for: None, timeout: PROBE_TIMEOUT };
    let end = skillexe::run(launch, held, &mut |_| {}, &mut || false);
    let journal = Journal::new(dirs);
    let Ok(_lock) = journal.lock(&e.execution_id) else { return e };
    let mut e = match journal.load(&e.execution_id) {
        Ok(Some(current)) => current,
        _ => return e,
    };
    e.probe_runs += 1;
    if e.state != "unknown" {
        // Settled meanwhile (by a person or another probe): only count the probe.
        let _ = journal.save(&e);
        return e;
    }
    if let skillexe::End::Exited { code: 0, stdout, overflow: false } = end {
        if let Some(answer) = parse_stdout(&stdout) {
            match answer["state"].as_str() {
                Some("success") => {
                    let result = answer.get("result").cloned().unwrap_or(Json::Null);
                    if carat_schema::validate(&reg.manifest["output_schema"], &result).is_empty() {
                        e.state = "success".to_string();
                        e.result = Some(result).filter(|r| r.to_string().len() <= RESULT_RETAIN_BYTES);
                        e.resolved_by = Some("probe".to_string());
                    }
                }
                Some("failed") => {
                    e.state = "failed".to_string();
                    e.resolved_by = Some("probe".to_string());
                }
                _ => {}
            }
        }
    }
    e.updated_utc = crate::winsys::utc_now_iso();
    let _ = journal.save(&e);
    e
}

/// The service-specific health check of an external Skill whose circuit is open: its
/// declared side-effect-free status probe, asked about the execution whose crash opened
/// the circuit, must start and answer in the agreed form. The execution itself is not
/// run again and its record is not touched here.
fn health_probe(reg: &Registered, execution_id: Option<&str>) -> Result<(), &'static str> {
    let template = strings(&reg.manifest["exe"]["status_probe_args"]);
    if template.is_empty() {
        return Err("no_status_probe");
    }
    let Some(id) = execution_id.filter(|id| valid_execution_id(id)) else { return Err("no_execution_to_probe") };
    let exe = exe_path(reg);
    let held = skillexe::open_verified(&exe, reg.manifest["exe"]["sha256"].as_str().unwrap_or("")).map_err(|_| "files_not_registered")?;
    let argv = skillexe::build_argv(&template, &Json::Null, id).map_err(|_| "no_status_probe")?;
    let cwd = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    let launch = skillexe::Launch { exe, argv, cwd, stdin: None, cancel_event_for: None, timeout: PROBE_TIMEOUT };
    match skillexe::run(launch, held, &mut |_| {}, &mut || false) {
        skillexe::End::Exited { code: 0, stdout, overflow: false } if parse_stdout(&stdout).is_some_and(|v| v.is_object()) => Ok(()),
        _ => Err("status_probe_failed"),
    }
}

// ---- SKILL.* APIs ------------------------------------------------------------------

fn skill_error(code: &str, message: impl Into<String>, skill_id: Option<&str>, execution_id: Option<&str>, state: &str) -> Stop {
    let opt = |v: Option<&str>| v.map(Value::str).unwrap_or(Value::None);
    Stop::Raise(Rc::new(ExcValue {
        kind: ExcKind::SkillError,
        code: code.to_string(),
        message: message.into(),
        attrs: vec![("skill_id", opt(skill_id)), ("execution_id", opt(execution_id)), ("state", Value::str(state))],
        trace: Default::default(),
    }))
}

fn not_available(skill: &str) -> Stop {
    skill_error("E_SKILL_NOT_AVAILABLE", format!("Skill `{skill}` is not available to this program (not registered and approved on this computer, or not listed in [skills].allow)"), Some(skill), None, "not_started")
}

fn read_need(gate: &Gate, capability: &str) -> Need {
    Need { capability: capability.to_string(), scope: gate.program_scope() }
}

fn allowed(gate: &Gate, skill: &str) -> bool {
    gate.ctx.as_ref().is_some_and(|c| c.skills_allow.contains(skill))
}

fn open_registry(gate: &Gate) -> VmResult<Registry> {
    Registry::open(&gate.skill_dirs).map_err(|e| skill_error("E_SKILL_REGISTRY", e, None, None, "not_started"))
}

fn info_json(reg: &Registered, approved: bool) -> Json {
    let m = &reg.manifest;
    json!({
        "id": reg.id, "version": reg.version, "kind": reg.kind, "description": m["description"],
        "input_schema": m["input_schema"], "output_schema": m["output_schema"], "capabilities": m["capabilities"],
        "side_effect": m["side_effect"], "idempotency": m["idempotency"], "cancel_mode": m["cancel_mode"],
        "has_status_probe": !strings(&m["exe"]["status_probe_args"]).is_empty(),
        "timeout_seconds": m["timeout_seconds"], "tested": m["tested"], "approved": approved,
    })
}

fn api_list(gate: &mut Gate, meter: &mut Meter) -> VmResult<Value> {
    gate.require("SKILL.LIST", "SKILL.LIST()", &[read_need(gate, "skill.read")], meter)?;
    let registry = open_registry(gate)?;
    let mut out = Vec::new();
    for reg in registry.skills.iter().filter(|r| allowed(gate, &r.id)) {
        let approved = usable(reg, &gate.policy).is_ok();
        out.push(json!({"id": reg.id, "version": reg.version, "kind": reg.kind, "side_effect": reg.manifest["side_effect"], "description": reg.manifest["description"], "approved": approved}));
    }
    meter.charge(out.len() as u64 + 1)?;
    Ok(crate::gate::json_to_value(&Json::Array(out)))
}

fn api_info(gate: &mut Gate, args: &Map<String, Json>, meter: &mut Meter) -> VmResult<Value> {
    let skill = args.get("skill").and_then(Json::as_str).unwrap_or("");
    gate.require("SKILL.INFO", &format!("SKILL.INFO(\"{skill}\")"), &[read_need(gate, "skill.read")], meter)?;
    let registry = open_registry(gate)?;
    let Some(reg) = registry.get(skill).filter(|_| allowed(gate, skill)) else { return Err(not_available(skill)) };
    Ok(crate::gate::json_to_value(&info_json(reg, usable(reg, &gate.policy).is_ok())))
}

fn api_status(gate: &mut Gate, args: &Map<String, Json>, meter: &mut Meter) -> VmResult<Value> {
    let id = args.get("execution_id").and_then(Json::as_str).unwrap_or("");
    gate.require("SKILL.STATUS", &format!("SKILL.STATUS(\"{id}\")"), &[read_need(gate, "skill.read")], meter)?;
    let (program, program_dir, program_hash) = gate.ctx.as_ref().map(|c| (c.id.clone(), c.program_dir.display().to_string(), c.hash.clone())).unwrap_or_default();
    let journal = Journal::new(&gate.skill_dirs);
    let not_found = || skill_error("E_SKILL_EXECUTION_NOT_FOUND", format!("this program has no execution `{id}`"), None, None, "not_started");
    let record = journal.observe(id).map_err(|e| skill_error("E_SKILL_REGISTRY", e, None, None, "not_started"))?;
    // Not this program's execution — another id, the same id in another place, or a
    // Skill this program may no longer use — is reported exactly like one that does
    // not exist.
    let own = |e: &Execution| e.program_id == program && !e.program_dir.is_empty() && e.program_dir.eq_ignore_ascii_case(&program_dir);
    let Some(record) = record.filter(|e| own(e) && allowed(gate, &e.skill_id)) else { return Err(not_found()) };
    // The same program in the same place, but other code than the code that ran it
    // (an update, or a replacement): the state is reported, the result body is not,
    // and no probe process is started on its behalf.
    let same_code = !record.program_sha256.is_empty() && record.program_sha256 == program_hash;
    if !same_code {
        let mut out = execution_json(&record);
        out["result"] = Json::Null;
        return Ok(crate::gate::json_to_value(&out));
    }
    let before = record.state.clone();
    let record = probe_unknown(&gate.skill_dirs, &gate.policy, record);
    if record.state != before {
        gate.audit.record("skill_resolved", json!({"execution_id": record.execution_id, "skill": record.skill_id, "state": record.state, "resolved_by": "probe"}));
    }
    Ok(crate::gate::json_to_value(&execution_json(&record)))
}

/// Host of a Carat Skill: its code may call only the file, UI and window APIs, only
/// with capabilities its manifest declares, and every call still passes the calling
/// program's permission gate.
struct SkillHost<'g> {
    gate: &'g mut Gate,
    declared: BTreeSet<String>,
    catalog: Json,
}

impl Host for SkillHost<'_> {
    fn write_stdout(&mut self, _text: &str) -> VmResult<()> {
        Ok(()) // a Skill's `print` is not the program's output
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
        if !matches!(request.namespace, "FILE" | "DIR" | "UI" | "WINDOW") {
            return Err(Stop::raise(ExcKind::PermissionError, "E_SKILL_API_FORBIDDEN", format!("{id} cannot be called from Skill code")));
        }
        for cap in strings(&api["capabilities"]) {
            if !self.declared.contains(&cap) {
                return Err(Stop::raise(ExcKind::PermissionError, "E_SKILL_CAPABILITY_UNDECLARED", format!("{id} needs capability `{cap}`, which the Skill's manifest does not declare")));
            }
        }
        let args = crate::run::bind_api_arguments(&api, &self.catalog, &id, &request)?;
        self.gate.call(&id, &args, meter).unwrap_or_else(|| Err(Stop::Internal(format!("{id} has no implementation"))))
    }
}

struct RunEnd {
    outcome: Outcome,
    /// An uncatchable stop of the whole run, raised after the state is stored.
    stop: Option<Stop>,
}

fn run_ending(meter: &Meter) -> bool {
    meter.cancel.load(std::sync::atomic::Ordering::Relaxed) || meter.remaining_wall_clock().is_zero()
}

fn run_ending_stop(meter: &Meter) -> Stop {
    if meter.cancel.load(std::sync::atomic::Ordering::Relaxed) { Stop::limit(LimitKind::Deadline, "run cancelled") } else { meter.deadline_stop() }
}

fn run_carat(gate: &mut Gate, reg: &Registered, pkg: &Package, params: &Json, timeout: Duration, meter: &mut Meter) -> RunEnd {
    let fail = |m: String| RunEnd { outcome: Outcome::Failed(m), stop: None };
    let program = match analyze_carat_skill(&pkg.files, &reg.manifest) {
        Ok(p) => p,
        Err(e) => return fail(e),
    };
    let function = reg.manifest["carat"]["function"].as_str().unwrap_or("").to_string();
    let can_stop_safely = reg.manifest["cancel_mode"] != "none";
    let mut limits = meter.limits.clone();
    limits.wall_clock = timeout.min(meter.remaining_wall_clock());
    limits.fuel_instructions = meter.remaining_fuel();
    let cancel = meter.cancel.clone();
    let mut host = SkillHost { gate, declared: strings(&reg.manifest["capabilities"]).into_iter().collect(), catalog: cc::catalog() };
    let (result, fuel_used) = {
        let mut interp = carat_vm::interp::Interp::new(program, &mut host, limits);
        interp.meter_mut().cancel = cancel;
        let value = interp.run().and_then(|()| interp.call_entry_function(&function, vec![crate::gate::json_to_value(params)]));
        (value, interp.meter().fuel_used())
    };
    let fuel_stop = meter.charge(fuel_used).err();
    let interrupted = |why: &str| if can_stop_safely { Outcome::Cancelled(why.to_string()) } else { Outcome::Unknown(why.to_string()) };
    let mut end = match result {
        Ok(value) => match crate::run::value_to_json(&value, 0) {
            Ok(json) => RunEnd { outcome: check_output(json, &reg.manifest["output_schema"]), stop: None },
            Err(m) => fail(format!("the Skill's result cannot be represented as JSON: {m}")),
        },
        Err(Stop::Raise(exc)) => fail(format!("the Skill raised {}[{}]: {}", exc.kind.name(), exc.code, exc.message)),
        Err(Stop::Limit { kind: LimitKind::Deadline, .. }) if run_ending(meter) => {
            RunEnd { outcome: interrupted("the run was cancelled or reached its time limit while the Skill was running"), stop: Some(run_ending_stop(meter)) }
        }
        Err(Stop::Limit { kind: LimitKind::Deadline, .. }) => RunEnd { outcome: interrupted(&format!("the Skill did not finish within {} s", timeout.as_secs())), stop: None },
        Err(stop @ Stop::Limit { .. }) => RunEnd { outcome: interrupted("the Skill was stopped by a Runtime limit"), stop: Some(stop) },
        Err(Stop::Exit(_)) => fail("the Skill tried to end the program".to_string()),
        Err(stop) => RunEnd { outcome: Outcome::Unknown("the Skill was interrupted by a Runtime error".to_string()), stop: Some(stop) },
    };
    if end.stop.is_none() {
        end.stop = fuel_stop;
    }
    end
}

fn api_run(gate: &mut Gate, args: &Map<String, Json>, meter: &mut Meter) -> VmResult<Value> {
    let skill = args.get("skill").and_then(Json::as_str).unwrap_or("").to_string();
    let params = args.get("params").cloned().unwrap_or_else(|| json!({}));
    let operation_key = args.get("operation_key").and_then(Json::as_str).map(str::to_string);
    let timeout = Duration::from_secs(args.get("timeout").and_then(Json::as_u64).unwrap_or(u64::MAX));
    run(gate, Caller::Program, &skill, params, operation_key, timeout, meter).map(|j| crate::gate::json_to_value(&j))
}

/// Who decided the Skill and its arguments.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Caller {
    /// The program itself, through SKILL.RUN.
    Program,
    /// A model, through AI.USE: the arguments are generated text. The pipeline is the
    /// same; a Skill that needs a per-call approval is refused in a headless run.
    Model,
}

/// What AI.USE may tell the model about a candidate, after checking that the program
/// may run it right now (allowed by the manifest, registered, approved, unchanged).
pub(crate) fn candidate(gate: &mut Gate, api: &str, skill: &str) -> VmResult<Json> {
    if !allowed(gate, skill) {
        gate.denied(api, "E_SKILL_NOT_AVAILABLE", json!({"skill": skill, "reason": "not_allowed_by_manifest"}));
        return Err(not_available(skill));
    }
    let registry = open_registry(gate)?;
    let Some(reg) = registry.get(skill) else {
        gate.denied(api, "E_SKILL_NOT_AVAILABLE", json!({"skill": skill, "reason": "not_registered"}));
        return Err(not_available(skill));
    };
    if usable(reg, &gate.policy).is_err() {
        gate.denied(api, "E_SKILL_NOT_AVAILABLE", json!({"skill": skill, "reason": "not_usable"}));
        return Err(not_available(skill));
    }
    let m = &reg.manifest;
    Ok(json!({"id": reg.id, "description": m["description"], "input_schema": m["input_schema"], "side_effect": m["side_effect"]}))
}

/// The one way a Skill is executed: permission, approval, journal, exactly one run.
/// Returns `{"execution_id", "skill_id", "result"}`.
pub(crate) fn run(gate: &mut Gate, caller: Caller, skill: &str, params: Json, operation_key: Option<String>, timeout: Duration, meter: &mut Meter) -> VmResult<Json> {
    let api_name = if caller == Caller::Model { "AI.USE" } else { "SKILL.RUN" };
    #[allow(non_snake_case)]
    let API: &str = api_name;
    let skill = skill.to_string();
    // AI.USE hands over what is left of its one deadline for selection, approval and
    // execution: everything from here on, the wait for the audit log included, counts
    // against it. SKILL.RUN's timeout is the Skill's own running time, as before.
    let call_end = (caller == Caller::Model).then(|| std::time::Instant::now().checked_add(timeout)).flatten();
    let Some(ctx) = &gate.ctx else {
        gate.denied(API, "E_NO_MANIFEST", json!(null));
        return Err(Stop::raise(ExcKind::PermissionError, "E_NO_MANIFEST", format!("{API} needs a capability, and a standalone script without carat.toml has none")));
    };
    let (program_id, workspace, program_dir, program_hash) = (ctx.id.clone(), ctx.workspace.display().to_string(), ctx.program_dir.display().to_string(), ctx.hash.clone());

    // 0. The program's own capability first: a program that may not run Skills learns
    //    nothing about what is registered on this computer.
    let operation = if caller == Caller::Model { format!("AI.USE → {skill}") } else { format!("SKILL.RUN(\"{skill}\", …)") };
    let execute = [read_need(gate, "skill.execute")];
    gate.require(API, &operation, &execute, meter)?;

    // 1. Allowed by the manifest, registered, verified against the approved hash.
    if !allowed(gate, &skill) {
        gate.denied(API, "E_SKILL_NOT_AVAILABLE", json!({"skill": skill, "reason": "not_allowed_by_manifest"}));
        return Err(not_available(&skill));
    }
    let registry = open_registry(gate)?;
    let Some(reg) = registry.get(&skill).cloned() else {
        gate.denied(API, "E_SKILL_NOT_AVAILABLE", json!({"skill": skill, "reason": "not_registered"}));
        return Err(not_available(&skill));
    };
    let pkg = match usable(&reg, &gate.policy) {
        Ok(pkg) => pkg,
        Err(_) => {
            gate.denied(API, "E_SKILL_NOT_AVAILABLE", json!({"skill": skill, "reason": "not_usable"}));
            return Err(not_available(&skill));
        }
    };
    let m = &reg.manifest;

    // 2. Parameters against the input schema. Nothing is recorded for a refusal.
    if let Some(e) = carat_schema::validate(&m["input_schema"], &params).into_iter().next() {
        return Err(skill_error("E_SKILL_PARAMS", format!("params do not match the input_schema of `{skill}`: {e}"), Some(&skill), None, "not_started"));
    }

    // 3. Capabilities: skill.execute, plus everything the Skill declares, for this program.
    let mut needs = vec![read_need(gate, "skill.execute")];
    for cap in strings(&m["capabilities"]) {
        let scope = if cap.starts_with("fs.") { workspace.clone() } else { program_dir.clone() };
        needs.push(Need { capability: cap, scope });
    }
    gate.require(API, &operation, &needs, meter)?;

    // 3b. An external Skill executable that kept crashing is not started again.
    //     Only a health check after the wait re-opens it; nothing is recorded as an
    //     execution for a refusal, because nothing ran.
    let recovery_key = recovery::skill_key(&reg.id);
    if reg.kind == "registered_exe" {
        let store = recovery::Store::at(gate.recovery_file.clone());
        let entry = store.get(&recovery_key).map_err(|e| skill_error("E_SKILL_REGISTRY", e, Some(&skill), None, "not_started"))?;
        let closed_off = |gate: &mut Gate, why: String| {
            gate.audit.record("service_refused", json!({"kind": "skill", "skill": reg.id, "reason": "circuit_open"}));
            skill_error("E_SKILL_NOT_AVAILABLE", format!("Skill `{}` ended abnormally {} times in a row, so the Runtime does not start it again (circuit open); nothing was started. {why}", reg.id, entry.consecutive_crashes), Some(&skill), None, "not_started")
        };
        match recovery::admission(&entry, recovery::now_unix()) {
            recovery::Admission::Start => {}
            recovery::Admission::Refused { retry_after_s } => return Err(closed_off(gate, format!("A health check is possible in {retry_after_s} s"))),
            recovery::Admission::HealthCheckFirst => {
                let checked = health_probe(&reg, entry.last_execution_id.as_deref());
                let now = recovery::now_unix();
                store.update(&recovery_key, |s| recovery::note_health(s, checked.is_ok(), now)).map_err(|e| skill_error("E_SKILL_REGISTRY", e, Some(&skill), None, "not_started"))?;
                match checked {
                    Ok(()) => gate.audit.record("service_health", json!({"kind": "skill", "skill": reg.id, "result": "passed"})),
                    Err(reason) => {
                        gate.audit.record("service_health", json!({"kind": "skill", "skill": reg.id, "result": "failed", "reason": reason}));
                        let hint = if reason == "no_status_probe" { "It declares no status probe, so there is nothing side-effect free the Runtime could run to check it: register it again after checking it".to_string() } else { format!("Its health check did not pass ({reason})") };
                        return Err(closed_off(gate, hint));
                    }
                }
            }
        }
    }

    // 4. Per-call approval of the concrete arguments: destructive / external_send
    //    Skills, and untested Skills in development mode. Never remembered, never headless.
    let side_effect = m["side_effect"].as_str().unwrap_or("");
    let untested = m["tested"] == false;
    if matches!(side_effect, "destructive" | "external_send") || untested {
        // Arguments a model generated are never approved in advance and nobody is
        // there to look at them: refused outright, not as a missing approval.
        if caller == Caller::Model && gate.headless {
            gate.denied(API, "E_UNATTENDED_FORBIDDEN", json!({"skill": skill, "side_effect": side_effect}));
            return Err(Stop::raise(ExcKind::PermissionError, "E_UNATTENDED_FORBIDDEN", format!("AI.USE cannot run `{skill}` in a headless run: its arguments were generated by a model and must be approved by a person each time. Nothing was run")));
        }
        let mut items = vec![ApprovalItem { capability: "Skill".to_string(), description: format!("{} {}（{}）", reg.id, reg.version, reg.kind), scope: format!("副作用: {side_effect}") }];
        let shown = params.as_object().cloned().unwrap_or_default();
        let too_long = shown.values().any(|v| v.to_string().chars().count() > SHOWN_VALUE_MAX_CHARS);
        if shown.len() > SHOWN_PARAMS_MAX || too_long {
            gate.denied(API, "E_SKILL_ARGS_NOT_DISPLAYABLE", json!({"skill": skill}));
            return Err(Stop::raise(ExcKind::PermissionError, "E_SKILL_ARGS_NOT_DISPLAYABLE", format!("the arguments of `{skill}` are too large to show in full in the approval dialog, so this call cannot be approved")));
        }
        for (name, value) in &shown {
            items.push(ApprovalItem { capability: format!("引数 {name}"), description: value.to_string(), scope: "この値で実行".to_string() });
        }
        if let Some(key) = &operation_key {
            items.push(ApprovalItem { capability: "業務キー".to_string(), description: key.clone(), scope: "同じキーの業務は二重に実行されません".to_string() });
        }
        let summary = match (caller, untested, side_effect) {
            (Caller::Program, true, _) => "【開発モード】未試験のSkillを実行しようとしています。動作は確認されていません。今回の実行だけ許可できます。",
            (Caller::Program, _, "destructive") => "このプログラムが、元に戻せない操作をするSkillを次の引数で実行しようとしています。",
            (Caller::Program, _, _) => "このプログラムが、外部へデータを送るSkillを次の引数で実行しようとしています。",
            (Caller::Model, true, _) => "【開発モード】AIが選んだ未試験のSkillを、AIが作った次の引数で実行しようとしています。動作は確認されていません。引数をよく確認してください。",
            (Caller::Model, _, "destructive") => "AIが選んだSkillを、AIが作った次の引数で実行しようとしています。元に戻せない操作です。引数をよく確認してください。",
            (Caller::Model, _, _) => "AIが選んだSkillを、AIが作った次の引数で実行しようとしています。外部へデータを送ります。引数をよく確認してください。",
        };
        gate.require_concrete(API, &operation, summary, items, meter)?;
    }

    // 5. Everything that can still refuse without an effect (EXE hash, arguments).
    let timeout = timeout.min(Duration::from_secs(m["timeout_seconds"].as_u64().unwrap_or(1)));
    let execution_id = format!("x-{}", crate::winsys::random_hex(16));
    let mut exe_launch = None;
    if reg.kind == "registered_exe" {
        let exe = exe_path(&reg);
        let held = skillexe::open_verified(&exe, m["exe"]["sha256"].as_str().unwrap_or("")).map_err(|_| {
            gate.denied(API, "E_SKILL_NOT_AVAILABLE", json!({"skill": skill, "reason": "not_usable"}));
            not_available(&skill)
        })?;
        let argv = skillexe::build_argv(&strings(&m["exe"]["args"]), &params, &execution_id).map_err(|e| skill_error("E_SKILL_PARAMS", e, Some(&skill), None, "not_started"))?;
        let stdin = (m["exe"]["input"] == "stdin_json").then(|| params.to_string().into_bytes());
        let cwd = exe.parent().map(Path::to_path_buf).unwrap_or_default();
        let cancel_event_for = (m["cancel_mode"] != "none").then(|| execution_id.clone());
        exe_launch = Some((skillexe::Launch { exe, argv, cwd, stdin, cancel_event_for, timeout }, held));
    }

    // 6. One business operation runs at most once: when the caller names the
    //    operation, an earlier execution of it that is unresolved, succeeded, or ended
    //    without a person releasing it refuses this call — under a lock that also
    //    excludes every other Runtime process of this user.
    let journal = Journal::new(&gate.skill_dirs);
    let operation_sha256 = operation_key.as_ref().map(|key| carat_pkg::sha256_hex(carat_pkg::canonical_json(&json!([program_id, reg.id, key])).as_bytes()));
    let claim_file = operation_sha256.as_ref().map(|h| gate.skill_dirs.operations().join(format!("{h}.json")));
    let mut operation_lock = None;
    if let Some(claim) = &claim_file {
        let refused = |e: String| skill_error("E_SKILL_REGISTRY", format!("the operation record could not be checked, so the Skill was not started: {e}"), Some(&skill), None, "not_started");
        operation_lock = Some(lock_state(&claim.with_extension("lock")).map_err(refused)?);
        match std::fs::read(claim) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(refused(e.to_string())),
            Ok(bytes) => {
                let held_by = serde_json::from_slice::<Json>(&bytes).ok().and_then(|j| j["execution_id"].as_str().map(str::to_string)).ok_or_else(|| refused("the operation record is damaged".to_string()))?;
                let previous = journal.observe(&held_by).map_err(refused)?.ok_or_else(|| refused(format!("execution {held_by} of this operation has no record")))?;
                if !frees_operation(&previous) {
                    gate.denied(API, "E_SKILL_OPERATION_EXISTS", json!({"skill": skill, "execution_id": held_by, "state": previous.state}));
                    let what = match previous.state.as_str() {
                        "running" => "is still running",
                        "unknown" => "has an unknown outcome; check SKILL.STATUS or `carat skill status` and resolve it first",
                        "success" => "already succeeded",
                        _ => "ended without success, and a person has not allowed a new attempt (`carat skill resolve --allow-retry`)",
                    };
                    return Err(skill_error("E_SKILL_OPERATION_EXISTS", format!("this operation was already started as execution {held_by}, which {what}. Nothing was run"), Some(&skill), Some(&held_by), "not_started"));
                }
            }
        }
    }

    // 7. Persist `running` before anything can happen.
    let now = crate::winsys::utc_now_iso();
    let mut record = Execution {
        execution_id: execution_id.clone(),
        skill_id: reg.id.clone(),
        skill_version: reg.version.clone(),
        kind: reg.kind.clone(),
        idempotency: m["idempotency"].as_str().unwrap_or("none").to_string(),
        program_id,
        run_id: gate.run_id.clone(),
        owner_pid: std::process::id(),
        owner_started: crate::winsys::process_start_ticks(std::process::id()).unwrap_or(0),
        state: "running".to_string(),
        result: None,
        detail: None,
        params_sha256: carat_pkg::sha256_hex(carat_pkg::canonical_json(&params).as_bytes()),
        launches: 0,
        probe_runs: 0,
        started_utc: now.clone(),
        updated_utc: now,
        resolved_by: None,
        note: None,
        program_dir,
        program_sha256: program_hash,
        skill_package_sha256: reg.package_sha256.clone(),
        operation_sha256: operation_sha256.clone(),
        retry_released: false,
    };
    journal.save(&record).map_err(|e| skill_error("E_SKILL_REGISTRY", format!("the execution could not be recorded, so the Skill was not started: {e}"), Some(&skill), None, "not_started"))?;
    if let Some(claim) = &claim_file {
        let body = json!({"execution_id": execution_id, "skill_id": reg.id, "program_id": record.program_id});
        if let Err(e) = atomic_write(claim, body.to_string().as_bytes()) {
            record.state = "failed".to_string();
            record.detail = Some("not started: the operation record could not be written".to_string());
            let _ = journal.save(&record);
            return Err(skill_error("E_SKILL_REGISTRY", format!("the operation could not be recorded, so the Skill was not started: {e}"), Some(&skill), None, "not_started"));
        }
    }
    drop(operation_lock);
    let start = json!({"execution_id": execution_id, "skill": reg.id, "version": reg.version, "kind": reg.kind, "side_effect": side_effect, "via": if caller == Caller::Model { "AI.USE" } else { "SKILL.RUN" }});
    // A run that is already ending starts nothing and does not wait for the log either.
    if let Some(stop) = stop_before_launch(meter, call_end, API) {
        close_unstarted(&journal, &mut record, "not started: the run or the call ended before the start was recorded");
        return Err(stop);
    }
    gate.bound_audit(meter);
    gate.audit.set_call_end(call_end);
    let announced = announce_start(&mut gate.audit, &journal, &mut record, start);
    gate.audit.set_call_end(None);
    if let Err(e) = announced {
        // The run's or the call's own stop reason comes first; the audit error is what is
        // reported only when time was left and the entry still could not be written.
        return Err(stop_before_launch(meter, call_end, API).unwrap_or_else(|| skill_error("E_SKILL_REGISTRY", format!("the start could not be written to the audit log, so the Skill was not started: {e}"), Some(&skill), None, "not_started")));
    }
    // The start is on record, which by itself proves no launch. Looked at once more right
    // before the launch: a cancel or a deadline that came while the entry was written
    // closes the execution as not started. The one skill_end entry is tried once; with the
    // run ending, the log is not waited for again.
    if let Some(stop) = stop_before_launch(meter, call_end, API) {
        close_unstarted(&journal, &mut record, "not started: the run or the call ended right before the launch");
        gate.audit.record("skill_end", json!({"execution_id": execution_id, "skill": reg.id, "state": "failed", "launches": 0}));
        return Err(stop);
    }
    // What is left of the call's deadline is all the Skill gets.
    let timeout = call_end.map_or(timeout, |end| timeout.min(end.saturating_duration_since(std::time::Instant::now())));
    if let Some((launch, _)) = exe_launch.as_mut() {
        launch.timeout = timeout;
    }

    // 8. Run exactly once.
    let end = match reg.kind.as_str() {
        "carat" => {
            let end = run_carat(gate, &reg, &pkg, &params, timeout, meter);
            // The Skill's own calls bounded the log by the Skill's limits; back to the run's.
            gate.bound_audit(meter);
            end
        }
        "rust_builtin" => {
            let outcome = match find_builtin(m["builtin"]["name"].as_str().unwrap_or("")) {
                Some(b) => match (b.run)(&params) {
                    Ok(v) => check_output(v, &m["output_schema"]),
                    Err(e) => Outcome::Failed(e),
                },
                None => Outcome::Failed("the built-in Skill does not exist in this Runtime".to_string()),
            };
            RunEnd { outcome, stop: meter.charge(params.to_string().len() as u64 / 16 + 1).err() }
        }
        _ => {
            let (launch, held) = exe_launch.expect("prepared above");
            let mut launched = record.clone();
            let end = skillexe::run(
                launch,
                held,
                &mut |_pid| {
                    launched.launches = 1;
                    let _ = journal.save(&launched);
                },
                &mut || run_ending(meter),
            );
            record.launches = launched.launches;
            // An abnormal end counts towards the limit; an end with an answer
            // (a result or a failure report) shows the executable works. The execution
            // itself is settled below as before and is never started a second time.
            let answered = matches!(&end, skillexe::End::Exited { stdout, overflow: false, .. } if parse_stdout(stdout).is_some());
            let crashed = matches!(&end, skillexe::End::LaunchFailed(_)) || (matches!(&end, skillexe::End::Exited { code, .. } if *code != 0) && !answered);
            let store = recovery::Store::at(gate.recovery_file.clone());
            if crashed {
                let now = recovery::now_unix();
                let reason = if matches!(&end, skillexe::End::LaunchFailed(_)) { "cannot_start" } else { "ended_abnormally" };
                match store.update(&recovery_key, |s| {
                    s.last_execution_id = Some(execution_id.clone());
                    (recovery::note_crash(s, now, reason), s.consecutive_crashes)
                }) {
                    Ok((opened, crashes)) => {
                        gate.audit.record("service_crash", json!({"kind": "skill", "skill": reg.id, "execution_id": execution_id, "reason": reason, "crashes": crashes}));
                        if opened {
                            gate.audit.record("service_circuit", json!({"kind": "skill", "skill": reg.id, "state": "open", "crashes": crashes}));
                        }
                    }
                    Err(e) => eprintln!("carat: the abnormal end of Skill `{}` could not be counted: {e}", reg.id),
                }
            } else if answered && store.get(&recovery_key).is_ok_and(|s| s.consecutive_crashes > 0 && !s.is_open()) {
                let _ = store.update(&recovery_key, recovery::note_ok);
            }
            let stopped_by_run = matches!(end, skillexe::End::Stopped { reason: skillexe::StopReason::RunEnding, .. });
            RunEnd { outcome: classify_exe(end, &m["output_schema"], timeout, &execution_id), stop: stopped_by_run.then(|| run_ending_stop(meter)) }
        }
    };

    // 9. Persist the final state, then report.
    let (state, detail) = match &end.outcome {
        Outcome::Success(_) => ("success", None),
        Outcome::Failed(d) => ("failed", Some(d.clone())),
        Outcome::Unknown(d) => ("unknown", Some(d.clone())),
        Outcome::Cancelled(d) => ("cancelled", Some(d.clone())),
    };
    record.state = state.to_string();
    record.detail = detail.clone();
    record.updated_utc = crate::winsys::utc_now_iso();
    if let Outcome::Success(v) = &end.outcome {
        record.result = Some(v.clone()).filter(|v| v.to_string().len() <= RESULT_RETAIN_BYTES);
    }
    let saved = journal.lock(&execution_id).and_then(|_lock| journal.save(&record));
    gate.audit.record("skill_end", json!({"execution_id": execution_id, "skill": reg.id, "state": state, "launches": record.launches}));
    if let Some(stop) = end.stop {
        return Err(stop);
    }
    if let Err(e) = saved {
        // The outcome is known to this run but could not be stored: later readers will
        // see `running`/`unknown`. Say so instead of returning a result that is not recorded.
        return Err(skill_error("E_SKILL_UNKNOWN", format!("the Skill ended ({state}) but its state could not be stored: {e}"), Some(&skill), Some(&execution_id), "unknown"));
    }
    let detail = detail.unwrap_or_default();
    match end.outcome {
        Outcome::Success(result) => {
            meter.charge(result.to_string().len() as u64 / 16 + 1)?;
            Ok(json!({"execution_id": execution_id, "skill_id": reg.id, "result": result}))
        }
        Outcome::Failed(_) => Err(skill_error("E_SKILL_FAILED", detail, Some(&skill), Some(&execution_id), "failed")),
        Outcome::Cancelled(_) => Err(skill_error("E_SKILL_CANCELLED", detail, Some(&skill), Some(&execution_id), "cancelled")),
        Outcome::Unknown(_) => Err(skill_error(
            "E_SKILL_UNKNOWN",
            format!("{detail}. The outcome is unknown: do not run it again without checking SKILL.STATUS or `carat skill status {execution_id}`"),
            Some(&skill),
            Some(&execution_id),
            "unknown",
        )),
    }
}

pub fn api(gate: &mut Gate, id: &str, args: &Map<String, Json>, meter: &mut Meter) -> VmResult<Value> {
    match id {
        "SKILL.LIST" => api_list(gate, meter),
        "SKILL.INFO" => api_info(gate, args, meter),
        "SKILL.RUN" => api_run(gate, args, meter),
        "SKILL.STATUS" => api_status(gate, args, meter),
        _ => Err(Stop::Internal(format!("{id} is not a SKILL API"))),
    }
}

/// The start of an execution must be in the audit log before anything is started. When
/// the entry cannot be written, the caller starts nothing: the execution is closed here
/// as "failed" with a note that it never started (it is not left "running", and it is
/// not "unknown": nothing happened that could need a human to resolve).
fn announce_start(audit: &mut crate::state::Audit, journal: &Journal, record: &mut Execution, fields: Json) -> Result<(), String> {
    audit.record_required("skill_start", fields).map_err(|e| {
        close_unstarted(journal, record, "not started: the audit log could not be written");
        e.to_string()
    })
}

/// Closes an execution whose id exists but for which nothing was launched.
fn close_unstarted(journal: &Journal, record: &mut Execution, detail: &str) {
    record.state = "failed".to_string();
    record.detail = Some(detail.to_string());
    record.launches = 0;
    record.updated_utc = crate::winsys::utc_now_iso();
    let _ = journal.save(record);
}

/// The reason nothing may be launched any more, in the run's own terms: a cancelled run
/// and a run at its limit keep their existing stops (they are not turned into an audit
/// or Skill error); a call past its own deadline is a TimeoutError.
fn stop_before_launch(meter: &Meter, call_end: Option<std::time::Instant>, api: &str) -> Option<Stop> {
    if run_ending(meter) {
        return Some(run_ending_stop(meter));
    }
    call_end.filter(|end| std::time::Instant::now() >= *end).map(|_| Stop::raise(ExcKind::TimeoutError, "E_TIMEOUT", format!("{api}: the time for this call was used up before the Skill could be started; nothing was executed")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_that_cannot_be_audited_is_refused_and_closed_as_not_started() {
        let dirs = temp_dirs("announce");
        let journal = Journal::new(&dirs);
        let id = "x-000000000000000000000000000000a1";
        let mut e = record(id, "running", std::process::id(), 1);
        journal.save(&e).unwrap();
        // A log whose place is taken by a directory cannot be appended to.
        let blocked = dirs.root.join("blocked");
        std::fs::create_dir_all(blocked.join("audit.jsonl")).unwrap();
        let mut audit = crate::state::Audit::new(blocked.join("audit.jsonl"), "r-1".into(), Some("p.q".into()));
        assert!(announce_start(&mut audit, &journal, &mut e, json!({"execution_id": id, "skill": "t.s"})).is_err());
        let saved = journal.load(id).unwrap().unwrap();
        assert_eq!(saved.state, "failed");
        assert!(saved.detail.as_deref().unwrap_or("").starts_with("not started"));
        // With a log that can be written the start is recorded first and the record stays running.
        let id2 = "x-000000000000000000000000000000a2";
        let mut e2 = record(id2, "running", std::process::id(), 1);
        journal.save(&e2).unwrap();
        let good = dirs.root.join("good");
        let mut audit = crate::state::Audit::new(good.join("audit.jsonl"), "r-1".into(), Some("p.q".into()));
        announce_start(&mut audit, &journal, &mut e2, json!({"execution_id": id2, "skill": "t.s", "via": "SKILL.RUN"})).unwrap();
        assert_eq!(journal.load(id2).unwrap().unwrap().state, "running");
        let text = std::fs::read_to_string(good.join("audit.jsonl")).unwrap();
        assert!(text.contains("\"event\":\"skill_start\"") && text.contains(id2));
        // A start that was recorded, then a cancel right before the launch: the start line
        // is in the log and the record says "not started" (failed, 0 launches).
        let id4 = "x-000000000000000000000000000000a4";
        let mut e4 = record(id4, "running", std::process::id(), 1);
        journal.save(&e4).unwrap();
        announce_start(&mut audit, &journal, &mut e4, json!({"execution_id": id4, "skill": "t.s", "via": "AI.USE"})).unwrap();
        let mut meter = Meter::new(carat_vm::limits::Limits::default());
        assert!(stop_before_launch(&meter, None, "AI.USE").is_none(), "nothing stops a run that goes on");
        meter.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(matches!(stop_before_launch(&meter, None, "AI.USE"), Some(Stop::Limit { .. })), "a cancelled run keeps its own stop");
        close_unstarted(&journal, &mut e4, "not started: the run or the call ended right before the launch");
        let saved = journal.load(id4).unwrap().unwrap();
        assert_eq!((saved.state.as_str(), saved.launches), ("failed", 0));
        // The same execution id: exactly one start line, and no end line was made up for a launch that never happened.
        let log = std::fs::read_to_string(good.join("audit.jsonl")).unwrap();
        let of_id4: Vec<&str> = log.lines().filter(|l| l.contains(id4)).collect();
        assert_eq!(of_id4.iter().filter(|l| l.contains("\"event\":\"skill_start\"")).count(), 1);
        assert_eq!(of_id4.len(), 1, "only the start line carries this id: {of_id4:?}");
        // A call past its own deadline is a TimeoutError, also when the run could go on.
        meter = Meter::new(carat_vm::limits::Limits::default());
        let past = std::time::Instant::now();
        assert!(matches!(stop_before_launch(&meter, Some(past), "AI.USE"), Some(Stop::Raise(exc)) if exc.code == "E_TIMEOUT"));
        assert!(stop_before_launch(&meter, Some(past + Duration::from_secs(60)), "AI.USE").is_none());
        // With time left and a log that cannot be written, the audit error is what is reported.
        let mut e5 = record("x-000000000000000000000000000000a5", "running", std::process::id(), 1);
        journal.save(&e5).unwrap();
        let mut blocked_audit = crate::state::Audit::new(blocked.join("audit.jsonl"), "r-1".into(), Some("p.q".into()));
        assert!(announce_start(&mut blocked_audit, &journal, &mut e5, json!({"execution_id": "x-000000000000000000000000000000a5", "skill": "t.s"})).is_err());
        assert!(stop_before_launch(&meter, Some(past + Duration::from_secs(60)), "AI.USE").is_none(), "no run or call stop: the caller reports E_SKILL_REGISTRY");
        // An unresolved execution is not touched by closing and removing audit files.
        let id3 = "x-000000000000000000000000000000a3";
        journal.save(&record(id3, "unknown", 1, 1)).unwrap();
        std::fs::write(good.join("audit-2020-01-01-001.jsonl"), b"{}\n").unwrap();
        audit.record("use", json!({"api": "FILE.READ"}));
        assert!(!good.join("audit-2020-01-01-001.jsonl").exists(), "an audit file past the retention time is removed");
        assert_eq!(journal.load(id3).unwrap().unwrap().state, "unknown");
        let _ = std::fs::remove_dir_all(&dirs.root);
    }

    fn temp_dirs(tag: &str) -> SkillDirs {
        let root = std::env::temp_dir().join(format!("carat-skill-test-{tag}-{}", crate::winsys::random_hex(6)));
        SkillDirs { root }
    }

    fn record(id: &str, state: &str, pid: u32, started: u64) -> Execution {
        Execution {
            execution_id: id.to_string(),
            skill_id: "t.s".into(),
            skill_version: "0.1.0".into(),
            kind: "registered_exe".into(),
            idempotency: "id_only".into(),
            program_id: "p.q".into(),
            run_id: "r-1".into(),
            owner_pid: pid,
            owner_started: started,
            state: state.into(),
            result: None,
            detail: None,
            params_sha256: String::new(),
            launches: 1,
            probe_runs: 0,
            started_utc: "t".into(),
            updated_utc: "t".into(),
            resolved_by: None,
            note: None,
            program_dir: String::new(),
            program_sha256: String::new(),
            skill_package_sha256: String::new(),
            operation_sha256: None,
            retry_released: false,
        }
    }

    #[test]
    fn only_a_launch_that_never_happened_or_a_person_frees_an_operation() {
        let mut e = record("x-00000000000000000000000000000009", "failed", 1, 1);
        assert!(!frees_operation(&e), "failed after a launch: the effect may have happened");
        e.launches = 0;
        assert!(frees_operation(&e), "the process was never created");
        e.kind = "carat".into();
        assert!(!frees_operation(&e), "a Carat Skill has no launch count; it ran");
        for state in ["running", "unknown", "success", "cancelled"] {
            e.state = state.into();
            e.kind = "registered_exe".into();
            e.launches = 0;
            assert!(!frees_operation(&e), "{state}");
        }
        e.retry_released = true;
        assert!(frees_operation(&e));
    }

    #[test]
    fn exe_outcomes_that_cannot_confirm_the_effect_are_unknown() {
        use skillexe::End;
        let schema = json!({"type": "object", "required": ["echo"], "additionalProperties": false, "properties": {"echo": {"type": "string"}}});
        let id = "x-0000000000000000000000000000000a";
        let exited = |code: i32, out: &str| End::Exited { code, stdout: out.as_bytes().to_vec(), overflow: false };
        let state = |end: End| match classify_exe(end, &schema, Duration::from_secs(1), id) {
            Outcome::Success(_) => "success",
            Outcome::Failed(_) => "failed",
            Outcome::Unknown(_) => "unknown",
            Outcome::Cancelled(_) => "cancelled",
        };
        assert_eq!(state(exited(0, r#"{"echo":"a"}"#)), "success");
        assert_eq!(state(exited(0, r#"{"wrong":1}"#)), "unknown", "schema violation after a normal end");
        assert_eq!(state(exited(0, "not json")), "unknown");
        assert_eq!(state(exited(0, r#"{"cancelled":true}"#)), "unknown", "no stop was requested: not a cancel confirmation");
        assert_eq!(state(exited(3, r#"{"error":"no"}"#)), "failed");
        assert_eq!(state(exited(3, &format!(r#"{{"error":"no","execution_id":"{id}"}}"#))), "failed");
        assert_eq!(state(exited(3, r#"{"error":"no","execution_id":"x-0000000000000000000000000000000b"}"#)), "unknown", "a report about another execution");
        assert_eq!(state(exited(3, r#"{"echo":"a"}"#)), "unknown", "success-shaped answer with a failing exit code");
        assert_eq!(state(exited(3, r#"{"error":7}"#)), "unknown");
        assert_eq!(state(exited(3, r#"["error"]"#)), "unknown");
        assert_eq!(state(exited(3, "")), "unknown");
        assert_eq!(state(End::Exited { code: 3, stdout: br#"{"error":"no"}"#.to_vec(), overflow: true }), "unknown");
        assert_eq!(state(End::LaunchFailed("x".into())), "failed");
    }

    #[test]
    fn state_lock_excludes_a_second_holder_until_released() {
        let dirs = temp_dirs("lock");
        let journal = Journal::new(&dirs);
        let id = "x-0000000000000000000000000000000c";
        let first = journal.lock(id).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let dirs2 = dirs.clone();
        let waiter = std::thread::spawn(move || {
            let _second = Journal::new(&dirs2).lock(id).unwrap();
            tx.send(()).unwrap();
        });
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "the second holder waits");
        drop(first);
        rx.recv_timeout(Duration::from_secs(5)).expect("the second holder gets the lock after release");
        waiter.join().unwrap();
        assert!(!dirs.executions().join(format!("{id}.lock")).exists(), "no lock file is left behind");
        let _ = std::fs::remove_dir_all(&dirs.root);
    }

    #[test]
    fn execution_ids_have_the_contract_format() {
        let id = format!("x-{}", crate::winsys::random_hex(16));
        assert!(valid_execution_id(&id));
        for bad in ["x-123", "y-00000000000000000000000000000000", "x-0000000000000000000000000000000G", "x-000000000000000000000000000000000", "..\\x-00000000000000000000000000000000"] {
            assert!(!valid_execution_id(bad), "{bad}");
        }
    }

    #[test]
    fn running_record_of_a_dead_runtime_is_observed_as_unknown_and_stays_so() {
        let dirs = temp_dirs("journal");
        let journal = Journal::new(&dirs);
        let me = std::process::id();
        let my_start = crate::winsys::process_start_ticks(me).expect("own process is queryable");
        let alive = "x-00000000000000000000000000000001";
        let dead = "x-00000000000000000000000000000002";
        journal.save(&record(alive, "running", me, my_start)).unwrap();
        // Same pid but another creation time: a different (earlier) process instance.
        journal.save(&record(dead, "running", me, my_start - 1)).unwrap();
        assert_eq!(journal.observe(alive).unwrap().unwrap().state, "running");
        let seen = journal.observe(dead).unwrap().unwrap();
        assert_eq!(seen.state, "unknown");
        assert_eq!(seen.launches, 1, "the launch count is kept");
        assert_eq!(journal.load(dead).unwrap().unwrap().state, "unknown", "stored, not only reported");
        assert!(journal.observe("x-00000000000000000000000000000003").unwrap().is_none());
        std::fs::write(journal.file(alive), b"{ damaged").unwrap();
        assert!(journal.observe(alive).is_err(), "a damaged record is an error, not 'no such execution'");
        std::fs::remove_dir_all(&dirs.root).unwrap();
    }

    #[test]
    fn exe_outcomes_follow_the_unknown_rules() {
        use skillexe::{End, StopReason};
        let schema = json!({"type": "object", "required": ["n"], "properties": {"n": {"type": "integer"}}});
        let t = Duration::from_secs(3);
        let state = |end| match classify_exe(end, &schema, t, "x-00000000000000000000000000000001") {
            Outcome::Success(_) => "success",
            Outcome::Failed(_) => "failed",
            Outcome::Unknown(_) => "unknown",
            Outcome::Cancelled(_) => "cancelled",
        };
        let exited = |code, out: &str| End::Exited { code, stdout: out.as_bytes().to_vec(), overflow: false };
        assert_eq!(state(exited(0, "{\"n\": 1}\r\n")), "success");
        assert_eq!(state(exited(0, "{\"n\": \"x\"}")), "unknown", "output violating the schema");
        assert_eq!(state(exited(0, "")), "unknown", "exit 0 without an answer");
        assert_eq!(state(exited(0, "not json")), "unknown");
        assert_eq!(state(exited(3, "{\"error\": \"no such record\"}")), "failed", "the Skill said it failed");
        assert_eq!(state(exited(1, "")), "unknown", "killed from outside (taskkill gives exit code 1)");
        assert_eq!(state(exited(-1073740791, "")), "unknown", "crash");
        assert_eq!(state(End::Exited { code: 0, stdout: b"{\"n\": 1}".to_vec(), overflow: true }), "unknown");
        assert_eq!(state(End::LaunchFailed("not found".into())), "failed", "nothing ran");
        let stopped = |exit_code, out: &str, signalled| End::Stopped { reason: StopReason::Timeout, exit_code, stdout: out.as_bytes().to_vec(), signalled };
        assert_eq!(state(stopped(Some(0), "{\"cancelled\": true}", true)), "cancelled");
        assert_eq!(state(stopped(Some(0), "{\"cancelled\": true}", false)), "unknown", "nobody asked it to stop");
        assert_eq!(state(stopped(Some(0), "{\"n\": 2}", true)), "success", "it finished anyway");
        assert_eq!(state(stopped(Some(2), "", true)), "unknown");
        assert_eq!(state(stopped(None, "", true)), "unknown", "terminated");
    }

    #[test]
    fn builtins_match_their_own_schemas() {
        for b in BUILTINS {
            let input: Json = serde_json::from_str(b.input_schema).unwrap();
            let output: Json = serde_json::from_str(b.output_schema).unwrap();
            assert!(carat_schema::check_schema(&input, carat_schema::Mode::User).is_empty(), "{}", b.name);
            assert!(carat_schema::check_schema(&output, carat_schema::Mode::User).is_empty(), "{}", b.name);
            let result = (b.run)(&json!({"text": "あい\nう"})).unwrap();
            assert!(carat_schema::validate(&output, &result).is_empty(), "{}: {result}", b.name);
        }
        assert_eq!(builtin_text_lines(&json!({"text": "a\r\nb\n"})).unwrap(), json!({"count": 2, "lines": ["a", "b"]}));
    }

    fn registered(tested: bool) -> Registered {
        let manifest = serde_json::json!({"id": "t.skill", "version": "1.0.0", "kind": "carat", "tested": tested});
        let hash = "ab".repeat(32);
        let verification = Verification {
            verifier: "runtime".into(), rules_version: VERIFY_RULES.into(), verified_utc: "2026-12-11T00:00:00Z".into(), skill_id: "t.skill".into(), skill_version: "1.0.0".into(),
            package_sha256: hash.clone(), dependencies: dependencies(&manifest), author_tested: tested, scope: "static".into(),
            checks: vec![Check { id: "manifest_contract".into(), result: "pass".into() }], not_examined: vec![], signature: serde_json::json!({"status": "unsigned"}), policy: serde_json::json!({}),
        };
        let approval = UseApproval { mode: use_mode(&manifest).into(), approver_sid: "S-1-5-21-1".into(), approved_utc: "2026-12-11T00:00:00Z".into(), package_sha256: hash.clone(), rules_version: VERIFY_RULES.into() };
        Registered { id: "t.skill".into(), version: "1.0.0".into(), kind: "carat".into(), manifest, package_sha256: hash, install_dir: String::new(), source: "directory".into(), signer: None, registered_utc: String::new(), verification: Some(verification), approval: Some(approval) }
    }

    /// The author's tested = true alone never makes a Skill usable.
    #[test]
    fn the_authors_tested_flag_alone_is_not_enough() {
        assert!(records_cover(&registered(true)).is_ok());
        assert!(records_cover(&registered(false)).is_ok(), "development use has its own approval");

        let mut r = registered(true);
        r.verification = None;
        assert!(records_cover(&r).unwrap_err().contains("no Runtime verification record"));
        let mut r = registered(true);
        r.approval = None;
        assert!(records_cover(&r).unwrap_err().contains("nobody approved"));
        // The Skill changed (other package hash): neither record covers it.
        let mut r = registered(true);
        r.package_sha256 = "cd".repeat(32);
        assert!(records_cover(&r).is_err());
        let mut r = registered(true);
        r.verification.as_mut().unwrap().package_sha256 = "cd".repeat(32);
        assert!(records_cover(&r).is_err());
        let mut r = registered(true);
        r.approval.as_mut().unwrap().package_sha256 = "cd".repeat(32);
        assert!(records_cover(&r).unwrap_err().contains("another package"));
        // A failed or empty verification, or one made under other rules.
        let mut r = registered(true);
        r.verification.as_mut().unwrap().checks[0].result = "fail".into();
        assert!(records_cover(&r).unwrap_err().contains("did not pass"));
        let mut r = registered(true);
        r.verification.as_mut().unwrap().checks.clear();
        assert!(records_cover(&r).is_err());
        let mut r = registered(true);
        r.verification.as_mut().unwrap().rules_version = "carat-skill-verify/0".into();
        assert!(records_cover(&r).unwrap_err().contains("other rules"));
        // An approval given in development mode does not carry over to normal use,
        // also when only the manifest's flag was flipped.
        let mut r = registered(true);
        r.approval.as_mut().unwrap().mode = "development".into();
        assert!(records_cover(&r).unwrap_err().contains("does not carry over"));
        let mut r = registered(false);
        r.manifest["tested"] = serde_json::json!(true);
        assert!(records_cover(&r).is_err());
        // A dependency outside the package changed.
        let mut r = registered(true);
        r.verification.as_mut().unwrap().dependencies = vec!["external-exe:C:\\x.exe#sha256=00".into()];
        assert!(records_cover(&r).is_err());
    }

    /// A registry written before verification records existed still opens; its Skills
    /// are unusable and nothing is invented for them.
    #[test]
    fn an_old_registration_opens_without_invented_records() {
        let dirs = temp_dirs("oldreg");
        std::fs::create_dir_all(dirs.registry_file().parent().unwrap()).unwrap();
        std::fs::write(dirs.registry_file(), r#"{"version":1,"skills":[{"id":"t.skill","version":"1.0.0","kind":"carat","manifest":{"tested":true},"package_sha256":"00","install_dir":"","source":"directory","signer":null,"registered_utc":""}]}"#).unwrap();
        let registry = Registry::open(&dirs).unwrap();
        let reg = registry.get("t.skill").unwrap();
        assert!(reg.verification.is_none() && reg.approval.is_none());
        assert!(usable(reg, &Policy::default()).unwrap_err().contains("no Runtime verification record"));
    }

    #[test]
    fn a_damaged_registry_is_an_error() {
        let dirs = temp_dirs("registry");
        assert!(Registry::open(&dirs).unwrap().skills.is_empty());
        std::fs::create_dir_all(&dirs.root).unwrap();
        std::fs::write(dirs.registry_file(), b"{").unwrap();
        assert!(Registry::open(&dirs).is_err());
        std::fs::remove_dir_all(&dirs.root).unwrap();
    }
}
