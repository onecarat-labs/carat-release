//! The Carat command line defined in `api/cli.json` (the body of carat.exe).
//!
//! `run` is the product entry. `embed` is for a separate entry point that is not part
//! of the product (the end-to-end test executable): it starts the same command line
//! with the Runtime directories fixed by that entry before anything else happens.
//!
//! Implemented: `check`, `run`, `repl`, `api`, `doctor`, `approve`,
//! `approve list`, `approve revoke`, `skill register|unregister|list|info|status|resolve`
//! and `package verify`. Every other command of the contract is declared
//! so that the command tree can be tested against the contract, and exits with code
//! 106 ("not implemented in this build").
//!
//! The only way to grant anything is the Runtime approval dialog. No flag,
//! environment variable, file or standard input answers it.

mod ai;
mod aicache;
mod aicmd;
mod audit;
mod checkpoint;
mod cloud;
mod gate;
mod http;
mod rag;
mod recovery;
mod run;
mod skill;
mod skillcmd;
mod skillexe;
mod state;
mod update;
mod winsys;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use carat_contract as cc;
use clap::{Args, Parser, Subcommand, ValueEnum};
use serde_json::{Value, json};

/// For an entry point other than carat.exe. Nothing here is reachable from the
/// product's command line, environment or files.
pub mod embed {
    use std::path::{Path, PathBuf};
    use std::process::ExitCode;

    /// Runs the command line with the per-user and machine-wide Runtime directories
    /// fixed to the given ones for the whole process. Everything else is the product
    /// code path. Must be called once, before any other use of this crate.
    pub fn run_with_roots(user_root: PathBuf, machine_root: PathBuf) -> ExitCode {
        if let Err(why) = crate::state::StateDirs::fix(user_root, machine_root) {
            eprintln!("{why}");
            return ExitCode::from(crate::EXIT_INTERNAL);
        }
        crate::run()
    }

    pub fn product_user_root() -> Result<PathBuf, String> {
        Ok(crate::winsys::known_folder_local_app_data()?.join("Carat"))
    }
    pub fn product_machine_root() -> Result<PathBuf, String> {
        Ok(crate::winsys::known_folder_program_data()?.join("Carat"))
    }
    /// Whether the registry value that marks a managed computer exists at all
    /// (any type, any value). Err: it cannot be determined.
    pub fn managed_marker_exists() -> Result<bool, String> {
        crate::winsys::policy_required_value_exists()
    }
    /// The profile directory of the current user as Windows reports it (not from the
    /// environment).
    pub fn user_profile() -> Result<PathBuf, String> {
        crate::winsys::known_folder_profile()
    }
    /// Accounts (string SIDs) the access list of this file or directory grants
    /// anything to. Err: it is a link or the list cannot be evaluated.
    pub fn accounts_with_access(path: &Path) -> Result<Vec<String>, String> {
        crate::winsys::accounts_with_access(path)
    }
    pub fn current_user_sid() -> Option<String> {
        crate::winsys::current_user_sid()
    }
    /// The owner (string SID) of a file or directory, which must not be a link.
    pub fn owner_sid(path: &Path) -> Result<String, String> {
        crate::winsys::owner_sid(path)
    }
}

/// The version of this Runtime. A build made with `CARAT_BUILD_LABEL` set carries the
/// label as build metadata (`0.1.0-dev.0+label`), so that two builds of the same source
/// can be told apart as two versions (the update tests need two).
/// For the development tool that packages a distribution (`carat-dist`); not used by
/// `carat.exe` itself.
pub mod dist {
    pub use crate::update::{first_installation, READS_STATE_FORMATS, STATE_FORMAT};
}

pub(crate) fn runtime_version() -> String {
    match option_env!("CARAT_BUILD_LABEL") {
        Some(label) if !label.is_empty() => format!("{}+{label}", env!("CARGO_PKG_VERSION")),
        _ => env!("CARGO_PKG_VERSION").to_string(),
    }
}

const EXIT_OK: u8 = 0;
const EXIT_CHECK_FAILED: u8 = 101;
const EXIT_MANIFEST: u8 = 102;
const EXIT_USAGE: u8 = 105;
const EXIT_NOT_IMPLEMENTED: u8 = 106;
const EXIT_NOT_FOUND: u8 = 107;
const EXIT_INTERNAL: u8 = 120;

const CHECK_STAGE: &str = "syntax, imports, names, function values, evident type errors, API usage (catalog/positional/keywords/literal arguments), manifest schema and capability declaration. Window targets and extra paths are validated when the program is run or approved.";

