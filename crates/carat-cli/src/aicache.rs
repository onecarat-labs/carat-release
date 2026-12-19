//! Encrypted disk cache for AI results (`[ai] disk_cache = true` and `cache=True`).
//!
//! - One directory per program under the current user's Runtime state. Directory and
//!   file names are HMAC-SHA-256 values under a random per-user key that is itself
//!   sealed with DPAPI (`names.seal`), so a file name alone cannot be compared with
//!   candidate texts. Sizes, times and the fact that an entry repeats stay visible, and
//!   another process of the same Windows user can still open everything.
//! - Another program's entries are in another directory, and an entry moved between
//!   directories does not open (it is sealed for its program and its key).
//! - Without a usable name key nothing is stored: there is no fallback to plain names
//!   or to the first layout (`cache\<sha256>`), whose leftovers are deleted.
//! - Every entry is sealed with `carat-protect` (Windows DPAPI, current user). There is
//!   no plaintext form: when sealing fails nothing is written.
//! - The key is computed by the caller from everything that decides the result (API,
//!   model, provider registration, device, arguments, rule version). A change in any
//!   of them is another key, so an old entry is simply not found.
//! - Entries end after `TTL_SECONDS`. A program's directory holds at most `MAX_ENTRIES`
//!   entries and `MAX_BYTES` bytes; the oldest are removed first.
//! - An entry that cannot be opened (damaged, expired, sealed for something else) is
//!   deleted and the call is treated as a miss.
//!
//! Only results of inference APIs are stored here. Nothing with a side effect is ever
//! stored or replayed (`CACHEABLE` in `ai.rs`).

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use carat_protect as protect;
use serde_json::{Value as Json, json};

pub const TTL_SECONDS: u64 = 7 * 24 * 3600;
pub const MAX_ENTRIES: usize = 2000;
pub const MAX_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_ENTRY_BYTES: usize = 4 * 1024 * 1024;
const PURPOSE: &str = "ai-result-cache/2";
const NAMES_PURPOSE: &str = "ai-cache-names/1";
const NAMES_FILE: &str = "names.seal";
const LAYOUT: &str = "v2";

/// Upper bounds in force. The administrator policy can lower them, never raise them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    pub ttl_seconds: u64,
    pub max_entries: usize,
    pub max_bytes: u64,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits { ttl_seconds: TTL_SECONDS, max_entries: MAX_ENTRIES, max_bytes: MAX_BYTES }
    }
}

