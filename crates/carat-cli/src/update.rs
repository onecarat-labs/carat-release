//! `carat runtime status | update | rollback`.
//!
//! An installed Carat is a fixed bootstrap and two Runtime slots (the layout and the
//! two small files that say which slot is active are defined in `carat_bootstrap`).
//! This module is the Runtime side:
//!
//! * `update` verifies a Runtime distribution ZIP with the package verifier (archive
//!   safety, declared content hash, signature policy), checks that the new Runtime can
//!   read the state this one writes, asks the user in the Runtime approval dialog, writes
//!   the inactive slot, switches the selection through the journal and starts the new
//!   Runtime once to see that it works (the start-up probe: its own `doctor`). If the
//!   probe fails the selection is written back. If this process disappears in the middle
//!   (a crash, a power cut) the bootstrap writes it back at the next start.
//! * `rollback` switches to the previous slot the same way, after checking that its
//!   files are still the ones that were installed and that it can read today's state.
//!
//! What an update never does: touch the bootstrap, touch anything outside the `runtime`
//! directory of the installation, download anything, or change the Runtime state
//! (approvals, revocations, Skill registrations and execution records stay where they
//! are, for the new Runtime and for the old one after a rollback).
//!
//! Remembered approvals are not carried over blindly: the first time a Runtime of
//! another version starts, it checks every remembered approval and drops the ones it
//! does not understand (`version_seen`). Whether an approval still fits the program is
//! checked at every use, as always.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use carat_bootstrap::{Journal, Lock, Selection, state as st};
use carat_pkg::{Package, SignatureStatus};
use carat_winui::{ApprovalChoice, ApprovalItem, ApprovalRequest, ProgramLabel};
use serde_json::{Value as Json, json};

use crate::run::{EXIT_DENIED, EXIT_INTERNAL, EXIT_OK, EXIT_USAGE};
use crate::skillcmd::{EXIT_NOT_FOUND, EXIT_VERIFY};
use crate::state::{Audit, Policy, StateDirs};

/// The format of the Runtime state this build writes, and the formats it can read. A
/// Runtime is installed only if it can read what the active one writes, and rolled back
/// to only if it can read what the active one writes.
pub const STATE_FORMAT: u64 = 1;
pub const READS_STATE_FORMATS: &[u64] = &[1];

const SLOT_RECORD_FILE: &str = "runtime.json";
const VERSION_SEEN_FILE: &str = "runtime-version.json";
const PROBE_TIMEOUT: Duration = Duration::from_secs(60);
const DIALOG_TIMEOUT: Duration = Duration::from_secs(300);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// The only files a Runtime distribution may contain besides `carat-package.json`.
const DISTRIBUTION_FILES: &[&str] = &[carat_pkg::RUNTIME_MANIFEST_FILE, carat_bootstrap::RUNTIME_EXE];

/// The installation this Runtime was started from, when it is one.
pub struct Install {
    pub root: PathBuf,
    /// `<root>\runtime`.
    pub dir: PathBuf,
    /// The slot this process runs from.
    pub slot: String,
}

impl Install {
    /// `None`: this executable is not in a slot of an installation (a development
    /// build, a copy somewhere else). Found from the location of the executable alone;
    /// no argument, environment variable or setting names an installation.
    pub fn locate() -> Option<Install> {
        let exe = std::env::current_exe().ok()?;
        Install::of(&exe)
    }

    fn of(exe: &Path) -> Option<Install> {
        let same = |a: &std::ffi::OsStr, b: &str| a.to_str().is_some_and(|a| a.eq_ignore_ascii_case(b));
        if !same(exe.file_name()?, carat_bootstrap::RUNTIME_EXE) {
            return None;
        }
        let slot_dir = exe.parent()?;
        let slot = slot_dir.file_name()?.to_str()?.to_ascii_lowercase();
        let dir = slot_dir.parent()?;
        if !carat_bootstrap::is_slot(&slot) || !same(dir.file_name()?, carat_bootstrap::RUNTIME_DIR) {
            return None;
        }
        let root = dir.parent()?;
        if !root.join(carat_bootstrap::BOOTSTRAP_EXE).is_file() || !dir.join(carat_bootstrap::SELECTION_FILE).is_file() {
            return None;
        }
        Some(Install { root: root.to_path_buf(), dir: dir.to_path_buf(), slot })
    }
}

// ---- What is in a slot ----------------------------------------------------------------

/// `runtime.json` of a slot: what was installed there. Written by `update` (and by the
/// packaging of the first installation); checked again before a rollback.
#[derive(Debug, Clone, PartialEq)]
pub struct SlotRecord {
    pub version: String,
    pub state_format: u64,
    pub reads_state_formats: Vec<u64>,
    pub content_sha256: String,
    pub signer: Option<String>,
    pub installed_unix: u64,
    pub operation_id: String,
    /// (path, SHA-256, size) of every file of the slot except `runtime.json`.
    pub files: Vec<(String, String, u64)>,
}

impl SlotRecord {
    fn to_json(&self) -> Json {
        json!({
            "format": 1, "version": self.version, "state_format": self.state_format, "reads_state_formats": self.reads_state_formats,
            "content_sha256": self.content_sha256, "signer": self.signer, "installed_unix": self.installed_unix, "operation_id": self.operation_id,
            "files": self.files.iter().map(|(path, sha256, size)| json!({"path": path, "sha256": sha256, "size": size})).collect::<Vec<_>>(),
        })
    }

    fn from_json(doc: &Json) -> Result<SlotRecord, String> {
        if doc["format"] != json!(1) {
            return Err("unsupported format".to_string());
        }
        let text = |key: &str| doc[key].as_str().map(str::to_string).ok_or_else(|| format!("{key} must be text"));
        let mut files = Vec::new();
        for f in doc["files"].as_array().ok_or("files must be a list")? {
            let path = f["path"].as_str().filter(|p| !p.is_empty() && !p.contains(['/', '\\', ':']) && *p != SLOT_RECORD_FILE).ok_or("a file entry has no plain file name")?;
            files.push((path.to_string(), f["sha256"].as_str().ok_or("a file entry has no sha256")?.to_string(), f["size"].as_u64().ok_or("a file entry has no size")?));
        }
        Ok(SlotRecord {
            version: text("version")?,
            state_format: doc["state_format"].as_u64().ok_or("state_format must be a whole number")?,
            reads_state_formats: doc["reads_state_formats"].as_array().ok_or("reads_state_formats must be a list")?.iter().map(|n| n.as_u64().ok_or("reads_state_formats must hold whole numbers")).collect::<Result<_, _>>()?,
            content_sha256: text("content_sha256")?,
            signer: doc["signer"].as_str().map(str::to_string),
            installed_unix: doc["installed_unix"].as_u64().unwrap_or(0),
            operation_id: doc["operation_id"].as_str().unwrap_or("").to_string(),
            files,
        })
    }