/// Counts live heap bytes so that the memory limit of a run can be enforced.
#[global_allocator]
static ALLOCATOR: carat_vm::limits::CountingAlloc = carat_vm::limits::CountingAlloc;

#[derive(Parser)]
#[command(name = "carat", version = concat!(env!("CARGO_PKG_VERSION"), " (language 0.1)"), about = "Onecarat Carat v0.1 command line")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Format {
    Text,
    Json,
}

#[derive(Args)]
struct FormatArg {
    /// Output format. json prints one JSON document on stdout.
    #[arg(long, value_enum, default_value_t = Format::Text)]
    format: Format,
}

#[derive(Subcommand)]
enum Command {
    /// Parse and statically check a program. Grants nothing and runs nothing.
    Check {
        /// A .carat file, a program directory, or a carat.toml path.
        target: PathBuf,
        #[command(flatten)]
        format: FormatArg,
    },
    /// Check, then execute a program.
    Run {
        target: PathBuf,
        #[command(flatten)]
        format: FormatArg,
        /// No dialog may be shown; approvals must already exist.
        #[arg(long)]
        headless: bool,
        /// Pre-approval token file created by `carat approve skill-run`.
        #[arg(long)]
        token: Option<PathBuf>,
        /// Lower the wall-clock limit of this run.
        #[arg(long = "max-seconds")]
        max_seconds: Option<u64>,
        /// Arguments returned by RUNTIME.ARGS().
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Interactive session for the pure language.
    Repl,
    /// Report what this installation has and what is missing. Read-only.
    Doctor {
        #[command(flatten)]
        format: FormatArg,
    },
    /// Show the embedded API catalog.
    Api {
        /// e.g. FILE.READ. Omit to list all ids.
        id: Option<String>,
        #[command(flatten)]
        format: FormatArg,
    },
    /// Approve a program's workspace and capabilities in the Runtime dialog.
    Approve(ApproveArgs),
    /// Manage registered Skills and their executions.
    Skill {
        #[command(subcommand)]
        command: SkillCommand,
    },
    /// Manage registered local AI providers and models.
    Ai {
        #[command(subcommand)]
        command: AiCommand,
    },
    /// Verify and install program packages.
    Package {
        #[command(subcommand)]
        command: PackageCommand,
    },
    /// Runtime slots, update and rollback.
    Runtime {
        #[command(subcommand)]
        command: RuntimeCommand,
    },
}

#[derive(Args)]
#[command(args_conflicts_with_subcommands = true)]
struct ApproveArgs {
    #[command(subcommand)]
    command: Option<ApproveCommand>,
    /// Program to approve (directory, carat.toml or .carat file).
    target: Option<PathBuf>,
}

#[derive(Subcommand)]
enum ApproveCommand {
    /// List remembered grants and trusted workspaces.
    List {
        #[command(flatten)]
        format: FormatArg,
    },
    /// Remove remembered grants.
    Revoke {
        grant_id: Option<String>,
        #[arg(long)]
        program: Option<String>,
        #[arg(long)]
        all: bool,
    },
    /// Create a single-use token for one unattended SKILL.RUN with fixed arguments.
    #[command(name = "skill-run")]
    SkillRun {
        target: PathBuf,
        #[arg(long)]
        skill: String,
        #[arg(long = "params-file")]
        params_file: PathBuf,
        #[arg(long = "expires-in")]
        expires_in: u64,
        #[arg(long)]
        out: PathBuf,
    },
}

#[derive(Subcommand)]
enum SkillCommand {
    Register { package: PathBuf },
    Unregister { skill_id: String },
    List {
        #[command(flatten)]
        format: FormatArg,
    },
    Info {
        skill_id: String,
        #[command(flatten)]
        format: FormatArg,
    },
    Status {
        execution_id: String,
        #[command(flatten)]
        format: FormatArg,
    },
    /// A human settles an `unknown` execution (--state), or allows a new attempt of
    /// the operation of a `failed`/`cancelled` execution (--allow-retry). Always asks
    /// for confirmation in a dialog. Nothing is executed.
    Resolve {
        execution_id: String,
        #[arg(long, value_parser = ["success", "failed"], required_unless_present = "allow_retry", conflicts_with = "allow_retry")]
        state: Option<String>,
        #[arg(long)]
        allow_retry: bool,
        #[arg(long)]
        note: Option<String>,
    },
}

#[derive(Subcommand)]
enum AiCommand {
    List {
        #[command(flatten)]
        format: FormatArg,
    },
    #[command(name = "register-endpoint")]
    RegisterEndpoint {
        #[arg(long)]
        id: String,
        #[arg(long)]
        url: String,
        /// Chat models served by the endpoint.
        #[arg(long)]
        model: Vec<String>,
        /// Embedding models served by the endpoint.
        #[arg(long = "embedding-model")]
        embedding_model: Vec<String>,
        /// The chat models support JSON-Schema constrained output (response_format).
        #[arg(long = "json-schema")]
        json_schema: bool,
        #[arg(long = "context-length")]
        context_length: Option<u64>,
    },
    #[command(name = "register-process")]
    RegisterProcess {
        #[arg(long)]
        id: String,
        #[arg(long)]
        exe: PathBuf,
        #[arg(long = "model-file")]
        model_file: PathBuf,
        #[arg(long)]
        model: String,
        #[arg(long)]
        embedding: bool,
        #[arg(long = "arg", allow_hyphen_values = true)]
        args: Vec<String>,
        /// The device the fixed arguments make the engine use (a statement, not measured).
        #[arg(long, default_value = "cpu", value_parser = ["cpu", "gpu", "npu"])]
        device: String,
        #[arg(long = "json-schema")]
        json_schema: bool,
        #[arg(long = "context-length")]
        context_length: Option<u64>,
    },
    Unregister { provider_id: String },
    /// Register a cloud destination that speaks the OpenAI-compatible HTTP format.
    #[command(name = "register-cloud")]
    RegisterCloud {
        #[arg(long)]
        id: String,
        /// https://<host>[:port][/path-prefix], e.g. https://api.example.com/v1
        #[arg(long)]
        url: String,
        #[arg(long)]
        model: Vec<String>,
        #[arg(long = "embedding-model")]
        embedding_model: Vec<String>,
        #[arg(long = "json-schema")]
        json_schema: bool,
        #[arg(long = "context-length")]
        context_length: Option<u64>,
        /// PEM file with the only CA certificates to trust for this destination.
        #[arg(long = "ca-file")]
        ca_file: Option<PathBuf>,
        /// Connect to this IP address instead of asking DNS.
        #[arg(long)]
        address: Option<String>,
        /// The destination needs no API key.
        #[arg(long = "no-key")]
        no_key: bool,
    },
    /// Store the API key of a cloud provider (read from standard input, never an argument).
    #[command(name = "set-key")]
    SetKey { provider_id: String },
    #[command(name = "clear-key")]
    ClearKey { provider_id: String },
    /// The encrypted disk cache of AI results (`[ai] disk_cache = true`).
    Cache {
        #[command(subcommand)]
        command: AiCacheCommand,
    },
}

#[derive(Subcommand)]
enum AiCacheCommand {
    /// Entries and bytes per program. Opens no entry.
    Status {
        #[command(flatten)]
        format: FormatArg,
    },
    /// Delete the cached results of one program, or of every program.
    Clear {
        #[arg(long, conflicts_with = "all", required_unless_present = "all")]
        program: Option<String>,
        #[arg(long)]
        all: bool,
    },
}

#[derive(Subcommand)]
enum PackageCommand {
    Verify {
        zip: PathBuf,
        #[command(flatten)]
        format: FormatArg,
    },
    Install {
        zip: PathBuf,
        #[arg(long)]
        to: PathBuf,
    },
}

#[derive(Subcommand)]
enum RuntimeCommand {
    Status {
        #[command(flatten)]
        format: FormatArg,
    },
    Update { distribution_zip: PathBuf },
    Rollback,
}

/// The carat.exe command line, with the Runtime state at its product location.
pub fn run() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            use clap::error::ErrorKind::{DisplayHelp, DisplayVersion};
            let informational = matches!(e.kind(), DisplayHelp | DisplayVersion);
            let _ = e.print();
            return ExitCode::from(if informational { EXIT_OK } else { EXIT_USAGE });
        }
    };
    // What an installed Runtime owes after an update or rollback (nothing otherwise).
    update::at_start();
    let code = match cli.command {
        Command::Check { target, format } => cmd_check(&target, format.format),
        Command::Api { id, format } => cmd_api(id.as_deref(), format.format),
        Command::Doctor { format } => cmd_doctor(format.format),
        Command::Run { target, format, headless, token, max_seconds, args } => cmd_run(&target, format.format, headless, token.as_deref(), max_seconds, args),
        Command::Repl => run::repl(),
        Command::Approve(a) => match a.command {
            None if a.target.is_none() => {
                eprintln!("usage: carat approve <target> | list | revoke | skill-run");
                EXIT_USAGE
            }
            None => cmd_approve(a.target.as_deref().expect("checked above")),
            Some(ApproveCommand::List { format }) => cmd_approve_list(format.format),
            Some(ApproveCommand::Revoke { grant_id, program, all }) => cmd_approve_revoke(grant_id.as_deref(), program.as_deref(), all),
            Some(ApproveCommand::SkillRun { .. }) => {
                // Unattended runs of destructive / external_send Skills depend on a product decision
                // that is still open: no token is issued and such Skills are refused when headless.
                eprintln!("carat approve skill-run: 破壊的・外部送信Skillの無人実行は v0.1 では対応していないため、事前承認トークンは発行しません。");
                not_implemented("approve skill-run")
            }
        },
        Command::Skill { command } => match command {
            SkillCommand::Register { package } => skillcmd::register(&package),
            SkillCommand::Unregister { skill_id } => skillcmd::unregister(&skill_id),
            SkillCommand::List { format } => skillcmd::list(format.format == Format::Json),
            SkillCommand::Info { skill_id, format } => skillcmd::info(&skill_id, format.format == Format::Json),
            SkillCommand::Status { execution_id, format } => skillcmd::status(&execution_id, format.format == Format::Json),
            SkillCommand::Resolve { execution_id, state, allow_retry: _, note } => skillcmd::resolve(&execution_id, state.as_deref(), note.as_deref()),
        },
        Command::Ai { command } => match command {
            AiCommand::List { format } => aicmd::list(format.format == Format::Json),
            AiCommand::RegisterEndpoint { id, url, model, embedding_model, json_schema, context_length } => aicmd::register_endpoint(&id, &url, &model, &embedding_model, &aicmd::ModelFlags { embedding: false, json_schema, context_length }),
            AiCommand::RegisterProcess { id, exe, model_file, model, embedding, args, device, json_schema, context_length } => aicmd::register_process(&id, &exe, &model_file, &model, &args, &device, &aicmd::ModelFlags { embedding, json_schema, context_length }),
            AiCommand::Unregister { provider_id } => aicmd::unregister(&provider_id),
            AiCommand::RegisterCloud { id, url, model, embedding_model, json_schema, context_length, ca_file, address, no_key } => {
                aicmd::register_cloud(&id, &url, &model, &embedding_model, &aicmd::ModelFlags { embedding: false, json_schema, context_length }, ca_file.as_deref(), address.as_deref(), !no_key)
            }
            AiCommand::SetKey { provider_id } => aicmd::set_key(&provider_id),
            AiCommand::ClearKey { provider_id } => aicmd::clear_key(&provider_id),
            AiCommand::Cache { command: AiCacheCommand::Status { format } } => aicmd::cache_status(format.format == Format::Json),
            AiCommand::Cache { command: AiCacheCommand::Clear { program, .. } } => aicmd::cache_clear(program.as_deref()),
        },
        Command::Package { command } => match command {
            PackageCommand::Verify { zip, format } => skillcmd::package_verify(&zip, format.format == Format::Json),
            PackageCommand::Install { .. } => not_implemented("package install"),
        },
        Command::Runtime { command } => match command {
            RuntimeCommand::Status { format } => update::status(format.format == Format::Json),
            RuntimeCommand::Update { distribution_zip } => update::update(&distribution_zip),
            RuntimeCommand::Rollback => update::rollback(),
        },
    };
    ExitCode::from(code)
}