pub(crate) fn hmac_hex(key: &[u8], message: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut block = [0u8; 64];
    if key.len() > 64 {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let inner = Sha256::new().chain_update(block.map(|b| b ^ 0x36)).chain_update(message).finalize();
    let outer = Sha256::new().chain_update(block.map(|b| b ^ 0x5c)).chain_update(inner).finalize();
    outer.iter().map(|b| format!("{b:02x}")).collect()
}

/// The per-user name key. `create`: make one when there is none (or when the stored
/// one cannot be opened, in which case every old entry is unreachable and is deleted).
fn names(root: &Path, create: bool, sealer: Sealer) -> Result<Option<Vec<u8>>, String> {
    let file = root.join(NAMES_FILE);
    if let Ok(bytes) = std::fs::read(&file) {
        if let Ok(opened) = protect::open(NAMES_PURPOSE, b"names", &bytes) {
            if opened.plaintext.len() == 32 {
                return Ok(Some(opened.plaintext));
            }
        }
    }
    if !create {
        return Ok(None);
    }
    let fresh = crate::winsys::random_secret(32).ok_or("the system random generator is not available")?;
    let sealed = sealer(NAMES_PURPOSE, b"names", None, &fresh).map_err(|e| e.to_string())?;
    // Entries named under a lost key, and everything of the first layout, are unreachable.
    for item in std::fs::read_dir(root).into_iter().flatten().flatten() {
        if item.path().is_dir() {
            let _ = std::fs::remove_dir_all(item.path());
        }
    }
    protect::write_atomic(&file, &sealed, &crate::winsys::random_hex(4))?;
    Ok(Some(fresh))
}
const EXTENSION: &str = "seal";
const OWNER_FILE: &str = "program.txt";

type Sealer = fn(&str, &[u8], Option<u64>, &[u8]) -> Result<Vec<u8>, protect::SealError>;

pub struct DiskCache {
    root: PathBuf,
    program_id: String,
    sealer: Sealer,
    limits: Limits,
}

#[derive(Debug, PartialEq)]
pub enum Lookup {
    Hit { value: Json, settings: Json },
    Miss,
    /// The entry existed, could not be used and was deleted.
    Dropped(&'static str),
}

#[derive(Debug, PartialEq)]
pub struct Stored {
    pub bytes: u64,
    pub evicted: usize,
}

fn program_dir(root: &Path, names: &[u8], program_id: &str) -> PathBuf {
    root.join(LAYOUT).join(&hmac_hex(names, format!("carat-ai-cache/2\0dir\0{program_id}").as_bytes())[..32])
}

fn is_key(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())
}

struct Entry {
    path: PathBuf,
    bytes: u64,
    modified: SystemTime,
}

fn entries(dir: &Path) -> Vec<Entry> {
    let mut out = Vec::new();
    for item in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = item.path();
        if path.extension().and_then(|e| e.to_str()) != Some(EXTENSION) {
            continue;
        }
        if let Ok(meta) = item.metadata() {
            if meta.is_file() {
                out.push(Entry { path, bytes: meta.len(), modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH) });
            }
        }
    }
    out.sort_by_key(|e| e.modified);
    out
}

impl DiskCache {
    pub fn for_program(root: &Path, program_id: &str) -> DiskCache {
        DiskCache { root: root.to_path_buf(), program_id: program_id.to_string(), sealer: protect::seal, limits: Limits::default() }
    }

    pub fn with_limits(mut self, limits: Limits) -> DiskCache {
        self.limits = Limits { ttl_seconds: limits.ttl_seconds.min(TTL_SECONDS), max_entries: limits.max_entries.min(MAX_ENTRIES), max_bytes: limits.max_bytes.min(MAX_BYTES) };
        self
    }

    fn file_under(&self, names: &[u8], key: &str) -> PathBuf {
        let name = hmac_hex(names, format!("carat-ai-cache/2\0entry\0{}\0{key}", self.program_id).as_bytes());
        program_dir(&self.root, names, &self.program_id).join(format!("{name}.{EXTENSION}"))
    }

    #[cfg(test)]
    fn file(&self, key: &str) -> PathBuf {
        self.file_under(&names(&self.root, false, self.sealer).unwrap().expect("name key"), key)
    }

    #[cfg(test)]
    fn dir(&self) -> PathBuf {
        program_dir(&self.root, &names(&self.root, false, self.sealer).unwrap().expect("name key"), &self.program_id)
    }

    fn context(&self, key: &str) -> Vec<u8> {
        format!("{}\0{key}", self.program_id).into_bytes()
    }