    fn read(slot_dir: &Path) -> Result<SlotRecord, String> {
        let file = slot_dir.join(SLOT_RECORD_FILE);
        let bytes = std::fs::read(&file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
        let doc: Json = serde_json::from_slice(&bytes).map_err(|e| format!("{} is damaged: {e}", file.display()))?;
        SlotRecord::from_json(&doc).map_err(|e| format!("{} is damaged: {e}", file.display()))
    }
}

/// The record of a slot, after checking that the slot holds exactly the recorded files
/// with the recorded content.
fn verify_slot(slot_dir: &Path) -> Result<SlotRecord, String> {
    let record = SlotRecord::read(slot_dir)?;
    let mut present: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(slot_dir).map_err(|e| format!("cannot list {}: {e}", slot_dir.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().to_string();
        let meta = std::fs::symlink_metadata(entry.path()).map_err(|e| e.to_string())?;
        if !meta.is_file() || meta.file_type().is_symlink() {
            return Err(format!("{} holds something that is not a plain file: {name}", slot_dir.display()));
        }
        if name != SLOT_RECORD_FILE {
            present.push(name);
        }
    }
    present.sort();
    let mut recorded: Vec<String> = record.files.iter().map(|(p, _, _)| p.clone()).collect();
    recorded.sort();
    if present != recorded {
        return Err(format!("{} does not hold exactly the installed files (found {present:?}, installed {recorded:?})", slot_dir.display()));
    }
    for (path, sha256, size) in &record.files {
        let bytes = std::fs::read(slot_dir.join(path)).map_err(|e| format!("cannot read {path}: {e}"))?;
        if bytes.len() as u64 != *size || carat_pkg::sha256_hex(&bytes) != *sha256 {
            return Err(format!("{} was changed after it was installed", slot_dir.join(path).display()));
        }
    }
    Ok(record)
}

// ---- The distribution -----------------------------------------------------------------

/// What `carat-runtime.toml` of a distribution declares.
#[derive(Debug, Clone, PartialEq)]
struct Declared {
    version: String,
    state_format: u64,
    reads_state_formats: Vec<u64>,
}

fn refuse(code: &'static str, message: impl Into<String>) -> carat_pkg::PkgError {
    carat_pkg::PkgError::new(code, message)
}

/// The declarations of a verified package that is a Runtime distribution for this
/// platform and holds nothing but the Runtime.
fn declared(pkg: &Package) -> Result<Declared, carat_pkg::PkgError> {
    if pkg.kind != carat_pkg::Kind::Runtime {
        return Err(refuse("E_UPDATE_NOT_RUNTIME", format!("this is a {} package, not a Runtime distribution", pkg.kind.name())));
    }
    let m = pkg.manifest.as_object().ok_or_else(|| refuse("E_UPDATE_MANIFEST", "carat-runtime.toml must be a table"))?;
    if m.keys().any(|k| !["format", "kind", "version", "platform", "state_format", "reads_state_formats"].contains(&k.as_str())) {
        return Err(refuse("E_UPDATE_MANIFEST", "carat-runtime.toml has a key this Runtime does not know"));
    }
    if m.get("format") != Some(&json!(1)) || m.get("kind") != Some(&json!("runtime")) {
        return Err(refuse("E_UPDATE_MANIFEST", "carat-runtime.toml must have format = 1 and kind = \"runtime\""));
    }
    if m.get("platform") != Some(&json!("windows-x64")) {
        return Err(refuse("E_UPDATE_MANIFEST", "carat-runtime.toml: platform must be \"windows-x64\""));
    }
    let version_ok = |v: &&str| !v.is_empty() && v.len() <= 64 && v.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'));
    let version = m.get("version").and_then(Json::as_str).filter(version_ok).ok_or_else(|| refuse("E_UPDATE_MANIFEST", "carat-runtime.toml: version must be 1-64 characters of letters, digits, '.', '-' and '+'"))?;
    let state_format = m.get("state_format").and_then(Json::as_u64).ok_or_else(|| refuse("E_UPDATE_MANIFEST", "carat-runtime.toml: state_format must be a whole number"))?;
    let reads: Option<Vec<u64>> = m.get("reads_state_formats").and_then(Json::as_array).map(|a| a.iter().filter_map(Json::as_u64).collect());
    let reads = reads.filter(|r| !r.is_empty() && r.len() == m["reads_state_formats"].as_array().map_or(0, Vec::len) && r.contains(&state_format)).ok_or_else(|| refuse("E_UPDATE_MANIFEST", "carat-runtime.toml: reads_state_formats must be a list of whole numbers that contains state_format"))?;
    for f in &pkg.files {
        if f.path != carat_pkg::PACKAGE_INFO_FILE && !DISTRIBUTION_FILES.contains(&f.path.as_str()) {
            return Err(refuse("E_UPDATE_CONTENT", format!("a Runtime distribution may hold only {DISTRIBUTION_FILES:?}; found `{}`", f.path)));
        }
    }
    if pkg.file(carat_bootstrap::RUNTIME_EXE).is_none_or(|f| !f.data.starts_with(b"MZ")) {
        return Err(refuse("E_UPDATE_CONTENT", "the distribution has no Runtime executable (carat.exe)"));
    }
    Ok(Declared { version: version.to_string(), state_format, reads_state_formats: reads })
}

/// For `carat package verify`: the same rules `carat runtime update` applies to the
/// content of a distribution (not the comparison with this installation).
pub fn check_distribution(pkg: &Package) -> Result<(), carat_pkg::PkgError> {
    declared(pkg).map(|_| ())
}

/// Whether the Runtime in the distribution can take over the state this Runtime writes.
fn compatible(new: &Declared) -> Result<(), carat_pkg::PkgError> {
    if !new.reads_state_formats.contains(&STATE_FORMAT) {
        return Err(refuse("E_UPDATE_STATE_FORMAT", format!("the new Runtime reads state formats {:?}; this computer's Runtime state has format {STATE_FORMAT}", new.reads_state_formats)));
    }
    Ok(())
}

/// For the packaging of a distribution (the development tool `carat-dist`; no command of
/// `carat.exe` reaches this): puts a first installation into the new or empty directory
/// `root` — the bootstrap as `carat.exe`, the Runtime of the distribution `zip` in slot
/// `a`, written and recorded by the same code an update uses, and the selection naming
/// it. Returns the version and the content hash of what was installed.
pub fn first_installation(root: &Path, bootstrap: &Path, zip: &Path) -> Result<(String, String), String> {
    let pkg = carat_pkg::verify_zip_file(zip, &carat_pkg::Limits::default()).map_err(|e| e.to_string())?;
    let declared = declared(&pkg).map_err(|e| e.to_string())?;
    compatible(&declared).map_err(|e| e.to_string())?;
    match std::fs::read_dir(root) {
        Ok(mut entries) => {
            if entries.next().is_some() {
                return Err(format!("{} is not empty", root.display()));
            }
        }
        Err(_) => std::fs::create_dir(root).map_err(|e| format!("cannot create {}: {e}", root.display()))?,
    }
    let dir = root.join(carat_bootstrap::RUNTIME_DIR);
    std::fs::create_dir(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let slot = carat_bootstrap::SLOTS[0];
    let record = stage(&dir, slot, &pkg, &declared, None, "install").map_err(|(code, e)| format!("[{code}] {e}"))?;
    Selection { active: slot.to_string(), previous: None, generation: 1 }.write(&dir)?;
    let target = root.join(carat_bootstrap::BOOTSTRAP_EXE);
    std::fs::copy(bootstrap, &target).map_err(|e| format!("cannot copy {} to {}: {e}", bootstrap.display(), target.display()))?;
    Ok((record.version, record.content_sha256))
}

// ---- Shared pieces --------------------------------------------------------------------

struct Env {
    dirs: StateDirs,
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
    Ok(Env { dirs, policy })
}

fn audit_of(dirs: &StateDirs) -> Audit {
    Audit::new(dirs.audit_file(), "cli".to_string(), None)
}

fn ask(request: ApprovalRequest) -> ApprovalChoice {
    if !carat_winui::interactive_desktop_available() {
        return ApprovalChoice::Dismissed;
    }
    std::thread::spawn(move || carat_winui::approval(&request)).join().unwrap_or(ApprovalChoice::Dismissed)
}

/// True when version `new` comes strictly before `current` (major.minor.patch, then
/// pre-release identifiers as in Semantic Versioning; build metadata after `+` is ignored).
/// A version that cannot be read is never called older.
fn is_older(new: &str, current: &str) -> bool {
    fn parse(v: &str) -> Option<([u64; 3], Vec<String>)> {
        let v = v.split('+').next()?;
        let (core, pre) = match v.split_once('-') {
            Some((c, p)) => (c, p.split('.').map(str::to_string).collect()),
            None => (v, Vec::new()),
        };
        let mut n = core.split('.').map(|p| p.parse::<u64>().ok());
        let out = [n.next()??, n.next()??, n.next()??];
        if n.next().is_some() {
            return None;
        }
        Some((out, pre))
    }
    fn pre_cmp(a: &[String], b: &[String]) -> std::cmp::Ordering {
        use std::cmp::Ordering::*;
        match (a.is_empty(), b.is_empty()) {
            (true, true) => return Equal,
            (true, false) => return Greater,
            (false, true) => return Less,
            _ => {}
        }
        for (x, y) in a.iter().zip(b) {
            let o = match (x.parse::<u64>(), y.parse::<u64>()) {
                (Ok(p), Ok(q)) => p.cmp(&q),
                (Ok(_), Err(_)) => Less,
                (Err(_), Ok(_)) => Greater,
                _ => x.cmp(y),
            };
            if o != Equal {
                return o;
            }
        }
        a.len().cmp(&b.len())
    }
    match (parse(new), parse(current)) {
        (Some((a, ap)), Some((b, bp))) => a.cmp(&b).then_with(|| pre_cmp(&ap, &bp)) == std::cmp::Ordering::Less,
        _ => false,
    }
}

fn short(hash: &str) -> &str {
    &hash[..hash.len().min(16)]
}

/// One operation in progress: the lock, the journal and the audit steps.
struct Operation<'a> {
    dir: &'a Path,
    journal: Journal,
    audit: Audit,
    _lock: Lock,
}

impl Operation<'_> {
    /// An audit step that must be in the log before the operation goes on.
    fn step(&mut self, stage: &str, result: &str, reason: Option<&str>) -> Result<(), String> {
        let j = &self.journal;
        self.audit.runtime_update(&j.operation_id, &j.from_version, &j.to_version, stage, result, reason)
    }

    /// An audit step about something that has already happened: reported, not fatal.
    fn note(&mut self, stage: &str, result: &str, reason: Option<&str>) {
        if let Err(e) = self.step(stage, result, reason) {
            eprintln!("carat runtime: 監査ログに書き込めません / cannot write the audit log: {e}");
        }
    }

    fn set(&mut self, state: &str) -> Result<(), String> {
        self.journal.state = state.to_string();
        self.journal.write(self.dir)
    }

    /// Write the selection of before the operation back and close the journal.
    fn undo(&mut self, reason: &str) -> Result<(), String> {
        let mut back = self.journal.recover_to.clone();
        back.generation = Selection::read(self.dir).map(|s| s.generation).unwrap_or(back.generation).max(back.generation) + 1;
        back.write(self.dir)?;
        self.journal.reason_code = Some(reason.to_string());
        self.set(st::ROLLED_BACK)
    }
}

/// Start the Runtime of a slot once and see that it is the expected one and can work
/// with the state of this computer: its `doctor` must end with code 0 within the time
/// limit, report the expected version and state format, and find the state readable.
/// Started directly, not through the bootstrap. `doctor` changes nothing.
fn probe(exe: &Path, version: &str, state_format: u64) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    let mut child = Command::new(exe)
        .args(["doctor", "--format", "json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("it could not be started: {e}"))?;
    let mut stdout = child.stdout.take().expect("piped");
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.by_ref().take(4 << 20).read_to_end(&mut out);
        out
    });
    let end = Instant::now() + PROBE_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= end => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("it did not finish its self-check within {} s", PROBE_TIMEOUT.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(format!("waiting for it failed: {e}")),
        }
    };
    let out = reader.join().unwrap_or_default();
    if status.code() != Some(0) {
        return Err(format!("its self-check ended with exit code {:?}", status.code()));
    }
    let report: Json = serde_json::from_slice(&out).map_err(|_| "its self-check did not print a report".to_string())?;
    if report["runtime_version"] != json!(version) {
        return Err(format!("it reports version {} instead of {version}", report["runtime_version"]));
    }
    if report["state_format"] != json!(state_format) {
        return Err(format!("it reports state format {} instead of {state_format}", report["state_format"]));
    }
    if report["state"]["ok"] != json!(true) {
        return Err("it cannot read the Runtime state of this computer".to_string());
    }
    Ok(())
}

