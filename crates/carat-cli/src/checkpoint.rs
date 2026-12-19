//! Program checkpoints: `RUNTIME.CHECKPOINT_SAVE` / `_LOAD` / `_DELETE`.
//!
//! A checkpoint is a dict the program saved explicitly. Nothing is saved or restored
//! automatically.
//!
//! - **Owner**: the current Windows user, the program id and the approved workspace of
//!   the running program. The same program id started from another workspace has its
//!   own, separate checkpoints and cannot read, replace or delete these.
//! - **Where**: `state\checkpoints\<hash of program id + workspace>\<hash of the
//!   key>.seal`, in the Runtime state area, which no FILE/DIR API can reach.
//! - **Sealing**: Windows DPAPI for the current user through `carat-protect`, bound to
//!   the owner and the key. A blob copied into another owner's directory, renamed to
//!   another key or edited does not open.
//! - **Whole-file check**: DPAPI does not authenticate a few bytes of its own envelope.
//!   So that *any* changed byte is refused, the sealed data carries a random key and the
//!   file ends with an HMAC-SHA-256 of the sealed bytes under that key. The key is only
//!   readable after DPAPI opened the blob.
//! - **Version**: the caller's `version` is stored inside the sealed data. Loading with
//!   another version always fails and reports the saved one; it is never replaced by
//!   `default`.
//! - **Expiry**: the TTL is part of the sealed header. An expired checkpoint is removed
//!   when it is found.
//! - **Limits**: 1 MiB of data per checkpoint, 64 checkpoints per program.
//!
//! The audit log records the operation, its outcome and sizes. It records neither the
//! data nor the key or the version: a program may put anything into those.
//!
//! What this is not: a secret store against other code running as the same Windows
//! user. DPAPI opens the blob for any process of that user.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use carat_protect::OpenError;
use carat_vm::VmResult;
use carat_vm::error::{ExcKind, ExcValue, Stop};
use carat_vm::limits::Meter;
use carat_vm::value::Value;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json, json};

use crate::gate::{Gate, Need, json_to_value};
use crate::rag::sha256_hex;

const PURPOSE: &str = "checkpoint/1";
const FORMAT: u32 = 1;
/// Length of the HMAC (hex) that ends every checkpoint file.
const TAG_LEN: usize = 64;
pub(crate) const MAX_DATA_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_PER_PROGRAM: usize = 64;

#[derive(Serialize, Deserialize)]
struct Envelope {
    format: u32,
    /// Key of the HMAC over the sealed bytes (hex), see the module text.
    file_key: String,
    version: String,
    data: Json,
}

/// Why a checkpoint could not be returned.
#[derive(Debug, PartialEq)]
pub(crate) enum LoadError {
    NotFound,
    /// Found past its TTL (and removed).
    Expired,
    Version { saved: String },
    Corrupt(String),
    Identity,
    Io(String),
}

#[derive(Debug, PartialEq)]
pub(crate) enum SaveError {
    TooLarge(usize),
    Quota,
    Io(String),
}

/// The checkpoints of one program.
pub(crate) struct Store {
    dir: PathBuf,
    /// Program id and workspace, as bound into every sealed checkpoint.
    owner: String,
}

impl Store {
    /// `workspace`: the approved workspace root of the running program.
    pub(crate) fn new(root: &Path, program_id: &str, workspace: &Path) -> Store {
        // Same normalisation as the knowledge bases: Windows paths differ by case only.
        let owner = format!("{program_id}\0{}", workspace.display().to_string().to_lowercase());
        Store { dir: root.join(&sha256_hex(owner.as_bytes())[..32]), owner }
    }

    fn file(&self, key: &str) -> PathBuf {
        // Keys differ by case; file names on Windows do not. The name is a hash.
        self.dir.join(format!("{}.seal", &sha256_hex(key.as_bytes())[..32]))
    }

