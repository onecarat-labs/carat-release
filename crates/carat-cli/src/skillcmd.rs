//! `carat skill …` and `carat package verify` (`api/cli.json`).
//!
//! Registration and human resolution of an `unknown` execution are granted only
//! through the Runtime approval dialog; no flag, environment variable, file or
//! standard input answers it. The read-only commands grant nothing.

use std::path::Path;
use std::time::Duration;

use carat_pkg::{Package, PkgError, SignatureStatus, Source};
use carat_winui::{ApprovalChoice, ApprovalItem, ApprovalRequest, ProgramLabel};
use serde_json::{Value as Json, json};

use crate::run::{EXIT_DENIED, EXIT_INTERNAL, EXIT_OK, EXIT_USAGE};
use crate::skill::{self, Journal, Registered, Registry, SkillDirs};
use crate::state::{Audit, Policy, StateDirs};

pub const EXIT_NOT_FOUND: u8 = 107;
pub const EXIT_VERIFY: u8 = 109;
const DIALOG_TIMEOUT: Duration = Duration::from_secs(300);

struct Env {
    dirs: StateDirs,
    skills: SkillDirs,
    policy: Policy,
}

fn env(command: &str) -> Result<Env, u8> {
    let fail = |e: String| {
        eprintln!("carat {command}: {e}");
        EXIT_INTERNAL
    };
    let dirs = StateDirs::locate().map_err(fail)?;
    let policy = Policy::load(&dirs.policy_file()).map_err(fail)?;
    if let Some(warning) = policy.source.warning() {
        eprintln!("carat {command}: {warning}");
    }
    Ok(Env { skills: SkillDirs::new(&dirs), dirs, policy })
}

fn audit(env: &Env) -> Audit {
    Audit::new(env.dirs.audit_file(), "cli".to_string(), None)
}

fn print_json(doc: &Json) {
    println!("{}", serde_json::to_string_pretty(doc).expect("serializable"));
}

/// Read and verify a package (ZIP file or directory) and judge its signature.
fn load_package(path: &Path, policy: &Policy) -> Result<(Package, SignatureStatus), PkgError> {
    let limits = carat_pkg::Limits::default();
    let pkg = if path.is_dir() { carat_pkg::verify_dir(path, &limits)? } else { carat_pkg::verify_zip_file(path, &limits)? };
    let status = carat_pkg::check_signature(&pkg, &policy.signature)?;
    Ok((pkg, status))
}

fn short(hash: &str) -> &str {
    &hash[..hash.len().min(16)]
}

/// Show a Runtime approval dialog on its own thread (it runs its own message loop).
fn ask(request: ApprovalRequest) -> ApprovalChoice {
    if !carat_winui::interactive_desktop_available() {
        return ApprovalChoice::Dismissed;
    }
    std::thread::spawn(move || carat_winui::approval(&request)).join().unwrap_or(ApprovalChoice::Dismissed)
}

