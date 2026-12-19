//! Layout of an installed Carat and the part of an update that must work even when
//! the new Runtime does not: choosing the slot to start and undoing an interrupted
//! switch.
//!
//! ```text
//! <install root>\carat.exe                 the bootstrap (this crate's binary); fixed
//! <install root>\runtime\selection.json    which slot is active, which one is the previous
//! <install root>\runtime\journal.json      the one update / rollback operation in flight or last done
//! <install root>\runtime\update.lock       held (no sharing) by the process doing an operation
//! <install root>\runtime\a\carat.exe       a Runtime ("slot a"), with runtime.json beside it
//! <install root>\runtime\b\carat.exe       the other slot
//! ```
//!
//! The Runtime (`carat runtime update|rollback`) writes the slots, the selection and the
//! journal. The bootstrap only reads them, with one exception: when the journal says a
//! switch was begun and never finished, and nobody holds the lock (the process that was
//! switching is gone - a crash or a power cut), it writes back the selection recorded
//! in the journal before starting anything. It never writes into a slot and nothing
//! ever writes the bootstrap.
//!
//! Both sides use the types of this file, so there is one definition of the two files.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Value as Json, json};

pub const RUNTIME_DIR: &str = "runtime";
pub const SELECTION_FILE: &str = "selection.json";
pub const JOURNAL_FILE: &str = "journal.json";
pub const LOCK_FILE: &str = "update.lock";
/// File name of the Runtime executable inside a slot.
pub const RUNTIME_EXE: &str = "carat.exe";
/// File name of the bootstrap in the install root.
pub const BOOTSTRAP_EXE: &str = "carat.exe";
pub const SLOTS: [&str; 2] = ["a", "b"];

/// Reason recorded when an operation was undone because its process disappeared.
pub const REASON_INTERRUPTED: &str = "E_UPDATE_INTERRUPTED";

pub fn is_slot(name: &str) -> bool {
    SLOTS.contains(&name)
}

pub fn other_slot(name: &str) -> &'static str {
    if name == SLOTS[0] { SLOTS[1] } else { SLOTS[0] }
}

/// Which Runtime the bootstrap starts, and which one `carat runtime rollback` returns to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub active: String,
    pub previous: Option<String>,
    /// Counts every change of the selection.
    pub generation: u64,
}

impl Selection {
    pub fn from_json(doc: &Json) -> Result<Selection, String> {
        let bad = |what: &str| format!("selection: {what}");
        let map = doc.as_object().ok_or_else(|| bad("not an object"))?;
        if map.keys().any(|k| !["format", "active", "previous", "generation"].contains(&k.as_str())) {
            return Err(bad("unknown key"));
        }
        if map.get("format") != Some(&json!(1)) {
            return Err(bad("unsupported format"));
        }
        let active = map.get("active").and_then(Json::as_str).filter(|s| is_slot(s)).ok_or_else(|| bad("active must be a slot name"))?.to_string();
        let previous = match map.get("previous") {
            None | Some(Json::Null) => None,
            Some(p) => Some(p.as_str().filter(|s| is_slot(s) && *s != active).ok_or_else(|| bad("previous must be the other slot or null"))?.to_string()),
        };
        let generation = map.get("generation").and_then(Json::as_u64).ok_or_else(|| bad("generation must be a whole number"))?;
        Ok(Selection { active, previous, generation })
    }

    pub fn to_json(&self) -> Json {
        json!({"format": 1, "active": self.active, "previous": self.previous, "generation": self.generation})
    }

