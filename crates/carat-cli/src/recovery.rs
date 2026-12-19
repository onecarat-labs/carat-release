//! Crash recovery for what the Runtime itself starts, and validation of a managed
//! provider after a change.
//!
//! **Which services.** Only an AI engine the Runtime starts (`managed_process`
//! provider, key `ai:<provider id>`) and an external Skill executable the Runtime
//! launches (key `skill:<skill id>`). A local endpoint somebody else runs is never
//! started, stopped or restarted by the Runtime and has no entry here.
//!
//! **Restart is not re-execution.** A crash ends the call that was under way: the model
//! call fails, the Skill execution becomes `unknown`. Nothing is sent again. What the
//! Runtime does afterwards is to start the service again for the *next* call, and that
//! only up to the limit: after [`CRASH_LIMIT`] crashes in a row the circuit opens, the
//! fact is stored, and further calls are refused without starting anything.
//!
//! **Re-enabling.** An open circuit closes only through a health check: a common part
//! (the registered files are still the registered ones) and a service-specific part
//! (the engine becomes ready and lists its models; the Skill's declared side-effect-free
//! status probe answers). The check is not attempted before [`COOL_DOWN`] has passed
//! since the circuit opened or since the last failed check, so there is no restart loop.
//!
//! **Validation after a change.** A managed provider is used only when the stored
//! validation was made on this computer for exactly the present registration, engine
//! executable, model file, the files next to the engine and the display driver versions.
//! Otherwise it is validated first. A validation from another computer or from before a
//! change is never taken over. (An engine or model file that differs from the
//! registration is refused outright elsewhere: it must be registered again.)

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::state::StateDirs;

/// Crashes in a row (the first start and the restarts after it) after which the
/// circuit opens.
pub const CRASH_LIMIT: u32 = 3;
/// Seconds an open circuit stays shut before a health check may be tried (again).
pub const COOL_DOWN: u64 = 60;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Validation {
    pub machine: String,
    pub registered_utc: String,
    pub exe_sha256: String,
    pub model_sha256: String,
    pub companions: String,
    pub gpu_drivers: String,
    pub validated_unix: u64,
    /// How the engine's model list named the registered model when this validation
    /// passed ("model_file_path", "model_file_name", "model_file_stem" or
    /// "registered_model_id"). Absent in records written before this was checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listed_as: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Service {
    #[serde(default)]
    pub consecutive_crashes: u32,
    /// "closed" (usable) or "open" (refused until a health check passes).
    #[serde(default)]
    pub circuit: String,
    /// When the circuit opened, or when a health check last failed.
    #[serde(default)]
    pub opened_unix: Option<u64>,
    #[serde(default)]
    pub last_crash_unix: Option<u64>,
    /// A code, never free text.
    #[serde(default)]
    pub last_reason: Option<String>,
    #[serde(default)]
    pub health_checks_failed: u32,
    /// The execution whose crash opened the circuit (Skills): its status probe is the
    /// service-specific health check.
    #[serde(default)]
    pub last_execution_id: Option<String>,
    #[serde(default)]
    pub validation: Option<Validation>,
}

impl Service {
    pub fn is_open(&self) -> bool {
        self.circuit == "open"
    }
}

/// What may happen when a service is about to be used.
#[derive(Debug, Clone, PartialEq)]
pub enum Admission {
    /// Closed circuit: start it.
    Start,
    /// Open circuit, cool-down over: a health check decides; nothing else is started.
    HealthCheckFirst,
    /// Open circuit: nothing is started.
    Refused { retry_after_s: u64 },
}

pub fn admission(service: &Service, now: u64) -> Admission {
    if !service.is_open() {
        return Admission::Start;
    }
    // An open circuit without a time is treated as opened now: never as "long ago".
    let since = service.opened_unix.unwrap_or(now);
    let waited = now.saturating_sub(since);
    if waited >= COOL_DOWN { Admission::HealthCheckFirst } else { Admission::Refused { retry_after_s: COOL_DOWN - waited } }
}

/// Counts one crash. True when this crash opened the circuit.
pub fn note_crash(service: &mut Service, now: u64, reason: &str) -> bool {
    service.consecutive_crashes = service.consecutive_crashes.saturating_add(1);
    service.last_crash_unix = Some(now);
    service.last_reason = Some(reason.to_string());
    if service.consecutive_crashes >= CRASH_LIMIT && !service.is_open() {
        service.circuit = "open".to_string();
        service.opened_unix = Some(now);
        return true;
    }
    false
}

