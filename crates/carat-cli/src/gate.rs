//! The permission gate: every reserved-namespace API with an effect passes through
//! here immediately before the effect happens.
//!
//! Effective permission = administrator ceiling ∩ user grant ∩ manifest request ∩
//! run-time condition (headless or not). A grant is bound to program id + code and
//! manifest hash + capability + scope directory. Nothing in this module can create a
//! grant without the Runtime approval dialog (`carat_winui::approval`), and no
//! command-line flag, environment variable, file or standard input is ever read as
//! an answer to it.
//!
//! This is permission enforcement inside the Carat Runtime for Carat programs. It
//! is not an operating-system sandbox.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use carat_vm::VmResult;
use carat_vm::error::{ExcKind, Stop};
use carat_vm::limits::Meter;
use carat_vm::value::Value;
use carat_winbase::ApiError;
use carat_winfs::{Encoding, ExtraPath, FsScope, ReadNewline, Resolved, RootRef, WriteNewline};
use carat_winui::{ApprovalChoice, ApprovalItem, ApprovalRequest, DialogEnd, ProgramLabel};
use carat_winuia::{ControlDecl, Selector, TargetDecl, WindowPolicy, WindowSession};
use serde_json::{Map, Value as Json, json};

use crate::state::{Audit, GrantStore, Policy, StateDirs};

pub const READ_LIMIT_BYTES: u64 = 64 * 1024 * 1024;
pub const LIST_LIMIT: usize = 10_000;
pub const WINDOW_TEXT_LIMIT: usize = 1024 * 1024;
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(300);

/// One `[files].extra_paths` entry, already validated.
#[derive(Debug, Clone)]
pub struct ExtraDecl {
    pub path: PathBuf,
    pub read: bool,
    pub write: bool,
    pub delete: bool,
    pub reason: String,
}

/// Identity and declared scope of a manifest program.
pub struct ProgramContext {
    pub id: String,
    pub version: String,
    pub publisher: Option<String>,
    /// SHA-256 (hex) of the manifest and every source file of the program.
    pub hash: String,
    pub program_dir: PathBuf,
    pub workspace: PathBuf,
    pub requested: BTreeSet<String>,
    pub extras: Vec<ExtraDecl>,
    pub targets: Vec<TargetDecl>,
    /// `[skills].allow`: the only Skills this program may see or run.
    pub skills_allow: BTreeSet<String>,
    /// `[ai]`: the models this program may use.
    pub ai: crate::ai::AiDecl,
    /// `[rag].knowledge_bases`: the only knowledge-base names this program may use.
    pub knowledge_bases: BTreeSet<String>,
}

fn path_text(p: &Path) -> String {
    p.display().to_string()
}

fn selector_from_json(v: &Json) -> Option<Selector> {
    match v {
        Json::String(s) => Some(Selector::Id(s.clone())),
        Json::Object(o) => Some(Selector::NameType { name: o.get("name")?.as_str()?.to_string(), control_type: o.get("type")?.as_str()?.to_string() }),
        _ => None,
    }
}

fn selector_to_json(s: &Selector) -> Json {
    match s {
        Selector::Id(id) => json!(id),
        Selector::NameType { name, control_type } => json!({"name": name, "type": control_type}),
    }
}

impl ProgramContext {
    /// Build the context of a manifest program. Refuses forbidden extra paths and
    /// forbidden window targets here, before anything runs.
    pub fn from_manifest(manifest: &Json, manifest_path: &Path, hash: String, dirs: &StateDirs, policy: &Policy) -> Result<ProgramContext, String> {
        let absolute = std::path::absolute(manifest_path).map_err(|e| format!("cannot resolve the program directory: {e}"))?;
        let dir = absolute.parent().ok_or("carat.toml has no parent directory")?;
        let program_dir = carat_winfs::canonical_dir(dir).map_err(|e| format!("the program directory cannot be used: {}", e.message))?;
        let root = manifest["workspace"]["root"].as_str().unwrap_or(".");
        let workspace = if root == "." { program_dir.clone() } else { program_dir.join(root.replace('/', "\\")) };
        let workspace = carat_winfs::canonical_dir(&workspace).map_err(|e| format!("workspace.root cannot be used: {}", e.message))?;
        let protected = dirs.protected();
        if !workspace.starts_with(&program_dir) {
            return Err("workspace.root must stay inside the program directory".to_string());
        }
        for p in &protected {
            if workspace.starts_with(p) || p.starts_with(&workspace) {
                return Err("a program cannot use a workspace that contains, or lies inside, the Runtime state directory".to_string());
            }
        }
        let requested: BTreeSet<String> = manifest["capabilities"]["requested"].as_array().into_iter().flatten().filter_map(Json::as_str).map(str::to_string).collect();
        let mut extras = Vec::new();
        for e in manifest["files"]["extra_paths"].as_array().into_iter().flatten() {
            let raw = e["path"].as_str().unwrap_or("");
            let path = carat_winfs::validate_extra_path(raw, &protected).map_err(|err| format!("files.extra_paths `{raw}` is refused: {}", err.message))?;
            let has = |name: &str| e["access"].as_array().into_iter().flatten().any(|a| a.as_str() == Some(name));
            extras.push(ExtraDecl {
                path,
                read: has("read") && requested.contains("fs.read"),
                write: has("write") && requested.contains("fs.write"),
                delete: has("delete") && requested.contains("fs.delete"),
                reason: e["reason"].as_str().unwrap_or("").to_string(),
            });
        }
        let window_policy = window_policy(policy);
        let mut targets = Vec::new();
        for t in manifest["window"]["targets"].as_array().into_iter().flatten() {
            let id = t["id"].as_str().unwrap_or("").to_string();
            let exe_text = t["exe"].as_str().unwrap_or("");
            let exe_path = Path::new(exe_text);
            let exe = if exe_path.is_absolute() {
                exe_path.to_path_buf()
            } else {
                if exe_text.split(['/', '\\']).any(|c| c == "..") || exe_text.contains(':') || exe_text.starts_with(['/', '\\']) {
                    return Err(format!("window target `{id}`: a relative exe must stay inside the workspace"));
                }
                workspace.join(exe_text.replace('/', "\\"))
            };
            let mut controls = Vec::new();
            for c in t["controls"].as_array().into_iter().flatten() {
                let selector = selector_from_json(&c["control"]).ok_or_else(|| format!("window target `{id}`: malformed control selector"))?;
                let has = |name: &str| c["actions"].as_array().into_iter().flatten().any(|a| a.as_str() == Some(name));
                controls.push(ControlDecl { selector, click: has("click"), input: has("input"), read: has("read") });
            }
            let decl = TargetDecl {
                id: id.clone(),
                exe,
                publisher: t["publisher"].as_str().map(str::to_string),
                title: t["title"].as_str().map(str::to_string),
                class_name: t["class_name"].as_str().map(str::to_string),
                controls,
            };
            carat_winuia::validate_target(&decl, &window_policy).map_err(|e| format!("window target `{id}` is refused [{}]: {}", e.code, e.message))?;
            if targets.iter().any(|x: &TargetDecl| x.id == id) {
                return Err(format!("window target id `{id}` is declared twice"));
            }
            targets.push(decl);
        }
        Ok(ProgramContext {
            id: manifest["program"]["id"].as_str().unwrap_or("").to_string(),
            version: manifest["program"]["version"].as_str().unwrap_or("").to_string(),
            publisher: manifest["program"]["publisher"].as_str().map(str::to_string),
            hash,
            program_dir,
            workspace,
            requested,
            extras,
            targets,
            skills_allow: manifest["skills"]["allow"].as_array().into_iter().flatten().filter_map(Json::as_str).map(str::to_string).collect(),
            ai: crate::ai::AiDecl::from_manifest(manifest)?,
            knowledge_bases: manifest["rag"]["knowledge_bases"].as_array().into_iter().flatten().filter_map(Json::as_str).map(str::to_string).collect(),
        })
    }