    fn context(&self, key: &str) -> Vec<u8> {
        format!("{}\0{}", self.owner, key).into_bytes()
    }

    fn count(&self) -> usize {
        std::fs::read_dir(&self.dir).map(|d| d.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "seal")).count()).unwrap_or(0)
    }

    /// Returns the size of the stored data in bytes.
    pub(crate) fn save(&self, key: &str, version: &str, ttl_seconds: u64, data: &Json) -> Result<usize, SaveError> {
        let size = serde_json::to_vec(data).map_err(|e| SaveError::Io(e.to_string()))?.len();
        if size > MAX_DATA_BYTES {
            return Err(SaveError::TooLarge(size));
        }
        let file = self.file(key);
        if !file.exists() && self.count() >= MAX_PER_PROGRAM {
            return Err(SaveError::Quota);
        }
        let file_key = crate::winsys::random_hex(32);
        let plain = serde_json::to_vec(&Envelope { format: FORMAT, file_key: file_key.clone(), version: version.to_string(), data: data.clone() }).map_err(|e| SaveError::Io(e.to_string()))?;
        // No plaintext fallback: when sealing fails nothing is written.
        let mut sealed = carat_protect::seal(PURPOSE, &self.context(key), Some(ttl_seconds), &plain).map_err(|e| SaveError::Io(e.to_string()))?;
        let tag = crate::aicache::hmac_hex(file_key.as_bytes(), &sealed);
        sealed.extend_from_slice(tag.as_bytes());
        std::fs::create_dir_all(&self.dir).map_err(|e| SaveError::Io(e.to_string()))?;
        carat_protect::write_atomic(&file, &sealed, &crate::winsys::random_hex(6)).map_err(SaveError::Io)?;
        Ok(size)
    }

    pub(crate) fn load(&self, key: &str, version: &str) -> Result<Json, LoadError> {
        let file = self.file(key);
        let bytes = match std::fs::read(&file) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(LoadError::NotFound),
            Err(e) => return Err(LoadError::Io(e.to_string())),
        };
        if bytes.len() <= TAG_LEN {
            return Err(LoadError::Corrupt("too short".to_string()));
        }
        let (sealed, tag) = bytes.split_at(bytes.len() - TAG_LEN);
        let opened = match carat_protect::open(PURPOSE, &self.context(key), sealed) {
            Ok(o) => o,
            Err(OpenError::Expired) => {
                let _ = std::fs::remove_file(&file);
                return Err(LoadError::Expired);
            }
            Err(OpenError::WrongContext) => return Err(LoadError::Identity),
            Err(e) => return Err(LoadError::Corrupt(e.to_string())),
        };
        let envelope: Envelope = serde_json::from_slice(&opened.plaintext).map_err(|_| LoadError::Corrupt("the sealed content is not a checkpoint".to_string()))?;
        if crate::aicache::hmac_hex(envelope.file_key.as_bytes(), sealed).as_bytes() != tag {
            return Err(LoadError::Corrupt("the file was changed after it was written".to_string()));
        }
        if envelope.format != FORMAT || !envelope.data.is_object() {
            return Err(LoadError::Corrupt("written in an unknown format".to_string()));
        }
        if envelope.version != version {
            return Err(LoadError::Version { saved: envelope.version });
        }
        Ok(envelope.data)
    }

    /// True if a checkpoint file existed, whatever its state.
    pub(crate) fn delete(&self, key: &str) -> Result<bool, String> {
        match std::fs::remove_file(self.file(key)) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.to_string()),
        }
    }
}

fn error(code: &str, message: impl Into<String>, key: Option<&str>, saved_version: Option<&str>) -> Stop {
    let opt = |v: Option<&str>| v.map(Value::str).unwrap_or(Value::None);
    Stop::Raise(Rc::new(ExcValue { kind: ExcKind::CheckpointError, code: code.to_string(), message: message.into(), attrs: vec![("key", opt(key)), ("saved_version", opt(saved_version))], trace: Default::default() }))
}