    pub fn read(dir: &Path) -> Result<Selection, String> {
        let file = dir.join(SELECTION_FILE);
        let bytes = std::fs::read(&file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
        let doc: Json = serde_json::from_slice(&bytes).map_err(|e| format!("{} is damaged: {e}", file.display()))?;
        Selection::from_json(&doc).map_err(|e| format!("{} is damaged: {e}", file.display()))
    }

    pub fn write(&self, dir: &Path) -> Result<(), String> {
        write_atomic(&dir.join(SELECTION_FILE), &pretty(&self.to_json()))
    }
}

/// States of an operation, in order. `SWITCHING` and `PROBING` are the two in which the
/// selection may already name the new slot although the operation is not finished.
pub mod state {
    /// Verified and approved; the target slot is being written.
    pub const STAGING: &str = "staging";
    /// The target slot is complete and verified on disk. The selection is untouched.
    pub const STAGED: &str = "staged";
    /// The selection is about to be, or has just been, changed.
    pub const SWITCHING: &str = "switching";
    /// The selection names the new slot; its start-up probe is running.
    pub const PROBING: &str = "probing";
    pub const COMMITTED: &str = "committed";
    pub const ROLLED_BACK: &str = "rolled_back";
    /// Given up before the selection was touched.
    pub const ABANDONED: &str = "abandoned";
    pub const ALL: &[&str] = &[STAGING, STAGED, SWITCHING, PROBING, COMMITTED, ROLLED_BACK, ABANDONED];
}

/// One update or manual rollback. There is one journal file; a new operation replaces
/// the record of the last one, which is finished by then (history is in the audit log).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Journal {
    pub operation_id: String,
    /// "update" or "rollback".
    pub kind: String,
    pub from_slot: String,
    pub from_version: String,
    pub to_slot: String,
    pub to_version: String,
    pub state: String,
    /// The selection to write back if the operation does not finish.
    pub recover_to: Selection,
    pub started_unix: u64,
    pub updated_unix: u64,
    pub reason_code: Option<String>,
    /// "bootstrap" when the bootstrap undid the switch.
    pub recovered_by: Option<String>,
    /// The outcome is not in the audit log yet (the bootstrap does not write the log;
    /// the next Runtime that starts does, then clears this).
    pub audit_pending: bool,
}

impl Journal {
    pub fn from_json(doc: &Json) -> Result<Journal, String> {
        let bad = |what: &str| format!("journal: {what}");
        let map = doc.as_object().ok_or_else(|| bad("not an object"))?;
        if map.get("format") != Some(&json!(1)) {
            return Err(bad("unsupported format"));
        }
        let text = |key: &str| map.get(key).and_then(Json::as_str).map(str::to_string).ok_or_else(|| bad(&format!("{key} must be text")));
        let slot = |key: &str| text(key).and_then(|s| if is_slot(&s) { Ok(s) } else { Err(bad(&format!("{key} must be a slot name"))) });
        let optional = |key: &str| match map.get(key) {
            None | Some(Json::Null) => Ok(None),
            Some(v) => v.as_str().map(|s| Some(s.to_string())).ok_or_else(|| bad(&format!("{key} must be text or null"))),
        };
        let number = |key: &str| map.get(key).and_then(Json::as_u64).ok_or_else(|| bad(&format!("{key} must be a whole number")));
        let kind = text("kind")?;
        if kind != "update" && kind != "rollback" {
            return Err(bad("kind must be update or rollback"));
        }
        let state = text("state")?;
        if !state::ALL.contains(&state.as_str()) {
            return Err(bad("unknown state"));
        }
        let (from_slot, to_slot) = (slot("from_slot")?, slot("to_slot")?);
        if from_slot == to_slot {
            return Err(bad("from_slot and to_slot are the same"));
        }
        Ok(Journal {
            operation_id: text("operation_id")?,
            kind,
            from_slot,
            from_version: text("from_version")?,
            to_slot,
            to_version: text("to_version")?,
            state,
            recover_to: Selection::from_json(map.get("recover_to").ok_or_else(|| bad("recover_to is missing"))?)?,
            started_unix: number("started_unix")?,
            updated_unix: number("updated_unix")?,
            reason_code: optional("reason_code")?,
            recovered_by: optional("recovered_by")?,
            audit_pending: map.get("audit_pending").and_then(Json::as_bool).unwrap_or(false),
        })
    }