/// Remove what an earlier operation left beside the slots (`a.new-…`, `b.old-…`).
fn sweep(dir: &Path) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if carat_bootstrap::SLOTS.iter().any(|s| name.starts_with(&format!("{s}.new-")) || name.starts_with(&format!("{s}.old-"))) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Write the files of the distribution as slot `slot`, replacing what was there. The
/// slot directory appears under its name only when it is complete.
fn stage(dir: &Path, slot: &str, pkg: &Package, declared: &Declared, signer: Option<&str>, operation_id: &str) -> Result<SlotRecord, (&'static str, String)> {
    use std::io::Write;
    let target = dir.join(slot);
    let io = |what: &str, e: std::io::Error| ("E_UPDATE_IO", format!("{what}: {e}"));
    if target.exists() {
        // Fails while any process still runs from that slot or has one of its files open.
        let old = dir.join(format!("{slot}.old-{operation_id}"));
        std::fs::rename(&target, &old).map_err(|e| ("E_UPDATE_SLOT_BUSY", format!("slot {slot} is in use (a Carat started before the last switch may still be running): {e}")))?;
        std::fs::remove_dir_all(&old).map_err(|e| io("cannot remove the old content of the slot", e))?;
    }
    let new = dir.join(format!("{slot}.new-{operation_id}"));
    std::fs::create_dir(&new).map_err(|e| io("cannot create the slot", e))?;
    let mut files = Vec::new();
    for f in pkg.files.iter().filter(|f| DISTRIBUTION_FILES.contains(&f.path.as_str())) {
        let mut file = std::fs::File::create(new.join(&f.path)).map_err(|e| io("cannot write into the slot", e))?;
        file.write_all(&f.data).and_then(|_| file.sync_all()).map_err(|e| io("cannot write into the slot", e))?;
        files.push((f.path.clone(), carat_pkg::sha256_hex(&f.data), f.data.len() as u64));
    }
    let record = SlotRecord {
        version: declared.version.clone(),
        state_format: declared.state_format,
        reads_state_formats: declared.reads_state_formats.clone(),
        content_sha256: pkg.content_sha256.clone(),
        signer: signer.map(str::to_string),
        installed_unix: carat_bootstrap::unix_now(),
        operation_id: operation_id.to_string(),
        files,
    };
    let mut bytes = serde_json::to_vec_pretty(&record.to_json()).expect("serializable");
    bytes.push(b'\n');
    carat_bootstrap::write_atomic(&new.join(SLOT_RECORD_FILE), &bytes).map_err(|e| ("E_UPDATE_IO", e))?;
    std::fs::rename(&new, &target).map_err(|e| io("cannot put the slot in place", e))?;
    // What is on the disk now, not what was meant to be written.
    let on_disk = verify_slot(&target).map_err(|e| ("E_UPDATE_IO", e))?;
    if on_disk != record {
        return Err(("E_UPDATE_IO", "the slot does not hold what was written".to_string()));
    }
    Ok(record)
}