    fn label(&self) -> ProgramLabel {
        ProgramLabel { id: self.id.clone(), version: self.version.clone(), publisher: self.publisher.clone() }
    }
}

fn window_policy(policy: &Policy) -> WindowPolicy {
    WindowPolicy { allow_browsers: policy.allow_browsers, runtime_window_classes: carat_winui::RUNTIME_WINDOW_CLASSES.iter().map(|s| s.to_string()).collect() }
}

pub fn capability_ja(capability: &str) -> &'static str {
    match capability {
        "fs.read" => "ファイルの読み取りと一覧",
        "fs.write" => "ファイル・フォルダの作成と変更",
        "fs.delete" => "ファイル・フォルダの削除と移動元の除去",
        "ui.interact" => "メッセージや質問の画面を表示",
        "io.stdin" => "標準入力からの読み取り",
        "window.inspect" => "宣言したアプリのウィンドウとコントロールの読み取り",
        "window.control" => "宣言したアプリのコントロールの操作",
        "checkpoint.read" => "このプログラムのチェックポイントの読み取り",
        "checkpoint.write" => "このプログラムのチェックポイントの保存と削除",
        "ai.local" => "登録済みローカルAIモデルの利用",
        "ai.cloud" => "承認したクラウドAIへのデータ送信",
        "rag.read" => "このプログラムのナレッジベースの検索",
        "rag.write" => "このプログラムのナレッジベースの作成と更新",
        "skill.read" => "登録済みSkillの一覧と実行状態の読み取り",
        "skill.execute" => "登録済みSkillの実行",
        _ => "（不明な権限）",
    }
}

/// A capability needed on one scope directory.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Need {
    pub(crate) capability: String,
    pub(crate) scope: String,
}

pub fn raise(e: ApiError) -> Stop {
    Stop::raise(ExcKind::from_name(e.kind).unwrap_or(ExcKind::Exception), e.code, e.message)
}

pub(crate) fn permission(code: &str, message: impl Into<String>) -> Stop {
    Stop::raise(ExcKind::PermissionError, code, message)
}

pub(crate) fn json_to_value(v: &Json) -> Value {
    match v {
        Json::Null => Value::None,
        Json::Bool(b) => Value::Bool(*b),
        Json::Number(n) => n.as_i64().map(Value::Int).unwrap_or_else(|| Value::Float(n.as_f64().unwrap_or(0.0))),
        Json::String(s) => Value::str(s.as_str()),
        Json::Array(a) => Value::list(a.iter().map(json_to_value).collect()),
        Json::Object(o) => {
            let mut map = carat_vm::value::DictMap::default();
            for (k, v) in o {
                map.insert(carat_vm::value::Key::new(k), json_to_value(v));
            }
            Value::dict(map)
        }
    }
}

fn arg_str<'a>(args: &'a Map<String, Json>, name: &str) -> &'a str {
    args.get(name).and_then(Json::as_str).unwrap_or("")
}

fn arg_bool(args: &Map<String, Json>, name: &str, default: bool) -> bool {
    args.get(name).and_then(Json::as_bool).unwrap_or(default)
}

fn encoding(args: &Map<String, Json>) -> Encoding {
    match args.get("encoding").and_then(Json::as_str) {
        Some("utf-8-sig") => Encoding::Utf8Sig,
        Some("cp932") => Encoding::Cp932,
        _ => Encoding::Utf8,
    }
}