fn registration_request(pkg: &Package, status: &SignatureStatus, path: &Path, verification: &skill::Verification) -> ApprovalRequest {
    let m = &pkg.manifest;
    let text = |key: &str| m[key].as_str().unwrap_or("").to_string();
    let kind = text("kind");
    let signer = match status {
        SignatureStatus::Verified { signer } => Some(format!("{signer}（署名を確認済み）")),
        SignatureStatus::Unsigned => None,
    };
    let mut items = vec![
        ApprovalItem { capability: "種類".into(), description: kind.clone(), scope: format!("副作用: {}", text("side_effect")) },
        ApprovalItem { capability: "説明".into(), description: text("description"), scope: "Skillの自己申告".into() },
    ];
    // Four different things, never merged into one "verified" statement: what the
    // author says, what the Runtime examined, who published it, what nobody ran.
    items.push(ApprovalItem {
        capability: "作者の申告".into(),
        description: if verification.author_tested { "テスト済みと申告".into() } else { "未試験と申告".into() },
        scope: "作者による記載。Runtimeは確かめていません".into(),
    });
    items.push(ApprovalItem {
        capability: "Runtimeの自動検査".into(),
        description: format!("{}項目に合格（形式と静的な検査のみ）", verification.checks.len()),
        scope: format!("規則 {}", verification.rules_version),
    });
    items.push(ApprovalItem {
        capability: "署名と発行元".into(),
        description: match status {
            SignatureStatus::Verified { signer } => format!("署名を確認: {signer}"),
            SignatureStatus::Unsigned => "署名なし".into(),
        },
        scope: match status {
            SignatureStatus::Verified { .. } => "管理者設定が信頼する署名者".into(),
            SignatureStatus::Unsigned => "発行元は確認できません".into(),
        },
    });
    items.push(ApprovalItem {
        capability: "動作の試験".into(),
        description: "Runtimeは実行していません".into(),
        scope: "処理の正確さ・停止・復旧は未確認".into(),
    });
    for cap in m["capabilities"].as_array().into_iter().flatten().filter_map(Json::as_str) {
        items.push(ApprovalItem { capability: cap.to_string(), description: crate::gate::capability_ja(cap).to_string(), scope: "Skillが使うと宣言".into() });
    }
    if kind == "registered_exe" {
        let exe = &m["exe"];
        let location = if skill::exe_is_external(m) { "このPC上の固定パス" } else { "パッケージ内" };
        items.push(ApprovalItem { capability: "実行ファイル".into(), description: exe["path"].as_str().unwrap_or("").to_string(), scope: format!("{location} / SHA-256 {}…", short(exe["sha256"].as_str().unwrap_or(""))) });
        items.push(ApprovalItem { capability: "引数（固定）".into(), description: exe["args"].to_string(), scope: format!("入力: {}", exe["input"].as_str().unwrap_or("")) });
        if exe.get("status_probe_args").is_some() {
            items.push(ApprovalItem { capability: "状態照会（固定）".into(), description: exe["status_probe_args"].to_string(), scope: "結果不明のときだけ実行".into() });
        }
    }
    items.push(ApprovalItem {
        capability: "パッケージ".into(),
        description: if matches!(pkg.source, Source::Zip { .. }) { "ZIP".into() } else { "フォルダ".into() },
        scope: format!("内容ハッシュ {}…", short(&pkg.content_sha256)),
    });
    let mut summary = match kind.as_str() {
        "registered_exe" => "外部の実行ファイルをSkillとして登録します。このEXEはCaratの権限制御の外で、あなたのWindowsの権限で動きます。中身の安全性をCaratは確認できません。信頼できる場合だけ許可してください。".to_string(),
        "rust_builtin" => "Runtimeに内蔵されているSkillを、プログラムから使えるように登録します。".to_string(),
        _ => "Caratで書かれたSkillを登録します。Skillのコードは、呼び出したプログラムに許可された範囲でだけ動きます。".to_string(),
    };
    if m["tested"] == false {
        summary = format!("【開発モード・未試験のSkill】{summary}");
    }
    let remember_label = if verification.author_tested { "通常利用を承認して登録" } else { "開発モードでの利用を承認して登録" };
    ApprovalRequest {
        program: ProgramLabel { id: format!("Skill {}", text("id")), version: text("version"), publisher: signer },
        program_hash: short(&pkg.content_sha256).to_string(),
        summary,
        operation: Some(format!("carat skill register {}", path.display())),
        items,
        allow_once: false,
        allow_session: false,
        allow_remember: true,
        remember_label: Some(remember_label.to_string()),
        timeout: DIALOG_TIMEOUT,
    }
}

/// Which administrator policy was in force: where it came from and the hash of the file.
fn policy_identity(env: &Env) -> Json {
    let sha256 = std::fs::read(env.dirs.policy_file()).ok().map(|bytes| carat_pkg::sha256_hex(&bytes));
    json!({"source": env.policy.source.label(), "sha256": sha256})
}