fn not_installed(command: &str) {
    eprintln!("carat {command}: このRuntimeは導入された構成（carat.exe と runtime フォルダー）から起動されていません。更新と切り戻しは導入済みのCaratでだけ使えます / this Runtime was not started from an installation; update and rollback apply to an installed Carat only");
}

/// The active installation, the lock and the selection, for a command that changes
/// something. Refuses when this process is not the active Runtime.
fn begin(command: &str, install: &Install) -> Result<(Lock, Selection), u8> {
    let internal = |e: String| {
        eprintln!("carat {command}: {e}");
        EXIT_INTERNAL
    };
    let Some(lock) = carat_bootstrap::try_lock(&install.dir).map_err(internal)? else {
        eprintln!("carat {command}: 別の更新または切り戻しが実行中です / another update or rollback is in progress");
        return Err(EXIT_INTERNAL);
    };
    if let Some(j) = Journal::read(&install.dir).map_err(internal)? {
        if j.unfinished() {
            eprintln!("carat {command}: 前回の操作（{}）が終わっていません。carat をもう一度起動して後始末を済ませてから実行してください / the last operation is not closed; start carat once more so that it is cleaned up, then try again", j.operation_id);
            return Err(EXIT_INTERNAL);
        }
    }
    let selection = Selection::read(&install.dir).map_err(internal)?;
    if selection.active != install.slot {
        eprintln!("carat {command}: このプロセスは現在有効なRuntimeではありません（有効: {}、このプロセス: {}）。carat を起動し直してください / this process is not the active Runtime; start carat again", selection.active, install.slot);
        return Err(EXIT_INTERNAL);
    }
    Ok((lock, selection))
}

// ---- carat runtime update -------------------------------------------------------------

pub fn update(zip: &Path) -> u8 {
    const CMD: &str = "runtime update";
    let Some(install) = Install::locate() else {
        not_installed(CMD);
        return EXIT_USAGE;
    };
    if !zip.is_file() {
        eprintln!("carat {CMD}: {} が見つかりません / not found", zip.display());
        return EXIT_USAGE;
    }
    let env = match env(CMD) {
        Ok(e) => e,
        Err(code) => return code,
    };
    let (lock, selection) = match begin(CMD, &install) {
        Ok(x) => x,
        Err(code) => return code,
    };
    let from_version = crate::runtime_version();
    let operation_id = format!("u-{}", crate::winsys::random_hex(8));
    let mut audit = audit_of(&env.dirs);

    // 1. Verify. Nothing of the distribution is written or started for this.
    let verified = carat_pkg::verify_zip_file(zip, &carat_pkg::Limits::default()).and_then(|pkg| {
        let declared = declared(&pkg)?;
        let status = carat_pkg::check_signature(&pkg, &env.policy.signature)?;
        compatible(&declared)?;
        let active = SlotRecord::read(&install.dir.join(&install.slot)).ok();
        if active.is_some_and(|a| a.content_sha256 == pkg.content_sha256) {
            return Err(refuse("E_UPDATE_SAME", "this distribution is the Runtime that is already active"));
        }
        Ok((pkg, declared, status))
    });
    let (pkg, declared, status) = match verified {
        Ok(x) => x,
        Err(e) => {
            eprintln!("carat {CMD}: 検証に失敗したため更新しません。何も変更していません / verification failed, nothing was changed: {e}");
            if let Err(why) = audit.runtime_update(&operation_id, &from_version, "unknown", "download_verified", "failed", Some(e.code)) {
                eprintln!("carat {CMD}: 監査ログに書き込めません / cannot write the audit log: {why}");
            }
            return EXIT_VERIFY;
        }
    };
    let signer = match &status {
        SignatureStatus::Verified { signer } => Some(signer.clone()),
        SignatureStatus::Unsigned => None,
    };
    let to_slot = carat_bootstrap::other_slot(&install.slot).to_string();

    // 2. Ask. Only the Runtime approval dialog can allow an update.
    let mut request = ApprovalRequest {
        program: ProgramLabel { id: "Carat Runtime".to_string(), version: declared.version.clone(), publisher: signer.as_ref().map(|s| format!("{s}（署名を確認済み）")) },
        program_hash: short(&pkg.content_sha256).to_string(),
        summary: "Carat Runtime本体を別の版に切り替えます。新しい版は空いているスロットに入り、起動確認に失敗した場合と切替の途中で中断した場合は、今の版に戻ります。承認、取り消し、Skillの登録と実行記録は変更しません。".to_string(),
        operation: Some(format!("carat runtime update {}", zip.display())),
        items: vec![
            ApprovalItem { capability: "現在の版".into(), description: from_version.clone(), scope: format!("スロット {}", install.slot) },
            ApprovalItem { capability: "新しい版".into(), description: declared.version.clone(), scope: format!("スロット {to_slot}（今の内容は置き換えます）") },
            ApprovalItem {
                capability: "署名と発行元".into(),
                description: match &signer {
                    Some(s) => format!("署名を確認: {s}"),
                    None => "署名なし".into(),
                },
                scope: if signer.is_some() { "管理者設定が信頼する署名者".into() } else { "発行元は確認できません".into() },
            },
            ApprovalItem { capability: "配布物".into(), description: "ZIP".into(), scope: format!("内容ハッシュ {}…", short(&pkg.content_sha256)) },
            ApprovalItem { capability: "状態の形式".into(), description: format!("新しい版が書く形式 {}", declared.state_format), scope: format!("読める形式 {:?} / このPCの形式 {STATE_FORMAT}", declared.reads_state_formats) },
        ],
        allow_once: true,
        allow_session: false,
        allow_remember: false,
        remember_label: None,
        timeout: DIALOG_TIMEOUT,
    };
    // Going back to an older version is allowed, but never silently.
    if is_older(&declared.version, &from_version) {
        eprintln!("carat {CMD}: 注意: 新しく入れる版 {} は、現在の版 {from_version} より古い版です / warning: {} is older than the active version {from_version}", declared.version, declared.version);
        request.summary = format!("【注意】これから入れる版（{}）は、現在の版（{from_version}）より古い版です。古い版には、後の版で直した不具合が残っていることがあります。\n{}", declared.version, request.summary);
        request.items.insert(0, ApprovalItem { capability: "注意".into(), description: "現在の版より古い版に切り替えます".into(), scope: format!("{from_version} → {}", declared.version) });
    }
    let choice = ask(request);
    if choice != ApprovalChoice::Once {
        eprintln!("carat {CMD}: 更新は許可されませんでした。何も変更していません / the update was not approved; nothing was changed");
        if let Err(why) = audit.runtime_update(&operation_id, &from_version, &declared.version, "download_verified", "failed", Some("E_UPDATE_DENIED")) {
            eprintln!("carat {CMD}: 監査ログに書き込めません / cannot write the audit log: {why}");
        }
        return EXIT_DENIED;
    }

    // 3. From here on every step is in the journal before it is taken.
    let now = carat_bootstrap::unix_now();
    let mut op = Operation {
        dir: &install.dir,
        journal: Journal {
            operation_id: operation_id.clone(),
            kind: "update".to_string(),
            from_slot: install.slot.clone(),
            from_version: from_version.clone(),
            to_slot: to_slot.clone(),
            to_version: declared.version.clone(),
            state: st::STAGING.to_string(),
            // The slot being replaced stops being a rollback target the moment it is touched.
            recover_to: Selection { active: install.slot.clone(), previous: None, generation: selection.generation },
            started_unix: now,
            updated_unix: now,
            reason_code: None,
            recovered_by: None,
            audit_pending: false,
        },
        audit,
        _lock: lock,
    };
    let internal = |e: String| {
        eprintln!("carat {CMD}: {e}");
        EXIT_INTERNAL
    };
    // The audit entry comes first: an update that cannot be recorded does not start.
    if let Err(e) = op.step("download_verified", "ok", None) {
        return internal(format!("監査ログに記録できないため更新しません / the update cannot be recorded in the audit log, so it does not start: {e}"));
    }
    if let Err(e) = op.journal.write(&install.dir) {
        return internal(e);
    }
    let give_up = |op: &mut Operation, stage: &str, code: &str, message: String| -> u8 {
        eprintln!("carat {CMD}: [{code}] {message}");
        eprintln!("carat {CMD}: 今の版のまま変更していません / the active Runtime was not changed");
        op.journal.reason_code = Some(code.to_string());
        let _ = op.set(st::ABANDONED);
        op.note(stage, "failed", Some(code));
        op.note("finished", "failed", Some(code));
        EXIT_INTERNAL
    };
    sweep(&install.dir);
    let cleared = Selection { active: install.slot.clone(), previous: None, generation: selection.generation + 1 };
    if let Err(e) = cleared.write(&install.dir) {
        return give_up(&mut op, "staged", "E_UPDATE_IO", e);
    }
    if let Err((code, message)) = stage(&install.dir, &to_slot, &pkg, &declared, signer.as_deref(), &operation_id) {
        return give_up(&mut op, "staged", code, message);
    }
    if let Err(e) = op.set(st::STAGED).and_then(|()| op.step("staged", "ok", None)) {
        return give_up(&mut op, "staged", "E_UPDATE_IO", e);
    }

    // 4. Switch. If this process disappears between here and the commit, the bootstrap
    //    writes `recover_to` back at the next start.
    let switched = Selection { active: to_slot.clone(), previous: Some(install.slot.clone()), generation: cleared.generation + 1 };
    if let Err(e) = op.set(st::SWITCHING) {
        return give_up(&mut op, "switched", "E_UPDATE_IO", e);
    }
    if let Err(e) = switched.write(&install.dir).and_then(|()| op.set(st::PROBING)) {
        let _ = op.undo("E_UPDATE_IO");
        op.note("switched", "failed", Some("E_UPDATE_IO"));
        op.note("finished", "failed", Some("E_UPDATE_IO"));
        return internal(e);
    }
    op.note("switched", "ok", None);

    // 5. Start the new Runtime once. Its failure brings the old one back.
    if let Err(why) = probe(&carat_bootstrap::runtime_exe(&install.dir, &to_slot), &declared.version, declared.state_format) {
        const CODE: &str = "E_UPDATE_PROBE_FAILED";
        eprintln!("carat {CMD}: [{CODE}] 新しい版 {} の起動確認に失敗しました / the start-up probe of the new Runtime failed: {why}", declared.version);
        op.note("probe", "failed", Some(CODE));
        return match op.undo(CODE) {
            Ok(()) => {
                op.note("rollback", "ok", None);
                op.note("finished", "failed", Some(CODE));
                eprintln!("carat {CMD}: 今の版 {from_version} に戻しました / switched back to the previous Runtime");
                EXIT_VERIFY
            }
            Err(e) => {
                op.note("rollback", "failed", Some("E_UPDATE_IO"));
                internal(format!("元の版へ戻す書き込みに失敗しました。次に carat を起動したときに戻します / writing the selection back failed; the next start of carat will do it: {e}"))
            }
        };
    }
    op.note("probe", "ok", None);
    if let Err(e) = op.set(st::COMMITTED) {
        // Not committed in the journal: the next start goes back to the old Runtime.
        return internal(e);
    }
    op.note("finished", "ok", None);
    println!("Carat Runtime を {from_version} から {} に更新しました（確認: carat runtime status、戻す: carat runtime rollback）", declared.version);
    EXIT_OK
}

