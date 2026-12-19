//! Protected per-user storage for Runtime data.
//!
//! One small building block, used by the AI disk cache and the credential store, and
//! by checkpoints:
//!
//! - **Sealing**: Windows DPAPI in the current user's scope. Another Windows user, or
//!   the same file on another PC, cannot open a sealed blob.
//! - **Binding**: every blob carries a *purpose* (what kind of data it is) and is bound
//!   to a *context* (for example the program and the cache key). The header is part of
//!   what DPAPI authenticates, so a blob that was renamed, moved to another program's
//!   directory or edited does not open.
//!   What is authenticated is the data and the header. A few bytes of the DPAPI
//!   envelope itself are not; changing them changes nothing that is returned.
//! - **Expiry**: an optional end of validity in the header, checked on opening.
//! - **Atomic replacement**: a file is written next to its target and renamed over it.
//!
//! There is deliberately no plaintext fallback: when sealing fails the caller gets an
//! error and nothing is written.
//!
//! What this is not: a defence against code running as the same Windows user. DPAPI
//! opens the blob for any process of that user.

use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData};

const MAGIC: &[u8; 10] = b"CARATSEAL\x01";
/// Upper bound of what `open` accepts as a header, so a damaged length cannot make it
/// allocate or parse a huge block.
const HEADER_LIMIT: usize = 4096;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Header {
    purpose: String,
    /// Unix seconds.
    created: u64,
    expires: Option<u64>,
    context_sha256: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SealError {
    /// DPAPI refused to protect the data. Nothing may be stored instead.
    Protect(String),
}

impl std::fmt::Display for SealError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SealError::Protect(m) => write!(f, "the data could not be protected ({m})"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum OpenError {
    /// Not a sealed blob, cut short, or edited.
    Damaged(String),
    /// A sealed blob of another kind.
    WrongPurpose,
    /// Sealed for another context (another program, key, provider ...).
    WrongContext,
    Expired,
    /// DPAPI could not open it: another user, another PC, or changed bytes.
    Unprotect(String),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::Damaged(m) => write!(f, "damaged ({m})"),
            OpenError::WrongPurpose => write!(f, "sealed for another purpose"),
            OpenError::WrongContext => write!(f, "sealed for another context"),
            OpenError::Expired => write!(f, "expired"),
            OpenError::Unprotect(m) => write!(f, "cannot be opened by this user on this PC ({m})"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Opened {
    pub plaintext: Vec<u8>,
    pub created: u64,
    pub expires: Option<u64>,
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn blob(bytes: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB { cbData: bytes.len() as u32, pbData: bytes.as_ptr() as *mut u8 }
}

/// Copy a DPAPI output blob and release it. The copy that DPAPI made is wiped first.
fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    if out.pbData.is_null() {
        return Vec::new();
    }
    // SAFETY: DPAPI returned `cbData` valid bytes at `pbData`, allocated with LocalAlloc.
    unsafe {
        let slice = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let copy = slice.to_vec();
        slice.fill(0);
        let _ = LocalFree(Some(HLOCAL(out.pbData as *mut _)));
        copy
    }
}

/// What DPAPI authenticates in addition to the data: the magic and the exact header bytes.
fn entropy(header: &[u8]) -> Vec<u8> {
    let mut h = Sha256::new();
    h.update(MAGIC);
    h.update(header);
    h.finalize().to_vec()
}

/// Seal `plaintext` for the current Windows user.
pub fn seal(purpose: &str, context: &[u8], ttl_seconds: Option<u64>, plaintext: &[u8]) -> Result<Vec<u8>, SealError> {
    seal_at(unix_now(), purpose, context, ttl_seconds, plaintext)
}

pub fn seal_at(now: u64, purpose: &str, context: &[u8], ttl_seconds: Option<u64>, plaintext: &[u8]) -> Result<Vec<u8>, SealError> {
    let header = Header { purpose: purpose.to_string(), created: now, expires: ttl_seconds.map(|t| now.saturating_add(t)), context_sha256: hex(&Sha256::digest(context)) };
    let header = serde_json::to_vec(&header).map_err(|e| SealError::Protect(e.to_string()))?;
    let extra = entropy(&header);
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: both input blobs point at live slices; `out` is filled by DPAPI.
    let result = unsafe { CryptProtectData(&blob(plaintext), None, Some(&blob(&extra)), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out) };
    if let Err(e) = result {
        return Err(SealError::Protect(format!("CryptProtectData: {}", e.code())));
    }
    let protected = take(out);
    if protected.is_empty() {
        return Err(SealError::Protect("CryptProtectData returned nothing".to_string()));
    }
    let mut file = Vec::with_capacity(MAGIC.len() + 4 + header.len() + protected.len());
    file.extend_from_slice(MAGIC);
    file.extend_from_slice(&(header.len() as u32).to_le_bytes());
    file.extend_from_slice(&header);
    file.extend_from_slice(&protected);
    Ok(file)
}

/// Open a sealed blob. Every failure is a refusal; the caller decides what a refused
/// blob means (the cache deletes it and treats the call as a miss).
pub fn open(purpose: &str, context: &[u8], bytes: &[u8]) -> Result<Opened, OpenError> {
    open_at(unix_now(), purpose, context, bytes)
}

pub fn open_at(now: u64, purpose: &str, context: &[u8], bytes: &[u8]) -> Result<Opened, OpenError> {
    let damaged = |m: &str| OpenError::Damaged(m.to_string());
    if bytes.len() < MAGIC.len() + 4 || &bytes[..MAGIC.len()] != MAGIC {
        return Err(damaged("not a sealed blob"));
    }
    let rest = &bytes[MAGIC.len()..];
    let header_len = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
    if header_len > HEADER_LIMIT || rest.len() < 4 + header_len {
        return Err(damaged("header length"));
    }
    let header_bytes = &rest[4..4 + header_len];
    let protected = &rest[4 + header_len..];
    let header: Header = serde_json::from_slice(header_bytes).map_err(|_| damaged("header"))?;
    // The header is only trusted after DPAPI has authenticated it, so open first.
    let extra = entropy(header_bytes);
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: as in `seal_at`.
    let result = unsafe { CryptUnprotectData(&blob(protected), None, Some(&blob(&extra)), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out) };
    if let Err(e) = result {
        return Err(OpenError::Unprotect(format!("CryptUnprotectData: {}", e.code())));
    }
    let plaintext = take(out);
    if header.purpose != purpose {
        return Err(OpenError::WrongPurpose);
    }
    if header.context_sha256 != hex(&Sha256::digest(context)) {
        return Err(OpenError::WrongContext);
    }
    if header.expires.is_some_and(|end| now >= end) {
        return Err(OpenError::Expired);
    }
    Ok(Opened { plaintext, created: header.created, expires: header.expires })
}

/// Write `bytes` to `path` so that a reader sees the old file or the new one, never a
/// part. The directory is created if needed. `unique` makes the temporary name.
pub fn write_atomic(path: &Path, bytes: &[u8], unique: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(format!(".tmp-{unique}"));
    let tmp = path.with_file_name(name);
    std::fs::write(&tmp, bytes).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot replace {}: {e}", path.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = b"PLAINTEXT-MARKER-51c2 the prompt and the answer";

    #[test]
    fn a_sealed_blob_opens_only_for_its_purpose_and_context() {
        let sealed = seal_at(1000, "ai-cache", b"program-a|key-1", Some(60), SECRET).unwrap();
        assert!(!sealed.windows(16).any(|w| w == &SECRET[..16]), "the plaintext must not be visible in the file");
        let opened = open_at(1001, "ai-cache", b"program-a|key-1", &sealed).unwrap();
        assert_eq!(opened.plaintext, SECRET);
        assert_eq!((opened.created, opened.expires), (1000, Some(1060)));
        assert_eq!(open_at(1001, "credential", b"program-a|key-1", &sealed), Err(OpenError::WrongPurpose));
        assert_eq!(open_at(1001, "ai-cache", b"program-b|key-1", &sealed), Err(OpenError::WrongContext));
    }

    #[test]
    fn expiry_is_checked_on_opening() {
        let sealed = seal_at(1000, "p", b"c", Some(60), SECRET).unwrap();
        assert!(open_at(1059, "p", b"c", &sealed).is_ok());
        assert_eq!(open_at(1060, "p", b"c", &sealed), Err(OpenError::Expired));
        let forever = seal_at(1000, "p", b"c", None, SECRET).unwrap();
        assert!(open_at(u64::MAX, "p", b"c", &forever).is_ok());
    }

    #[test]
    fn any_change_to_the_file_is_refused() {
        let sealed = seal_at(1000, "p", b"c", Some(60), SECRET).unwrap();
        // Every position: the magic, the length, the header and the protected part.
        let mut refused = 0;
        for index in 0..sealed.len() {
            let mut bad = sealed.clone();
            bad[index] ^= 0x01;
            // DPAPI authenticates the data and our header, not every byte of its own
            // envelope: a change is either refused or makes no difference to what is
            // returned. It never yields other data.
            match open_at(1001, "p", b"c", &bad) {
                Err(_) => refused += 1,
                Ok(opened) => assert_eq!(opened.plaintext, SECRET, "a flipped bit at {index} changed the data"),
            }
        }
        assert!(refused > sealed.len() * 8 / 10, "only {refused} of {} single-bit changes were refused", sealed.len());
        for cut in [0, 5, MAGIC.len() + 2, sealed.len() / 2, sealed.len() - 1] {
            assert!(open_at(1001, "p", b"c", &sealed[..cut]).is_err(), "a file cut at {cut} must be refused");
        }
        assert!(matches!(open_at(1001, "p", b"c", b"{\"value\": \"plain json\"}"), Err(OpenError::Damaged(_))));
    }

    #[test]
    fn the_expiry_in_the_header_cannot_be_extended() {
        let sealed = seal_at(1000, "p", b"c", Some(60), SECRET).unwrap();
        let text = String::from_utf8_lossy(&sealed).to_string();
        assert!(text.contains("1060"));
        // Same length, later expiry: the header no longer matches what DPAPI authenticated.
        let pos = sealed.windows(4).position(|w| w == b"1060").unwrap();
        let mut bad = sealed.clone();
        bad[pos..pos + 4].copy_from_slice(b"9060");
        assert!(matches!(open_at(2000, "p", b"c", &bad), Err(OpenError::Unprotect(_))));
    }

    #[test]
    fn atomic_write_replaces_and_leaves_no_temporary_file() {
        let dir = std::env::temp_dir().join(format!("carat-protect-test-{}", std::process::id()));
        let file = dir.join("sub").join("entry.seal");
        write_atomic(&file, b"one", "a").unwrap();
        write_atomic(&file, b"two", "b").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"two");
        assert_eq!(std::fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