fn not_implemented(name: &str) -> u8 {
    eprintln!("carat {name}: この版では未実装です。");
    eprintln!("carat {name}: not implemented in this build.");
    EXIT_NOT_IMPLEMENTED
}


fn cmd_check(target: &Path, format: Format) -> u8 {
    let checked = match run::resolve_target(target).and_then(|t| run::check(&t)) {
        Ok(c) => c,
        Err((code, message)) => {
            eprintln!("carat check: {message}");
            return code;
        }
    };
    let diags = checked.diagnostics;
    let errors = diags.iter().filter(|d| d.is_error()).count();
    match format {
        Format::Json => {
            let doc = json!({
                "tool": "carat", "command": "check", "language_version": "0.1",
                "ok": errors == 0, "stage": CHECK_STAGE, "diagnostics": diags,
            });
            println!("{}", serde_json::to_string_pretty(&doc).expect("serializable"));
        }
        Format::Text => {
            run::print_diagnostics_text(&diags, &mut std::io::stdout());
            println!("{errors} error(s), {} warning(s)", diags.len() - errors);
        }
    }
    if errors == 0 { EXIT_OK } else { EXIT_CHECK_FAILED }
}

/// `carat approve <target>`: check the program, then ask in the Runtime approval dialog
/// whether everything the manifest requests may be remembered.
fn cmd_approve(target: &Path) -> u8 {
    let (target, checked) = match run::resolve_target(target).and_then(|t| run::check(&t).map(|c| (t, c))) {
        Ok(x) => x,
        Err((code, message)) => {
            eprintln!("carat approve: {message}");
            return code;
        }
    };
    if target.manifest.is_none() {
        eprintln!("carat approve: carat.toml のあるプログラムを指定してください（単独スクリプトには許可できる権限がありません）/ needs a program with carat.toml");
        return EXIT_USAGE;
    }
    if checked.program.is_none() {
        run::print_diagnostics_text(&checked.diagnostics, &mut std::io::stderr());
        eprintln!("carat approve: 静的検査でエラーがあるプログラムは承認できません / a program with check errors cannot be approved");
        return if checked.manifest_invalid { EXIT_MANIFEST } else { EXIT_CHECK_FAILED };
    }
    let setup = run::GateSetup { manifest: target.manifest.clone(), manifest_path: target.manifest_path.clone(), program_hash: checked.program_hash.clone(), headless: false };
    // Dialogs run on their own thread with its own message loop, as during a run.
    let outcome = std::thread::spawn(move || setup.build().and_then(|mut gate| gate.approve_all())).join();
    match outcome {
        Ok(Ok(count)) => {
            println!("{count} 件の権限を記憶しました（確認: carat approve list、取消: carat approve revoke）");
            EXIT_OK
        }
        Ok(Err((code, message))) => {
            eprintln!("carat approve: {message}");
            code
        }
        Err(_) => {
            eprintln!("carat approve: internal error");
            EXIT_INTERNAL
        }
    }
}

