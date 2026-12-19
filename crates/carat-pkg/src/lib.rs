//! Carat package verification (threat T16 of `docs/THREAT_MODEL.md`).
//!
//! A package is a Skill (`skill.toml`) or a program (`carat.toml`), distributed as a
//! ZIP or kept as a local directory. This crate turns either form into an in-memory
//! list of files after checking **everything** first; it never writes a file. The
//! caller extracts (or registers) only what this crate returned.
//!
//! Checks on a ZIP, all before any byte is decompressed: structure (single volume,
//! no ZIP64, no encryption, stored/deflate only, central and local headers agree, no
//! overlapping entries, nothing before or after the archive), entry names (`..`,
//! absolute paths, drive letters, backslashes, NTFS alternate data streams, reserved
//! device names, trailing dot/space, control and bidi characters, short-name look-
//! alikes), links and other special files, names that differ only by case, a file
//! used as a directory, per-file and total size, compression ratio. Decompression
//! is then bounded by the declared size and checked against the CRC.
//!
//! The package hash is a content hash, the same for the ZIP and the directory form
//! (see [`content_sha256`]). A signature is Ed25519 over that hash and is judged by
//! the administrator's signature policy.
//!
//! The ZIP reader is written here on purpose: the checks need the raw names, the
//! external attributes and the header offsets, and a hand-written reader of the
//! small supported subset has no extraction code path at all.

mod name;
mod zip;

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value as Json;
use sha2::{Digest, Sha256};

pub use name::check_entry_name;
pub use zip::{crc32, read_zip};

/// Root file that may carry the declared hash and signature of any package.
pub const PACKAGE_INFO_FILE: &str = "carat-package.json";
pub const SKILL_MANIFEST_FILE: &str = "skill.toml";
pub const PROGRAM_MANIFEST_FILE: &str = "carat.toml";
/// Manifest of a Runtime distribution (what `carat runtime update` installs into a slot).
pub const RUNTIME_MANIFEST_FILE: &str = "carat-runtime.toml";
/// Prefix of the signed message; the lowercase hex content hash follows.
pub const SIGNATURE_CONTEXT: &str = "carat-package-v1:";

/// A refusal. `code` is a stable identifier (`E_PKG_*`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PkgError {
    pub code: &'static str,
    pub message: String,
}

impl PkgError {
    pub fn new(code: &'static str, message: impl Into<String>) -> PkgError {
        PkgError { code, message: message.into() }
    }
}

impl std::fmt::Display for PkgError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)
    }
}

pub type PkgResult<T> = Result<T, PkgError>;

/// Size limits. The defaults are the product limits; tests may lower them.
#[derive(Debug, Clone)]
pub struct Limits {
    pub max_archive_bytes: u64,
    pub max_entries: usize,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
    /// Total uncompressed / total compressed, applied above `ratio_floor_bytes`.
    pub max_ratio_total: u64,
    /// Per entry, applied to entries above `ratio_floor_bytes`.
    pub max_ratio_entry: u64,
    pub ratio_floor_bytes: u64,
    pub max_path_chars: usize,
    pub max_depth: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            max_archive_bytes: 64 << 20,
            max_entries: 2000,
            max_file_bytes: 32 << 20,
            max_total_bytes: 128 << 20,
            max_ratio_total: 100,
            max_ratio_entry: 200,
            ratio_floor_bytes: 1 << 20,
            max_path_chars: 200,
            max_depth: 16,
        }
    }
}

/// One regular file of a package. `path` uses `/` and passed [`check_entry_name`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageFile {
    pub path: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Skill,
    Program,
    Runtime,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Skill => "skill",
            Kind::Program => "program",
            Kind::Runtime => "runtime",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// SHA-256 of the archive file itself (informational; the identity is the content hash).
    Zip { archive_sha256: String },
    Directory,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub algorithm: String,
    pub signer: String,
    /// 128 hex digits (64-byte Ed25519 signature).
    pub value: String,
}

