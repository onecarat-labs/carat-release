//! `carat ai …` (`api/cli.json`): the registry of local AI providers.
//!
//! Registering starts nothing, connects to nothing and downloads nothing. It records
//! what a person approved in the Runtime dialog: a loopback endpoint somebody else
//! runs, or an engine executable and model file (both pinned by hash) that the
//! Runtime may start and stop.

use std::path::Path;
use std::time::Duration;

use carat_winui::{ApprovalChoice, ApprovalItem, ApprovalRequest, ProgramLabel};
use serde_json::{Value as Json, json};

use crate::ai::{ModelEntry, Provider, Registry};
use crate::run::{EXIT_DENIED, EXIT_INTERNAL, EXIT_OK, EXIT_USAGE};
use crate::skillcmd::{EXIT_NOT_FOUND, EXIT_VERIFY};
use crate::state::{Audit, StateDirs};

const DIALOG_TIMEOUT: Duration = Duration::from_secs(300);

fn valid_id(id: &str) -> bool {
    let mut chars = id.chars();
    !id.is_empty() && id.len() <= 200 && chars.next().is_some_and(|c| c.is_ascii_alphanumeric()) && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':'))
}

fn open(command: &str) -> Result<(StateDirs, Registry), u8> {
    let fail = |e: String| {
        eprintln!("carat {command}: {e}");
        EXIT_INTERNAL
    };
    let dirs = StateDirs::locate().map_err(fail)?;
    let registry = Registry::open(&dirs).map_err(fail)?;
    Ok((dirs, registry))
}

fn ask(request: ApprovalRequest) -> ApprovalChoice {
    if !carat_winui::interactive_desktop_available() {
        return ApprovalChoice::Dismissed;
    }
    std::thread::spawn(move || carat_winui::approval(&request)).join().unwrap_or(ApprovalChoice::Dismissed)
}

pub struct ModelFlags {
    pub embedding: bool,
    pub json_schema: bool,
    pub context_length: Option<u64>,
}

fn entry(id: &str, flags: &ModelFlags) -> ModelEntry {
    let mut capabilities = vec![if flags.embedding { "embed" } else { "chat" }.to_string()];
    if flags.json_schema && !flags.embedding {
        capabilities.push("json_schema".to_string());
    }
    ModelEntry { id: id.to_string(), capabilities, context_length: flags.context_length }
}

/// Checks shared by both kinds, then the dialog, then the write.
fn register(command: &str, mut provider: Provider, summary: &str, mut items: Vec<ApprovalItem>) -> u8 {
    let (dirs, mut registry) = match open(command) {
        Ok(x) => x,
        Err(code) => return code,
    };
    let usage = |m: String| {
        eprintln!("carat {command}: {m}");
        EXIT_USAGE
    };
    if !valid_id(&provider.id) {
        return usage("--id は英数字で始まり、英数字と . _ - : だけを使えます / invalid provider id".to_string());
    }
    let mut seen = std::collections::BTreeSet::new();
    for model in &provider.models {
        if !valid_id(&model.id) || !seen.insert(model.id.clone()) {
            return usage(format!("モデルID `{}` が不正か重複しています / invalid or duplicate model id", model.id));
        }
        if let Some((other, _)) = registry.find_model(&model.id).filter(|(p, _)| p.id != provider.id) {
            return usage(format!("モデルID `{}` はプロバイダー `{}` で登録済みです / that model id is already registered by another provider", model.id, other.id));
        }
    }
    let Some(sid) = crate::winsys::current_user_sid() else {
        eprintln!("carat {command}: 承認者（Windowsユーザー）を特定できないため登録しません / cannot identify the approving Windows user");
        return EXIT_INTERNAL;
    };
    for model in &provider.models {
        items.push(ApprovalItem { capability: "モデル".into(), description: model.id.clone(), scope: format!("能力: {}", model.capabilities.join(", ")) });
    }
    let request = ApprovalRequest {
        program: ProgramLabel { id: format!("AIプロバイダー {}", provider.id), version: provider.kind.clone(), publisher: None },
        program_hash: provider.exe_sha256.as_deref().map(|h| h[..h.len().min(16)].to_string()).unwrap_or_default(),
        summary: summary.to_string(),
        operation: Some(format!("carat {command} --id {}", provider.id)),
        items,
        allow_once: false,
        allow_session: false,
        allow_remember: true,
        remember_label: Some("このAIプロバイダーの登録を承認".to_string()),
        timeout: DIALOG_TIMEOUT,
    };
    let mut audit = Audit::new(dirs.audit_file(), "cli".to_string(), None);
    match ask(request) {
        ApprovalChoice::Remember => {}
        other => {
            audit.record("ai_register_refused", json!({"provider": provider.id, "choice": format!("{other:?}")}));
            eprintln!("carat {command}: 登録は許可されませんでした / registration was not approved");
            return EXIT_DENIED;
        }
    }
    provider.approver_sid = sid;
    provider.registered_utc = crate::winsys::utc_now_iso();
    registry.providers.retain(|p| p.id != provider.id);
    registry.providers.push(provider.clone());
    if let Err(e) = registry.save() {
        eprintln!("carat {command}: {e}");
        return EXIT_INTERNAL;
    }
    // A new registration starts without the crash count and the validation of an
    // earlier one: it is validated before its first use.
    let _ = crate::recovery::Store::new(&dirs).forget(&crate::recovery::ai_key(&provider.id));
    audit.record("ai_register", json!({"provider": provider.id, "kind": provider.kind, "models": provider.models.iter().map(|m| m.id.clone()).collect::<Vec<_>>(), "exe_sha256": provider.exe_sha256, "model_sha256": provider.model_sha256}));
    println!("AIプロバイダー {} を登録しました（確認: carat ai list、解除: carat ai unregister {}）", provider.id, provider.id);
    EXIT_OK
}

