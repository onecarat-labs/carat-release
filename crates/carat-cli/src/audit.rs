//! The local audit log.
//!
//! What it is: an append-only JSON-lines record of what the Runtime decided and did -
//! which program (id and version) in which run, permissions granted / denied / revoked,
//! Skill executions (id, state changes, who called), model calls (settings only),
//! Runtime updates. It is a record for people, not a control.
//!
//! **What may be written is defined per field, here.** A value reaches the file only if
//! its field is listed in [`TEXT_FIELDS`] and the value has the shape of an identifier
//! (or is a number / boolean / null). Everything else is dropped and counted in
//! `omitted`, so a new call site cannot leak text by accident and the omission is
//! visible. There is no "store free text, then mask it" step anywhere.
//! Things a program or a model chooses freely - paths, file names, window controls,
//! knowledge-base names, checkpoint keys, prompts, answers, arguments, reasons - are
//! never written. Where two entries must be recognisably about the same thing, a
//! *reference* is written instead: the first 16 hex digits of an HMAC-SHA-256 under a
//! key that exists only on this PC for this Windows user (`audit.key`, sealed with
//! DPAPI). A reference cannot be turned back into the text.
//!
//! **Files.** `audit.jsonl` is the current file. It is closed and renamed to
//! `audit-<UTC day>-<nnn>.jsonl` when the UTC day changes or it would exceed 10 MiB;
//! closed files older than 30 days are deleted. Every append and every rotation happens
//! under one lock file, so several Runtime processes can write at the same time without
//! torn or lost lines.
//!
//! **What does not live here.** Unresolved (`unknown`) Skill executions, Skill
//! verification and approval records and remembered grants are kept in their own files
//! of the state area (`skills\executions`, `skills\registry.json`, `grants.json`).
//! Rotating or deleting audit files never removes them.
//!
//! **When the log cannot be written.** Ordinary entries are best effort: the run goes
//! on and says so once on stderr. An entry that must exist *before* a side effect
//! (`record_required`: the start of a Skill execution) reports the failure, and the
//! caller does not start the side effect.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Map, Value as Json, json};

const PURPOSE_KEY: &str = "audit-ref/1";
pub(crate) const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;
pub(crate) const KEEP_DAYS: i64 = 30;
const LOCK_WAIT: Duration = Duration::from_secs(5);

/// Fields that may hold text, by their dotted path inside an entry (`[]` = list item).
/// The text must still look like an identifier, see [`token`]. Numbers, booleans and
/// null are allowed in any field.
const TEXT_FIELDS: &[&str] = &[
    // common
    "api", "code", "outcome", "reason", "state", "kind", "op", "choice", "status", "purpose",
    // programs and permissions
    "program", "capability", "capabilities[]", "grant_id", "scope_ref", "scope_refs[]", "path_ref", "detail_ref", "control_ref", "scope_kind",
    // Skills
    "skill", "version", "execution_id", "side_effect", "via", "resolved_by", "package_sha256", "signer_ref",
    // AI
    "provider", "model", "models[]", "selected", "tier", "location", "device", "declared_device", "requested_device", "device_basis", "context_check", "approval",
    "destination", "exe_sha256", "model_sha256", "method", "mode", "kb_ref", "finish_reason",
    "sources.temperature", "sources.top_p", "sources.max_tokens", "sources.seed", "sources.top_k", "sources.min_p", "sources.repeat_penalty", "sources.stop",
    "tuning.mode", "tuning.path", "tuning.fallback_code",
    // Runtime updates
    "operation_id", "from_version", "to_version", "stage", "result", "reason_code",
];

/// What a provider may report as the reason its generation ended (the OpenAI-compatible
/// chat API). Only these are written; anything else a provider sends is dropped and
/// counted in `omitted`, even when it has the shape of an identifier.
const FINISH_REASONS: &[&str] = &["stop", "length", "content_filter", "tool_calls", "function_call"];

/// Fields whose value is reported by a provider (outside the Runtime). They are checked
/// by their own rule before the general one. `None`: not such a field.
fn admit_reported(path: &str, value: &Json) -> Option<bool> {
    match path {
        "finish_reason" => Some(value.is_null() || value.as_str().is_some_and(|s| FINISH_REASONS.contains(&s))),
        "completion_tokens" => Some(value.is_null() || value.as_u64().is_some()),
        _ => None,
    }
}

/// Identifier-shaped text: what ids, codes, API names, capability names, versions,
/// hashes and host:port look like. `api` may contain one space ("carat approve").
fn token(path: &str, text: &str) -> bool {
    let ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-' | '+') || (c == ' ' && path == "api");
    !text.is_empty() && text.len() <= 160 && text.chars().all(ok)
}

/// Keeps what the field definition allows; returns how many values were dropped.
fn admit(path: &str, value: Json) -> (Option<Json>, u64) {
    match admit_reported(path, &value) {
        Some(true) => return (Some(value), 0),
        Some(false) => return (None, 1),
        None => {}
    }
    match value {
        Json::Null | Json::Bool(_) | Json::Number(_) => (Some(value), 0),
        Json::String(s) => {
            if TEXT_FIELDS.contains(&path) && token(path, &s) {
                (Some(Json::String(s)), 0)
            } else {
                (None, 1)
            }
        }
        Json::Array(items) => {
            let item_path = format!("{path}[]");
            let mut kept = Vec::new();
            let mut dropped = 0;
            for item in items {
                let (v, d) = admit(&item_path, item);
                dropped += d;
                kept.extend(v);
            }
            (Some(Json::Array(kept)), dropped)
        }
        Json::Object(map) => {
            let mut kept = Map::new();
            let mut dropped = 0;
            for (k, v) in map {
                let sub = if path.is_empty() { k.clone() } else { format!("{path}.{k}") };
                let (v, d) = admit(&sub, v);
                dropped += d;
                if let Some(v) = v {
                    kept.insert(k, v);
                }
            }
            (Some(Json::Object(kept)), dropped)
        }
    }
}