    pub fn get(&self, key: &str) -> Lookup {
        if !is_key(key) {
            return Lookup::Miss;
        }
        // No name key: nothing was ever stored under the current layout.
        let Ok(Some(names)) = names(&self.root, false, self.sealer) else { return Lookup::Miss };
        let file = self.file_under(&names, key);
        let bytes = match std::fs::read(&file) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Lookup::Miss,
            Err(_) => return self.drop_entry(&file, "unreadable"),
        };
        let opened = match protect::open(PURPOSE, &self.context(key), &bytes) {
            Ok(o) => o,
            Err(protect::OpenError::Expired) => return self.drop_entry(&file, "expired"),
            Err(protect::OpenError::WrongContext | protect::OpenError::WrongPurpose) => return self.drop_entry(&file, "sealed for something else"),
            Err(_) => return self.drop_entry(&file, "damaged"),
        };
        match serde_json::from_slice::<Json>(&opened.plaintext) {
            Ok(doc) if doc["key"] == key && doc.get("value").is_some() && doc["settings"].is_object() => Lookup::Hit { value: doc["value"].clone(), settings: doc["settings"].clone() },
            _ => self.drop_entry(&file, "damaged"),
        }
    }

    fn drop_entry(&self, file: &Path, why: &'static str) -> Lookup {
        let _ = std::fs::remove_file(file);
        Lookup::Dropped(why)
    }

    /// Seal and store one result. An error means nothing was written.
    pub fn put(&self, key: &str, value: &Json, settings: &Json) -> Result<Stored, String> {
        if !is_key(key) {
            return Err("internal: not a cache key".to_string());
        }
        let plaintext = serde_json::to_vec(&json!({"key": key, "value": value, "settings": settings})).map_err(|e| e.to_string())?;
        if plaintext.len() > MAX_ENTRY_BYTES {
            return Err(format!("the result is larger than the limit of {} bytes for one cache entry", MAX_ENTRY_BYTES));
        }
        let sealed = (self.sealer)(PURPOSE, &self.context(key), Some(self.limits.ttl_seconds), &plaintext).map_err(|e| e.to_string())?;
        if sealed.len() as u64 > self.limits.max_bytes {
            return Err("the result is larger than the cache limit set for this computer".to_string());
        }
        let names = names(&self.root, true, self.sealer)?.ok_or("the cache name key is not available")?;
        let (dir, file) = (program_dir(&self.root, &names, &self.program_id), self.file_under(&names, key));
        let evicted = self.make_room(&dir, sealed.len() as u64, &file);
        std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create the cache directory: {e}"))?;
        let owner = dir.join(OWNER_FILE);
        if !owner.exists() {
            // The program id only: so that `carat ai cache status` can name the program.
            let _ = std::fs::write(&owner, &self.program_id);
        }
        protect::write_atomic(&file, &sealed, &crate::winsys::random_hex(4))?;
        Ok(Stored { bytes: sealed.len() as u64, evicted })
    }

    /// Remove entries past their time, then the oldest until the new entry fits.
    fn make_room(&self, dir: &Path, incoming: u64, replacing: &Path) -> usize {
        let now = SystemTime::now();
        let mut removed = 0;
        let mut kept = Vec::new();
        for entry in entries(dir) {
            let too_old = now.duration_since(entry.modified).is_ok_and(|age| age >= Duration::from_secs(self.limits.ttl_seconds));
            if too_old {
                if std::fs::remove_file(&entry.path).is_ok() {
                    removed += 1;
                }
            } else if entry.path != replacing {
                kept.push(entry);
            }
        }
        let mut total: u64 = kept.iter().map(|e| e.bytes).sum();
        let mut count = kept.len();
        for entry in kept {
            if count < self.limits.max_entries && total + incoming <= self.limits.max_bytes {
                break;
            }
            if std::fs::remove_file(&entry.path).is_ok() {
                removed += 1;
                count -= 1;
                total -= entry.bytes;
            }
        }
        removed
    }
}

pub struct ProgramUsage {
    pub program_id: String,
    pub entries: usize,
    pub bytes: u64,
}

/// What is stored, per program. Opens nothing.
pub fn status(root: &Path) -> Vec<ProgramUsage> {
    let mut out = Vec::new();
    for item in std::fs::read_dir(root.join(LAYOUT)).into_iter().flatten().flatten() {
        let dir = item.path();
        if !dir.is_dir() {
            continue;
        }
        let list = entries(&dir);
        let program_id = std::fs::read_to_string(dir.join(OWNER_FILE)).unwrap_or_else(|_| format!("(unknown program, directory {})", item.file_name().to_string_lossy()));
        out.push(ProgramUsage { program_id, entries: list.len(), bytes: list.iter().map(|e| e.bytes).sum() });
    }
    out.sort_by(|a, b| a.program_id.cmp(&b.program_id));
    out
}