fn open_grant_store() -> Result<state::GrantStore, String> {
    state::GrantStore::open(state::StateDirs::locate()?.grants_file())
}

fn cmd_approve_list(format: Format) -> u8 {
    let store = match open_grant_store() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("carat approve list: {e}");
            return EXIT_INTERNAL;
        }
    };
    match format {
        Format::Json => {
            let doc = json!({"tool": "carat", "command": "approve list", "ok": true, "grants": store.all()});
            println!("{}", serde_json::to_string_pretty(&doc).expect("serializable"));
        }
        Format::Text => {
            if store.all().is_empty() {
                println!("記憶している許可はありません / no remembered grants");
            }
            for g in store.all() {
                println!("{}  {}  {}  {}  (version {}, code {}, {})", g.id, g.program_id, g.capability, g.scope, g.program_version, &g.program_hash[..g.program_hash.len().min(12)], g.created_utc);
            }
        }
    }
    EXIT_OK
}

fn cmd_approve_revoke(grant_id: Option<&str>, program: Option<&str>, all: bool) -> u8 {
    let selectors = usize::from(grant_id.is_some()) + usize::from(program.is_some()) + usize::from(all);
    if selectors != 1 {
        eprintln!("usage: carat approve revoke <grant-id> | --program <program-id> | --all");
        return EXIT_USAGE;
    }
    let removed = open_grant_store().and_then(|mut store| store.revoke(|g| all || grant_id == Some(g.id.as_str()) || program == Some(g.program_id.as_str())));
    match removed {
        Ok(removed) if removed.is_empty() && !all => {
            eprintln!("carat approve revoke: 該当する許可がありません / no matching grant");
            EXIT_NOT_FOUND
        }
        Ok(removed) => {
            if let Ok(dirs) = state::StateDirs::locate() {
                let mut audit = state::Audit::new(dirs.audit_file(), "cli".to_string(), None);
                for g in &removed {
                    let scope_ref = audit.reference("scope", &g.scope);
                    audit.record("revoke", json!({"grant_id": g.id, "program": g.program_id, "capability": g.capability, "scope_ref": scope_ref}));
                }
            }
            println!("{} 件の許可を取り消しました / revoked", removed.len());
            EXIT_OK
        }
        Err(e) => {
            eprintln!("carat approve revoke: {e}");
            EXIT_INTERNAL
        }
    }
}