fn write_newline(args: &Map<String, Json>) -> WriteNewline {
    match args.get("newline").and_then(Json::as_str) {
        Some("crlf") => WriteNewline::Crlf,
        Some("keep") => WriteNewline::Keep,
        _ => WriteNewline::Lf,
    }
}

fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

pub struct Gate {
    pub(crate) ctx: Option<ProgramContext>,
    pub(crate) policy: Policy,
    store: GrantStore,
    session: HashSet<Need>,
    used: HashSet<Need>,
    pub(crate) headless: bool,
    pub(crate) audit: Audit,
    scope: FsScope,
    windows: Option<WindowSession>,
    pub(crate) run_id: String,
    pub(crate) skill_dirs: crate::skill::SkillDirs,
    pub(crate) ai: crate::ai::Session,
    pub(crate) ai_registry: PathBuf,
    /// Knowledge-base indexes (sealed, per program and workspace).
    pub(crate) rag_dir: PathBuf,
    pub(crate) checkpoint_dir: PathBuf,
    /// Crash counts, circuits and validations of what the Runtime starts (recovery.rs).
    pub(crate) recovery_file: PathBuf,
}

impl Gate {
    pub fn new(ctx: Option<ProgramContext>, dirs: &StateDirs, policy: Policy, headless_flag: bool) -> Result<Gate, String> {
        let store = GrantStore::open(dirs.grants_file())?;
        let run_id = format!("r-{}", crate::winsys::random_hex(8));
        let mut audit = Audit::new(dirs.audit_file(), run_id.clone(), ctx.as_ref().map(|c| c.id.clone()));
        audit.program_version = ctx.as_ref().map(|c| c.version.clone());
        let scope = FsScope {
            workspace: ctx.as_ref().map(|c| c.workspace.clone()),
            extra: ctx.iter().flat_map(|c| &c.extras).map(|e| ExtraPath { path: e.path.clone(), read: e.read, write: e.write, delete: e.delete }).collect(),
            protected: dirs.protected(),
        };
        let headless = headless_flag || !carat_winui::interactive_desktop_available();
        Ok(Gate { ctx, policy, store, session: HashSet::new(), used: HashSet::new(), headless, audit, scope, windows: None, run_id, skill_dirs: crate::skill::SkillDirs::new(dirs), ai: Default::default(), ai_registry: crate::ai::registry_file(dirs), rag_dir: dirs.state.join("rag"), checkpoint_dir: dirs.state.join("checkpoints"), recovery_file: dirs.state.join("recovery").join("services.json") })
    }

    pub(crate) fn program_scope(&self) -> String {
        self.ctx.as_ref().map(|c| path_text(&c.program_dir)).unwrap_or_default()
    }

    pub(crate) fn policy_denies(&self, capability: &str) -> bool {
        self.policy.denied_capabilities.contains(capability)
    }

    /// Records a refusal. `detail` is an object of audit fields (see `crate::audit`) or
    /// null; paths and other free text are passed as references, never as text.
    pub(crate) fn denied(&mut self, api: &str, code: &str, detail: Json) {
        let mut entry = json!({"api": api, "code": code});
        if let (Json::Object(e), Json::Object(d)) = (&mut entry, detail) {
            for (k, v) in d {
                e.entry(k).or_insert(v);
            }
        }
        self.audit.record("denied", entry);
    }

    /// The audit reference of a path, a scope or another program-chosen text.
    pub(crate) fn audit_ref(&mut self, kind: &str, text: &str) -> String {
        self.audit.reference(kind, text)
    }

    /// Run a dialog; the time a human takes to answer does not count against the
    /// program's wall-clock limit.
    fn with_human<T>(meter: &mut Meter, f: impl FnOnce() -> T) -> T {
        let started = Instant::now();
        let result = f();
        meter.extend_deadline(started.elapsed());
        result
    }