    pub fn to_json(&self) -> Json {
        json!({
            "format": 1, "operation_id": self.operation_id, "kind": self.kind,
            "from_slot": self.from_slot, "from_version": self.from_version, "to_slot": self.to_slot, "to_version": self.to_version,
            "state": self.state, "recover_to": self.recover_to.to_json(),
            "started_unix": self.started_unix, "updated_unix": self.updated_unix,
            "reason_code": self.reason_code, "recovered_by": self.recovered_by, "audit_pending": self.audit_pending,
        })
    }

    /// `Ok(None)`: no operation was ever recorded.
    pub fn read(dir: &Path) -> Result<Option<Journal>, String> {
        let file = dir.join(JOURNAL_FILE);
        let bytes = match std::fs::read(&file) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
        };
        let doc: Json = serde_json::from_slice(&bytes).map_err(|e| format!("{} is damaged: {e}", file.display()))?;
        Journal::from_json(&doc).map(Some).map_err(|e| format!("{} is damaged: {e}", file.display()))
    }

    pub fn write(&mut self, dir: &Path) -> Result<(), String> {
        self.updated_unix = unix_now();
        write_atomic(&dir.join(JOURNAL_FILE), &pretty(&self.to_json()))
    }

    /// The selection may name the new slot although the operation is not finished.
    pub fn in_switch(&self) -> bool {
        self.state == state::SWITCHING || self.state == state::PROBING
    }

    /// Begun and neither committed, rolled back nor abandoned.
    pub fn unfinished(&self) -> bool {
        matches!(self.state.as_str(), state::STAGING | state::STAGED | state::SWITCHING | state::PROBING)
    }
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn pretty(doc: &Json) -> Vec<u8> {
    let mut bytes = serde_json::to_vec_pretty(doc).expect("serializable");
    bytes.push(b'\n');
    bytes
}

/// Replace `path` so that a reader - also after a power cut - finds the old content or
/// the new one, never a part: the new content is written to a temporary file in the
/// same directory, flushed to the disk, and renamed over the old file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(format!(".tmp-{}", std::process::id()));
    let tmp = path.with_file_name(name);
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    };
    write().map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot write {}: {e}", path.display())
    })
}

/// The right to run an update / rollback operation or to undo one. Held as long as the
/// value lives; Windows releases it when the process ends, however it ends.
#[derive(Debug)]
pub struct Lock(#[allow(dead_code)] std::fs::File);

/// `Ok(None)`: another process holds the lock.
pub fn try_lock(dir: &Path) -> Result<Option<Lock>, String> {
    use std::os::windows::fs::OpenOptionsExt;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    let file = dir.join(LOCK_FILE);
    match std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).share_mode(0).open(&file) {
        Ok(f) => Ok(Some(Lock(f))),
        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => Ok(None),
        Err(e) => Err(format!("cannot open {}: {e}", file.display())),
    }
}

/// What the bootstrap decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// The slot to start.
    pub slot: String,
    /// The bootstrap wrote the selection back because an operation was interrupted.
    pub recovered: bool,
    /// An operation is running in another process; the slot it started from is used.
    pub operation_running: bool,
}

/// Decide which slot to start, undoing an interrupted switch first. `dir` is the
/// `runtime` directory. An unreadable or damaged selection or journal is an error: the
/// bootstrap does not guess which Runtime is safe to start.
pub fn decide(dir: &Path) -> Result<Decision, String> {
    let selection = Selection::read(dir)?;
    let Some(journal) = Journal::read(dir)? else {
        return Ok(Decision { slot: selection.active, recovered: false, operation_running: false });
    };
    if !journal.in_switch() {
        return Ok(Decision { slot: selection.active, recovered: false, operation_running: false });
    }
    let Some(_lock) = try_lock(dir)? else {
        // The operation is alive. Until it commits, the Runtime it started from serves.
        return Ok(Decision { slot: journal.from_slot, recovered: false, operation_running: true });
    };
    // Under the lock: the operation may have finished between the read and the lock.
    let Some(mut journal) = Journal::read(dir)? else {
        return Err("the update journal disappeared while it was being read".to_string());
    };
    if !journal.in_switch() {
        return Ok(Decision { slot: Selection::read(dir)?.active, recovered: false, operation_running: false });
    }
    // Selection first, journal second: if this is interrupted too, the journal still
    // says "in switch" and the next start does the same again.
    let mut back = journal.recover_to.clone();
    back.generation = Selection::read(dir)?.generation.max(back.generation) + 1;
    back.write(dir)?;
    journal.state = state::ROLLED_BACK.to_string();
    journal.reason_code = Some(REASON_INTERRUPTED.to_string());
    journal.recovered_by = Some("bootstrap".to_string());
    journal.audit_pending = true;
    journal.write(dir)?;
    Ok(Decision { slot: back.active, recovered: true, operation_running: false })
}