pub fn register(path: &Path) -> u8 {
    const CMD: &str = "skill register";
    let env = match env(CMD) {
        Ok(e) => e,
        Err(code) => return code,
    };
    if !path.exists() {
        eprintln!("carat {CMD}: {} が見つかりません / not found", path.display());
        return EXIT_USAGE;
    }
    let verified = load_package(path, &env.policy).and_then(|(pkg, status)| skill::validate_skill(&pkg).map(|()| (pkg, status)));
    let (pkg, status) = match verified {
        Ok(x) => x,
        Err(e) => {
            eprintln!("carat {CMD}: 検証に失敗したため登録しません / verification failed, nothing was registered: {e}");
            audit(&env).record("skill_register_refused", json!({"code": e.code}));
            return EXIT_VERIFY;
        }
    };
    let m = &pkg.manifest;
    let (id, version) = (m["id"].as_str().unwrap_or("").to_string(), m["version"].as_str().unwrap_or("").to_string());
    if m["tested"] == false && !env.policy.dev_mode {
        eprintln!("carat {CMD}: [E_SKILL_UNTESTED] 未試験（tested = false）のSkillは、管理者設定で開発モードが有効なときだけ登録できます / an untested Skill can be registered only in Runtime development mode");
        return EXIT_VERIFY;
    }
    let mut registry = match Registry::open(&env.skills) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("carat {CMD}: {e}");
            return EXIT_INTERNAL;
        }
    };
    // Everything the Runtime examines has passed at this point; nothing of the Skill
    // was executed for it. The record is the Runtime's, not the manifest's.
    let signer_name = match &status {
        SignatureStatus::Verified { signer } => Some(signer.clone()),
        SignatureStatus::Unsigned => None,
    };
    let verification = skill::verification_record(&pkg, signer_name.as_deref(), policy_identity(&env));
    let Some(approver_sid) = crate::winsys::current_user_sid() else {
        eprintln!("carat {CMD}: 承認者（Windowsユーザー）を特定できないため登録しません / cannot identify the approving Windows user");
        return EXIT_INTERNAL;
    };
    match ask(registration_request(&pkg, &status, path, &verification)) {
        ApprovalChoice::Remember => {}
        other => {
            audit(&env).record("skill_register_refused", json!({"skill": id, "version": version, "choice": format!("{other:?}")}));
            eprintln!("carat {CMD}: 登録は許可されませんでした / registration was not approved");
            return EXIT_DENIED;
        }
    }
    let install_dir = match skill::install(&env.skills, &pkg, &id) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("carat {CMD}: {e}");
            return EXIT_INTERNAL;
        }
    };
    let previous: Vec<Registered> = registry.skills.iter().filter(|s| s.id == id).cloned().collect();
    registry.skills.retain(|s| s.id != id);
    registry.skills.push(Registered {
        id: id.clone(),
        version: version.clone(),
        kind: m["kind"].as_str().unwrap_or("").to_string(),
        manifest: m.clone(),
        package_sha256: pkg.content_sha256.clone(),
        install_dir: install_dir.display().to_string(),
        source: if matches!(pkg.source, Source::Zip { .. }) { "zip".into() } else { "directory".into() },
        signer: match &status {
            SignatureStatus::Verified { signer } => Some(signer.clone()),
            SignatureStatus::Unsigned => None,
        },
        registered_utc: crate::winsys::utc_now_iso(),
        approval: Some(skill::UseApproval {
            mode: skill::use_mode(m).to_string(),
            approver_sid,
            approved_utc: crate::winsys::utc_now_iso(),
            package_sha256: pkg.content_sha256.clone(),
            rules_version: verification.rules_version.clone(),
        }),
        verification: Some(verification),
    });
    if let Err(e) = registry.save() {
        let _ = std::fs::remove_dir_all(&install_dir);
        eprintln!("carat {CMD}: {e}");
        return EXIT_INTERNAL;
    }
    for old in previous {
        let _ = std::fs::remove_dir_all(&old.install_dir);
    }
    // Registered (again) by a person after verification: an open circuit of an earlier
    // registration does not carry over.
    let _ = crate::recovery::Store::at(env.dirs.state.join("recovery").join("services.json")).forget(&crate::recovery::skill_key(&id));
    audit(&env).record("skill_register", json!({"skill": id, "version": version, "kind": m["kind"], "package_sha256": pkg.content_sha256, "signed": registry.get(&id).is_some_and(|r| r.signer.is_some())}));
    println!("Skill {id} {version} を登録しました（確認: carat skill info {id}、解除: carat skill unregister {id}）");
    EXIT_OK
}