// ---- carat runtime rollback -----------------------------------------------------------

pub fn rollback() -> u8 {
    const CMD: &str = "runtime rollback";
    let Some(install) = Install::locate() else {
        not_installed(CMD);
        return EXIT_NOT_FOUND;
    };
    let env = match env(CMD) {
        Ok(e) => e,
        Err(code) => return code,
    };
    let (lock, selection) = match begin(CMD, &install) {
        Ok(x) => x,
        Err(code) => return code,
    };
    let Some(to_slot) = selection.previous.clone() else {
        eprintln!("carat {CMD}: 戻せる以前の版がありません / there is no previous Runtime to go back to");
        return EXIT_NOT_FOUND;
    };
    let from_version = crate::runtime_version();
    let operation_id = format!("r-{}", crate::winsys::random_hex(8));
    let mut audit = audit_of(&env.dirs);
    // The previous slot must still hold what was installed, and that Runtime must be
    // able to read the state this one writes. Otherwise nothing is switched.
    let checked = verify_slot(&install.dir.join(&to_slot)).map_err(|e| ("E_UPDATE_SLOT_CHANGED", e)).and_then(|record| {
        if record.reads_state_formats.contains(&STATE_FORMAT) {
            Ok(record)
        } else {
            Err(("E_UPDATE_STATE_FORMAT", format!("the previous Runtime {} reads state formats {:?}; this computer's Runtime state has format {STATE_FORMAT}", record.version, record.reads_state_formats)))
        }
    });
    let record = match checked {
        Ok(r) => r,
        Err((code, message)) => {
            eprintln!("carat {CMD}: [{code}] 以前の版へは戻せません。何も変更していません / cannot go back to the previous Runtime; nothing was changed: {message}");
            if let Err(why) = audit.runtime_update(&operation_id, &from_version, "unknown", "download_verified", "failed", Some(code)) {
                eprintln!("carat {CMD}: 監査ログに書き込めません / cannot write the audit log: {why}");
            }
            return EXIT_INTERNAL;
        }
    };
    let request = ApprovalRequest {
        program: ProgramLabel { id: "Carat Runtime".to_string(), version: record.version.clone(), publisher: None },
        program_hash: short(&record.content_sha256).to_string(),
        summary: "Carat Runtime本体を以前の版に戻します。承認、取り消し、Skillの登録と実行記録は変更しません。起動確認に失敗した場合は今の版のままです。".to_string(),
        operation: Some("carat runtime rollback".to_string()),
        items: vec![
            ApprovalItem { capability: "現在の版".into(), description: from_version.clone(), scope: format!("スロット {}", install.slot) },
            ApprovalItem { capability: "戻す先の版".into(), description: record.version.clone(), scope: format!("スロット {to_slot} / 内容ハッシュ {}…", short(&record.content_sha256)) },
        ],
        allow_once: true,
        allow_session: false,
        allow_remember: false,
        remember_label: None,
        timeout: DIALOG_TIMEOUT,
    };
    if ask(request) != ApprovalChoice::Once {
        eprintln!("carat {CMD}: 切り戻しは許可されませんでした。何も変更していません / the rollback was not approved; nothing was changed");
        if let Err(why) = audit.runtime_update(&operation_id, &from_version, &record.version, "download_verified", "failed", Some("E_UPDATE_DENIED")) {
            eprintln!("carat {CMD}: 監査ログに書き込めません / cannot write the audit log: {why}");
        }
        return EXIT_DENIED;
    }
    let now = carat_bootstrap::unix_now();
    let mut op = Operation {
        dir: &install.dir,
        journal: Journal {
            operation_id,
            kind: "rollback".to_string(),
            from_slot: install.slot.clone(),
            from_version: from_version.clone(),
            to_slot: to_slot.clone(),
            to_version: record.version.clone(),
            state: st::SWITCHING.to_string(),
            recover_to: selection.clone(),
            started_unix: now,
            updated_unix: now,
            reason_code: None,
            recovered_by: None,
            audit_pending: false,
        },
        audit,
        _lock: lock,
    };
    let internal = |e: String| {
        eprintln!("carat {CMD}: {e}");
        EXIT_INTERNAL
    };
    if let Err(e) = op.step("download_verified", "ok", None) {
        return internal(format!("監査ログに記録できないため切り戻しません / the rollback cannot be recorded in the audit log, so it does not start: {e}"));
    }
    if let Err(e) = op.journal.write(&install.dir) {
        return internal(e);
    }
    let switched = Selection { active: to_slot.clone(), previous: Some(install.slot.clone()), generation: selection.generation + 1 };
    if let Err(e) = switched.write(&install.dir).and_then(|()| op.set(st::PROBING)) {
        let _ = op.undo("E_UPDATE_IO");
        op.note("switched", "failed", Some("E_UPDATE_IO"));
        op.note("finished", "failed", Some("E_UPDATE_IO"));
        return internal(e);
    }
    op.note("switched", "ok", None);
    if let Err(why) = probe(&carat_bootstrap::runtime_exe(&install.dir, &to_slot), &record.version, record.state_format) {
        const CODE: &str = "E_UPDATE_PROBE_FAILED";
        eprintln!("carat {CMD}: [{CODE}] 以前の版 {} の起動確認に失敗しました / the start-up probe of the previous Runtime failed: {why}", record.version);
        op.note("probe", "failed", Some(CODE));
        return match op.undo(CODE) {
            Ok(()) => {
                op.note("rollback", "ok", None);
                op.note("finished", "failed", Some(CODE));
                eprintln!("carat {CMD}: 今の版 {from_version} のままです / the active Runtime stays");
                EXIT_INTERNAL
            }
            Err(e) => {
                op.note("rollback", "failed", Some("E_UPDATE_IO"));
                internal(e)
            }
        };
    }
    op.note("probe", "ok", None);
    if let Err(e) = op.set(st::COMMITTED) {
        return internal(e);
    }
    op.note("finished", "ok", None);
    println!("Carat Runtime を {from_version} から以前の版 {} に戻しました（確認: carat runtime status）", record.version);
    EXIT_OK
}