fn store(gate: &Gate, api: &str, key: &str) -> VmResult<Store> {
    match &gate.ctx {
        Some(ctx) => Ok(Store::new(&gate.checkpoint_dir, &ctx.id, &ctx.workspace)),
        None => Err(error("E_CHECKPOINT_NO_IDENTITY", format!("{api}: a script without a program id (carat.toml) has no checkpoints"), Some(key), None)),
    }
}

pub(crate) fn api(gate: &mut Gate, id: &str, args: &Map<String, Json>, meter: &mut Meter) -> VmResult<Value> {
    let key = args.get("key").and_then(Json::as_str).unwrap_or("").to_string();
    let store = store(gate, id, &key)?;
    let scope = gate.program_scope();
    match id {
        "RUNTIME.CHECKPOINT_SAVE" => {
            let version = args.get("version").and_then(Json::as_str).unwrap_or("").to_string();
            let ttl = args.get("ttl_seconds").and_then(Json::as_u64).unwrap_or(1);
            gate.require(id, &format!("RUNTIME.CHECKPOINT_SAVE(\"{key}\")"), &[Need { capability: "checkpoint.write".to_string(), scope }], meter)?;
            match store.save(&key, &version, ttl, args.get("data").unwrap_or(&Json::Null)) {
                Ok(bytes) => {
                    gate.audit.record("checkpoint_save", json!({"outcome": "saved", "ttl_seconds": ttl, "bytes": bytes}));
                    Ok(Value::None)
                }
                Err(SaveError::TooLarge(size)) => Err(Stop::value_error("E_CHECKPOINT_DATA", format!("{id}: the data is {size} bytes as JSON; the limit is {MAX_DATA_BYTES}"))),
                Err(SaveError::Quota) => Err(error("E_CHECKPOINT_QUOTA", format!("{id}: this program already has {MAX_PER_PROGRAM} checkpoints; delete one first"), Some(&key), None)),
                Err(SaveError::Io(m)) => Err(error("E_CHECKPOINT_IO", format!("{id}: the checkpoint could not be stored ({m}); nothing was written"), Some(&key), None)),
            }
        }
        "RUNTIME.CHECKPOINT_LOAD" => {
            let version = args.get("version").and_then(Json::as_str).unwrap_or("").to_string();
            gate.require(id, &format!("RUNTIME.CHECKPOINT_LOAD(\"{key}\")"), &[Need { capability: "checkpoint.read".to_string(), scope }], meter)?;
            let result = store.load(&key, &version);
            let outcome = match &result {
                Ok(_) => "loaded",
                Err(LoadError::NotFound) => "not_found",
                Err(LoadError::Expired) => "expired",
                Err(LoadError::Version { .. }) => "version_mismatch",
                Err(LoadError::Corrupt(_)) => "corrupt",
                Err(LoadError::Identity) => "identity_mismatch",
                Err(LoadError::Io(_)) => "io_error",
            };
            gate.audit.record("checkpoint_load", json!({"outcome": outcome}));
            // Only "nothing there" and "too old" may be answered with the default.
            let fallback = |code: &str, what: &str| match args.get("default") {
                Some(d) => Ok(json_to_value(d)),
                None => Err(error(code, format!("{id}: {what}"), Some(&key), None)),
            };
            match result {
                Ok(data) => Ok(json_to_value(&data)),
                Err(LoadError::NotFound) => fallback("E_CHECKPOINT_NOT_FOUND", &format!("no checkpoint `{key}` is saved")),
                Err(LoadError::Expired) => fallback("E_CHECKPOINT_EXPIRED", &format!("checkpoint `{key}` was past its time to live and has been removed")),
                Err(LoadError::Version { saved }) => Err(error("E_CHECKPOINT_VERSION", format!("{id}: checkpoint `{key}` was saved with version \"{saved}\", not \"{version}\""), Some(&key), Some(&saved))),
                Err(LoadError::Corrupt(m)) => Err(error("E_CHECKPOINT_CORRUPT", format!("{id}: checkpoint `{key}` cannot be opened ({m})"), Some(&key), None)),
                Err(LoadError::Identity) => Err(error("E_CHECKPOINT_IDENTITY", format!("{id}: the stored checkpoint was saved by another program or under another key"), Some(&key), None)),
                Err(LoadError::Io(m)) => Err(error("E_CHECKPOINT_IO", format!("{id}: the checkpoint could not be read ({m})"), Some(&key), None)),
            }
        }
        _ => {
            gate.require(id, &format!("RUNTIME.CHECKPOINT_DELETE(\"{key}\")"), &[Need { capability: "checkpoint.write".to_string(), scope }], meter)?;
            match store.delete(&key) {
                Ok(existed) => {
                    gate.audit.record("checkpoint_delete", json!({"outcome": "deleted", "existed": existed}));
                    Ok(Value::Bool(existed))
                }
                Err(m) => Err(error("E_CHECKPOINT_IO", format!("{id}: the checkpoint could not be deleted ({m})"), Some(&key), None)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("carat-checkpoint-{tag}-{}", crate::winsys::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_checkpoint_comes_back_only_for_the_same_program_key_and_version() {
        let root = temp("roundtrip");
        let ws = Path::new("C:\\work\\App");
        let a = Store::new(&root, "pub.app-a", ws);
        let data = json!({"i": 2, "labels": ["CANARY-PLAINTEXT-好意的"], "nested": {"x": 1.5, "n": null}});
        assert_eq!(a.load("k", "1"), Err(LoadError::NotFound));
        a.save("k", "1", 60, &data).unwrap();
        assert_eq!(a.load("k", "1").unwrap(), data);
        // The stored file has neither the data nor the key or program id in clear.
        let raw = std::fs::read(a.file("k")).unwrap();
        let text = String::from_utf8_lossy(&raw);
        assert!(!text.contains("CANARY-PLAINTEXT") && !text.contains("labels") && !text.contains("pub.app-a"));
        // Another version: refused, and the saved one is reported and kept.
        assert_eq!(a.load("k", "2"), Err(LoadError::Version { saved: "1".to_string() }));
        assert_eq!(a.load("k", "1").unwrap(), data);
        // Keys that differ only by case are different checkpoints.
        assert_eq!(a.load("K", "1"), Err(LoadError::NotFound));
        // Another program does not see it, cannot delete it, and cannot open a copy of it.
        let b = Store::new(&root, "pub.app-b", ws);
        assert_eq!(b.load("k", "1"), Err(LoadError::NotFound));
        assert_eq!(b.delete("k"), Ok(false));
        std::fs::create_dir_all(&b.dir).unwrap();
        std::fs::copy(a.file("k"), b.file("k")).unwrap();
        assert_eq!(b.load("k", "1"), Err(LoadError::Identity));
        // The same blob under another key of the same program does not open either.
        std::fs::copy(a.file("k"), a.file("other")).unwrap();
        assert_eq!(a.load("other", "1"), Err(LoadError::Identity));
        // The same program id in another workspace: its own, empty set. It cannot read,
        // replace or delete the first one's checkpoint, and a copied file does not open.
        let other_ws = Store::new(&root, "pub.app-a", Path::new("C:\\work\\Other"));
        assert_eq!(other_ws.load("k", "1"), Err(LoadError::NotFound));
        assert_eq!(other_ws.delete("k"), Ok(false));
        other_ws.save("k", "1", 60, &json!({"from": "other"})).unwrap();
        assert_eq!(a.load("k", "1").unwrap(), data);
        std::fs::copy(a.file("k"), other_ws.file("k")).unwrap();
        assert_eq!(other_ws.load("k", "1"), Err(LoadError::Identity));
        // The workspace path is compared without regard to case, as Windows does.
        assert_eq!(Store::new(&root, "pub.app-a", Path::new("c:\\WORK\\app")).load("k", "1").unwrap(), data);
        // Saving again replaces; deleting reports whether something was there.
        a.save("k", "2", 60, &json!({"i": 3})).unwrap();
        assert_eq!(a.load("k", "2").unwrap(), json!({"i": 3}));
        assert_eq!(a.delete("k"), Ok(true));
        assert_eq!(a.delete("k"), Ok(false));
        assert_eq!(a.load("k", "2"), Err(LoadError::NotFound));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_changed_or_expired_checkpoint_is_refused() {
        let root = temp("damage");
        let s = Store::new(&root, "pub.app", Path::new("C:\\w"));
        s.save("k", "1", 60, &json!({"i": 2})).unwrap();
        let good = std::fs::read(s.file("k")).unwrap();
        // One flipped byte at EVERY position of the file: always refused, never the data.
        for at in 0..good.len() {
            let mut bad = good.clone();
            bad[at] ^= 0x01;
            std::fs::write(s.file("k"), &bad).unwrap();
            match s.load("k", "1") {
                Err(LoadError::Corrupt(_)) | Err(LoadError::Identity) | Err(LoadError::Expired) => {}
                other => panic!("byte {at} of {}: {other:?}", good.len()),
            }
        }
        // Bytes added at the end, or the tag of another file: refused.
        let mut longer = good.clone();
        longer.push(b'0');
        std::fs::write(s.file("k"), &longer).unwrap();
        assert!(matches!(s.load("k", "1"), Err(LoadError::Corrupt(_))));
        std::fs::write(s.file("k"), &good).unwrap();
        assert_eq!(s.load("k", "1").unwrap(), json!({"i": 2}));
        std::fs::write(s.file("k"), &good[..good.len() / 2]).unwrap();
        assert!(matches!(s.load("k", "1"), Err(LoadError::Corrupt(_))));
        std::fs::write(s.file("k"), b"{\"i\": 2}").unwrap();
        assert!(matches!(s.load("k", "1"), Err(LoadError::Corrupt(_))));
        // Past its time to live: refused and removed.
        let old = carat_protect::seal_at(carat_protect::unix_now() - 100, PURPOSE, &s.context("old"), Some(10), br#"{"format":1,"file_key":"00","version":"1","data":{"i":1}}"#).unwrap();
        std::fs::write(s.file("old"), [old, vec![b'0'; TAG_LEN]].concat()).unwrap();
        assert_eq!(s.load("old", "1"), Err(LoadError::Expired));
        assert!(!s.file("old").exists());
        assert_eq!(s.load("old", "1"), Err(LoadError::NotFound));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn size_and_count_limits_hold_and_leave_existing_checkpoints_alone() {
        let root = temp("limits");
        let s = Store::new(&root, "pub.app", Path::new("C:\\w"));
        let big = json!({"text": "x".repeat(MAX_DATA_BYTES)});
        assert!(matches!(s.save("big", "1", 60, &big), Err(SaveError::TooLarge(_))));
        assert!(!s.file("big").exists());
        for i in 0..MAX_PER_PROGRAM {
            s.save(&format!("k{i}"), "1", 60, &json!({"i": i})).unwrap();
        }
        assert_eq!(s.save("one-more", "1", 60, &json!({})), Err(SaveError::Quota));
        // Replacing an existing key is still possible at the limit.
        s.save("k0", "1", 60, &json!({"i": "new"})).unwrap();
        assert_eq!(s.load("k0", "1").unwrap(), json!({"i": "new"}));
        // Another program has its own count.
        Store::new(&root, "pub.other", Path::new("C:\\w")).save("k", "1", 60, &json!({})).unwrap();
        let _ = std::fs::remove_dir_all(root);
    }
}