pub fn unregister(id: &str) -> u8 {
    const CMD: &str = "skill unregister";
    let env = match env(CMD) {
        Ok(e) => e,
        Err(code) => return code,
    };
    let mut registry = match Registry::open(&env.skills) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("carat {CMD}: {e}");
            return EXIT_INTERNAL;
        }
    };
    let Some(old) = registry.get(id).cloned() else {
        eprintln!("carat {CMD}: Skill {id} は登録されていません / not registered");
        return EXIT_NOT_FOUND;
    };
    registry.skills.retain(|s| s.id != id);
    if let Err(e) = registry.save() {
        eprintln!("carat {CMD}: {e}");
        return EXIT_INTERNAL;
    }
    // Only a directory inside the Runtime's own store is ever removed.
    if Path::new(&old.install_dir).starts_with(env.skills.store()) {
        let _ = std::fs::remove_dir_all(&old.install_dir);
    }
    audit(&env).record("skill_unregister", json!({"skill": id, "version": old.version}));
    println!("Skill {id} の登録を解除しました（実行記録は残ります）/ unregistered; execution records are kept");
    EXIT_OK
}

fn registered_json(reg: &Registered, policy: &Policy, full: bool) -> Json {
    let problem = skill::usable(reg, policy).err();
    let mut doc = json!({
        "id": reg.id, "version": reg.version, "kind": reg.kind, "side_effect": reg.manifest["side_effect"],
        "description": reg.manifest["description"], "approved": problem.is_none(), "problem": problem,
        "registered_utc": reg.registered_utc, "package_sha256": reg.package_sha256, "source": reg.source, "signer": reg.signer,
    });
    doc["author_tested"] = json!(reg.manifest["tested"] == true);
    doc["runtime_verified"] = json!(reg.verification.as_ref().is_some_and(|v| v.rules_version == skill::VERIFY_RULES && v.package_sha256 == reg.package_sha256));
    doc["use_approved_for"] = json!(reg.approval.as_ref().filter(|a| a.package_sha256 == reg.package_sha256).map(|a| a.mode.clone()));
    if full {
        doc["verification"] = json!(reg.verification);
        doc["use_approval"] = json!(reg.approval);
        doc["manifest"] = reg.manifest.clone();
        doc["install_dir"] = json!(reg.install_dir);
    }
    doc
}

pub fn list(as_json: bool) -> u8 {
    const CMD: &str = "skill list";
    let env = match env(CMD) {
        Ok(e) => e,
        Err(code) => return code,
    };
    let registry = match Registry::open(&env.skills) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("carat {CMD}: {e}");
            return EXIT_INTERNAL;
        }
    };
    let skills: Vec<Json> = registry.skills.iter().map(|r| registered_json(r, &env.policy, false)).collect();
    if as_json {
        print_json(&json!({"tool": "carat", "command": CMD, "ok": true, "skills": skills}));
    } else {
        if skills.is_empty() {
            println!("登録されているSkillはありません / no registered Skills");
        }
        for s in &skills {
            let state = match s["problem"].as_str() {
                None => "利用可".to_string(),
                Some(p) => format!("利用不可: {p}"),
            };
            println!("{}  {}  {}  {}  {state}", s["id"].as_str().unwrap_or(""), s["version"].as_str().unwrap_or(""), s["kind"].as_str().unwrap_or(""), s["side_effect"].as_str().unwrap_or(""));
        }
    }
    EXIT_OK
}