/// A package whose structure, names, sizes and declared hash were verified.
#[derive(Debug, Clone)]
pub struct Package {
    pub kind: Kind,
    /// Sorted by path. Includes the manifest and, when present, `carat-package.json`.
    pub files: Vec<PackageFile>,
    /// The manifest parsed from TOML.
    pub manifest: Json,
    pub content_sha256: String,
    /// True when the package itself declared its hash (always true for a ZIP).
    pub hash_declared: bool,
    pub signature: Option<Signature>,
    pub source: Source,
}

impl Package {
    pub fn file(&self, path: &str) -> Option<&PackageFile> {
        self.files.iter().find(|f| f.path == path)
    }
    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.data.len() as u64).sum()
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect()
}

/// JSON text with object keys sorted at every level and no insignificant space.
pub fn canonical_json(value: &Json) -> String {
    fn write(v: &Json, out: &mut String) {
        match v {
            Json::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                out.push('{');
                for (i, k) in keys.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&Json::String((*k).clone()).to_string());
                    out.push(':');
                    write(&map[*k], out);
                }
                out.push('}');
            }
            Json::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write(item, out);
                }
                out.push(']');
            }
            other => out.push_str(&other.to_string()),
        }
    }
    let mut out = String::new();
    write(value, &mut out);
    out
}

/// The manifest without the two fields that describe the package from outside.
pub fn manifest_core(manifest: &Json) -> Json {
    let mut core = manifest.clone();
    if let Json::Object(map) = &mut core {
        map.shift_remove("package_sha256");
        map.shift_remove("signature");
    }
    core
}

/// The package hash.
///
/// SHA-256 over, for every file in path order except `carat-package.json`:
/// `len(path) as u64 LE | path | 32-byte digest`. The digest of a file is the
/// SHA-256 of its bytes, except for `skill.toml`, whose digest is the SHA-256 of
/// the canonical JSON of the manifest without `package_sha256` and `signature`
/// (a file cannot contain its own hash). The result does not depend on the ZIP
/// container, compression or entry order.
pub fn content_sha256(files: &[PackageFile], manifest: &Json) -> String {
    let mut sorted: Vec<&PackageFile> = files.iter().filter(|f| f.path != PACKAGE_INFO_FILE).collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    let mut hasher = Sha256::new();
    for f in sorted {
        let digest = if f.path == SKILL_MANIFEST_FILE { Sha256::digest(canonical_json(&manifest_core(manifest)).as_bytes()) } else { Sha256::digest(&f.data) };
        hasher.update((f.path.len() as u64).to_le_bytes());
        hasher.update(f.path.as_bytes());
        hasher.update(digest);
    }
    hex(&hasher.finalize())
}

fn parse_toml(bytes: &[u8], what: &str) -> PkgResult<Json> {
    let text = std::str::from_utf8(bytes).map_err(|_| PkgError::new("E_PKG_MANIFEST", format!("{what} is not valid UTF-8")))?;
    let table: toml::Table = toml::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| PkgError::new("E_PKG_MANIFEST", format!("{what} is not valid TOML: {e}")))?;
    serde_json::to_value(table).map_err(|e| PkgError::new("E_PKG_MANIFEST", format!("{what}: {e}")))
}