pub fn register_endpoint(id: &str, url: &str, models: &[String], embedding_models: &[String], flags: &ModelFlags) -> u8 {
    const CMD: &str = "ai register-endpoint";
    let addr = match crate::http::parse_loopback_url(url) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("carat {CMD}: --url: {e}");
            return EXIT_USAGE;
        }
    };
    let mut entries: Vec<ModelEntry> = models.iter().map(|m| entry(m, &ModelFlags { embedding: false, json_schema: flags.json_schema, context_length: flags.context_length })).collect();
    entries.extend(embedding_models.iter().map(|m| entry(m, &ModelFlags { embedding: true, json_schema: false, context_length: None })));
    if entries.is_empty() {
        eprintln!("carat {CMD}: --model か --embedding-model を1つ以上指定してください / give at least one model");
        return EXIT_USAGE;
    }
    let provider = Provider {
        id: id.to_string(),
        kind: "local_endpoint".into(),
        url: Some(format!("http://{addr}")),
        exe: None,
        exe_sha256: None,
        model_file: None,
        model_sha256: None,
        args: Vec::new(),
        device: None,
        companions: Vec::new(),
        fixed_address: None,
        ca_certificates: Vec::new(),
        ca_sha256: None,
        protocol: None,
        needs_key: false,
        models: entries,
        registered_utc: String::new(),
        approver_sid: String::new(),
    };
    let items = vec![
        ApprovalItem { capability: "接続先".into(), description: format!("http://{addr}"), scope: "このPC内（ループバック）だけ".into() },
        ApprovalItem { capability: "起動と停止".into(), description: "Caratは起動も停止もしません".into(), scope: "すでに動いているサーバーを使う".into() },
        ApprovalItem { capability: "送るデータ".into(), description: "プログラムがAIに渡す文章".into(), scope: "サーバーがそれをどう扱うかはCaratには分かりません".into() },
    ];
    register(CMD, provider, "このPCで動いているAIサーバーを、Caratのプログラムから使えるように登録します。許可されたプログラムの文章がこのサーバーへ送られます。サーバーの中身と、その先の通信をCaratは確認できません。", items)
}