/// The Runtime executable of a slot.
pub fn runtime_exe(dir: &Path, slot: &str) -> PathBuf {
    dir.join(slot).join(RUNTIME_EXE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("carat-bootstrap-{tag}-{}-{}", std::process::id(), unix_now()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    fn sel(active: &str, previous: Option<&str>, generation: u64) -> Selection {
        Selection { active: active.into(), previous: previous.map(str::to_string), generation }
    }
    fn journal(kind: &str, state: &str, recover_to: Selection) -> Journal {
        Journal {
            operation_id: "u-1".into(), kind: kind.into(), from_slot: "a".into(), from_version: "1".into(), to_slot: "b".into(), to_version: "2".into(),
            state: state.into(), recover_to, started_unix: 1, updated_unix: 1, reason_code: None, recovered_by: None, audit_pending: false,
        }
    }

    #[test]
    fn selection_and_journal_survive_a_round_trip_and_reject_what_they_do_not_know() {
        let s = sel("b", Some("a"), 7);
        assert_eq!(Selection::from_json(&s.to_json()).unwrap(), s);
        let j = journal("update", state::PROBING, sel("a", None, 3));
        assert_eq!(Journal::from_json(&j.to_json()).unwrap(), j);
        for bad in [
            json!({"format": 2, "active": "a", "previous": null, "generation": 1}),
            json!({"format": 1, "active": "c", "previous": null, "generation": 1}),
            json!({"format": 1, "active": "..\\x", "previous": null, "generation": 1}),
            json!({"format": 1, "active": "a", "previous": "a", "generation": 1}),
            json!({"format": 1, "active": "a", "previous": null, "generation": 1, "exe": "x"}),
            json!({"format": 1, "active": "a", "previous": null}),
            json!([]),
        ] {
            assert!(Selection::from_json(&bad).is_err(), "{bad}");
        }
        let mut doc = j.to_json();
        doc["state"] = json!("half");
        assert!(Journal::from_json(&doc).is_err());
        let mut doc = j.to_json();
        doc["to_slot"] = json!("a");
        assert!(Journal::from_json(&doc).is_err());
    }

    #[test]
    fn without_a_journal_or_with_a_finished_one_the_active_slot_starts_and_nothing_is_written() {
        let dir = temp("plain");
        sel("a", None, 1).write(&dir).unwrap();
        assert_eq!(decide(&dir).unwrap(), Decision { slot: "a".into(), recovered: false, operation_running: false });
        for finished in [state::COMMITTED, state::ROLLED_BACK, state::ABANDONED, state::STAGING, state::STAGED] {
            let mut j = journal("update", finished, sel("a", None, 1));
            j.write(&dir).unwrap();
            let before = (std::fs::read(dir.join(SELECTION_FILE)).unwrap(), std::fs::read(dir.join(JOURNAL_FILE)).unwrap());
            assert_eq!(decide(&dir).unwrap().slot, "a", "{finished}");
            assert_eq!(before, (std::fs::read(dir.join(SELECTION_FILE)).unwrap(), std::fs::read(dir.join(JOURNAL_FILE)).unwrap()), "{finished}: nothing may be written");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_interrupted_switch_is_undone_whichever_side_of_the_selection_write_it_stopped_on() {
        // Power cut after the journal said "switching" but before the selection changed,
        // after the selection changed, and during the probe.
        for (state_at_cut, selection_at_cut) in [(state::SWITCHING, sel("a", None, 4)), (state::SWITCHING, sel("b", Some("a"), 5)), (state::PROBING, sel("b", Some("a"), 5))] {
            let dir = temp("cut");
            selection_at_cut.write(&dir).unwrap();
            journal("update", state_at_cut, sel("a", None, 4)).write(&dir).unwrap();
            let d = decide(&dir).unwrap();
            assert_eq!((d.slot.as_str(), d.recovered, d.operation_running), ("a", true, false));
            let after = Selection::read(&dir).unwrap();
            assert_eq!((after.active.as_str(), after.previous.as_deref()), ("a", None));
            assert!(after.generation > selection_at_cut.generation, "the generation moves forward, also when going back");
            let j = Journal::read(&dir).unwrap().unwrap();
            assert_eq!((j.state.as_str(), j.reason_code.as_deref(), j.recovered_by.as_deref(), j.audit_pending), (state::ROLLED_BACK, Some(REASON_INTERRUPTED), Some("bootstrap"), true));
            // A second start changes nothing more.
            let files = (std::fs::read(dir.join(SELECTION_FILE)).unwrap(), std::fs::read(dir.join(JOURNAL_FILE)).unwrap());
            assert_eq!(decide(&dir).unwrap(), Decision { slot: "a".into(), recovered: false, operation_running: false });
            assert_eq!(files, (std::fs::read(dir.join(SELECTION_FILE)).unwrap(), std::fs::read(dir.join(JOURNAL_FILE)).unwrap()));
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn an_interrupted_manual_rollback_returns_to_the_selection_it_started_from() {
        let dir = temp("manual");
        sel("b", Some("a"), 9).write(&dir).unwrap();
        // The rollback went from slot a (active) to slot b; before it, b was the previous slot.
        journal("rollback", state::PROBING, sel("a", Some("b"), 8)).write(&dir).unwrap();
        assert_eq!(decide(&dir).unwrap().slot, "a");
        let after = Selection::read(&dir).unwrap();
        assert_eq!((after.active.as_str(), after.previous.as_deref()), ("a", Some("b")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn while_the_operation_is_alive_the_old_slot_serves_and_nothing_is_undone() {
        let dir = temp("alive");
        sel("b", Some("a"), 5).write(&dir).unwrap();
        journal("update", state::PROBING, sel("a", None, 4)).write(&dir).unwrap();
        let held = try_lock(&dir).unwrap().expect("free");
        assert!(try_lock(&dir).unwrap().is_none(), "the lock is exclusive");
        assert_eq!(decide(&dir).unwrap(), Decision { slot: "a".into(), recovered: false, operation_running: true });
        assert_eq!(Selection::read(&dir).unwrap().active, "b", "the running operation's selection is left alone");
        assert_eq!(Journal::read(&dir).unwrap().unwrap().state, state::PROBING);
        drop(held);
        assert!(decide(&dir).unwrap().recovered, "once the holder is gone the switch is undone");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn damaged_files_stop_the_start_instead_of_being_guessed_around() {
        let dir = temp("damaged");
        assert!(decide(&dir).is_err(), "no selection");
        std::fs::write(dir.join(SELECTION_FILE), b"{\"format\": 1, \"active\": \"a\"").unwrap();
        assert!(decide(&dir).unwrap_err().contains("damaged"));
        sel("a", None, 1).write(&dir).unwrap();
        std::fs::write(dir.join(JOURNAL_FILE), b"not json").unwrap();
        assert!(decide(&dir).unwrap_err().contains("damaged"));
        assert_eq!(Selection::read(&dir).unwrap(), sel("a", None, 1), "nothing was changed");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn atomic_write_leaves_no_temporary_file() {
        let dir = temp("atomic");
        write_atomic(&dir.join("x.json"), b"one").unwrap();
        write_atomic(&dir.join("x.json"), b"two").unwrap();
        assert_eq!(std::fs::read(dir.join("x.json")).unwrap(), b"two");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