/// A call that ran to its end without a crash. Does not close an open circuit: only
/// a health check does.
pub fn note_ok(service: &mut Service) {
    if !service.is_open() {
        service.consecutive_crashes = 0;
    }
}

pub fn note_health(service: &mut Service, passed: bool, now: u64) {
    if passed {
        service.circuit = "closed".to_string();
        service.consecutive_crashes = 0;
        service.opened_unix = None;
        service.health_checks_failed = 0;
    } else {
        service.circuit = "open".to_string();
        service.opened_unix = Some(now);
        service.health_checks_failed = service.health_checks_failed.saturating_add(1);
    }
}

/// What a validation is valid for. `gpu_drivers` is "unknown" when the display driver
/// versions cannot be read; a validation is then never taken as still valid.
#[derive(Debug, Clone, PartialEq)]
pub struct Fingerprint {
    pub machine: String,
    pub registered_utc: String,
    pub exe_sha256: String,
    pub model_sha256: String,
    pub companions: String,
    pub gpu_drivers: String,
}

/// Why the provider must be validated before use; None when the stored validation
/// covers exactly the present state.
pub fn validation_needed(stored: Option<&Validation>, now: &Fingerprint) -> Option<&'static str> {
    let Some(v) = stored else { return Some("never_validated") };
    if now.machine == "unknown" || v.machine != now.machine {
        return Some("machine_changed");
    }
    if v.registered_utc != now.registered_utc {
        return Some("registration_changed");
    }
    if v.exe_sha256 != now.exe_sha256 {
        return Some("engine_changed");
    }
    if v.model_sha256 != now.model_sha256 {
        return Some("model_changed");
    }
    if v.companions != now.companions {
        return Some("engine_files_changed");
    }
    if now.gpu_drivers == "unknown" {
        return Some("gpu_driver_unknown");
    }
    if v.gpu_drivers != now.gpu_drivers {
        return Some("gpu_driver_changed");
    }
    None
}

pub fn validated(now: &Fingerprint, at: u64) -> Validation {
    Validation {
        machine: now.machine.clone(),
        registered_utc: now.registered_utc.clone(),
        exe_sha256: now.exe_sha256.clone(),
        model_sha256: now.model_sha256.clone(),
        companions: now.companions.clone(),
        gpu_drivers: now.gpu_drivers.clone(),
        validated_unix: at,
        listed_as: None,
    }
}