pub fn register_process(id: &str, exe: &Path, model_file: &Path, model: &str, args: &[String], device: &str, flags: &ModelFlags) -> u8 {
    const CMD: &str = "ai register-process";
    let usage = |m: String| {
        eprintln!("carat {CMD}: {m}");
        EXIT_USAGE
    };
    if !exe.is_absolute() || !model_file.is_absolute() {
        return usage("--exe と --model-file は絶対パスで指定してください / absolute paths are required".to_string());
    }
    let exe_text = exe.display().to_string();
    if !exe_text.to_ascii_lowercase().ends_with(".exe") || crate::skillexe::is_interpreter_name(&exe_text) {
        return usage("--exe は .exe で、コマンドインタープリタやスクリプトホストは登録できません / the engine must be an .exe and not an interpreter or script host".to_string());
    }
    let (exe_sha256, model_sha256, companions) = match (crate::ai::file_sha256(exe), crate::ai::file_sha256(model_file), crate::ai::scan_companions(exe)) {
        (Ok(a), Ok(b), Ok(c)) => (a, b, c),
        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
            eprintln!("carat {CMD}: 読めないため登録しません / cannot read: {e}");
            return EXIT_VERIFY;
        }
    };
    let mut argv: Vec<String> = args.to_vec();
    if argv.is_empty() {
        argv = ["-m", "{model_file}", "--host", "127.0.0.1", "--port", "{port}"].iter().map(|s| s.to_string()).collect();
        if flags.embedding {
            argv.push("--embedding".to_string());
        }
    }
    if !argv.iter().any(|a| a.contains("{port}")) {
        return usage("--arg のどれかに {port} が必要です（Runtimeが空いているループバックのポートを渡します）/ one --arg must contain {port}".to_string());
    }
    let provider = Provider {
        id: id.to_string(),
        kind: "managed_process".into(),
        url: None,
        exe: Some(exe_text.clone()),
        exe_sha256: Some(exe_sha256.clone()),
        model_file: Some(model_file.display().to_string()),
        model_sha256: Some(model_sha256.clone()),
        args: argv.clone(),
        device: Some(device.to_string()),
        companions: companions.clone(),
        fixed_address: None,
        ca_certificates: Vec::new(),
        ca_sha256: None,
        protocol: None,
        needs_key: false,
        models: vec![entry(model, flags)],
        registered_utc: String::new(),
        approver_sid: String::new(),
    };
    let short = |h: &str| h[..16].to_string();
    let items = vec![
        ApprovalItem { capability: "実行ファイル".into(), description: exe_text, scope: format!("SHA-256 {}…", short(&exe_sha256)) },
        ApprovalItem { capability: "モデルファイル".into(), description: model_file.display().to_string(), scope: format!("SHA-256 {}…", short(&model_sha256)) },
        ApprovalItem {
            capability: "同じフォルダのDLL".into(),
            description: format!("{}個（このEXEが読み込むコード）", companions.len()),
            scope: format!("一覧のSHA-256 {}…。1つでも変更・追加・削除があれば起動しません", &carat_pkg::sha256_hex(companions.iter().map(|c| format!("{} {}\n", c.sha256, c.name)).collect::<String>().as_bytes())[..16]),
        },
        ApprovalItem { capability: "引数（固定）".into(), description: json!(argv).to_string(), scope: "{model_file} と {port} だけRuntimeが埋める".into() },
        ApprovalItem { capability: "実行先の申告".into(), description: device.to_string(), scope: "登録者の申告。Runtimeは測定しません".into() },
        ApprovalItem { capability: "起動と停止".into(), description: "Caratが起動し、実行の終わりに停止します".into(), scope: "ハッシュが変わっていれば起動しません".into() },
    ];
    register(CMD, provider, "推論エンジンの実行ファイルとモデルファイルを登録します。このEXEはCaratの権限制御の外で、あなたのWindowsの権限で動きます。中身の安全性と、ネットワークへ接続しないことをCaratは確認できません。信頼できる場合だけ許可してください。", items)
}

pub fn unregister(id: &str) -> u8 {
    const CMD: &str = "ai unregister";
    let (dirs, mut registry) = match open(CMD) {
        Ok(x) => x,
        Err(code) => return code,
    };
    if !registry.providers.iter().any(|p| p.id == id) {
        eprintln!("carat {CMD}: プロバイダー {id} は登録されていません / not registered");
        return EXIT_NOT_FOUND;
    }
    registry.providers.retain(|p| p.id != id);
    if let Err(e) = registry.save() {
        eprintln!("carat {CMD}: {e}");
        return EXIT_INTERNAL;
    }
    let _ = crate::recovery::Store::new(&dirs).forget(&crate::recovery::ai_key(id));
    // A stored API key goes with the registration.
    let key_deleted = crate::cloud::delete_key(&ai_dir(&dirs), id);
    Audit::new(dirs.audit_file(), "cli".to_string(), None).record("ai_unregister", json!({"provider": id, "key_deleted": key_deleted}));
    println!("AIプロバイダー {id} の登録を解除しました（モデルファイルと実行ファイルは削除しません）/ unregistered; no file was deleted");
    EXIT_OK
}