fn cmd_run(target: &Path, format: Format, headless: bool, token: Option<&Path>, max_seconds: Option<u64>, args: Vec<String>) -> u8 {
    if token.is_some() {
        eprintln!("carat run: --token は使えません。破壊的・外部送信Skillの無人実行は v0.1 では対応していません / --token is not available: unattended runs of destructive or external_send Skills are not supported in v0.1");
        return EXIT_NOT_IMPLEMENTED;
    }
    let started = std::time::Instant::now();
    let (target, checked) = match run::resolve_target(target).and_then(|t| run::check(&t).map(|c| (t, c))) {
        Ok(x) => x,
        Err((code, message)) => {
            eprintln!("carat run: {message}");
            return code;
        }
    };
    let Some(program) = checked.program else {
        let exit = if checked.manifest_invalid { EXIT_MANIFEST } else { EXIT_CHECK_FAILED };
        match format {
            Format::Json => {
                let doc = json!({"tool": "carat", "command": "run", "language_version": "0.1", "ok": false, "exit_code": exit, "stage": CHECK_STAGE, "diagnostics": checked.diagnostics});
                eprintln!("{}", serde_json::to_string_pretty(&doc).expect("serializable"));
            }
            Format::Text => {
                run::print_diagnostics_text(&checked.diagnostics, &mut std::io::stderr());
                eprintln!("carat run: 静的検査でエラーが見つかったため実行しませんでした / not executed: static check failed");
            }
        }
        return exit;
    };
    let limits = run::effective_limits(target.manifest.as_ref(), max_seconds);
    let gate = run::GateSetup { manifest: target.manifest.clone(), manifest_path: target.manifest_path.clone(), program_hash: checked.program_hash.clone(), headless };
    let report = run::execute(program, limits, args, gate);
    match format {
        Format::Json => {
            let doc = json!({
                "tool": "carat", "command": "run", "language_version": "0.1",
                "ok": report.error.is_none(), "exit_code": report.exit_code, "stage": CHECK_STAGE,
                "diagnostics": checked.diagnostics, "error": report.error,
                "stats": {"fuel_used": report.fuel_used, "peak_memory_bytes": report.peak_memory_bytes, "elapsed_ms": started.elapsed().as_millis() as u64},
            });
            eprintln!("{}", serde_json::to_string_pretty(&doc).expect("serializable"));
        }
        Format::Text => report.text.iter().for_each(|l| eprintln!("{l}")),
    }
    report.exit_code
}