// ---- carat runtime status -------------------------------------------------------------

fn slot_report(dir: &Path, slot: &str) -> Json {
    let slot_dir = dir.join(slot);
    if !slot_dir.is_dir() {
        return json!({"slot": slot, "present": false});
    }
    match verify_slot(&slot_dir) {
        Ok(r) => json!({"slot": slot, "present": true, "version": r.version, "state_format": r.state_format, "reads_state_formats": r.reads_state_formats, "content_sha256": r.content_sha256, "signer": r.signer, "installed_unix": r.installed_unix, "files_intact": true}),
        Err(e) => json!({"slot": slot, "present": true, "files_intact": false, "problem": e}),
    }
}

pub fn status(as_json: bool) -> u8 {
    let mut report = json!({"tool": "carat", "command": "runtime status", "runtime_version": crate::runtime_version(), "state_format": STATE_FORMAT, "reads_state_formats": READS_STATE_FORMATS});
    match Install::locate() {
        None => {
            report["installed"] = json!(false);
            report["note"] = json!("this Runtime was not started from an installation (bootstrap + runtime slots); update and rollback are not available");
        }
        Some(install) => {
            report["installed"] = json!(true);
            report["running_slot"] = json!(install.slot);
            let selection = Selection::read(&install.dir);
            report["selection"] = match &selection {
                Ok(s) => s.to_json(),
                Err(e) => json!({"error": e}),
            };
            if let Ok(s) = &selection {
                report["active"] = slot_report(&install.dir, &s.active);
                report["previous"] = s.previous.as_deref().map(|p| slot_report(&install.dir, p)).unwrap_or(Json::Null);
            }
            report["journal"] = match Journal::read(&install.dir) {
                Ok(Some(j)) => j.to_json(),
                Ok(None) => Json::Null,
                Err(e) => json!({"error": e}),
            };
            report["operation_in_progress"] = match carat_bootstrap::try_lock(&install.dir) {
                Ok(Some(_)) => json!(false),
                Ok(None) => json!(true),
                Err(e) => json!({"error": e}),
            };
            if let Ok(hash) = std::fs::read(install.root.join(carat_bootstrap::BOOTSTRAP_EXE)).map(|b| carat_pkg::sha256_hex(&b)) {
                report["bootstrap_sha256"] = json!(hash);
            }
        }
    }
    if let Ok(dirs) = StateDirs::locate() {
        let entries: Vec<Json> = crate::audit::read_all(&dirs.state).into_iter().flatten().collect();
        report["history"] = Json::Array(crate::audit::update_history(&entries).into_iter().map(|(id, last)| json!({"operation_id": id, "last_step": last})).collect());
    }
    if as_json {
        println!("{}", serde_json::to_string_pretty(&report).expect("serializable"));
        return EXIT_OK;
    }
    println!("Runtime: {}（状態の形式 {STATE_FORMAT}）", crate::runtime_version());
    if report["installed"] == json!(false) {
        println!("導入された構成から起動されていません（更新と切り戻しは使えません）");
        return EXIT_OK;
    }
    let line = |label: &str, slot: &Json| match slot {
        Json::Null => println!("{label}: なし"),
        s if s["present"] == json!(false) => println!("{label}: スロット {} は空です", s["slot"].as_str().unwrap_or("?")),
        s if s["files_intact"] == json!(true) => println!("{label}: スロット {} 版 {} 内容ハッシュ {}…", s["slot"].as_str().unwrap_or("?"), s["version"].as_str().unwrap_or("?"), short(s["content_sha256"].as_str().unwrap_or(""))),
        s => println!("{label}: スロット {} は導入時の内容と一致しません: {}", s["slot"].as_str().unwrap_or("?"), s["problem"].as_str().unwrap_or("")),
    };
    line("有効な版", &report["active"]);
    line("以前の版", &report["previous"]);
    match &report["journal"] {
        Json::Null => println!("更新の記録: なし"),
        j => println!(
            "最後の操作: {} {}（{} → {}）状態 {}{}",
            j["kind"].as_str().unwrap_or("?"),
            j["operation_id"].as_str().unwrap_or("?"),
            j["from_version"].as_str().unwrap_or("?"),
            j["to_version"].as_str().unwrap_or("?"),
            j["state"].as_str().unwrap_or(j["error"].as_str().unwrap_or("?")),
            j["reason_code"].as_str().map(|r| format!(" 理由 {r}")).unwrap_or_default()
        ),
    }
    if report["operation_in_progress"] == json!(true) {
        println!("更新または切り戻しが実行中です");
    }
    EXIT_OK
}

// ---- At every start of an installed Runtime -------------------------------------------