/// Lists what is registered. Starts nothing and connects to nothing.
pub fn list(as_json: bool) -> u8 {
    const CMD: &str = "ai list";
    let (_, registry) = match open(CMD) {
        Ok(x) => x,
        Err(code) => return code,
    };
    let dirs = match StateDirs::locate() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("carat {CMD}: {e}");
            return EXIT_INTERNAL;
        }
    };
    // Whether a key is stored, never the key.
    let key_state = |p: &Provider| if p.kind != "cloud" || !p.needs_key { Json::Null } else { json!(crate::cloud::has_key(&ai_dir(&dirs), &p.id)) };
    if as_json {
        let providers: Vec<Json> = registry
            .providers
            .iter()
            .map(|p| {
                let mut doc = json!(p);
                doc["key_stored"] = key_state(p);
                doc
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&json!({"tool": "carat", "command": CMD, "ok": true, "providers": providers})).expect("serializable"));
    } else {
        if registry.providers.is_empty() {
            println!("登録されているAIプロバイダーはありません / no registered AI providers");
        }
        for p in &registry.providers {
            let place = p.url.clone().or(p.exe.clone()).unwrap_or_default();
            let key = match key_state(p) {
                Json::Bool(true) => "  APIキー: 保存済み",
                Json::Bool(false) => "  APIキー: 未保存（carat ai set-key）",
                _ => "",
            };
            println!("{}  {}  {place}{key}", p.id, p.kind);
            for m in &p.models {
                println!("    {}  [{}]", m.id, m.capabilities.join(", "));
            }
        }
    }
    EXIT_OK
}

// ---- carat ai cache ------------------------------------------------------------------

pub fn cache_root(dirs: &StateDirs) -> std::path::PathBuf {
    dirs.state.join("ai").join("cache")
}

/// What the encrypted disk cache holds, per program. No entry is opened.
pub fn cache_status(as_json: bool) -> u8 {
    const CMD: &str = "ai cache status";
    let dirs = match StateDirs::locate() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("carat {CMD}: {e}");
            return EXIT_INTERNAL;
        }
    };
    let usage = crate::aicache::status(&cache_root(&dirs));
    if as_json {
        let programs: Vec<Json> = usage.iter().map(|u| json!({"program_id": u.program_id, "entries": u.entries, "bytes": u.bytes})).collect();
        let limits = json!({"days": crate::aicache::TTL_SECONDS / 86400, "entries_per_program": crate::aicache::MAX_ENTRIES, "bytes_per_program": crate::aicache::MAX_BYTES});
        println!("{}", serde_json::to_string_pretty(&json!({"tool": "carat", "command": CMD, "ok": true, "programs": programs, "limits": limits})).expect("serializable"));
    } else {
        if usage.is_empty() {
            println!("ディスクに保存されたAIの結果はありません / the disk cache is empty");
        }
        for u in &usage {
            println!("{}  {} 件  {} バイト", u.program_id, u.entries, u.bytes);
        }
    }
    EXIT_OK
}

/// Delete cached results. `program` None means every program of this Windows user.
pub fn cache_clear(program: Option<&str>) -> u8 {
    const CMD: &str = "ai cache clear";
    let dirs = match StateDirs::locate() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("carat {CMD}: {e}");
            return EXIT_INTERNAL;
        }
    };
    match crate::aicache::clear(&cache_root(&dirs), program) {
        Ok((entries, bytes)) => {
            Audit::new(dirs.audit_file(), "cli".to_string(), None).record("ai_cache", json!({"op": "clear", "tier": "disk", "program": program, "entries": entries, "bytes": bytes}));
            println!("AIの結果のキャッシュを {entries} 件（{bytes} バイト）削除しました / deleted");
            EXIT_OK
        }
        Err(e) => {
            eprintln!("carat {CMD}: {e}");
            EXIT_INTERNAL
        }
    }
}

// ---- Cloud providers -------------------------------------------------------------------

fn ai_dir(dirs: &StateDirs) -> std::path::PathBuf {
    dirs.state.join("ai")
}