pub struct Audit {
    file: PathBuf,
    pub run_id: String,
    pub program_id: Option<String>,
    /// The program's own version from carat.toml (not a checkpoint or Skill version).
    pub program_version: Option<String>,
    failed: bool,
    key: Option<Option<Vec<u8>>>,
    max_bytes: u64,
    keep_days: i64,
    /// Tests only: a fixed "now" (unix seconds).
    clock: Option<i64>,
    /// The most time one entry may spend waiting for the log (the lock, a rotation, the
    /// file itself, together). [`LOCK_WAIT`]; shorter only in tests.
    window: Duration,
    /// The limits of the run that is writing, when there is one (set per API call).
    run_bound: Bound,
    /// The end of the API call that is writing, when the call has one of its own.
    call_end: Option<Instant>,
}

/// Limits from outside the log that also end a wait for it: a deadline and a cancel flag.
#[derive(Clone, Default)]
pub struct Bound {
    pub end: Option<Instant>,
    pub cancel: Option<Arc<AtomicBool>>,
}

/// Why waiting for the log ended without the entry being written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Halt {
    /// The run was cancelled.
    Cancelled,
    /// A deadline from outside the log (the call's or the run's) came first.
    Deadline,
    /// The log's own waiting time was used up.
    Window,
}

/// A required entry that was not written.
#[derive(Debug)]
pub struct NotWritten {
    #[cfg_attr(not(test), allow(dead_code))]
    /// Set when waiting was ended by a limit; `None` for an error that waiting cannot cure.
    pub halt: Option<Halt>,
    pub why: String,
}

impl std::fmt::Display for NotWritten {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.why)
    }
}

/// One waiting budget for one entry. Every step that may have to wait (the lock, the
/// rename of a rotation, opening the file) draws on the same end: nothing below gives
/// itself a fresh five seconds. Each step is always tried once; only *waiting* for a
/// busy file is subject to the limits, so an entry written when the run is already
/// ending (its last records) is still written if the log is free.
struct Wait<'a> {
    /// start + window, or an outside deadline if that is earlier.
    end: Instant,
    /// Whether `end` is the log's own window (false: an outside deadline).
    own: bool,
    cancel: Option<&'a AtomicBool>,
}

impl Wait<'_> {
    fn halted(&self) -> Option<Halt> {
        if self.cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Some(Halt::Cancelled);
        }
        (Instant::now() >= self.end).then_some(if self.own { Halt::Window } else { Halt::Deadline })
    }

    /// Sleeps a short step (never past the end) before the next try, or says why not.
    fn pause(&self, step: Duration) -> Result<(), Halt> {
        if let Some(h) = self.halted() {
            return Err(h);
        }
        std::thread::sleep(step.min(self.end.saturating_duration_since(Instant::now())));
        // Looked at again after the wait: a cancel or a deadline that came meanwhile ends it.
        match self.halted() {
            Some(Halt::Cancelled) => Err(Halt::Cancelled),
            _ => Ok(()),
        }
    }
}

enum AppendError {
    Halt(Halt, std::io::Error),
    Io(std::io::Error),
}

/// A file that another handle keeps others out of for a moment (sharing violation, lock
/// violation, and for the lock file "access denied" while it is being closed).
fn busy(e: &std::io::Error, with_denied: bool) -> bool {
    matches!(e.raw_os_error(), Some(32) | Some(33)) || (with_denied && e.raw_os_error() == Some(5))
}

/// Tries `step` until it succeeds, fails for a reason waiting cannot cure, or the wait ends.
fn retry<T>(wait: &Wait, pause: Duration, with_denied: bool, mut step: impl FnMut() -> std::io::Result<T>) -> Result<T, AppendError> {
    loop {
        match step() {
            Ok(v) => return Ok(v),
            Err(e) if busy(&e, with_denied) => {
                if let Err(h) = wait.pause(pause) {
                    return Err(AppendError::Halt(h, e));
                }
            }
            Err(e) => return Err(AppendError::Io(e)),
        }
    }
}

/// Held while a process appends or rotates. Dropping it releases the lock.
struct Lock {
    _file: std::fs::File,
}

fn lock(dir: &Path, wait: &Wait) -> Result<Lock, AppendError> {
    use std::os::windows::fs::OpenOptionsExt;
    let path = dir.join("audit.lock");
    // share_mode(0): no other handle can be opened while this one exists.
    retry(wait, Duration::from_millis(3), true, || std::fs::OpenOptions::new().write(true).create(true).truncate(false).share_mode(0).open(&path)).map(|file| Lock { _file: file })
}

/// The UTC day (`YYYY-MM-DD`) of the first entry of a file, if it has one.
fn first_day(file: &Path) -> Option<String> {
    let mut head = [0u8; 96];
    let n = std::fs::File::open(file).ok()?.read(&mut head).ok()?;
    let text = String::from_utf8_lossy(&head[..n]).into_owned();
    let at = text.find("\"ts\":\"")? + 6;
    let day = text.get(at..at + 10)?;
    (day.len() == 10 && day.as_bytes()[4] == b'-' && day.as_bytes()[7] == b'-').then(|| day.to_string())
}