/// Things the Runtime owes after an update or rollback, done at its next start: the
/// audit entries of a switch the bootstrap undid, closing an operation that died before
/// the switch, and the check of remembered approvals by a Runtime of another version.
/// Costs two small file reads when there is nothing to do. Does nothing outside an
/// installation, and nothing while an operation is running (its probe starts this
/// Runtime too).
pub fn at_start() {
    let Some(install) = Install::locate() else { return };
    let Ok(dirs) = StateDirs::locate() else { return };
    let journal = Journal::read(&install.dir).ok().flatten();
    let seen_file = dirs.state.join(VERSION_SEEN_FILE);
    let seen: Option<Json> = std::fs::read(&seen_file).ok().and_then(|b| serde_json::from_slice(&b).ok());
    let version = crate::runtime_version();
    let journal_due = journal.as_ref().is_some_and(|j| j.audit_pending || j.unfinished());
    let version_due = seen.as_ref().is_none_or(|s| s["version"] != json!(version));
    if !journal_due && !version_due {
        return;
    }
    let Ok(Some(_lock)) = carat_bootstrap::try_lock(&install.dir) else { return };
    let mut audit = audit_of(&dirs);
    // Under the lock: read again, another start may have done it already.
    if let Ok(Some(mut j)) = Journal::read(&install.dir) {
        if j.audit_pending {
            let reason = j.reason_code.clone().unwrap_or_else(|| carat_bootstrap::REASON_INTERRUPTED.to_string());
            let written = audit
                .runtime_update(&j.operation_id, &j.from_version, &j.to_version, "rollback", "ok", Some(&reason))
                .and_then(|()| audit.runtime_update(&j.operation_id, &j.from_version, &j.to_version, "finished", "failed", Some(&reason)));
            if written.is_ok() {
                j.audit_pending = false;
                let _ = j.write(&install.dir);
            }
        } else if j.unfinished() && !j.in_switch() {
            // Died while writing the slot: the selection was never changed.
            j.state = st::ABANDONED.to_string();
            j.reason_code = Some(carat_bootstrap::REASON_INTERRUPTED.to_string());
            if j.write(&install.dir).is_ok() {
                sweep(&install.dir);
                let _ = audit.runtime_update(&j.operation_id, &j.from_version, &j.to_version, "finished", "failed", Some(carat_bootstrap::REASON_INTERRUPTED));
            }
        }
    }
    let seen: Option<Json> = std::fs::read(&seen_file).ok().and_then(|b| serde_json::from_slice(&b).ok());
    if seen.as_ref().is_none_or(|s| s["version"] != json!(version)) {
        version_seen(&dirs, &mut audit, seen.as_ref().and_then(|s| s["version"].as_str()), &version, &seen_file);
    }
}

/// A Runtime of another version than the last one that ran here looks at every
/// remembered approval before any of them is used: one it does not understand is
/// removed (the user is asked again when the program needs it). If the approvals cannot
/// be read at all, nothing is recorded as seen and every permission check fails closed,
/// as it does at any other time.
fn version_seen(dirs: &StateDirs, audit: &mut Audit, from: Option<&str>, to: &str, seen_file: &Path) {
    let Ok(mut store) = crate::state::GrantStore::open(dirs.grants_file()) else { return };
    let checked = store.all().len();
    let Ok(dropped) = store.revoke(|g| !understood(g)) else { return };
    for g in &dropped {
        audit.record("grant_dropped", json!({"grant_id": g.id, "program": g.program_id, "reason_code": "E_GRANT_NOT_UNDERSTOOD", "from_version": from, "to_version": to}));
    }
    audit.record("runtime_version_change", json!({"from_version": from, "to_version": to, "grants_checked": checked, "grants_dropped": dropped.len(), "state_format": STATE_FORMAT}));
    let mut bytes = serde_json::to_vec_pretty(&json!({"format": 1, "version": to, "state_format": STATE_FORMAT, "seen_unix": carat_bootstrap::unix_now()})).expect("serializable");
    bytes.push(b'\n');
    if std::fs::create_dir_all(&dirs.state).is_ok() {
        let _ = carat_bootstrap::write_atomic(seen_file, &bytes);
    }
}