/// `carat ai register-cloud`: records a destination a person approved. Connects to nothing.
#[allow(clippy::too_many_arguments)]
pub fn register_cloud(id: &str, url: &str, models: &[String], embedding_models: &[String], flags: &ModelFlags, ca_file: Option<&Path>, address: Option<&str>, needs_key: bool) -> u8 {
    const CMD: &str = "ai register-cloud";
    let usage = |m: String| {
        eprintln!("carat {CMD}: {m}");
        EXIT_USAGE
    };
    let (host, port, base) = match crate::cloud::parse_url(url) {
        Ok(x) => x,
        Err(e) => return usage(format!("--url: {e}")),
    };
    if let Some(a) = address {
        if a.parse::<std::net::IpAddr>().is_err() {
            return usage("--address はIPアドレスで指定してください / --address must be an IP address".to_string());
        }
    }
    let (ca_certificates, ca_sha256, ca_count) = match ca_file {
        None => (Vec::new(), None, 0),
        Some(file) => {
            let bytes = match std::fs::read(file) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("carat {CMD}: --ca-file を読めません / cannot read: {e}");
                    return EXIT_VERIFY;
                }
            };
            let certs = match crate::cloud::parse_anchors(&bytes) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("carat {CMD}: --ca-file: {e}");
                    return EXIT_VERIFY;
                }
            };
            // Only the certificates are kept: a private key in the file is not stored.
            let hex: Vec<String> = certs.iter().map(|c| c.as_ref().iter().map(|b| format!("{b:02x}")).collect()).collect();
            let digest = carat_pkg::sha256_hex(&certs.iter().flat_map(|c| c.as_ref().to_vec()).collect::<Vec<u8>>());
            (hex, Some(digest), certs.len())
        }
    };
    let mut entries: Vec<ModelEntry> = models.iter().map(|m| entry(m, &ModelFlags { embedding: false, json_schema: flags.json_schema, context_length: flags.context_length })).collect();
    entries.extend(embedding_models.iter().map(|m| entry(m, &ModelFlags { embedding: true, json_schema: false, context_length: None })));
    if entries.is_empty() {
        return usage("--model か --embedding-model を1つ以上指定してください / give at least one model".to_string());
    }
    let canonical = format!("https://{host}{}{base}", if port == 443 { String::new() } else { format!(":{port}") });
    let provider = Provider {
        id: id.to_string(),
        kind: "cloud".into(),
        url: Some(canonical.clone()),
        exe: None,
        exe_sha256: None,
        model_file: None,
        model_sha256: None,
        args: Vec::new(),
        device: None,
        companions: Vec::new(),
        fixed_address: address.map(str::to_string),
        ca_certificates,
        ca_sha256: ca_sha256.clone(),
        protocol: Some(crate::cloud::PROTOCOL_OPENAI.to_string()),
        needs_key,
        models: entries,
        registered_utc: String::new(),
        approver_sid: String::new(),
    };
    let trust = match &ca_sha256 {
        Some(d) => ApprovalItem { capability: "サーバーの確認".into(), description: format!("指定したCA証明書（{ca_count}個）だけを信頼"), scope: format!("SHA-256 {}…。Windowsの証明書ストアは使いません。証明書の失効は確認しません", &d[..16]) },
        None => ApprovalItem { capability: "サーバーの確認".into(), description: "Windowsの証明書ストアで検証".into(), scope: "証明書がこのホスト名に対して有効でなければ送信しません。失効の確認がどこまで行われるかは、このRuntimeでは未確認です".into() },
    };
    let mut items = vec![
        ApprovalItem { capability: "送信先（このPCの外）".into(), description: format!("{host}:{port}"), scope: format!("HTTPSのみ。パス {}。転送（リダイレクト）には従いません", if base.is_empty() { "/" } else { &base }) },
        trust,
        ApprovalItem { capability: "送るデータ".into(), description: "許可されたプログラムがAIに渡す文章".into(), scope: "送信先がそれをどう扱うかはCaratには分かりません".into() },
        ApprovalItem {
            capability: "APIキー".into(),
            description: if needs_key { "必要（carat ai set-key で保存）".into() } else { "使いません".into() },
            scope: "保存する場合はこのWindowsユーザー用に暗号化し、この送信先にだけ送ります".into(),
        },
    ];
    if let Some(a) = address {
        items.push(ApprovalItem { capability: "固定アドレス".into(), description: a.to_string(), scope: "DNSを使わずこのアドレスへ接続（証明書はホスト名で検証）".into() });
    }
    let summary = "クラウドのAIサービスを送信先として登録します。登録しただけでは何も送信されません。プログラムが ai.cloud を要求し、この送信先を宣言し、あなたがそのプログラムを許可した場合に限り、そのプログラムの文章がこのPCの外へ送られます。";
    register(CMD, provider, summary, items)
}