fn signature(api: &Value) -> String {
    let positional: Vec<&str> = api["positional"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let required: Vec<&str> = api["request_schema"]["required"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let props = api["request_schema"]["properties"].as_object().cloned().unwrap_or_default();
    let render = |name: &str| match props.get(name).and_then(|p| p.get("default")) {
        Some(d) => format!("{name}={d}"),
        None if required.contains(&name) => name.to_string(),
        None => format!("{name}=<absent>"),
    };
    let mut parts: Vec<String> = positional.iter().map(|p| render(p)).collect();
    let keyword_only: Vec<String> = props.keys().filter(|k| !positional.contains(&k.as_str())).map(|k| render(k)).collect();
    if !keyword_only.is_empty() {
        parts.push("*".to_string());
        parts.extend(keyword_only);
    }
    format!("{}({}) -> {}", api["id"].as_str().unwrap_or("?"), parts.join(", "), api["return_type"].as_str().unwrap_or("?"))
}

fn cmd_api(id: Option<&str>, format: Format) -> u8 {
    let catalog = cc::catalog();
    match id {
        None => {
            match format {
                Format::Json => {
                    let ids: Vec<&Value> = cc::api_entries(&catalog).iter().map(|a| &a["id"]).collect();
                    println!("{}", json!({"status": catalog["status"], "count": ids.len(), "ids": ids}));
                }
                Format::Text => {
                    println!("# Carat v0.1 API catalog — {}", catalog["status"].as_str().unwrap_or("?"));
                    for api in cc::api_entries(&catalog) {
                        println!("{}", signature(api));
                    }
                }
            }
            EXIT_OK
        }
        Some(id) => match cc::find_api(&catalog, &id.to_ascii_uppercase()) {
            Some(api) => {
                match format {
                    Format::Json => println!("{}", serde_json::to_string_pretty(api).expect("serializable")),
                    Format::Text => {
                        println!("{}", signature(api));
                        println!("  {}", api["summary_ja"].as_str().unwrap_or(""));
                        println!("  capabilities: {}  effect: {}  approval: {}", api["capabilities"], api["effect"], api["approval"]);
                        println!("  {}", api["contract"].as_str().unwrap_or(""));
                        for e in api["errors"].as_array().into_iter().flatten() {
                            println!("  raises {}: {}", e["type"].as_str().unwrap_or("?"), e["when"].as_str().unwrap_or(""));
                        }
                    }
                }
                EXIT_OK
            }
            None => {
                let deferred = catalog["deferred"].as_array().is_some_and(|d| d.iter().any(|x| x.as_str().is_some_and(|s| s.eq_ignore_ascii_case(id))));
                if deferred {
                    eprintln!("carat api: {id} is deferred and not part of v0.1");
                } else {
                    eprintln!("carat api: {id} is not in the catalog");
                }
                EXIT_NOT_FOUND
            }
        },
    }
}

/// Health of the Runtime state directory and administrator policy (read-only).
fn doctor_state() -> Value {
    let dirs = match state::StateDirs::locate() {
        Ok(d) => d,
        Err(e) => return json!({"ok": false, "error": e}),
    };
    let grants = state::GrantStore::open(dirs.grants_file()).map(|s| s.all().len());
    let skills = skill::Registry::open(&skill::SkillDirs::new(&dirs)).map(|r| r.skills.len());
    let policy = state::Policy::load(&dirs.policy_file());
    json!({
        "ok": grants.is_ok() && policy.is_ok(),
        "state_directory": if dirs.state.is_dir() { "present" } else { "not created yet" },
        "remembered_grants": match &grants { Ok(n) => json!(n), Err(e) => json!({"error": e}) },
        "registered_skills": match &skills { Ok(n) => json!(n), Err(e) => json!({"error": e}) },
        "administrator_policy": match &policy {
            Ok(p) => json!({"file": p.source.label(), "managed_computer": winsys::policy_required(), "ignored_settings": match &p.source { state::PolicySource::Unprotected { ignored, .. } => json!(ignored), _ => json!([]) }, "not_protected_because": match &p.source { state::PolicySource::Unprotected { reason, .. } => json!(reason), _ => Value::Null }, "denied_capabilities": p.denied_capabilities, "allow_browsers": p.allow_browsers, "dev_mode": p.dev_mode, "require_signed_packages": p.signature.require_signature, "trusted_signers": p.signature.trusted_signers.keys().collect::<Vec<_>>()}),
            Err(e) => json!({"error": e}),
        },
        "interactive_desktop": carat_winui::interactive_desktop_available(),
    })
}

/// Crash recovery and validation state of what the Runtime starts (read-only; hashes
/// the registered engine and model files to say whether they are still the registered ones).
fn doctor_services() -> Value {
    let dirs = match state::StateDirs::locate() {
        Ok(d) => d,
        Err(e) => return json!({"error": e}),
    };
    let stored = match recovery::Store::new(&dirs).all() {
        Ok(all) => all,
        Err(e) => return json!({"error": e}),
    };
    let providers = ai::Registry::open(&dirs).map(|r| r.providers).unwrap_or_default();
    let mut keys: Vec<String> = stored.keys().cloned().collect();
    for p in providers.iter().filter(|p| p.kind == "managed_process") {
        let key = recovery::ai_key(&p.id);
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys.sort();
    let now = recovery::now_unix();
    let mut services = serde_json::Map::new();
    for key in keys {
        let s = stored.get(&key).cloned().unwrap_or_default();
        let mut v = json!({"circuit": if s.is_open() { "open" } else { "closed" }, "consecutive_crashes": s.consecutive_crashes, "crash_limit": recovery::CRASH_LIMIT, "last_reason": s.last_reason, "health_checks_failed": s.health_checks_failed});
        if s.is_open() {
            v["health_check_possible_in_s"] = match recovery::admission(&s, now) {
                recovery::Admission::Refused { retry_after_s } => json!(retry_after_s),
                _ => json!(0),
            };
        }
        if let Some(id) = key.strip_prefix("ai:") {
            match providers.iter().find(|p| p.id == id && p.kind == "managed_process") {
                Some(p) => {
                    v["validation"] = match recovery::validation_needed(s.validation.as_ref(), &recovery::fingerprint(p)) {
                        None => json!("valid for the present registration, engine, model, engine files and display drivers on this computer"),
                        Some(why) => json!(format!("required before use: {why}")),
                    };
                    v["files"] = json!(ai::registered_files_state(p));
                }
                None => v["registration"] = json!("not registered as a managed provider"),
            }
        }
        services.insert(key, v);
    }
    json!({"crash_limit": recovery::CRASH_LIMIT, "health_check_wait_s": recovery::COOL_DOWN, "services": services})
}

fn cmd_doctor(format: Format) -> u8 {
    let catalog = cc::catalog();
    let cli = cc::cli_contract();
    const IMPLEMENTED: &[&str] = &[
        "check", "run", "repl", "api", "doctor", "approve", "approve list", "approve revoke", "skill register", "skill unregister", "skill list", "skill info", "skill status",
        "skill resolve", "ai list", "ai register-endpoint", "ai register-process", "ai unregister", "ai register-cloud", "ai set-key", "ai clear-key", "ai cache status",
        "ai cache clear", "package verify", "runtime status", "runtime update", "runtime rollback",
    ];
    let implemented: Vec<String> = IMPLEMENTED.iter().map(|n| if *n == "run" { "run (FILE/DIR/UI/WINDOW/RUNTIME/SKILL/AI and checkpoints behind the permission gate; --token is not available in v0.1)".to_string() } else { n.to_string() }).collect();
    let pending: Vec<String> = cc::cli_command_names(&cli).into_iter().filter(|n| !IMPLEMENTED.contains(&n.as_str())).collect();
    let report = json!({
        "tool": "carat", "command": "doctor",
        "runtime_version": runtime_version(),
        "state_format": update::STATE_FORMAT,
        "reads_state_formats": update::READS_STATE_FORMATS,
        "language_version": "0.1",
        "build": "v0.1 development preview",
        "os": std::env::consts::OS, "arch": std::env::consts::ARCH,
        "contract_status": catalog["status"],
        "catalog_api_count": cc::api_entries(&catalog).len(),
        "implemented_commands": implemented,
        "not_implemented_commands": pending,
        "runtime": "PARTIAL: language core, permission gate, state directory, FILE/DIR/UI/WINDOW/RUNTIME/SKILL/AI APIs, Skill registry and execution records, package verification, knowledge bases, checkpoints. Runtime update and rollback (in an installation). NOT_IMPLEMENTED: package install, pre-approval tokens for unattended runs of destructive or external_send Skills",
        "state": doctor_state(),
        "services": doctor_services(),
        "providers": "NOT_PROBED: nothing is started or contacted here; registered providers are listed by `carat ai list`",
    });
    match format {
        Format::Json => println!("{}", serde_json::to_string_pretty(&report).expect("serializable")),
        Format::Text => {
            for (k, v) in report.as_object().expect("object") {
                match v {
                    Value::String(s) => println!("{k}: {s}"),
                    other => println!("{k}: {other}"),
                }
            }
        }
    }
    EXIT_OK
}

/// Leaf command paths of the clap tree, e.g. "approve list". A command that both
/// takes its own arguments and has subcommands (approve) is listed itself too.
#[cfg(test)]
fn clap_command_names() -> Vec<String> {
    use clap::CommandFactory;
    fn walk(cmd: &clap::Command, prefix: &str, out: &mut Vec<String>) {
        for sub in cmd.get_subcommands().filter(|s| s.get_name() != "help") {
            let path = if prefix.is_empty() { sub.get_name().to_string() } else { format!("{prefix} {}", sub.get_name()) };
            let has_children = sub.get_subcommands().any(|s| s.get_name() != "help");
            if !has_children || sub.get_positionals().next().is_some() {
                out.push(path.clone());
            }
            walk(sub, &path, out);
        }
    }
    let mut out = Vec::new();
    walk(&Cli::command(), "", &mut out);
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;
    use super::*;

    #[test]
    fn clap_tree_is_well_formed() {
        Cli::command().debug_assert();
    }

    #[test]
    fn command_tree_matches_cli_contract() {
        let mut contract = cc::cli_command_names(&cc::cli_contract());
        contract.sort();
        assert_eq!(clap_command_names(), contract, "api/cli.json and the clap command tree must list the same commands");
    }

    #[test]
    fn no_command_has_a_non_interactive_approval_flag() {
        // There must be no flag that could stand in for the approval dialog.
        fn walk(cmd: &clap::Command, out: &mut Vec<String>) {
            for arg in cmd.get_arguments() {
                if let Some(long) = arg.get_long() {
                    out.push(format!("{} --{long}", cmd.get_name()));
                }
            }
            cmd.get_subcommands().for_each(|s| walk(s, out));
        }
        let mut flags = Vec::new();
        walk(&Cli::command(), &mut flags);
        for flag in &flags {
            let name = flag.split("--").nth(1).unwrap();
            for banned in ["yes", "assume-yes", "force", "auto-approve", "no-prompt", "non-interactive", "accept", "trust"] {
                assert_ne!(name, banned, "forbidden approval-bypass flag: {flag}");
            }
        }
        assert!(flags.iter().any(|f| f.ends_with("--headless")));
    }

    #[test]
    fn signature_marks_keyword_only_parameters() {
        let catalog = cc::catalog();
        let sig = signature(cc::find_api(&catalog, "FILE.WRITE").unwrap());
        assert_eq!(sig, "FILE.WRITE(path, content, *, encoding=\"utf-8\", newline=\"lf\", overwrite=true) -> None");
        let sig = signature(cc::find_api(&catalog, "RUNTIME.CHECKPOINT_LOAD").unwrap());
        assert_eq!(sig, "RUNTIME.CHECKPOINT_LOAD(key, *, version, default=<absent>) -> dict | None");
    }
}