fn signature_from_json(v: &Json, what: &str) -> PkgResult<Option<Signature>> {
    match v {
        Json::Null => Ok(None),
        Json::Object(o) => {
            let field = |name: &str| o.get(name).and_then(Json::as_str).map(str::to_string).ok_or_else(|| PkgError::new("E_PKG_SIGNATURE_INVALID", format!("{what}: signature.{name} must be a string")));
            if o.keys().any(|k| !["algorithm", "signer", "value"].contains(&k.as_str())) {
                return Err(PkgError::new("E_PKG_SIGNATURE_INVALID", format!("{what}: unknown key in signature")));
            }
            Ok(Some(Signature { algorithm: field("algorithm")?, signer: field("signer")?, value: field("value")? }))
        }
        _ => Err(PkgError::new("E_PKG_SIGNATURE_INVALID", format!("{what}: signature must be an object or null"))),
    }
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Find the manifest, compute the content hash and compare it with the declared one.
/// A ZIP must declare its hash (in `carat-package.json` or, for a Skill, in
/// `skill.toml`); a directory may.
pub fn assemble(mut files: Vec<PackageFile>, source: Source) -> PkgResult<Package> {
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let has = |name: &str| files.iter().any(|f| f.path == name);
    let present: Vec<(Kind, &str)> = [(Kind::Skill, SKILL_MANIFEST_FILE), (Kind::Program, PROGRAM_MANIFEST_FILE), (Kind::Runtime, RUNTIME_MANIFEST_FILE)].into_iter().filter(|(_, name)| has(name)).collect();
    let (kind, manifest_name) = match present.as_slice() {
        [one] => *one,
        [] => return Err(PkgError::new("E_PKG_MANIFEST", "the package has none of skill.toml, carat.toml and carat-runtime.toml at its root")),
        _ => return Err(PkgError::new("E_PKG_MANIFEST", "the package has more than one of skill.toml, carat.toml and carat-runtime.toml at its root")),
    };
    let manifest = parse_toml(&files.iter().find(|f| f.path == manifest_name).expect("checked above").data, manifest_name)?;

    let mut declared: Vec<(String, &'static str)> = Vec::new();
    let mut signature = None;
    if let Some(info) = files.iter().find(|f| f.path == PACKAGE_INFO_FILE) {
        let doc: Json = serde_json::from_slice(&info.data).map_err(|e| PkgError::new("E_PKG_MANIFEST", format!("{PACKAGE_INFO_FILE} is not valid JSON: {e}")))?;
        let Json::Object(map) = &doc else { return Err(PkgError::new("E_PKG_MANIFEST", format!("{PACKAGE_INFO_FILE} must be an object"))) };
        if map.keys().any(|k| !["format", "package_sha256", "signature"].contains(&k.as_str())) {
            return Err(PkgError::new("E_PKG_MANIFEST", format!("{PACKAGE_INFO_FILE} has an unknown key")));
        }
        if map.get("format") != Some(&Json::from(1)) {
            return Err(PkgError::new("E_PKG_MANIFEST", format!("{PACKAGE_INFO_FILE}: unsupported format")));
        }
        let hash = map.get("package_sha256").and_then(Json::as_str).filter(|h| is_sha256_hex(h)).ok_or_else(|| PkgError::new("E_PKG_MANIFEST", format!("{PACKAGE_INFO_FILE}: package_sha256 must be 64 lowercase hex digits")))?;
        declared.push((hash.to_string(), PACKAGE_INFO_FILE));
        signature = signature_from_json(map.get("signature").unwrap_or(&Json::Null), PACKAGE_INFO_FILE)?;
    }
    if kind == Kind::Skill {
        if let Some(h) = manifest.get("package_sha256") {
            let hash = h.as_str().filter(|h| is_sha256_hex(h)).ok_or_else(|| PkgError::new("E_PKG_MANIFEST", "skill.toml: package_sha256 must be 64 lowercase hex digits"))?;
            declared.push((hash.to_string(), SKILL_MANIFEST_FILE));
        }
        if let Some(sig) = signature_from_json(manifest.get("signature").unwrap_or(&Json::Null), SKILL_MANIFEST_FILE)? {
            if signature.as_ref().is_some_and(|s| *s != sig) {
                return Err(PkgError::new("E_PKG_SIGNATURE_INVALID", "skill.toml and carat-package.json carry different signatures"));
            }
            signature = Some(sig);
        }
    }
    let content = content_sha256(&files, &manifest);
    for (hash, origin) in &declared {
        if *hash != content {
            return Err(PkgError::new("E_PKG_HASH_MISMATCH", format!("the package content hash is {content}, but {origin} declares {hash}")));
        }
    }
    if declared.is_empty() && matches!(source, Source::Zip { .. }) {
        return Err(PkgError::new("E_PKG_HASH_MISSING", format!("a ZIP package must declare its hash in {PACKAGE_INFO_FILE} (or, for a Skill, in skill.toml)")));
    }
    Ok(Package { kind, files, manifest, content_sha256: content, hash_declared: !declared.is_empty(), signature, source })
}

/// Read and verify a ZIP package held in memory.
pub fn verify_zip_bytes(bytes: &[u8], limits: &Limits) -> PkgResult<Package> {
    let files = read_zip(bytes, limits)?;
    assemble(files, Source::Zip { archive_sha256: sha256_hex(bytes) })
}

/// Read and verify a ZIP package file. The file is read once; a file larger than
/// the limit is refused without reading it.
pub fn verify_zip_file(path: &Path, limits: &Limits) -> PkgResult<Package> {
    let meta = std::fs::metadata(path).map_err(|e| PkgError::new("E_PKG_READ", format!("cannot read {}: {e}", path.display())))?;
    if !meta.is_file() {
        return Err(PkgError::new("E_PKG_READ", format!("{} is not a file", path.display())));
    }
    if meta.len() > limits.max_archive_bytes {
        return Err(PkgError::new("E_PKG_SIZE", format!("the archive is {} bytes; the limit is {}", meta.len(), limits.max_archive_bytes)));
    }
    let bytes = std::fs::read(path).map_err(|e| PkgError::new("E_PKG_READ", format!("cannot read {}: {e}", path.display())))?;
    verify_zip_bytes(&bytes, limits)
}

#[cfg(windows)]
fn is_reparse_point(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & 0x400 != 0
}
#[cfg(not(windows))]
fn is_reparse_point(_meta: &std::fs::Metadata) -> bool {
    false
}

/// Read a package kept as a directory with the same name, link and size rules as a
/// ZIP. Links and reparse points are refused, never followed.
pub fn read_dir(root: &Path, limits: &Limits) -> PkgResult<Vec<PackageFile>> {
    let read_err = |p: &Path, e: std::io::Error| PkgError::new("E_PKG_READ", format!("cannot read {}: {e}", p.display()));
    let root_meta = std::fs::symlink_metadata(root).map_err(|e| read_err(root, e))?;
    if !root_meta.is_dir() || root_meta.file_type().is_symlink() || is_reparse_point(&root_meta) {
        return Err(PkgError::new("E_PKG_LINK", format!("{} is not a plain directory", root.display())));
    }
    let mut files = Vec::new();
    let mut names: Vec<(String, bool)> = Vec::new();
    let mut total = 0u64;
    let mut stack = vec![(root.to_path_buf(), String::new(), 0usize)];
    while let Some((dir, prefix, depth)) = stack.pop() {
        for entry in std::fs::read_dir(&dir).map_err(|e| read_err(&dir, e))? {
            let entry = entry.map_err(|e| read_err(&dir, e))?;
            let file_name = entry.file_name().into_string().map_err(|_| PkgError::new("E_PKG_NAME", "a file name is not valid Unicode"))?;
            let rel = if prefix.is_empty() { file_name } else { format!("{prefix}/{file_name}") };
            check_entry_name(&rel, limits)?;
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path).map_err(|e| read_err(&path, e))?;
            if meta.file_type().is_symlink() || is_reparse_point(&meta) {
                return Err(PkgError::new("E_PKG_LINK", format!("`{rel}` is a link or reparse point")));
            }
            if names.len() >= limits.max_entries {
                return Err(PkgError::new("E_PKG_SIZE", format!("more than {} entries", limits.max_entries)));
            }
            if meta.is_dir() {
                names.push((rel.clone(), true));
                stack.push((path, rel, depth + 1));
            } else if meta.is_file() {
                if meta.len() > limits.max_file_bytes {
                    return Err(PkgError::new("E_PKG_SIZE", format!("`{rel}` is {} bytes; the per-file limit is {}", meta.len(), limits.max_file_bytes)));
                }
                total += meta.len();
                if total > limits.max_total_bytes {
                    return Err(PkgError::new("E_PKG_SIZE", format!("the package is larger than {} bytes", limits.max_total_bytes)));
                }
                let data = std::fs::read(&path).map_err(|e| read_err(&path, e))?;
                if data.len() as u64 > limits.max_file_bytes {
                    return Err(PkgError::new("E_PKG_SIZE", format!("`{rel}` grew while it was read")));
                }
                names.push((rel.clone(), false));
                files.push(PackageFile { path: rel, data });
            } else {
                return Err(PkgError::new("E_PKG_LINK", format!("`{rel}` is not a regular file or directory")));
            }
        }
    }
    name::check_collisions(&names)?;
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

/// Read and verify a package directory.
pub fn verify_dir(root: &Path, limits: &Limits) -> PkgResult<Package> {
    assemble(read_dir(root, limits)?, Source::Directory)
}

// ---- Signature policy --------------------------------------------------------------

/// The administrator's signature policy. Empty by default: unsigned packages are
/// accepted and no signer is trusted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SignaturePolicy {
    pub require_signature: bool,
    /// Signer name -> Ed25519 public key (32 bytes).
    pub trusted_signers: BTreeMap<String, [u8; 32]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureStatus {
    Unsigned,
    Verified { signer: String },
}

/// Judge the package's signature. A signature that is present must verify against
/// a trusted signer even when the policy does not require one: a package never
/// gets to show a signer name the Runtime could not check.
pub fn check_signature(package: &Package, policy: &SignaturePolicy) -> PkgResult<SignatureStatus> {
    let Some(sig) = &package.signature else {
        if policy.require_signature {
            return Err(PkgError::new("E_PKG_SIGNATURE_REQUIRED", "the administrator policy requires a signed package, and this package is not signed"));
        }
        return Ok(SignatureStatus::Unsigned);
    };
    if sig.algorithm != "ed25519" {
        return Err(PkgError::new("E_PKG_SIGNATURE_INVALID", format!("unsupported signature algorithm `{}`", sig.algorithm)));
    }
    let Some(key) = policy.trusted_signers.get(&sig.signer) else {
        return Err(PkgError::new("E_PKG_SIGNER_UNTRUSTED", format!("signer `{}` is not trusted by the administrator policy of this computer", sig.signer)));
    };
    let bytes: [u8; 64] = unhex(&sig.value).and_then(|b| b.try_into().ok()).ok_or_else(|| PkgError::new("E_PKG_SIGNATURE_INVALID", "the signature value must be 128 hex digits"))?;
    let key = ed25519_dalek::VerifyingKey::from_bytes(key).map_err(|_| PkgError::new("E_PKG_SIGNER_UNTRUSTED", format!("the policy key of signer `{}` is not a valid Ed25519 key", sig.signer)))?;
    let message = signed_message(&package.content_sha256);
    key.verify_strict(message.as_bytes(), &ed25519_dalek::Signature::from_bytes(&bytes))
        .map_err(|_| PkgError::new("E_PKG_SIGNATURE_INVALID", format!("the signature of `{}` does not match this package", sig.signer)))?;
    Ok(SignatureStatus::Verified { signer: sig.signer.clone() })
}

/// The exact bytes a signer signs for a package with this content hash.
pub fn signed_message(content_sha256: &str) -> String {
    format!("{SIGNATURE_CONTEXT}{content_sha256}")
}

#[cfg(test)]
mod tests;