    /// The core check. `needs` are the capability/scope pairs of one operation.
    pub(crate) fn require(&mut self, api: &str, operation: &str, needs: &[Need], meter: &mut Meter) -> VmResult<()> {
        let Some(ctx) = &self.ctx else {
            self.denied(api, "E_NO_MANIFEST", json!(null));
            return Err(permission("E_NO_MANIFEST", format!("{api} needs a capability, and a standalone script without carat.toml has none")));
        };
        // 1. Manifest request (also checked statically; re-checked here because the
        //    static check is not an authorization).
        for need in needs {
            if !ctx.requested.contains(&need.capability) {
                let cap = need.capability.clone();
                self.denied(api, "E_CAPABILITY_NOT_REQUESTED", json!({"capability": cap}));
                return Err(permission("E_CAPABILITY_NOT_REQUESTED", format!("{api} needs capability `{cap}`, which carat.toml does not request")));
            }
        }
        // 2. Administrator ceiling. No user grant can override it.
        for need in needs {
            if self.policy.denied_capabilities.contains(&need.capability) {
                let cap = need.capability.clone();
                self.denied(api, "E_POLICY_DENIED", json!({"capability": cap}));
                return Err(permission("E_POLICY_DENIED", format!("capability `{cap}` is denied by the administrator policy of this computer")));
            }
        }
        // 3. Existing grants: this run's session grants, then remembered grants (re-read
        //    when the store changed, so a revocation applies to the next check).
        self.store.refresh().map_err(Stop::Internal)?;
        let ctx = self.ctx.as_ref().expect("checked above");
        let missing: Vec<Need> = needs
            .iter()
            .filter(|n| !self.session.contains(*n) && self.store.find(&ctx.id, &ctx.hash, &n.capability, &n.scope).is_none())
            .cloned()
            .collect();
        if !missing.is_empty() {
            // 4. Run-time condition: a headless run never opens a dialog and never waits.
            if self.headless {
                let caps: Vec<&str> = missing.iter().map(|n| n.capability.as_str()).collect();
                let message = format!("{api} needs an approval for {} that has not been given, and this run is headless", caps.join(", "));
                self.denied(api, "E_APPROVAL_REQUIRED", json!({"capabilities": caps}));
                return Err(Stop::raise(ExcKind::HeadlessError, "E_APPROVAL_REQUIRED", message));
            }
            let request = ApprovalRequest {
                program: ctx.label(),
                program_hash: ctx.hash.chars().take(12).collect(),
                summary: "このプログラムが次の操作の許可を求めています。".to_string(),
                operation: Some(operation.to_string()),
                items: missing
                    .iter()
                    .map(|n| ApprovalItem { capability: n.capability.clone(), description: capability_ja(&n.capability).to_string(), scope: n.scope.clone() })
                    .collect(),
                allow_once: true,
                allow_session: true,
                allow_remember: true,
                remember_label: None,
                timeout: APPROVAL_TIMEOUT,
            };
            let choice = Self::with_human(meter, || carat_winui::approval(&request));
            let caps: Vec<&str> = missing.iter().map(|n| n.capability.as_str()).collect();
            let scopes: Vec<&str> = missing.iter().map(|n| n.scope.as_str()).collect();
            let choice_name = match choice {
                ApprovalChoice::Once => "once",
                ApprovalChoice::Session => "session",
                ApprovalChoice::Remember => "remember",
                ApprovalChoice::Deny => "deny",
                ApprovalChoice::Dismissed => "dismissed",
                ApprovalChoice::TimedOut => "timed_out",
            };
            // scope_refs[i] is the scope of capabilities[i], as a reference (see crate::audit).
            let scope_refs: Vec<String> = scopes.iter().map(|s| self.audit.reference("scope", s)).collect();
            self.audit.record("approval", json!({"api": api, "capabilities": caps, "scope_refs": scope_refs, "choice": choice_name}));
            match choice {
                ApprovalChoice::Once => {}
                ApprovalChoice::Session => self.session.extend(missing.iter().cloned()),
                ApprovalChoice::Remember => {
                    let (id, version, hash) = (ctx.id.clone(), ctx.version.clone(), ctx.hash.clone());
                    for n in &missing {
                        self.store.add(&id, &version, &hash, &n.capability, &n.scope).map_err(Stop::Internal)?;
                    }
                }
                ApprovalChoice::Deny => return Err(permission("E_APPROVAL_DENIED", format!("the user denied {api}"))),
                ApprovalChoice::Dismissed => {
                    return Err(Stop::raise(ExcKind::CancelledError, "E_APPROVAL_DISMISSED", format!("the approval dialog for {api} was closed without a choice")));
                }
                ApprovalChoice::TimedOut => {
                    return Err(Stop::raise(ExcKind::TimeoutError, "E_APPROVAL_TIMEOUT", format!("nobody answered the approval dialog for {api}")));
                }
            }
        }
        for need in needs {
            if self.used.insert(need.clone()) {
                let scope_ref = self.audit.reference("scope", &need.scope);
                self.audit.record("use", json!({"api": api, "capability": need.capability, "scope_ref": scope_ref}));
            }
        }
        Ok(())
    }

    /// Per-call approval of concrete arguments (never remembered, never headless).
    pub(crate) fn require_concrete(&mut self, api: &str, operation: &str, summary: &str, items: Vec<ApprovalItem>, meter: &mut Meter) -> VmResult<()> {
        let ctx = self.ctx.as_ref().expect("require() ran first");
        if self.headless {
            self.denied(api, "E_APPROVAL_REQUIRED", json!({"kind": "concrete_args"}));
            return Err(Stop::raise(ExcKind::HeadlessError, "E_APPROVAL_REQUIRED", format!("{operation} needs a per-call approval and this run is headless")));
        }
        let request = ApprovalRequest {
            program: ctx.label(),
            program_hash: ctx.hash.chars().take(12).collect(),
            summary: summary.to_string(),
            operation: Some(operation.to_string()),
            items,
            allow_once: true,
            allow_session: false,
            allow_remember: false,
            remember_label: None,
            timeout: APPROVAL_TIMEOUT,
        };
        let choice = Self::with_human(meter, || carat_winui::approval(&request));
        let allowed = matches!(choice, ApprovalChoice::Once);
        self.audit.record("approval", json!({"api": api, "kind": "concrete_args", "choice": if allowed { "once" } else { "refused" }}));
        match choice {
            ApprovalChoice::Once => Ok(()),
            ApprovalChoice::Deny => Err(permission("E_APPROVAL_DENIED", format!("the user denied {api}"))),
            ApprovalChoice::TimedOut => Err(Stop::raise(ExcKind::TimeoutError, "E_APPROVAL_TIMEOUT", format!("nobody answered the approval dialog for {api}"))),
            // The dialog offers nothing but `once`; anything else is treated as closed.
            _ => Err(Stop::raise(ExcKind::CancelledError, "E_APPROVAL_DISMISSED", format!("the approval dialog for {api} was closed without a choice"))),
        }
    }

    /// Capabilities effective right now without a new prompt.
    pub fn effective_capabilities(&mut self) -> Vec<String> {
        let Some(ctx) = &self.ctx else { return Vec::new() };
        let _ = self.store.refresh();
        let workspace = path_text(&ctx.workspace);
        let program = path_text(&ctx.program_dir);
        ctx.requested
            .iter()
            .filter(|cap| !self.policy.denied_capabilities.contains(*cap))
            .filter(|cap| {
                let scope = if cap.starts_with("fs.") { &workspace } else { &program };
                let need = Need { capability: (*cap).clone(), scope: scope.clone() };
                self.session.contains(&need) || self.store.find(&ctx.id, &ctx.hash, cap, scope).is_some()
            })
            .cloned()
            .collect()
    }