pub fn info(id: &str, as_json: bool) -> u8 {
    const CMD: &str = "skill info";
    let env = match env(CMD) {
        Ok(e) => e,
        Err(code) => return code,
    };
    let registry = match Registry::open(&env.skills) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("carat {CMD}: {e}");
            return EXIT_INTERNAL;
        }
    };
    let Some(reg) = registry.get(id) else {
        eprintln!("carat {CMD}: Skill {id} は登録されていません / not registered");
        return EXIT_NOT_FOUND;
    };
    let doc = registered_json(reg, &env.policy, true);
    if as_json {
        print_json(&json!({"tool": "carat", "command": CMD, "ok": true, "skill": doc}));
    } else {
        for (k, v) in doc.as_object().expect("object") {
            match v {
                Json::String(s) => println!("{k}: {s}"),
                other => println!("{k}: {other}"),
            }
        }
    }
    EXIT_OK
}

pub fn status(execution_id: &str, as_json: bool) -> u8 {
    const CMD: &str = "skill status";
    let env = match env(CMD) {
        Ok(e) => e,
        Err(code) => return code,
    };
    let record = match Journal::new(&env.skills).observe(execution_id) {
        Ok(Some(r)) => r,
        Ok(None) => {
            eprintln!("carat {CMD}: 実行 {execution_id} の記録はありません / no such execution");
            return EXIT_NOT_FOUND;
        }
        Err(e) => {
            eprintln!("carat {CMD}: {e}");
            return EXIT_INTERNAL;
        }
    };
    let before = record.state.clone();
    // An `unknown` execution may be settled by the Skill's own status probe. The
    // operation itself is never run again.
    let record = skill::probe_unknown(&env.skills, &env.policy, record);
    if record.state != before {
        audit(&env).record("skill_resolved", json!({"execution_id": record.execution_id, "skill": record.skill_id, "state": record.state, "resolved_by": "probe"}));
    }
    if as_json {
        print_json(&json!({"tool": "carat", "command": CMD, "ok": true, "execution": record}));
    } else {
        println!("{}  {} {}  state: {}", record.execution_id, record.skill_id, record.skill_version, record.state);
        println!("  program: {}  started: {}  updated: {}  launches: {}", record.program_id, record.started_utc, record.updated_utc, record.launches);
        if let Some(d) = &record.detail {
            println!("  detail: {d}");
        }
        if let Some(by) = &record.resolved_by {
            println!("  resolved_by: {by}{}", record.note.as_ref().map(|n| format!("  note: {n}")).unwrap_or_default());
        }
        if record.operation_sha256.is_some() {
            println!("  業務キー: あり（同じ業務の新しい実行は{}）", if skill::frees_operation(&record) { "許可されます" } else { "拒否されます" });
        }
        if record.state == "unknown" {
            println!("  結果は不明です。自動では再実行されません。実際の結果を確認してから `carat skill resolve {} --state success|failed` で確定してください。", record.execution_id);
        }
    }
    EXIT_OK
}