fn cloud_provider(command: &str, id: &str) -> Result<(StateDirs, Provider), u8> {
    let (dirs, registry) = open(command)?;
    match registry.providers.iter().find(|p| p.id == id) {
        Some(p) if p.kind == "cloud" => Ok((dirs, p.clone())),
        Some(_) => {
            eprintln!("carat {command}: {id} はクラウドのプロバイダーではありません / not a cloud provider");
            Err(EXIT_USAGE)
        }
        None => {
            eprintln!("carat {command}: プロバイダー {id} は登録されていません / not registered");
            Err(EXIT_NOT_FOUND)
        }
    }
}

/// One line from standard input. On a console the typed characters are not shown.
fn read_secret_line() -> Result<String, String> {
    use windows::Win32::System::Console::{CONSOLE_MODE, ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode};
    // SAFETY: plain console API calls on this process's standard input handle.
    let console = unsafe {
        GetStdHandle(STD_INPUT_HANDLE).ok().and_then(|handle| {
            let mut mode = CONSOLE_MODE(0);
            GetConsoleMode(handle, &mut mode).ok().map(|()| (handle, mode))
        })
    };
    if let Some((handle, mode)) = console {
        eprint!("APIキーを入力してEnter（画面には表示されません）: ");
        // SAFETY: as above; the previous mode is restored below.
        unsafe {
            let _ = SetConsoleMode(handle, mode & !ENABLE_ECHO_INPUT);
        }
    }
    let mut line = String::new();
    let result = std::io::stdin().read_line(&mut line);
    if let Some((handle, mode)) = console {
        // SAFETY: as above.
        unsafe {
            let _ = SetConsoleMode(handle, mode);
        }
        eprintln!();
    }
    result.map_err(|e| format!("cannot read standard input: {e}"))?;
    Ok(line.trim_end_matches(['\r', '\n']).trim_start_matches('\u{feff}').to_string())
}

/// `carat ai set-key <provider>`: the key comes from standard input only, so that it
/// does not appear in a command line, a shell history or a process list.
pub fn set_key(id: &str) -> u8 {
    const CMD: &str = "ai set-key";
    let (dirs, provider) = match cloud_provider(CMD, id) {
        Ok(x) => x,
        Err(code) => return code,
    };
    let key = match read_secret_line() {
        Ok(k) => k,
        Err(e) => {
            eprintln!("carat {CMD}: {e}");
            return EXIT_USAGE;
        }
    };
    if let Err(why) = crate::cloud::check_key(&key) {
        eprintln!("carat {CMD}: キーを保存しません / not stored: {why}");
        return EXIT_USAGE;
    }
    if let Err(e) = crate::cloud::store_key(&ai_dir(&dirs), &provider, &key) {
        // Nothing is stored when the key cannot be protected.
        eprintln!("carat {CMD}: キーを保護して保存できませんでした。平文では保存しません / the key could not be protected and was not stored: {e}");
        return EXIT_INTERNAL;
    }
    Audit::new(dirs.audit_file(), "cli".to_string(), None).record("ai_key", json!({"op": "set", "provider": id, "length": key.len()}));
    println!("プロバイダー {id} のAPIキーを保存しました（このWindowsユーザー用に暗号化。削除: carat ai clear-key {id}）");
    EXIT_OK
}

pub fn clear_key(id: &str) -> u8 {
    const CMD: &str = "ai clear-key";
    let (dirs, _) = match cloud_provider(CMD, id) {
        Ok(x) => x,
        Err(code) => return code,
    };
    let deleted = crate::cloud::delete_key(&ai_dir(&dirs), id);
    Audit::new(dirs.audit_file(), "cli".to_string(), None).record("ai_key", json!({"op": "clear", "provider": id, "deleted": deleted}));
    println!("{}", if deleted { format!("プロバイダー {id} のAPIキーを削除しました / deleted") } else { format!("プロバイダー {id} のAPIキーは保存されていません / no key was stored") });
    EXIT_OK
}