/// Closed files of the log in `dir`, oldest first: (`YYYY-MM-DD`, path).
pub(crate) fn closed_files(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let rest = name.strip_prefix("audit-")?.strip_suffix(".jsonl")?;
            (rest.len() == 14 && rest.as_bytes()[10] == b'-' && rest[11..].chars().all(|c| c.is_ascii_digit())).then(|| (rest[..10].to_string(), e.path()))
        })
        .collect();
    out.sort_by(|a, b| a.1.cmp(&b.1));
    out
}

impl Audit {
    pub fn new(file: PathBuf, run_id: String, program_id: Option<String>) -> Audit {
        Audit { file, run_id, program_id, program_version: None, failed: false, key: None, max_bytes: MAX_FILE_BYTES, keep_days: KEEP_DAYS, clock: None, window: LOCK_WAIT, run_bound: Bound::default(), call_end: None }
    }

    /// The limits of the run on whose behalf entries are written from now on.
    pub fn set_run_bound(&mut self, bound: Bound) {
        self.run_bound = bound;
    }

    /// The end of the API call that is about to write (`None`: the call has no end of its own).
    pub fn set_call_end(&mut self, end: Option<Instant>) {
        self.call_end = end;
    }

    /// The waiting budget of one entry, fixed when the entry is taken up.
    fn wait(&self) -> Wait<'_> {
        let own_end = Instant::now() + self.window;
        let outside = [self.run_bound.end, self.call_end].into_iter().flatten().min();
        let (end, own) = match outside {
            Some(o) if o < own_end => (o, false),
            _ => (own_end, true),
        };
        Wait { end, own, cancel: self.run_bound.cancel.as_deref() }
    }

    fn now(&self) -> i64 {
        self.clock.unwrap_or_else(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0))
    }

    fn dir(&self) -> PathBuf {
        self.file.parent().map(Path::to_path_buf).unwrap_or_default()
    }

    /// The per-user key of the references. `None` when it cannot be created or opened;
    /// references then say so instead of falling back to anything readable.
    fn key(&mut self) -> Option<Vec<u8>> {
        if let Some(known) = &self.key {
            return known.clone();
        }
        let path = self.dir().join("audit.key");
        let load = || -> Option<Vec<u8>> {
            let bytes = std::fs::read(&path).ok()?;
            let opened = carat_protect::open(PURPOSE_KEY, b"audit", &bytes).ok()?;
            (opened.plaintext.len() == 64).then_some(opened.plaintext)
        };
        let key = load().or_else(|| {
            let wait = self.wait();
            let _lock = std::fs::create_dir_all(self.dir()).ok().and_then(|_| lock(&self.dir(), &wait).ok())?;
            // Another process may have created it while this one waited.
            load().or_else(|| {
                let fresh = crate::winsys::random_hex(32).into_bytes();
                let sealed = carat_protect::seal(PURPOSE_KEY, b"audit", None, &fresh).ok()?;
                carat_protect::write_atomic(&path, &sealed, &crate::winsys::random_hex(6)).ok()?;
                Some(fresh)
            })
        });
        self.key = Some(key.clone());
        key
    }

    /// A stable, opaque stand-in for `text` (a path, a control, a name ...): the same
    /// text gives the same reference on this PC for this user, and the reference does
    /// not reveal the text. `kind` keeps references of different kinds apart.
    pub fn reference(&mut self, kind: &str, text: &str) -> String {
        match self.key() {
            Some(key) => crate::aicache::hmac_hex(&key, format!("{kind}\0{text}").as_bytes())[..16].to_string(),
            None => "unavailable".to_string(),
        }
    }

    fn line(&self, event: &str, fields: Json) -> Vec<u8> {
        let mut entry = Map::new();
        entry.insert("ts".to_string(), json!(crate::winsys::utc_iso(self.now())));
        entry.insert("run_id".to_string(), json!(self.run_id));
        entry.insert("program_id".to_string(), json!(self.program_id));
        entry.insert("program_version".to_string(), json!(self.program_version));
        entry.insert("event".to_string(), json!(event));
        let (kept, dropped) = admit("", fields);
        if let Some(Json::Object(kept)) = kept {
            for (k, v) in kept {
                // The common fields above are the Runtime's and cannot be replaced.
                entry.entry(k).or_insert(v);
            }
        }
        if dropped > 0 {
            entry.insert("omitted".to_string(), json!(dropped));
        }
        // serde_json escapes control characters, so one entry is always one line.
        let mut line = serde_json::to_vec(&Json::Object(entry)).unwrap_or_default();
        line.push(b'\n');
        line
    }

    /// Closes the current file when its day is over or `incoming` would not fit, then
    /// removes closed files past the retention time. Called with the lock held.
    fn rotate(&self, incoming: u64, wait: &Wait) -> Result<(), AppendError> {
        let today = crate::winsys::utc_iso(self.now())[..10].to_string();
        if let Ok(meta) = std::fs::metadata(&self.file) {
            let day = first_day(&self.file);
            let over = meta.len() > 0 && meta.len() + incoming > self.max_bytes;
            if meta.len() > 0 && (over || day.as_deref().is_some_and(|d| d != today)) {
                let day = day.unwrap_or_else(|| today.clone());
                let dir = self.dir();
                let next = (1..1000).map(|n| dir.join(format!("audit-{day}-{n:03}.jsonl"))).find(|p| !p.exists());
                let target = next.ok_or_else(|| AppendError::Io(std::io::Error::other("too many audit files for one day")))?;
                // Another program may have the file open for a moment; the rename waits on the same budget.
                retry(wait, Duration::from_millis(10), false, || std::fs::rename(&self.file, &target))?;
            }
        }
        let oldest_kept = crate::winsys::utc_iso(self.now() - self.keep_days * 86_400)[..10].to_string();
        for (day, path) in closed_files(&self.dir()) {
            if day < oldest_kept {
                let _ = std::fs::remove_file(path);
            }
        }
        Ok(())
    }

    fn append(&self, line: &[u8]) -> Result<(), AppendError> {
        let wait = self.wait();
        let dir = self.dir();
        std::fs::create_dir_all(&dir).map_err(AppendError::Io)?;
        let _lock = lock(&dir, &wait)?;
        self.rotate(line.len() as u64, &wait)?;
        // Another program may have the log open for a moment in a way that shuts writers
        // out (a viewer, a backup or a scanner). That must not silence the log for the rest
        // of the run: wait for it on the same budget as for the lock, then give up.
        let mut f = retry(&wait, Duration::from_millis(10), false, || std::fs::OpenOptions::new().create(true).append(true).open(&self.file))?;
        // Nothing has been written up to here, which is what made the tries above safe to
        // repeat. From here on a failure is final: a line that may be partly in the file is
        // not sent again.
        f.write_all(line).and_then(|_| f.flush()).map_err(AppendError::Io)
    }

    /// Best effort: a full disk must not turn into an approval or a crash.
    pub fn record(&mut self, event: &str, fields: Json) {
        if self.failed {
            return;
        }
        let line = self.line(event, fields);
        if let Err(AppendError::Halt(_, e) | AppendError::Io(e)) = self.append(&line) {
            self.failed = true;
            eprintln!("carat: 監査ログに書き込めません（{e}）。実行は続けます / cannot write the audit log; continuing");
        }
    }

    /// For an entry that must exist before a side effect starts. The caller must not
    /// start the side effect when this fails.
    pub fn record_required(&mut self, event: &str, fields: Json) -> Result<(), NotWritten> {
        let line = self.line(event, fields);
        self.append(&line).map_err(|e| match e {
            AppendError::Halt(h, e) => NotWritten { halt: Some(h), why: e.to_string() },
            AppendError::Io(e) => NotWritten { halt: None, why: e.to_string() },
        })
    }

    /// One step of a Runtime update or manual rollback.
    /// `stage`: download_verified | staged | switched | probe | rollback | finished.
    /// `result`: started | ok | failed. `reason_code`: an `E_...` code when not ok.
    pub fn runtime_update(&mut self, operation_id: &str, from_version: &str, to_version: &str, stage: &str, result: &str, reason_code: Option<&str>) -> Result<(), String> {
        const STAGES: &[&str] = &["download_verified", "staged", "switched", "probe", "rollback", "finished"];
        const RESULTS: &[&str] = &["started", "ok", "failed"];
        if !STAGES.contains(&stage) || !RESULTS.contains(&result) {
            return Err(format!("not an update stage / result: {stage} / {result}"));
        }
        self.record_required("runtime_update", json!({"operation_id": operation_id, "from_version": from_version, "to_version": to_version, "stage": stage, "result": result, "reason_code": reason_code})).map_err(|e| e.to_string())
    }
}