/// `state` Some: settle an `unknown` execution. None: allow a new attempt of the
/// operation of a `failed` or `cancelled` execution (--allow-retry).
pub fn resolve(execution_id: &str, state: Option<&str>, note: Option<&str>) -> u8 {
    const CMD: &str = "skill resolve";
    let env = match env(CMD) {
        Ok(e) => e,
        Err(code) => return code,
    };
    if note.is_some_and(|n| n.chars().count() > 500) {
        eprintln!("carat {CMD}: --note は500文字までです / --note is limited to 500 characters");
        return EXIT_USAGE;
    }
    let journal = Journal::new(&env.skills);
    let load = |journal: &Journal| match journal.observe(execution_id) {
        Ok(Some(r)) => Ok(r),
        Ok(None) => {
            eprintln!("carat {CMD}: 実行 {execution_id} の記録はありません / no such execution");
            Err(EXIT_NOT_FOUND)
        }
        Err(e) => {
            eprintln!("carat {CMD}: {e}");
            Err(EXIT_INTERNAL)
        }
    };
    let record = match load(&journal) {
        Ok(r) => r,
        Err(code) => return code,
    };
    let only_unknown = |current: &str| {
        if state.is_some() {
            eprintln!("carat {CMD}: 確定できるのは状態が unknown の実行だけです（現在: {current}）/ only an `unknown` execution can be resolved");
        } else {
            eprintln!("carat {CMD}: 再試行を許可できるのは、業務キー付きで failed または cancelled に終わった実行だけです（現在: {current}）/ --allow-retry applies to a failed or cancelled execution that has an operation key");
        }
        EXIT_USAGE
    };
    let applies = |r: &skill::Execution| match state {
        Some(_) => r.state == "unknown",
        None => matches!(r.state.as_str(), "failed" | "cancelled") && r.operation_sha256.is_some() && !r.retry_released,
    };
    if !applies(&record) {
        return only_unknown(&record.state);
    }
    let (summary, operation, decided) = match state {
        Some(s) => (
            "結果が不明のSkill実行を、あなたが確認した結果で確定します。実際に何が起きたかを確認しましたか。確定しても操作は再実行されません。",
            format!("carat skill resolve {execution_id} --state {s}"),
            ApprovalItem { capability: "確定する状態".into(), description: s.to_string(), scope: note.unwrap_or("（メモなし）").to_string() },
        ),
        None => (
            "成功しなかったSkill実行と同じ業務を、プログラムがもう一度試せるようにします。前回の実行で何も行われなかったこと（または、もう一度行ってよいこと）を確認しましたか。ここでは何も実行されません。",
            format!("carat skill resolve {execution_id} --allow-retry"),
            ApprovalItem { capability: "許可する内容".into(), description: format!("同じ業務の再試行（前回の状態: {}）", record.state), scope: note.unwrap_or("（メモなし）").to_string() },
        ),
    };
    let request = ApprovalRequest {
        program: ProgramLabel { id: format!("Skill {}", record.skill_id), version: record.skill_version.clone(), publisher: None },
        program_hash: "—".to_string(),
        summary: summary.to_string(),
        operation: Some(operation),
        items: vec![
            ApprovalItem { capability: "実行".into(), description: execution_id.to_string(), scope: format!("開始 {} / プログラム {}", record.started_utc, record.program_id) },
            decided,
        ],
        allow_once: true,
        allow_session: false,
        allow_remember: false,
        remember_label: None,
        timeout: DIALOG_TIMEOUT,
    };
    if ask(request) != ApprovalChoice::Once {
        audit(&env).record("skill_resolve_refused", json!({"execution_id": execution_id}));
        eprintln!("carat {CMD}: 確定は取り消されました / not confirmed");
        return EXIT_DENIED;
    }
    // Re-read under the record's lock: the state may have been settled while the
    // dialog was open, and a probe finishing right now must not overwrite this.
    let _lock = match journal.lock(execution_id) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("carat {CMD}: {e}");
            return EXIT_INTERNAL;
        }
    };
    let mut record = match load(&journal) {
        Ok(r) => r,
        Err(code) => return code,
    };
    if !applies(&record) {
        return only_unknown(&record.state);
    }
    match state {
        Some(s) => {
            record.state = s.to_string();
            record.resolved_by = Some("human".to_string());
        }
        None => record.retry_released = true,
    }
    let state = state.unwrap_or("retry_allowed");
    record.note = note.map(str::to_string);
    record.updated_utc = crate::winsys::utc_now_iso();
    if let Err(e) = journal.save(&record) {
        eprintln!("carat {CMD}: {e}");
        return EXIT_INTERNAL;
    }
    audit(&env).record("skill_resolved", json!({"execution_id": execution_id, "skill": record.skill_id, "state": state, "resolved_by": "human", "note_given": note.is_some()}));
    if state == "retry_allowed" {
        println!("実行 {execution_id} と同じ業務の再試行を許可しました（何も実行していません）");
    } else {
        println!("実行 {execution_id} を {state} として確定しました（resolved_by: human）");
    }
    EXIT_OK
}