/// Whether this Runtime knows what a remembered approval means.
fn understood(g: &crate::state::Grant) -> bool {
    crate::state::CAPABILITY_NAMES.contains(&g.capability.as_str()) && !g.id.is_empty() && !g.program_id.is_empty() && !g.program_hash.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_versions_are_recognised_and_unreadable_ones_are_not_called_older() {
        assert!(is_older("0.1.0", "0.1.1"));
        assert!(is_older("0.1.9", "0.2.0"));
        assert!(is_older("0.1.0-dev.0", "0.1.0"));
        assert!(is_older("0.1.0-dev.0", "0.1.0-dev.1"));
        assert!(is_older("0.1.0-dev.2", "0.1.0-dev.10"));
        assert!(is_older("0.1.0-dev", "0.1.0-dev.0"));
        assert!(!is_older("0.1.0", "0.1.0"));
        assert!(!is_older("0.1.0+e2e.v2", "0.1.0"));
        assert!(!is_older("0.1.0-dev.0+e2e.v2", "0.1.0-dev.0"));
        assert!(!is_older("0.1.1", "0.1.0"));
        assert!(!is_older("0.1.0", "0.1.0-dev.0"));
        assert!(!is_older("nonsense", "0.1.0"));
        assert!(!is_older("0.1", "0.1.0"));
        assert!(!is_older("0.1.0", "unknown"));
    }
    use carat_pkg::PackageFile;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("carat-update-{tag}-{}", crate::winsys::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn distribution(manifest: &str, extra: &[(&str, &[u8])]) -> Result<Package, carat_pkg::PkgError> {
        let mut files = vec![PackageFile { path: carat_pkg::RUNTIME_MANIFEST_FILE.into(), data: manifest.as_bytes().to_vec() }];
        files.extend(extra.iter().map(|(p, d)| PackageFile { path: p.to_string(), data: d.to_vec() }));
        carat_pkg::assemble(files, carat_pkg::Source::Directory)
    }
    const GOOD: &str = "format = 1\nkind = \"runtime\"\nplatform = \"windows-x64\"\nversion = \"0.1.0-dev.0+b2\"\nstate_format = 1\nreads_state_formats = [1]\n";

    #[test]
    fn a_distribution_is_only_what_the_manifest_rules_allow() {
        let exe: &[u8] = b"MZ-not-really-an-exe";
        let ok = declared(&distribution(GOOD, &[("carat.exe", exe)]).unwrap()).unwrap();
        assert_eq!(ok, Declared { version: "0.1.0-dev.0+b2".into(), state_format: 1, reads_state_formats: vec![1] });
        assert!(compatible(&ok).is_ok());
        let code = |manifest: &str, extra: &[(&str, &[u8])]| declared(&distribution(manifest, extra).unwrap()).unwrap_err().code;
        assert_eq!(code(&GOOD.replace("format = 1\n", "format = 2\n"), &[("carat.exe", exe)]), "E_UPDATE_MANIFEST");
        assert_eq!(code(&GOOD.replace("windows-x64", "linux-x64"), &[("carat.exe", exe)]), "E_UPDATE_MANIFEST");
        assert_eq!(code(&GOOD.replace("0.1.0-dev.0+b2", "1.0 && calc"), &[("carat.exe", exe)]), "E_UPDATE_MANIFEST");
        assert_eq!(code(&GOOD.replace("[1]", "[2]"), &[("carat.exe", exe)]), "E_UPDATE_MANIFEST", "must read what it writes");
        assert_eq!(code(&format!("{GOOD}bootstrap = \"carat.exe\"\n"), &[("carat.exe", exe)]), "E_UPDATE_MANIFEST", "unknown key");
        assert_eq!(code(GOOD, &[]), "E_UPDATE_CONTENT", "no executable");
        assert_eq!(code(GOOD, &[("carat.exe", b"#!/bin/sh")]), "E_UPDATE_CONTENT", "not an executable");
        assert_eq!(code(GOOD, &[("carat.exe", exe), ("install.cmd", b"x")]), "E_UPDATE_CONTENT", "nothing but the Runtime");
        assert_eq!(code(GOOD, &[("carat.exe", exe), ("runtime.json", b"{}")]), "E_UPDATE_CONTENT", "the slot record is written by the Runtime");
        // A Skill or program package is not a Runtime distribution.
        let skill = carat_pkg::assemble(vec![PackageFile { path: "carat.toml".into(), data: b"id = \"x\"\n".to_vec() }], carat_pkg::Source::Directory).unwrap();
        assert_eq!(declared(&skill).unwrap_err().code, "E_UPDATE_NOT_RUNTIME");
        // A Runtime that writes a newer state format but cannot read today's.
        let newer = declared(&distribution(&GOOD.replace("state_format = 1", "state_format = 2").replace("[1]", "[2]"), &[("carat.exe", exe)]).unwrap()).unwrap();
        assert_eq!(compatible(&newer).unwrap_err().code, "E_UPDATE_STATE_FORMAT");
    }

    #[test]
    fn staging_writes_a_complete_slot_and_a_changed_slot_is_noticed() {
        let dir = temp("stage");
        let pkg = distribution(GOOD, &[("carat.exe", b"MZ one")]).unwrap();
        let d = declared(&pkg).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        std::fs::write(dir.join("b").join("old.txt"), b"old").unwrap();
        let record = stage(&dir, "b", &pkg, &d, Some("signer"), "u-1").unwrap();
        assert_eq!(record.files.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["carat-runtime.toml", "carat.exe"]);
        assert!(!dir.join("b").join("old.txt").exists(), "the old content of the slot is gone");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary directory is left");
        assert_eq!(verify_slot(&dir.join("b")).unwrap(), record);
        assert_eq!(SlotRecord::from_json(&record.to_json()).unwrap(), record);
        // One byte changed, a file added, a file removed.
        std::fs::write(dir.join("b").join("carat.exe"), b"MZ onf").unwrap();
        assert!(verify_slot(&dir.join("b")).unwrap_err().contains("changed after"));
        std::fs::write(dir.join("b").join("carat.exe"), b"MZ one").unwrap();
        std::fs::write(dir.join("b").join("extra.dll"), b"x").unwrap();
        assert!(verify_slot(&dir.join("b")).unwrap_err().contains("exactly the installed files"));
        std::fs::remove_file(dir.join("b").join("extra.dll")).unwrap();
        std::fs::remove_file(dir.join("b").join("carat-runtime.toml")).unwrap();
        assert!(verify_slot(&dir.join("b")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_slot_in_use_is_not_replaced() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = temp("busy");
        std::fs::create_dir_all(dir.join("b")).unwrap();
        std::fs::write(dir.join("b").join("carat.exe"), b"MZ running").unwrap();
        // As a running executable is held by Windows: open, not shared for deletion.
        let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(dir.join("b").join("carat.exe")).unwrap();
        let pkg = distribution(GOOD, &[("carat.exe", b"MZ new")]).unwrap();
        let err = stage(&dir, "b", &pkg, &declared(&pkg).unwrap(), None, "u-2").unwrap_err();
        assert_eq!(err.0, "E_UPDATE_SLOT_BUSY");
        assert_eq!(std::fs::read(dir.join("b").join("carat.exe")).unwrap(), b"MZ running", "the slot is as it was");
        drop(held);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_installation_is_recognised_by_where_the_executable_is() {
        let root = temp("layout");
        let slot = root.join("runtime").join("a");
        std::fs::create_dir_all(&slot).unwrap();
        std::fs::write(slot.join("carat.exe"), b"MZ").unwrap();
        assert!(Install::of(&slot.join("carat.exe")).is_none(), "no bootstrap, no selection");
        std::fs::write(root.join("carat.exe"), b"MZ").unwrap();
        Selection { active: "a".into(), previous: None, generation: 1 }.write(&root.join("runtime")).unwrap();
        let found = Install::of(&slot.join("carat.exe")).expect("an installation");
        assert_eq!((found.root.as_path(), found.slot.as_str()), (root.as_path(), "a"));
        assert!(Install::of(&root.join("carat.exe")).is_none(), "the bootstrap itself is not a Runtime in a slot");
        std::fs::create_dir_all(root.join("runtime").join("c")).unwrap();
        std::fs::write(root.join("runtime").join("c").join("carat.exe"), b"MZ").unwrap();
        assert!(Install::of(&root.join("runtime").join("c").join("carat.exe")).is_none(), "not a slot name");
        std::fs::write(slot.join("other.exe"), b"MZ").unwrap();
        assert!(Install::of(&slot.join("other.exe")).is_none());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_runtime_of_another_version_drops_the_approvals_it_does_not_understand() {
        let root = temp("seen");
        let dirs = StateDirs::under(&root.join("local"), &root.join("machine"));
        std::fs::create_dir_all(&dirs.state).unwrap();
        let grant = |id: &str, capability: &str| json!({"id": id, "program_id": "p.one", "program_version": "1", "program_hash": "abc", "capability": capability, "scope": "C:\\w", "created_utc": "2026-12-16T00:00:00Z"});
        std::fs::write(dirs.grants_file(), serde_json::to_vec(&json!({"version": 1, "grants": [grant("g-1", "fs.read"), grant("g-2", "fs.teleport"), grant("g-3", "skill.execute")]})).unwrap()).unwrap();
        let seen_file = dirs.state.join(VERSION_SEEN_FILE);
        let mut audit = audit_of(&dirs);
        version_seen(&dirs, &mut audit, Some("0.1.0"), "0.2.0", &seen_file);
        let store = crate::state::GrantStore::open(dirs.grants_file()).unwrap();
        assert_eq!(store.all().iter().map(|g| g.id.as_str()).collect::<Vec<_>>(), ["g-1", "g-3"]);
        let seen: Json = serde_json::from_slice(&std::fs::read(&seen_file).unwrap()).unwrap();
        assert_eq!(seen["version"], "0.2.0");
        let entries: Vec<Json> = crate::audit::read_all(&dirs.state).into_iter().flatten().collect();
        let change = entries.iter().find(|e| e["event"] == "runtime_version_change").expect("recorded");
        assert_eq!((change["grants_checked"].as_u64(), change["grants_dropped"].as_u64(), change["from_version"].as_str(), change["to_version"].as_str()), (Some(3), Some(1), Some("0.1.0"), Some("0.2.0")));
        assert_eq!(entries.iter().filter(|e| e["event"] == "grant_dropped" && e["grant_id"] == "g-2").count(), 1);
        // A grant store that cannot be read is not marked as seen.
        std::fs::remove_file(&seen_file).unwrap();
        std::fs::write(dirs.grants_file(), b"{ damaged").unwrap();
        version_seen(&dirs, &mut audit, Some("0.2.0"), "0.3.0", &seen_file);
        assert!(!seen_file.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