/// Every entry of the log in `dir`, oldest first (closed files, then the current one).
/// Lines that are not JSON objects are returned as `Err(line number in its file)`.
pub(crate) fn read_all(dir: &Path) -> Vec<Result<Json, (PathBuf, usize)>> {
    let mut files: Vec<PathBuf> = closed_files(dir).into_iter().map(|(_, p)| p).collect();
    files.push(dir.join("audit.jsonl"));
    let mut out = Vec::new();
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        for (i, line) in text.lines().enumerate() {
            match serde_json::from_str::<Json>(line) {
                Ok(v) if v.is_object() => out.push(Ok(v)),
                _ => out.push(Err((file.clone(), i + 1))),
            }
        }
    }
    out
}

/// The last recorded step of every update operation: operation id -> (from, to, stage,
/// result, reason code), in the order the operations first appear.
pub(crate) fn update_history(entries: &[Json]) -> Vec<(String, Json)> {
    let mut out: Vec<(String, Json)> = Vec::new();
    for e in entries.iter().filter(|e| e["event"] == "runtime_update") {
        let id = e["operation_id"].as_str().unwrap_or("").to_string();
        let last = json!({"from_version": e["from_version"], "to_version": e["to_version"], "stage": e["stage"], "result": e["result"], "reason_code": e["reason_code"]});
        match out.iter_mut().find(|(k, _)| *k == id) {
            Some(slot) => slot.1 = last,
            None => out.push((id, last)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("carat-audit-{tag}-{}", crate::winsys::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    fn entries(dir: &Path) -> Vec<Json> {
        read_all(dir).into_iter().map(|e| e.expect("every line is a JSON object")).collect()
    }
    /// Keeps `file` open for `ms` in a way that shuts others out (`share` = the Windows
    /// share mode: 0 nobody, 3 readers and writers but no rename). Returns once it is held.
    fn hold(file: PathBuf, share: u32, ms: u64) -> std::thread::JoinHandle<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let (tx, rx) = std::sync::mpsc::channel();
        let t = std::thread::spawn(move || {
            let f = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).share_mode(share).open(&file).expect("the test can take the file");
            tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(ms));
            drop(f);
        });
        rx.recv().unwrap();
        t
    }
    fn fresh(tag: &str) -> (PathBuf, Audit) {
        let dir = temp(tag);
        let audit = Audit::new(dir.join("audit.jsonl"), "r-1".into(), None);
        (dir, audit)
    }

    #[test]
    fn a_busy_log_that_frees_up_in_time_gets_the_entry_exactly_once() {
        let (dir, mut audit) = fresh("wait-ok");
        let held = hold(dir.join("audit.lock"), 0, 300);
        let started = Instant::now();
        audit.record_required("skill_start", json!({"execution_id": "x-1"})).expect("written after the wait");
        assert!(started.elapsed() >= Duration::from_millis(250), "it did wait");
        held.join().unwrap();
        audit.record("use", json!({"api": "FILE.READ"}));
        let all = entries(&dir);
        assert_eq!(all.iter().filter(|e| e["event"] == "skill_start").count(), 1);
        assert_eq!(all.len(), 2, "no entry twice");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_lock_and_the_file_share_one_waiting_time() {
        let (dir, mut audit) = fresh("wait-one-budget");
        audit.record("use", json!({"api": "FILE.READ"})); // the file exists
        audit.window = Duration::from_millis(700);
        // First the lock is busy for most of the budget, then the file stays busy: if each
        // step had its own 700 ms, this would take about 500 + 700 ms.
        let a = hold(dir.join("audit.lock"), 0, 500);
        let b = hold(dir.join("audit.jsonl"), 0, 2500);
        let started = Instant::now();
        let refused = audit.record_required("skill_start", json!({"execution_id": "x-1"})).expect_err("the log stays busy");
        let took = started.elapsed();
        assert_eq!(refused.halt, Some(Halt::Window), "the log's own waiting time ended it");
        assert!(took >= Duration::from_millis(650) && took < Duration::from_millis(1050), "one budget of 700 ms, took {took:?}");
        a.join().unwrap();
        b.join().unwrap();
        assert_eq!(entries(&dir).len(), 1, "nothing was written for the refused entry");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_deadline_from_outside_ends_the_wait_before_the_logs_own_time() {
        for by_call in [true, false] {
            let (dir, mut audit) = fresh("wait-deadline");
            let end = Instant::now() + Duration::from_millis(300);
            if by_call {
                audit.set_call_end(Some(end));
            } else {
                audit.set_run_bound(Bound { end: Some(end), cancel: None });
            }
            let held = hold(dir.join("audit.lock"), 0, 1500);
            let started = Instant::now();
            let refused = audit.record_required("skill_start", json!({"execution_id": "x-1"})).expect_err("busy past the deadline");
            let took = started.elapsed();
            assert_eq!(refused.halt, Some(Halt::Deadline));
            assert!(took >= Duration::from_millis(250) && took < Duration::from_millis(700), "ended at the deadline, not after 5 s: {took:?}");
            // Called again and again, the deadline is not pushed out: no more waiting at all.
            let started = Instant::now();
            assert_eq!(audit.record_required("skill_start", json!({"execution_id": "x-2"})).expect_err("still busy").halt, Some(Halt::Deadline));
            assert!(started.elapsed() < Duration::from_millis(150));
            held.join().unwrap();
            assert!(entries(&dir).is_empty());
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn near_the_boundary_the_earlier_of_the_logs_time_and_the_calls_deadline_ends_the_wait() {
        // The log's own time is 400 ms here; the call ends 200 ms before it, then 200 ms after it.
        for (call_ms, expected, low, high) in [(200u64, Halt::Deadline, 150u64, 380u64), (600, Halt::Window, 350, 580)] {
            let (dir, mut audit) = fresh("wait-boundary");
            audit.window = Duration::from_millis(400);
            audit.set_call_end(Some(Instant::now() + Duration::from_millis(call_ms)));
            let held = hold(dir.join("audit.lock"), 0, 1200);
            let started = Instant::now();
            let refused = audit.record_required("skill_start", json!({"execution_id": "x-1"})).expect_err("busy for longer than either");
            let took = started.elapsed();
            assert_eq!(refused.halt, Some(expected), "call deadline at {call_ms} ms");
            assert!(took >= Duration::from_millis(low) && took < Duration::from_millis(high), "call deadline at {call_ms} ms: ended after {took:?}");
            held.join().unwrap();
            assert!(entries(&dir).is_empty(), "nothing was written");
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn a_cancelled_run_does_not_wait_for_the_log() {
        // cancelled before the wait
        let (dir, mut audit) = fresh("wait-cancel");
        let cancel = Arc::new(AtomicBool::new(true));
        audit.set_run_bound(Bound { end: None, cancel: Some(cancel.clone()) });
        let held = hold(dir.join("audit.lock"), 0, 800);
        let started = Instant::now();
        assert_eq!(audit.record_required("skill_start", json!({"execution_id": "x-1"})).expect_err("busy").halt, Some(Halt::Cancelled));
        assert!(started.elapsed() < Duration::from_millis(150), "no wait at all");
        held.join().unwrap();
        // cancelled while waiting
        cancel.store(false, Ordering::Relaxed);
        let held = hold(dir.join("audit.lock"), 0, 2000);
        let flag = cancel.clone();
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(250));
            flag.store(true, Ordering::Relaxed);
        });
        let started = Instant::now();
        assert_eq!(audit.record_required("skill_start", json!({"execution_id": "x-2"})).expect_err("busy").halt, Some(Halt::Cancelled));
        let took = started.elapsed();
        assert!(took >= Duration::from_millis(200) && took < Duration::from_millis(600), "ended by the cancel: {took:?}");
        canceller.join().unwrap();
        held.join().unwrap();
        assert!(entries(&dir).is_empty());
        // A log that is free is still written when the run is ending: its last entries count.
        audit.record_required("skill_end", json!({"execution_id": "x-3"})).expect("free log, tried once");
        audit.set_run_bound(Bound { end: Some(Instant::now()), cancel: None });
        audit.record_required("skill_end", json!({"execution_id": "x-4"})).expect("free log, deadline passed, tried once");
        assert_eq!(entries(&dir).len(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_required_entry_is_still_tried_after_ordinary_entries_were_given_up() {
        let (dir, mut audit) = fresh("wait-latch");
        audit.window = Duration::from_millis(100);
        let held = hold(dir.join("audit.lock"), 0, 400);
        audit.record("use", json!({"api": "FILE.READ"})); // fails: warned once, ordinary entries stop
        held.join().unwrap();
        audit.record("use", json!({"api": "FILE.READ"}));
        assert!(entries(&dir).is_empty(), "ordinary entries stay off for this run");
        audit.record_required("skill_start", json!({"execution_id": "x-1"})).expect("the required entry is not skipped");
        let all = entries(&dir);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0]["event"], "skill_start");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn closing_a_file_waits_for_a_reader_on_the_same_budget() {
        let (dir, mut audit) = fresh("wait-rename");
        audit.max_bytes = 10; // every further entry closes the file first
        audit.record("use", json!({"api": "FILE.READ", "n": 1}));
        // A program that reads the file without allowing it to be renamed.
        let held = hold(dir.join("audit.jsonl"), 3, 300);
        let started = Instant::now();
        audit.record_required("use", json!({"api": "FILE.READ", "n": 2})).expect("closed and written after the reader left");
        assert!(started.elapsed() >= Duration::from_millis(250), "it waited for the rename");
        held.join().unwrap();
        assert_eq!(closed_files(&dir).len(), 1);
        let ns: Vec<i64> = entries(&dir).iter().map(|e| e["n"].as_i64().unwrap()).collect();
        assert_eq!(ns, vec![1, 2], "nothing lost, nothing twice");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn what_a_provider_reports_is_written_only_in_its_known_forms() {
        let (dir, mut audit) = fresh("reported");
        let check = |finish: Json, tokens: Json| json!({"api": "AI.SUMMARIZE", "result": "accepted", "reason": null, "chars": 5, "max_chars": null, "finish_reason": finish, "completion_tokens": tokens});
        audit.record("ai_output_check", check(json!("stop"), json!(33)));
        audit.record("ai_output_check", check(json!("length"), json!(512)));
        audit.record("ai_output_check", check(Json::Null, Json::Null));
        audit.record("ai_output_check", check(json!("made_up_marker"), json!(-1)));
        audit.record("ai_output_check", check(json!(7), json!("12")));
        audit.record("ai_output_check", check(json!({"a": 1}), json!(1.5)));
        let all = entries(&dir);
        assert_eq!((all[0]["finish_reason"].clone(), all[0]["completion_tokens"].clone()), (json!("stop"), json!(33)));
        assert_eq!(all[1]["finish_reason"], "length");
        assert!(all[0].get("omitted").is_none());
        // Not reported: null, written as null, nothing counted as omitted.
        assert!(all[2]["finish_reason"].is_null() && all[2].get("finish_reason").is_some() && all[2]["completion_tokens"].is_null() && all[2].get("omitted").is_none());
        assert!(all[2]["reason"].is_null() && all[2].get("reason").is_some() && all[2].get("max_chars").is_some(), "null is written, not left out");
        // Unknown text (even identifier-shaped) and wrong types: left out and counted; the rest stays.
        for e in &all[3..] {
            assert!(e.get("finish_reason").is_none() && e.get("completion_tokens").is_none(), "{e}");
            assert_eq!(e["omitted"], 2);
            assert_eq!((e["api"].clone(), e["result"].clone(), e["chars"].clone()), (json!("AI.SUMMARIZE"), json!("accepted"), json!(5)));
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    const DAY: i64 = 86_400;
    const T0: i64 = 1_797_000_000; // some time in 2026

    #[test]
    fn only_defined_fields_with_identifier_shaped_text_are_written() {
        let dir = temp("fields");
        let mut audit = Audit::new(dir.join("audit.jsonl"), "r-1".into(), Some("pub.app".into()));
        audit.program_version = Some("1.2.3".into());
        let canary = "CANARY-AUDIT-41c7";
        audit.record("denied", json!({"api": "FILE.READ", "code": "E_PATH_FORBIDDEN", "path": format!("C:\\secret\\{canary}.txt"), "detail": canary, "note": canary,
            "reason": format!("free text with {canary}"), "capabilities": ["fs.read", format!("not an id {canary}")], "count": 3, "ok": true, "nested": {"text": canary, "n": 1},
            "sources": {"temperature": "explicit", "other": canary}, "run_id": "forged", "event": "forged", "program_id": canary}));
        let text = std::fs::read_to_string(dir.join("audit.jsonl")).unwrap();
        assert!(!text.contains(canary) && !text.contains("secret") && !text.contains("forged"), "{text}");
        let e = &entries(&dir)[0];
        assert_eq!((e["event"].as_str(), e["run_id"].as_str(), e["program_id"].as_str(), e["program_version"].as_str()), (Some("denied"), Some("r-1"), Some("pub.app"), Some("1.2.3")));
        assert_eq!((e["api"].as_str(), e["code"].as_str(), e["count"].as_i64(), e["ok"].as_bool()), (Some("FILE.READ"), Some("E_PATH_FORBIDDEN"), Some(3), Some(true)));
        assert_eq!(e["capabilities"], json!(["fs.read"]));
        assert_eq!(e["sources"], json!({"temperature": "explicit"}));
        assert_eq!(e["nested"], json!({"n": 1}));
        // path, detail, note, reason, one list item, nested.text, sources.other,
        // and the three attempts to replace common fields with text.
        assert!(e["omitted"].as_u64().unwrap() >= 7, "{e}");
        // An id-shaped value in a field that is not defined for text is dropped too.
        audit.record("x", json!({"key": "review-analysis", "kb": "handbook", "candidates": ["e2e.purge"], "rejected_skill_ids": ["e2e.purge"]}));
        let e = &entries(&dir)[1];
        assert!(e.get("key").is_none() && e.get("kb").is_none() && e["candidates"] == json!([]) && e["omitted"] == 4, "{e}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_value_with_line_breaks_cannot_forge_an_entry() {
        let dir = temp("forge");
        let mut audit = Audit::new(dir.join("audit.jsonl"), "r-1".into(), None);
        let forged = "x\n{\"ts\":\"2026-01-01T00:00:00Z\",\"event\":\"approval\",\"choice\":\"remember\"}\n";
        // In a field that is not defined: dropped. In a defined field: not a token, dropped.
        audit.record("denied", json!({"detail": forged, "reason": forged, "api": forged}));
        audit.record("use", json!({"api": "FILE.READ"}));
        let text = std::fs::read_to_string(dir.join("audit.jsonl")).unwrap();
        assert_eq!(text.lines().count(), 2);
        let all = entries(&dir);
        assert_eq!(all.len(), 2);
        assert!(all.iter().all(|e| e["event"] != "approval"));
        assert_eq!(all[0]["omitted"], 3);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn references_are_stable_opaque_and_per_kind() {
        let dir = temp("refs");
        let mut a = Audit::new(dir.join("audit.jsonl"), "r-1".into(), None);
        let path = "C:\\Users\\someone\\CANARY-PATH\\report.txt";
        let r1 = a.reference("path", path);
        assert_eq!(r1.len(), 16);
        assert!(r1.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(r1, a.reference("path", path));
        assert_ne!(r1, a.reference("control", path));
        assert_ne!(r1, a.reference("path", "C:\\other"));
        // A second writer (another process would do the same) reads the same key.
        let mut b = Audit::new(dir.join("audit.jsonl"), "r-2".into(), None);
        assert_eq!(r1, b.reference("path", path));
        // The key file is sealed: neither the key nor the path is in it or in the log.
        a.record("delete", json!({"api": "FILE.DELETE", "path_ref": r1}));
        let key_file = std::fs::read(dir.join("audit.key")).unwrap();
        assert!(!String::from_utf8_lossy(&key_file).contains("CANARY"));
        assert!(!std::fs::read_to_string(dir.join("audit.jsonl")).unwrap().contains("CANARY"));
        // A key file that cannot be opened: no readable fallback.
        std::fs::write(dir.join("audit.key"), b"not a sealed key").unwrap();
        let mut c = Audit::new(dir.join("audit.jsonl"), "r-3".into(), None);
        let r3 = c.reference("path", path);
        assert!(r3 == "unavailable" || (r3.len() == 16 && r3 != r1), "{r3}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_log_that_another_program_holds_for_a_moment_is_waited_for() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("carat-audit-held-{}-{}", std::process::id(), crate::winsys::random_hex(4)));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("audit.jsonl");
        let mut audit = Audit::new(file.clone(), "r-1".into(), None);
        audit.record("first", json!({}));
        // Opened for reading with read sharing only: writers are shut out meanwhile.
        let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(&file).unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            drop(held);
        });
        audit.record("second", json!({}));
        release.join().unwrap();
        audit.record("third", json!({}));
        let text = std::fs::read_to_string(&file).unwrap();
        let events: Vec<&str> = text.lines().filter_map(|l| l.split("\"event\":\"").nth(1)).filter_map(|r| r.split('"').next()).collect();
        assert_eq!(events, ["first", "second", "third"], "no entry is lost and the log is not silenced");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn files_are_closed_by_day_and_by_size_and_removed_after_the_retention_time() {
        let dir = temp("rotate");
        let mut audit = Audit::new(dir.join("audit.jsonl"), "r-1".into(), None);
        audit.max_bytes = 600;
        audit.clock = Some(T0);
        for i in 0..10 {
            audit.record("use", json!({"api": "FILE.READ", "n": i}));
        }
        let day0 = crate::winsys::utc_iso(T0)[..10].to_string();
        let closed = closed_files(&dir);
        assert!(closed.len() >= 2 && closed.iter().all(|(d, _)| *d == day0), "{closed:?}");
        assert!(closed.iter().all(|(_, p)| std::fs::metadata(p).unwrap().len() <= 600));
        // Nothing lost, nothing twice, order kept across the files.
        let ns: Vec<i64> = entries(&dir).iter().map(|e| e["n"].as_i64().unwrap()).collect();
        assert_eq!(ns, (0..10).collect::<Vec<_>>());
        // The next day: the current file is closed under the day of its entries.
        audit.max_bytes = MAX_FILE_BYTES;
        audit.clock = Some(T0 + DAY);
        audit.record("use", json!({"api": "FILE.READ", "n": 10}));
        let day1 = crate::winsys::utc_iso(T0 + DAY)[..10].to_string();
        assert_eq!(first_day(&dir.join("audit.jsonl")), Some(day1));
        assert!(closed_files(&dir).iter().all(|(d, _)| *d == day0));
        assert_eq!(entries(&dir).len(), 11);
        // 30 days after day 0 the files of day 0 are still there; one day later they are gone.
        audit.clock = Some(T0 + 30 * DAY);
        audit.record("use", json!({"api": "FILE.READ", "n": 11}));
        assert!(closed_files(&dir).iter().any(|(d, _)| *d == day0));
        audit.clock = Some(T0 + 31 * DAY);
        audit.record("use", json!({"api": "FILE.READ", "n": 12}));
        assert!(closed_files(&dir).iter().all(|(d, _)| *d != day0), "{:?}", closed_files(&dir));
        // Files that are not audit files are never touched by the clean-up.
        std::fs::create_dir_all(dir.join("skills").join("executions")).unwrap();
        std::fs::write(dir.join("skills").join("executions").join("x-1.json"), br#"{"state":"unknown"}"#).unwrap();
        std::fs::write(dir.join("grants.json"), b"{}").unwrap();
        std::fs::write(dir.join("audit-notes.txt"), b"keep").unwrap();
        audit.clock = Some(T0 + 400 * DAY);
        audit.record("use", json!({"api": "FILE.READ", "n": 13}));
        assert!(dir.join("skills").join("executions").join("x-1.json").exists() && dir.join("grants.json").exists() && dir.join("audit-notes.txt").exists());
        assert_eq!(entries(&dir).len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Run by `several_processes_append_and_rotate_without_loss` in child processes.
    #[test]
    fn child_writer() {
        let (Ok(dir), Ok(id)) = (std::env::var("CARAT_AUDIT_TEST_DIR"), std::env::var("CARAT_AUDIT_TEST_WRITER")) else { return };
        let mut audit = Audit::new(PathBuf::from(dir).join("audit.jsonl"), format!("r-{id}"), None);
        audit.max_bytes = 4000;
        for n in 0..200 {
            audit.record_required("use", json!({"api": "FILE.READ", "n": n})).unwrap();
        }
    }

    #[test]
    fn several_processes_append_and_rotate_without_loss() {
        let dir = temp("procs");
        let exe = std::env::current_exe().unwrap();
        let children: Vec<std::process::Child> = (0..6)
            .map(|i| {
                std::process::Command::new(&exe)
                    .args(["--exact", "audit::tests::child_writer", "--nocapture"])
                    .env("CARAT_AUDIT_TEST_DIR", &dir)
                    .env("CARAT_AUDIT_TEST_WRITER", i.to_string())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .unwrap()
            })
            .collect();
        for mut c in children {
            assert!(c.wait().unwrap().success());
        }
        // 6 processes x 200 entries, files of at most 4000 bytes: every line is whole,
        // every entry is there exactly once, and each writer's entries are in order.
        let all = read_all(&dir);
        assert!(all.iter().all(Result::is_ok), "a damaged line");
        let all: Vec<Json> = all.into_iter().map(Result::unwrap).collect();
        assert_eq!(all.len(), 1200);
        assert!(closed_files(&dir).len() > 10);
        for i in 0..6 {
            let mine: Vec<i64> = all.iter().filter(|e| e["run_id"] == format!("r-{i}")).map(|e| e["n"].as_i64().unwrap()).collect();
            assert_eq!(mine, (0..200).collect::<Vec<_>>(), "writer {i}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_log_that_cannot_be_written_is_reported_to_the_caller_that_needs_it() {
        let dir = temp("unwritable");
        // The place of the log is taken by a directory: nothing can be appended.
        std::fs::create_dir_all(dir.join("audit.jsonl")).unwrap();
        let mut audit = Audit::new(dir.join("audit.jsonl"), "r-1".into(), None);
        assert!(audit.record_required("skill_start", json!({"execution_id": "x-1"})).is_err());
        // Best-effort entries do not fail the run (and do not panic).
        audit.record("use", json!({"api": "FILE.READ"}));
        audit.record("use", json!({"api": "FILE.READ"}));
        // Still refused later: a required entry is tried every time.
        assert!(audit.record_required("skill_start", json!({"execution_id": "x-2"})).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn update_steps_are_recorded_and_summarised_per_operation() {
        let dir = temp("update");
        let mut audit = Audit::new(dir.join("audit.jsonl"), "cli".into(), None);
        audit.runtime_update("u-1", "0.1.0", "0.1.1", "staged", "ok", None).unwrap();
        audit.runtime_update("u-1", "0.1.0", "0.1.1", "switched", "ok", None).unwrap();
        audit.runtime_update("u-1", "0.1.0", "0.1.1", "finished", "ok", None).unwrap();
        audit.runtime_update("u-2", "0.1.1", "0.1.2", "staged", "ok", None).unwrap();
        audit.runtime_update("u-2", "0.1.1", "0.1.2", "probe", "failed", Some("E_UPDATE_PROBE")).unwrap();
        audit.runtime_update("u-2", "0.1.1", "0.1.2", "rollback", "ok", Some("E_UPDATE_PROBE")).unwrap();
        assert!(audit.runtime_update("u-3", "0.1.2", "0.1.3", "made up", "ok", None).is_err());
        assert!(audit.runtime_update("u-3", "0.1.2", "0.1.3", "staged", "fine", None).is_err());
        let all = entries(&dir);
        assert_eq!(all.len(), 6);
        assert!(all.iter().all(|e| e.get("omitted").is_none()));
        let history = update_history(&all);
        assert_eq!(history.len(), 2);
        assert_eq!(history[0], ("u-1".to_string(), json!({"from_version": "0.1.0", "to_version": "0.1.1", "stage": "finished", "result": "ok", "reason_code": null})));
        assert_eq!(history[1].1["stage"], "rollback");
        assert_eq!(history[1].1["reason_code"], "E_UPDATE_PROBE");
        let _ = std::fs::remove_dir_all(dir);
    }
}