    // ---- carat approve -------------------------------------------------------------

    /// `carat approve <target>`: one Runtime dialog listing everything the manifest
    /// requests; "remember" is the only thing it can grant. Returns the number of
    /// grants now remembered, or an exit code.
    pub fn approve_all(&mut self) -> Result<usize, (u8, String)> {
        let Some(ctx) = &self.ctx else { return Err((crate::run::EXIT_USAGE, "carat approve needs a program with carat.toml".to_string())) };
        if self.headless {
            return Err((crate::run::EXIT_HEADLESS, "carat approve needs an interactive desktop".to_string()));
        }
        let mut needs: Vec<Need> = Vec::new();
        for cap in &ctx.requested {
            if self.policy.denied_capabilities.contains(cap) {
                continue;
            }
            if cap == "ai.cloud" {
                // One approval per declared destination, showing the host and what is sent.
                needs.extend(crate::ai::cloud_needs(self));
                continue;
            }
            let scope = if cap.starts_with("fs.") { &ctx.workspace } else { &ctx.program_dir };
            needs.push(Need { capability: cap.clone(), scope: path_text(scope) });
        }
        for e in &ctx.extras {
            for (flag, cap) in [(e.read, "fs.read"), (e.write, "fs.write"), (e.delete, "fs.delete")] {
                if flag && !self.policy.denied_capabilities.contains(cap) {
                    needs.push(Need { capability: cap.to_string(), scope: path_text(&e.path) });
                }
            }
        }
        if needs.is_empty() {
            return Ok(0);
        }
        let denied_by_policy: Vec<&String> = ctx.requested.iter().filter(|c| self.policy.denied_capabilities.contains(*c)).collect();
        let mut summary = "このプログラムが要求する権限を、今後の実行でも許可しますか。".to_string();
        if !denied_by_policy.is_empty() {
            summary.push_str(&format!("（管理者の設定で禁止されている権限は対象外: {}）", denied_by_policy.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")));
        }
        let request = ApprovalRequest {
            program: ctx.label(),
            program_hash: ctx.hash.chars().take(12).collect(),
            summary,
            operation: None,
            items: needs
                .iter()
                .map(|n| {
                    let reason = ctx.extras.iter().find(|e| crate::state::same_scope(&path_text(&e.path), &n.scope)).map(|e| format!("（理由: {}）", e.reason)).unwrap_or_default();
                    ApprovalItem { capability: n.capability.clone(), description: format!("{}{reason}", capability_ja(&n.capability)), scope: n.scope.clone() }
                })
                .collect(),
            allow_once: false,
            allow_session: false,
            allow_remember: true,
            remember_label: None,
            timeout: APPROVAL_TIMEOUT,
        };
        let choice = carat_winui::approval(&request);
        let caps: Vec<&str> = needs.iter().map(|n| n.capability.as_str()).collect();
        // scope_refs[i] is the scope of capabilities[i], as a reference (see crate::audit).
        let scope_refs: Vec<String> = needs.iter().map(|n| self.audit.reference("scope", &n.scope)).collect();
        self.audit.record("approval", json!({"api": "carat approve", "capabilities": caps, "scope_refs": scope_refs, "choice": if matches!(choice, ApprovalChoice::Remember) { "remember" } else { "refused" }}));
        if !matches!(choice, ApprovalChoice::Remember) {
            return Err((crate::run::EXIT_DENIED, "許可されませんでした / not approved".to_string()));
        }
        let (id, version, hash) = (ctx.id.clone(), ctx.version.clone(), ctx.hash.clone());
        for n in &needs {
            self.store.add(&id, &version, &hash, &n.capability, &n.scope).map_err(|e| (crate::run::EXIT_INTERNAL, e))?;
        }
        Ok(needs.len())
    }

    // ---- FILE / DIR ------------------------------------------------------------------

    fn resolve(&mut self, api: &str, path: &str) -> VmResult<Resolved> {
        if self.ctx.is_none() {
            self.denied(api, "E_NO_WORKSPACE", json!(null));
            return Err(permission("E_NO_WORKSPACE", format!("{api}: a standalone script has no workspace; file access needs a program with carat.toml")));
        }
        self.scope.resolve(path).map_err(|e| {
            if e.kind == "PermissionError" {
                let path_ref = self.audit.reference("path", path);
                self.denied(api, e.code, json!({"path_ref": path_ref}));
            }
            raise(e)
        })
    }

    /// A knowledge-base source: the resolved path and the `fs.read` need for it.
    /// Refusals are recorded like those of FILE.READ.
    pub(crate) fn source(&mut self, api: &str, path: &str) -> VmResult<(Resolved, Need)> {
        let r = self.resolve(api, path)?;
        let need = self.fs_need(api, &r, "fs.read")?;
        Ok((r, need))
    }

    /// The text of a knowledge-base source as FILE.READ(encoding="utf-8-sig") returns
    /// it (newlines normalised). Offsets of chunks are code points of this text.
    pub(crate) fn source_text(&self, r: &Resolved, max_bytes: u64) -> Result<String, ApiError> {
        carat_winfs::read(&self.scope, r, Encoding::Utf8Sig, ReadNewline::Normalize, max_bytes)
    }

    /// Scope directory of a resolved path, and whether the declared access of an
    /// extra path covers `capability`.
    fn fs_need(&mut self, api: &str, r: &Resolved, capability: &str) -> VmResult<Need> {
        let ctx = self.ctx.as_ref().expect("resolve() checked");
        let scope = match r.root {
            RootRef::Workspace => path_text(&ctx.workspace),
            RootRef::Extra(i) => {
                let e = &ctx.extras[i];
                let ok = match capability {
                    "fs.read" => e.read,
                    "fs.write" => e.write,
                    _ => e.delete,
                };
                if !ok {
                    let path_ref = self.audit.reference("path", &r.display);
                    self.denied(api, "E_PATH_FORBIDDEN", json!({"path_ref": path_ref}));
                    return Err(permission("E_PATH_FORBIDDEN", format!("{api}: this extra path is not declared for {capability}")));
                }
                path_text(&e.path)
            }
        };
        Ok(Need { capability: capability.to_string(), scope })
    }

    fn fs_result<T>(&mut self, api: &str, r: Result<T, ApiError>) -> VmResult<T> {
        r.map_err(|e| {
            if e.kind == "PermissionError" {
                self.denied(api, e.code, json!(null));
            }
            raise(e)
        })
    }

    fn file_api(&mut self, id: &str, args: &Map<String, Json>, meter: &mut Meter) -> VmResult<Value> {
        let single = |caps: &[&'static str]| -> Vec<&'static str> { caps.to_vec() };
        match id {
            "FILE.MOVE" | "FILE.COPY" => {
                let src = self.resolve(id, arg_str(args, "src"))?;
                let dst = self.resolve(id, arg_str(args, "dst"))?;
                let mut needs = vec![self.fs_need(id, &src, "fs.read")?];
                if id == "FILE.MOVE" {
                    needs.push(self.fs_need(id, &src, "fs.delete")?);
                }
                needs.push(self.fs_need(id, &dst, "fs.write")?);
                let overwrite = arg_bool(args, "overwrite", false);
                let operation = format!("{id}({}, {}{})", quoted(&src.display), quoted(&dst.display), if overwrite { ", overwrite=True" } else { "" });
                self.require(id, &operation, &needs, meter)?;
                let result = if id == "FILE.MOVE" { carat_winfs::move_file(&self.scope, &src, &dst, overwrite) } else { carat_winfs::copy_file(&self.scope, &src, &dst, overwrite) };
                self.fs_result(id, result)?;
                Ok(Value::None)
            }
            _ => {
                let path = self.resolve(id, arg_str(args, "path"))?;
                let caps = match id {
                    "FILE.READ" | "FILE.EXISTS" | "FILE.LIST" | "FILE.STAT" | "DIR.EXISTS" | "DIR.LIST" => single(&["fs.read"]),
                    "FILE.WRITE" | "FILE.APPEND" | "DIR.CREATE" => single(&["fs.write"]),
                    "FILE.DELETE" | "DIR.DELETE" => single(&["fs.delete"]),
                    _ => return Err(Stop::Internal(format!("{id} is not a file API"))),
                };
                let mut needs = Vec::new();
                for cap in caps {
                    needs.push(self.fs_need(id, &path, cap)?);
                }
                let permanent = arg_bool(args, "permanent", false);
                let recursive = arg_bool(args, "recursive", false);
                let mut operation = format!("{id}({}", quoted(&path.display));
                if id == "DIR.DELETE" && recursive {
                    operation.push_str(", recursive=True");
                }
                if permanent {
                    operation.push_str(", permanent=True");
                }
                operation.push(')');
                self.require(id, &operation, &needs, meter)?;
                match id {
                    "FILE.READ" => {
                        let newline = if arg_str(args, "newline") == "keep" { ReadNewline::Keep } else { ReadNewline::Normalize };
                        let result = carat_winfs::read(&self.scope, &path, encoding(args), newline, READ_LIMIT_BYTES);
                        let text = self.fs_result(id, result)?;
                        meter.charge(text.len() as u64 / 16 + 1)?;
                        meter.check_str_len(text.chars().count() as u64)?;
                        Ok(Value::str(text.as_str()))
                    }
                    "FILE.WRITE" | "FILE.APPEND" => {
                        let content = arg_str(args, "content");
                        meter.charge(content.len() as u64 / 16 + 1)?;
                        let result = if id == "FILE.WRITE" {
                            carat_winfs::write(&self.scope, &path, content, encoding(args), write_newline(args), arg_bool(args, "overwrite", true))
                        } else {
                            carat_winfs::append(&self.scope, &path, content, encoding(args), write_newline(args))
                        };
                        self.fs_result(id, result)?;
                        Ok(Value::None)
                    }
                    "FILE.EXISTS" => {
                        let result = carat_winfs::file_exists(&self.scope, &path);
                        Ok(Value::Bool(self.fs_result(id, result)?))
                    }
                    "DIR.EXISTS" => {
                        let result = carat_winfs::dir_exists(&self.scope, &path);
                        Ok(Value::Bool(self.fs_result(id, result)?))
                    }
                    "FILE.LIST" | "DIR.LIST" => {
                        let result = if id == "FILE.LIST" {
                            let pattern = args.get("pattern").and_then(Json::as_str).unwrap_or("*");
                            carat_winfs::list_files(&self.scope, &path, pattern, recursive, LIST_LIMIT)
                        } else {
                            carat_winfs::list_dirs(&self.scope, &path, LIST_LIMIT)
                        };
                        let names = self.fs_result(id, result)?;
                        meter.charge(names.len() as u64 + 1)?;
                        Ok(Value::list(names.iter().map(|n| Value::str(n.as_str())).collect()))
                    }
                    "FILE.STAT" => {
                        let result = carat_winfs::stat(&self.scope, &path);
                        let s = self.fs_result(id, result)?;
                        Ok(json_to_value(&json!({
                            "path": s.path, "is_file": s.is_file, "is_dir": s.is_dir, "size": s.size,
                            "modified_utc": s.modified_utc, "created_utc": s.created_utc, "readonly": s.readonly,
                        })))
                    }
                    "DIR.CREATE" => {
                        let result = carat_winfs::create_dir(&self.scope, &path, arg_bool(args, "exist_ok", true));
                        self.fs_result(id, result)?;
                        Ok(Value::None)
                    }
                    "FILE.DELETE" | "DIR.DELETE" => {
                        if permanent {
                            let items = vec![ApprovalItem {
                                capability: "fs.delete".to_string(),
                                description: "ごみ箱を使わない完全な削除（元に戻せません）".to_string(),
                                scope: path_text(&path.absolute),
                            }];
                            self.require_concrete(id, &operation, "このプログラムが、ごみ箱を使わずに完全に削除しようとしています。元に戻せません。", items, meter)?;
                        }
                        let result = if id == "FILE.DELETE" {
                            carat_winfs::delete_file(&self.scope, &path, permanent)
                        } else {
                            carat_winfs::delete_dir(&self.scope, &path, recursive, permanent)
                        };
                        self.fs_result(id, result)?;
                        let path_ref = self.audit.reference("path", &path.display);
                        self.audit.record("delete", json!({"api": id, "path_ref": path_ref, "permanent": permanent}));
                        Ok(Value::None)
                    }
                    _ => unreachable!("matched above"),
                }
            }
        }
    }

    // ---- UI ---------------------------------------------------------------------------

    fn ui_api(&mut self, id: &str, args: &Map<String, Json>, meter: &mut Meter) -> VmResult<Value> {
        if self.ctx.is_some() && self.headless {
            // Every UI API fails at once in a headless run; it never waits.
            self.denied(id, "E_HEADLESS", json!(null));
            return Err(Stop::raise(ExcKind::HeadlessError, "E_HEADLESS", format!("{id} needs an interactive user, and this run is headless")));
        }
        let need = Need { capability: "ui.interact".to_string(), scope: self.program_scope() };
        self.require(id, &format!("{id}(…)"), &[need], meter)?;
        let label = self.ctx.as_ref().expect("require() checked").label();
        let title = args.get("title").and_then(Json::as_str).unwrap_or("Carat");
        let timeout = Duration::from_secs(args.get("timeout").and_then(Json::as_u64).unwrap_or(300));
        let cancelled = |what: &str| Stop::raise(ExcKind::CancelledError, "E_CANCELLED", format!("{id}: {what}"));
        let timed_out = || Stop::raise(ExcKind::TimeoutError, "E_TIMEOUT", format!("{id}: no answer within {} s", timeout.as_secs()));
        match id {
            "UI.MESSAGE" => match Self::with_human(meter, || carat_winui::message(&label, title, arg_str(args, "text"), timeout)) {
                DialogEnd::TimedOut => Err(timed_out()),
                // OK and the close button both mean "seen".
                DialogEnd::Value(()) | DialogEnd::Cancelled => Ok(Value::None),
            },
            "UI.ASK" => match Self::with_human(meter, || carat_winui::ask(&label, title, arg_str(args, "question"), arg_str(args, "default"), timeout)) {
                DialogEnd::Value(text) => {
                    meter.check_str_len(text.chars().count() as u64)?;
                    Ok(Value::str(text.as_str()))
                }
                DialogEnd::Cancelled => Err(cancelled("the user cancelled the question")),
                DialogEnd::TimedOut => Err(timed_out()),
            },
            "UI.CONFIRM" => match Self::with_human(meter, || carat_winui::confirm(&label, title, arg_str(args, "question"), arg_bool(args, "default", false), timeout)) {
                DialogEnd::Value(answer) => Ok(Value::Bool(answer)),
                DialogEnd::Cancelled => Err(cancelled("the user closed the dialog without choosing")),
                DialogEnd::TimedOut => Err(timed_out()),
            },
            "UI.SELECT" => {
                let options: Vec<String> = args.get("options").and_then(Json::as_array).into_iter().flatten().filter_map(Json::as_str).map(str::to_string).collect();
                match Self::with_human(meter, || carat_winui::select(&label, title, arg_str(args, "question"), &options, timeout)) {
                    DialogEnd::Value(choice) if options.contains(&choice) => Ok(Value::str(choice.as_str())),
                    DialogEnd::Value(_) => Err(Stop::Internal("UI.SELECT returned a value that is not one of the options".to_string())),
                    DialogEnd::Cancelled => Err(cancelled("the user cancelled the selection")),
                    DialogEnd::TimedOut => Err(timed_out()),
                }
            }
            "UI.NOTIFY" => {
                carat_winui::notify(&label, title, arg_str(args, "text")).map_err(raise)?;
                Ok(Value::None)
            }
            _ => Err(Stop::Internal(format!("{id} is not a UI API"))),
        }
    }

    // ---- WINDOW ---------------------------------------------------------------------

    fn window_session(&mut self) -> VmResult<&mut WindowSession> {
        if self.windows.is_none() {
            let targets = self.ctx.as_ref().map(|c| c.targets.clone()).unwrap_or_default();
            self.windows = Some(WindowSession::new(targets, window_policy(&self.policy)).map_err(raise)?);
        }
        Ok(self.windows.as_mut().expect("just set"))
    }

    fn window_info(info: &carat_winuia::WindowInfo) -> Json {
        json!({"window_id": info.window_id, "target": info.target, "title": info.title, "class_name": info.class_name, "process_name": info.process_name})
    }

    fn window_api(&mut self, id: &str, args: &Map<String, Json>, meter: &mut Meter) -> VmResult<Value> {
        let capability = if matches!(id, "WINDOW.CLICK" | "WINDOW.INPUT") { "window.control" } else { "window.inspect" };
        let need = Need { capability: capability.to_string(), scope: self.program_scope() };
        let shown = match id {
            "WINDOW.LIST" | "WINDOW.FIND" => format!("{id}({})", args.get("target").and_then(Json::as_str).map(quoted).unwrap_or_default()),
            _ => format!("{id}(…, {})", args.get("control").map(|c| c.to_string()).unwrap_or_default()),
        };
        self.require(id, &shown, &[need], meter)?;
        let selector = |args: &Map<String, Json>| selector_from_json(args.get("control").unwrap_or(&Json::Null)).ok_or_else(|| Stop::value_error("E_ARG_VALUE", "malformed control selector"));
        let window_id = arg_str(args, "window_id").to_string();
        let result: Result<Value, ApiError> = match id {
            "WINDOW.LIST" => {
                let target = args.get("target").and_then(Json::as_str);
                self.window_session()?.list(target).map(|w| json_to_value(&Json::Array(w.iter().map(Self::window_info).collect())))
            }
            "WINDOW.FIND" => {
                let timeout = Duration::from_secs(args.get("timeout").and_then(Json::as_u64).unwrap_or(5));
                let budget = meter.remaining_wall_clock();
                let started = Instant::now();
                let cancel = meter.cancel.clone();
                let cancelled = move || started.elapsed() >= budget || cancel.load(std::sync::atomic::Ordering::Relaxed);
                let found = self.window_session()?.find(arg_str(args, "target"), args.get("title").and_then(Json::as_str), timeout, &cancelled);
                if meter.remaining_wall_clock().is_zero() {
                    return Err(meter.deadline_stop());
                }
                found.map(|w| json_to_value(&Self::window_info(&w)))
            }
            "WINDOW.CONTROLS" => self.window_session()?.controls(&window_id).map(|controls| {
                json_to_value(&Json::Array(
                    controls
                        .iter()
                        .map(|c| json!({"control": selector_to_json(&c.selector), "name": c.name, "type": c.control_type, "enabled": c.enabled, "actions": c.actions}))
                        .collect(),
                ))
            }),
            "WINDOW.CLICK" => {
                let s = selector(args)?;
                self.window_session()?.click(&window_id, &s).map(|()| Value::None)
            }
            "WINDOW.INPUT" => {
                let s = selector(args)?;
                self.window_session()?.input(&window_id, &s, arg_str(args, "text")).map(|()| Value::None)
            }
            "WINDOW.READ" => {
                let s = selector(args)?;
                self.window_session()?.read(&window_id, &s, WINDOW_TEXT_LIMIT).map(|t| Value::str(t.as_str()))
            }
            _ => return Err(Stop::Internal(format!("{id} is not a WINDOW API"))),
        };
        match result {
            Ok(v) => {
                if matches!(id, "WINDOW.CLICK" | "WINDOW.INPUT") {
                    let control_ref = self.audit.reference("control", &args.get("control").map(Json::to_string).unwrap_or_default());
                    self.audit.record("window", json!({"api": id, "control_ref": control_ref}));
                }
                if let Value::Str(s) = &v {
                    meter.check_str_len(s.as_str().chars().count() as u64)?;
                }
                Ok(v)
            }
            Err(e) => {
                if e.kind == "PermissionError" {
                    let control_ref = self.audit.reference("control", &args.get("control").map(Json::to_string).unwrap_or_default());
                    self.denied(id, e.code, json!({"control_ref": control_ref}));
                }
                Err(raise(e))
            }
        }
    }

    // ---- Dispatch ---------------------------------------------------------------------

    /// `RUNTIME.STDIN`: the capability check only; the host does the reading.
    pub fn require_stdin(&mut self, meter: &mut Meter) -> VmResult<()> {
        let need = Need { capability: "io.stdin".to_string(), scope: self.program_scope() };
        self.require("RUNTIME.STDIN", "RUNTIME.STDIN()", &[need], meter)
    }

    pub fn runtime_info(&self) -> Value {
        json_to_value(&json!({
            "language_version": "0.1",
            "runtime_version": crate::runtime_version(),
            "os": "windows",
            "os_build": crate::winsys::os_build(),
            "arch": "x86_64",
            "program_id": self.ctx.as_ref().map(|c| c.id.clone()),
            "program_version": self.ctx.as_ref().map(|c| c.version.clone()),
            "run_id": self.run_id,
            "interactive": !self.headless,
            "dev_mode": self.policy.dev_mode,
        }))
    }

    /// Returns `None` when the API belongs to a later gate.
    /// Entries written from now on wait for the audit log no longer than this run may go on.
    pub(crate) fn bound_audit(&mut self, meter: &Meter) {
        self.audit.set_run_bound(crate::audit::Bound { end: Instant::now().checked_add(meter.remaining_wall_clock()), cancel: Some(meter.cancel.clone()) });
    }

    pub fn call(&mut self, id: &str, args: &Map<String, Json>, meter: &mut Meter) -> Option<VmResult<Value>> {
        self.bound_audit(meter);
        let namespace = id.split('.').next().unwrap_or("");
        match namespace {
            "FILE" | "DIR" => Some(self.file_api(id, args, meter)),
            "UI" => Some(self.ui_api(id, args, meter)),
            "WINDOW" => Some(self.window_api(id, args, meter)),
            "SKILL" => Some(crate::skill::api(self, id, args, meter)),
            "AI" => Some(crate::ai::api(self, id, args, meter)),
            "RUNTIME" if id.starts_with("RUNTIME.CHECKPOINT_") => Some(crate::checkpoint::api(self, id, args, meter)),
            _ => None,
        }
    }
}