/// Delete the cache of one program, or of all programs. Returns (entries, bytes).
pub fn clear(root: &Path, program_id: Option<&str>) -> Result<(usize, u64), String> {
    let dirs: Vec<PathBuf> = match program_id {
        Some(id) => match names(root, false, protect::seal)? {
            Some(names) => vec![program_dir(root, &names, id)],
            None => Vec::new(),
        },
        // Everything, including leftovers of the first layout.
        None => std::fs::read_dir(root).into_iter().flatten().flatten().chain(std::fs::read_dir(root.join(LAYOUT)).into_iter().flatten().flatten()).map(|e| e.path()).filter(|p| p.is_dir() && p.file_name().is_some_and(|n| n != LAYOUT)).collect(),
    };
    let (mut count, mut bytes) = (0, 0);
    for dir in dirs {
        if !dir.exists() {
            continue;
        }
        for entry in entries(&dir) {
            count += 1;
            bytes += entry.bytes;
        }
        std::fs::remove_dir_all(&dir).map_err(|e| format!("cannot delete {}: {e}", dir.display()))?;
    }
    Ok((count, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("carat-aicache-{name}-{}-{}", std::process::id(), crate::winsys::random_hex(3)));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn key(n: u32) -> String {
        carat_pkg::sha256_hex(format!("key {n}").as_bytes())
    }

    const MARK: &str = "PLAINTEXT-MARKER-8842";

    #[test]
    fn a_stored_result_comes_back_and_the_file_holds_no_plaintext() {
        let root = temp("roundtrip");
        let cache = DiskCache::for_program(&root, "onecarat.test.a");
        assert_eq!(cache.get(&key(1)), Lookup::Miss);
        assert!(!root.exists(), "a lookup must not create anything");
        let settings = json!({"api": "AI.ASK", "cache_hit": false});
        cache.put(&key(1), &json!(format!("answer {MARK}")), &settings).unwrap();
        assert_eq!(cache.get(&key(1)), Lookup::Hit { value: json!(format!("answer {MARK}")), settings });
        assert_eq!(cache.get(&key(2)), Lookup::Miss);
        let raw = std::fs::read(cache.file(&key(1))).unwrap();
        assert!(!raw.windows(MARK.len()).any(|w| w == MARK.as_bytes()));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn entries_are_separate_per_program_and_per_key() {
        let root = temp("separate");
        let (a, b) = (DiskCache::for_program(&root, "onecarat.test.a"), DiskCache::for_program(&root, "onecarat.test.b"));
        a.put(&key(1), &json!("of a"), &json!({})).unwrap();
        assert_eq!(b.get(&key(1)), Lookup::Miss);
        // The file of program a, copied into the directory of program b, or to another key.
        std::fs::create_dir_all(b.dir()).unwrap();
        std::fs::copy(a.file(&key(1)), b.file(&key(1))).unwrap();
        assert_eq!(b.get(&key(1)), Lookup::Dropped("sealed for something else"));
        assert!(!b.file(&key(1)).exists(), "an unusable entry is deleted");
        std::fs::copy(a.file(&key(1)), a.file(&key(2))).unwrap();
        assert_eq!(a.get(&key(2)), Lookup::Dropped("sealed for something else"));
        assert!(matches!(a.get(&key(1)), Lookup::Hit { .. }));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_damaged_entry_is_dropped_and_is_a_miss_afterwards() {
        let root = temp("damaged");
        let cache = DiskCache::for_program(&root, "onecarat.test.a");
        cache.put(&key(1), &json!("x"), &json!({})).unwrap();
        let file = cache.file(&key(1));
        let mut bytes = std::fs::read(&file).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        std::fs::write(&file, &bytes).unwrap();
        assert_eq!(cache.get(&key(1)), Lookup::Dropped("damaged"));
        assert_eq!(cache.get(&key(1)), Lookup::Miss);
        std::fs::write(&file, b"{\"key\": \"plain\", \"value\": \"injected\"}").unwrap();
        assert_eq!(cache.get(&key(1)), Lookup::Dropped("damaged"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn when_sealing_fails_nothing_is_written() {
        fn failing(_: &str, _: &[u8], _: Option<u64>, _: &[u8]) -> Result<Vec<u8>, protect::SealError> {
            Err(protect::SealError::Protect("test: no protection available".to_string()))
        }
        let root = temp("noseal");
        let mut cache = DiskCache::for_program(&root, "onecarat.test.a");
        cache.sealer = failing;
        assert!(cache.put(&key(1), &json!(MARK), &json!({})).is_err());
        assert!(!root.exists(), "no file and no directory may exist when the data could not be protected");
    }

    #[test]
    fn file_names_do_not_reveal_the_call_and_limits_can_only_be_lowered() {
        // RFC 4231 test case 2.
        assert_eq!(hmac_hex(b"Jefe", b"what do ya want for nothing?"), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
        let (root, other) = (temp("names"), temp("names2"));
        let (a, b) = (DiskCache::for_program(&root, "onecarat.test.a"), DiskCache::for_program(&other, "onecarat.test.a"));
        a.put(&key(1), &json!("x"), &json!({})).unwrap();
        b.put(&key(1), &json!("x"), &json!({})).unwrap();
        let name = |c: &DiskCache| c.file(&key(1)).file_name().unwrap().to_string_lossy().to_string();
        assert!(!name(&a).contains(&key(1)), "the file name is not the hash of the call");
        assert_ne!(name(&a), name(&b), "another name key gives another name for the same call");
        assert_ne!(a.dir().file_name(), b.dir().file_name());
        // A name key that no longer opens: old entries are gone, nothing is read from them.
        std::fs::write(root.join(NAMES_FILE), b"damaged").unwrap();
        assert_eq!(a.get(&key(1)), Lookup::Miss);
        a.put(&key(2), &json!("y"), &json!({})).unwrap();
        assert_eq!(status(&root).iter().map(|u| u.entries).sum::<usize>(), 1);
        let small = DiskCache::for_program(&root, "onecarat.test.a").with_limits(Limits { ttl_seconds: u64::MAX, max_entries: 1, max_bytes: u64::MAX });
        assert_eq!(small.limits, Limits { ttl_seconds: TTL_SECONDS, max_entries: 1, max_bytes: MAX_BYTES });
        assert_eq!(small.put(&key(3), &json!("z"), &json!({})).unwrap().evicted, 1);
        for dir in [root, other] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn old_entries_are_removed_and_clear_deletes_everything() {
        let root = temp("room");
        let cache = DiskCache::for_program(&root, "onecarat.test.a");
        cache.put(&key(1), &json!("old"), &json!({})).unwrap();
        // Make the first entry look older than the time limit.
        let old = SystemTime::now() - Duration::from_secs(TTL_SECONDS + 60);
        std::fs::File::options().write(true).open(cache.file(&key(1))).unwrap().set_modified(old).unwrap();
        let stored = cache.put(&key(2), &json!("new"), &json!({})).unwrap();
        assert_eq!(stored.evicted, 1);
        assert!(!cache.file(&key(1)).exists());
        let usage = status(&root);
        assert_eq!((usage.len(), usage[0].program_id.as_str(), usage[0].entries), (1, "onecarat.test.a", 1));
        assert_eq!(clear(&root, Some("onecarat.test.other")).unwrap().0, 0);
        assert_eq!(clear(&root, Some("onecarat.test.a")).unwrap().0, 1);
        assert_eq!(cache.get(&key(2)), Lookup::Miss);
        cache.put(&key(3), &json!("again"), &json!({})).unwrap();
        // A leftover of the first layout is removed by a full clear, and never read.
        std::fs::create_dir_all(root.join("0123456789abcdef0123456789abcdef")).unwrap();
        std::fs::write(root.join("0123456789abcdef0123456789abcdef").join(format!("{}.seal", key(9))), b"old").unwrap();
        assert_eq!(clear(&root, None).unwrap().0, 2);
        assert!(status(&root).is_empty() && !root.join("0123456789abcdef0123456789abcdef").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