pub fn package_verify(zip: &Path, as_json: bool) -> u8 {
    const CMD: &str = "package verify";
    let env = match env(CMD) {
        Ok(e) => e,
        Err(code) => return code,
    };
    if !zip.is_file() {
        eprintln!("carat {CMD}: {} はファイルではありません / not a file", zip.display());
        return EXIT_USAGE;
    }
    let verified = carat_pkg::verify_zip_file(zip, &carat_pkg::Limits::default()).and_then(|pkg| {
        let status = carat_pkg::check_signature(&pkg, &env.policy.signature)?;
        match pkg.kind {
            carat_pkg::Kind::Skill => skill::validate_skill(&pkg)?,
            carat_pkg::Kind::Program => {
                let schema = carat_contract::parse_json(carat_contract::MANIFEST_SCHEMA_JSON, "manifest schema");
                if let Some(e) = carat_schema::validate(&schema, &pkg.manifest).into_iter().next() {
                    return Err(PkgError::new("E_PKG_MANIFEST", format!("carat.toml violates the manifest contract: {e}")));
                }
            }
            carat_pkg::Kind::Runtime => crate::update::check_distribution(&pkg)?,
        }
        Ok((pkg, status))
    });
    match verified {
        Ok((pkg, status)) => {
            let (id, version) = match pkg.kind {
                carat_pkg::Kind::Skill => (pkg.manifest["id"].clone(), pkg.manifest["version"].clone()),
                carat_pkg::Kind::Program => (pkg.manifest["program"]["id"].clone(), pkg.manifest["program"]["version"].clone()),
                carat_pkg::Kind::Runtime => (json!("carat-runtime"), pkg.manifest["version"].clone()),
            };
            let signature = match &status {
                SignatureStatus::Unsigned => json!({"status": "unsigned", "required_by_policy": env.policy.signature.require_signature}),
                SignatureStatus::Verified { signer } => json!({"status": "verified", "signer": signer}),
            };
            let archive = match &pkg.source {
                Source::Zip { archive_sha256 } => archive_sha256.clone(),
                Source::Directory => String::new(),
            };
            let doc = json!({
                "tool": "carat", "command": CMD, "ok": true, "error": null,
                "package": {"kind": pkg.kind.name(), "id": id, "version": version, "files": pkg.files.len(), "total_bytes": pkg.total_bytes(),
                    "package_sha256": pkg.content_sha256, "archive_sha256": archive, "signature": signature},
                "note": "Nothing was extracted, installed or approved.",
            });
            if as_json {
                print_json(&doc);
            } else {
                println!("OK: {} {} {}（{} ファイル、{} バイト）", pkg.kind.name(), id.as_str().unwrap_or(""), version.as_str().unwrap_or(""), pkg.files.len(), pkg.total_bytes());
                println!("  package_sha256: {}", pkg.content_sha256);
                println!("  signature: {signature}");
                println!("  何も展開・登録・承認していません / nothing was extracted, installed or approved");
            }
            EXIT_OK
        }
        Err(e) => {
            if as_json {
                print_json(&json!({"tool": "carat", "command": CMD, "ok": false, "error": {"code": e.code, "message": e.message}, "package": null}));
            }
            eprintln!("carat {CMD}: 検証に失敗しました / verification failed: {e}");
            EXIT_VERIFY
        }
    }
}