fn short_hash(purpose: &str, text: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::new().chain_update(purpose.as_bytes()).chain_update([0u8]).chain_update(text.as_bytes()).finalize();
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// The present state of a managed provider and this computer. Reads only: the
/// registration, the computer's identifier and the display driver versions (both as
/// short hashes; the identifier itself is not stored).
pub fn fingerprint(provider: &crate::ai::Provider) -> Fingerprint {
    let machine = crate::winsys::machine_guid().map(|g| short_hash("carat-machine/1", &g)).unwrap_or_else(|_| "unknown".to_string());
    let gpu_drivers = crate::winsys::display_driver_versions().map(|v| short_hash("carat-display-drivers/1", &v.join("\n"))).unwrap_or_else(|_| "unknown".to_string());
    let companions: Vec<String> = provider.companions.iter().map(|c| format!("{}:{}", c.name.to_lowercase(), c.sha256)).collect();
    Fingerprint {
        machine,
        registered_utc: provider.registered_utc.clone(),
        exe_sha256: provider.exe_sha256.clone().unwrap_or_default(),
        model_sha256: provider.model_sha256.clone().unwrap_or_default(),
        companions: short_hash("carat-companions/1", &companions.join("\n")),
        gpu_drivers,
    }
}

pub fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct StoreFile {
    version: u32,
    #[serde(default)]
    services: BTreeMap<String, Service>,
}

/// `<state>\recovery\services.json`. Every change is made under a lock and written
/// atomically; a file that cannot be read is an error, never "no entries".
pub struct Store {
    file: PathBuf,
}

impl Store {
    pub fn new(dirs: &StateDirs) -> Store {
        Store { file: dirs.state.join("recovery").join("services.json") }
    }

    pub fn at(file: PathBuf) -> Store {
        Store { file }
    }

    fn read(&self) -> Result<StoreFile, String> {
        match std::fs::read(&self.file) {
            Ok(bytes) => {
                let parsed: StoreFile = serde_json::from_slice(&bytes).map_err(|e| format!("the recovery record {} is damaged ({e})", self.file.display()))?;
                if parsed.version != 1 {
                    return Err(format!("the recovery record {} has an unknown version", self.file.display()));
                }
                Ok(parsed)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(StoreFile { version: 1, services: BTreeMap::new() }),
            Err(e) => Err(format!("cannot read the recovery record {}: {e}", self.file.display())),
        }
    }

    pub fn get(&self, key: &str) -> Result<Service, String> {
        Ok(self.read()?.services.get(key).cloned().unwrap_or_default())
    }

    pub fn all(&self) -> Result<BTreeMap<String, Service>, String> {
        Ok(self.read()?.services)
    }

    /// Changes one entry under the lock and returns what `change` returns.
    pub fn update<R>(&self, key: &str, change: impl FnOnce(&mut Service) -> R) -> Result<R, String> {
        let _lock = crate::skill::lock_state(&self.file.with_extension("lock"))?;
        let mut file = self.read()?;
        let service = file.services.entry(key.to_string()).or_default();
        let out = change(service);
        let bytes = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?;
        crate::skill::atomic_write(&self.file, &bytes)?;
        Ok(out)
    }

    /// Forgets an entry (the service was registered anew by a person).
    pub fn forget(&self, key: &str) -> Result<(), String> {
        if !self.file.exists() {
            return Ok(());
        }
        let _lock = crate::skill::lock_state(&self.file.with_extension("lock"))?;
        let mut file = self.read()?;
        if file.services.remove(key).is_some() {
            let bytes = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?;
            crate::skill::atomic_write(&self.file, &bytes)?;
        }
        Ok(())
    }
}

pub fn ai_key(provider_id: &str) -> String {
    format!("ai:{provider_id}")
}

pub fn skill_key(skill_id: &str) -> String {
    format!("skill:{skill_id}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_circuit_opens_at_the_limit_and_not_before() {
        let mut s = Service::default();
        assert_eq!(admission(&s, 100), Admission::Start);
        for n in 1..CRASH_LIMIT {
            assert!(!note_crash(&mut s, 100 + n as u64, "ended_before_ready"), "crash {n} does not open the circuit");
            assert_eq!(admission(&s, 100 + n as u64), Admission::Start, "a restart is allowed after crash {n}");
        }
        assert!(note_crash(&mut s, 200, "ended_before_ready"), "the crash at the limit opens it");
        assert!(s.is_open());
        assert_eq!(s.consecutive_crashes, CRASH_LIMIT);
        assert_eq!(admission(&s, 200), Admission::Refused { retry_after_s: COOL_DOWN });
        assert_eq!(admission(&s, 200 + COOL_DOWN - 1), Admission::Refused { retry_after_s: 1 });
        // Further crashes cannot happen (nothing is started), but counting one more
        // neither re-opens nor moves the time.
        assert!(!note_crash(&mut s, 210, "x"));
        assert_eq!(s.opened_unix, Some(200));
    }

    #[test]
    fn a_completed_call_resets_the_count_only_while_closed() {
        let mut s = Service::default();
        note_crash(&mut s, 1, "x");
        note_crash(&mut s, 2, "x");
        note_ok(&mut s);
        assert_eq!(s.consecutive_crashes, 0);
        for n in 0..CRASH_LIMIT {
            note_crash(&mut s, 10 + n as u64, "x");
        }
        note_ok(&mut s);
        assert!(s.is_open(), "only a health check closes an open circuit");
        assert_eq!(s.consecutive_crashes, CRASH_LIMIT);
    }

    #[test]
    fn only_a_health_check_after_the_cool_down_reopens_use() {
        let mut s = Service::default();
        for n in 0..CRASH_LIMIT {
            note_crash(&mut s, n as u64, "x");
        }
        let opened = s.opened_unix.unwrap();
        assert_eq!(admission(&s, opened + COOL_DOWN), Admission::HealthCheckFirst);
        // A failed check: the wait starts again, the circuit stays open.
        note_health(&mut s, false, opened + COOL_DOWN);
        assert!(s.is_open());
        assert_eq!(s.health_checks_failed, 1);
        assert_eq!(admission(&s, opened + COOL_DOWN + 1), Admission::Refused { retry_after_s: COOL_DOWN - 1 });
        assert_eq!(admission(&s, opened + 2 * COOL_DOWN), Admission::HealthCheckFirst);
        note_health(&mut s, true, opened + 2 * COOL_DOWN);
        assert!(!s.is_open());
        assert_eq!((s.consecutive_crashes, s.health_checks_failed, s.opened_unix), (0, 0, None));
        assert_eq!(admission(&s, opened + 2 * COOL_DOWN), Admission::Start);
        // An open circuit whose time is missing is not taken as old.
        let odd = Service { circuit: "open".into(), ..Service::default() };
        assert_eq!(admission(&odd, 1_000_000), Admission::Refused { retry_after_s: COOL_DOWN });
    }

    fn print() -> Fingerprint {
        Fingerprint { machine: "m1".into(), registered_utc: "2026-01-01T00:00:00Z".into(), exe_sha256: "e1".into(), model_sha256: "o1".into(), companions: "c1".into(), gpu_drivers: "g1".into() }
    }

    #[test]
    fn a_validation_counts_only_for_exactly_the_present_state() {
        let now = print();
        assert_eq!(validation_needed(None, &now), Some("never_validated"));
        let v = validated(&now, 5);
        assert_eq!(validation_needed(Some(&v), &now), None);
        let changed = |f: &dyn Fn(&mut Fingerprint)| {
            let mut other = print();
            f(&mut other);
            validation_needed(Some(&v), &other)
        };
        assert_eq!(changed(&|f| f.machine = "m2".into()), Some("machine_changed"));
        assert_eq!(changed(&|f| f.machine = "unknown".into()), Some("machine_changed"));
        assert_eq!(changed(&|f| f.registered_utc = "2026-02-02T00:00:00Z".into()), Some("registration_changed"));
        assert_eq!(changed(&|f| f.exe_sha256 = "e2".into()), Some("engine_changed"));
        assert_eq!(changed(&|f| f.model_sha256 = "o2".into()), Some("model_changed"));
        assert_eq!(changed(&|f| f.companions = "c2".into()), Some("engine_files_changed"));
        assert_eq!(changed(&|f| f.gpu_drivers = "g2".into()), Some("gpu_driver_changed"));
        assert_eq!(changed(&|f| f.gpu_drivers = "unknown".into()), Some("gpu_driver_unknown"));
        // A validation stored while the drivers were unreadable never counts later.
        let mut blind = print();
        blind.gpu_drivers = "unknown".into();
        let v2 = validated(&blind, 6);
        assert_eq!(validation_needed(Some(&v2), &blind), Some("gpu_driver_unknown"));
        assert_eq!(validation_needed(Some(&v2), &now), Some("gpu_driver_changed"));
    }

    #[test]
    fn the_record_is_stored_and_a_damaged_one_is_an_error() {
        let dir = std::env::temp_dir().join(format!("carat-recovery-{}-{}", std::process::id(), crate::winsys::random_hex(4)));
        let store = Store::at(dir.join("recovery").join("services.json"));
        assert_eq!(store.get("ai:x").unwrap(), Service::default(), "no file: no entries");
        let opened = store.update("ai:x", |s| (0..CRASH_LIMIT).map(|n| note_crash(s, n as u64, "ended_before_ready")).last().unwrap()).unwrap();
        assert!(opened);
        let again = Store::at(dir.join("recovery").join("services.json"));
        assert!(again.get("ai:x").unwrap().is_open(), "the open circuit is still there for the next process");
        assert_eq!(again.get("skill:y").unwrap(), Service::default());
        again.forget("ai:x").unwrap();
        assert_eq!(again.get("ai:x").unwrap(), Service::default());
        std::fs::write(dir.join("recovery").join("services.json"), b"{ not json").unwrap();
        assert!(again.get("ai:x").unwrap_err().contains("damaged"));
        assert!(again.update("ai:x", |s| note_ok(s)).unwrap_err().contains("damaged"), "a damaged record is not overwritten");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
