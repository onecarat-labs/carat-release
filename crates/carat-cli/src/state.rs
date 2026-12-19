//! Runtime state that lives outside every Carat workspace: remembered grants, the
//! administrator policy (ceiling) and the local audit log.
//!
//! Locations come from the Windows known-folder API, never from environment
//! variables, the current directory or the program: nothing a Carat program or its
//! launcher can pass on the command line or in the environment redirects them.
//! These directories are handed to the file layer as `protected`, so no `FILE.*` /
//! `DIR.*` call can reach them whatever was granted.
//!
//! There is deliberately no way in this module (or anywhere in the product) to
//! create a grant without the Runtime approval dialog: `GrantStore::add` is called
//! only after `carat_winui::approval` returned `Remember`.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

/// Directories owned by the Runtime.
#[derive(Debug, Clone)]
pub struct StateDirs {
    /// Per-user Runtime root: `%LOCALAPPDATA%\Carat`.
    pub user_root: PathBuf,
    /// Grants and audit log: `<user_root>\state`.
    pub state: PathBuf,
    /// Machine-wide administrator settings: `%ProgramData%\Carat`.
    pub machine_root: PathBuf,
}

/// Set once by an entry point other than carat.exe (see `crate::embed`); carat.exe
/// never sets it. Once set, `locate` returns it and never the known folders.
static FIXED: std::sync::OnceLock<StateDirs> = std::sync::OnceLock::new();

impl StateDirs {
    pub(crate) fn fix(user_root: PathBuf, machine_root: PathBuf) -> Result<(), String> {
        FIXED.set(StateDirs { state: user_root.join("state"), user_root, machine_root }).map_err(|_| "the Runtime directories were already fixed for this process".to_string())
    }

    pub fn locate() -> Result<StateDirs, String> {
        if let Some(fixed) = FIXED.get() {
            return Ok(fixed.clone());
        }
        let local = crate::winsys::known_folder_local_app_data()?;
        let machine = crate::winsys::known_folder_program_data()?;
        Ok(StateDirs::under(&local, &machine))
    }

    pub fn under(local_app_data: &Path, program_data: &Path) -> StateDirs {
        let user_root = local_app_data.join("Carat");
        StateDirs { state: user_root.join("state"), user_root, machine_root: program_data.join("Carat") }
    }

    pub fn grants_file(&self) -> PathBuf {
        self.state.join("grants.json")
    }
    pub fn audit_file(&self) -> PathBuf {
        self.state.join("audit.jsonl")
    }
    /// Skill registry, installed Skill packages and execution records.
    pub fn skills_dir(&self) -> PathBuf {
        self.state.join("skills")
    }
    pub fn policy_file(&self) -> PathBuf {
        self.machine_root.join("policy.toml")
    }
    /// Everything the file APIs must refuse unconditionally.
    pub fn protected(&self) -> Vec<PathBuf> {
        let mut all = vec![self.user_root.clone(), self.machine_root.clone()];
        // When the Runtime is started from inside a packaged (MSIX) application, Windows
        // redirects the per-user folder to a package-private location: the same files
        // then have a second, physical path. Protect that one too.
        for dir in [&self.state, &self.user_root, &self.machine_root] {
            if let Ok(real) = std::fs::canonicalize(dir) {
                let text = real.display().to_string();
                let real = PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text));
                if !all.iter().any(|p| same_scope(&p.display().to_string(), &real.display().to_string())) {
                    all.push(real);
                }
            }
        }
        all
    }
}

// ---- Administrator policy (ceiling) ----------------------------------------------

/// The administrator ceiling. A missing file means the built-in defaults; an
/// unreadable or invalid file is an error (the Runtime does not guess a policy).
///
/// A policy file can also widen what is possible (development mode, trusted signers,
/// browsers as window targets). Those settings count only when the file is
/// *protected*: only administrators can change it or its directory. From a file any
/// user could have written, the Runtime takes the restrictions and nothing else.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Policy {
    pub denied_capabilities: BTreeSet<String>,
    pub allow_browsers: bool,
    pub dev_mode: bool,
    /// `[packages]`: whether packages must be signed and which signers are trusted.
    pub signature: carat_pkg::SignaturePolicy,
    /// `[ai]`: restrictions on cloud destinations and on the disk cache.
    pub ai: AiPolicy,
    pub source: PolicySource,
}

/// `[ai]` of the administrator policy. Every setting narrows what is allowed, so all
/// of them apply even when the policy file is not protected.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AiPolicy {
    /// `cloud_destinations`: when set, a cloud model is usable only at one of these
    /// (an empty list allows none). It grants nothing by itself.
    pub cloud_destinations: Option<Vec<CloudDestination>>,
    /// `allow_disk_cache = false`
    pub deny_disk_cache: bool,
    /// `allow_cloud_disk_cache = false`
    pub deny_cloud_disk_cache: bool,
    /// `require_revocation_check = true`: refuse every destination whose certificate
    /// revocation is not known to be checked.
    pub require_revocation_check: bool,
    pub disk_cache_days: Option<u64>,
    pub disk_cache_max_entries: Option<u64>,
    pub disk_cache_max_mib: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudDestination {
    pub host: String,
    pub port: u16,
    /// Lower-case hex SHA-256 of the pinned CA set; None: only the Windows trust store.
    pub ca_sha256: Option<String>,
    /// None: only the address DNS gives.
    pub address: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PolicySource {
    /// No policy file: built-in defaults.
    #[default]
    Defaults,
    /// A file only administrators can change.
    Protected,
    /// A file an ordinary user could have written. `ignored` names the widening
    /// settings it contained, which were not applied.
    Unprotected { reason: String, ignored: Vec<String> },
}

impl PolicySource {
    pub fn label(&self) -> &'static str {
        match self {
            PolicySource::Defaults => "absent (defaults)",
            PolicySource::Protected => "present, protected (administrators only)",
            PolicySource::Unprotected { .. } => "present, NOT protected (restrictions applied, widening settings ignored)",
        }
    }

    /// The warning to show when settings were ignored.
    pub fn warning(&self) -> Option<String> {
        match self {
            PolicySource::Unprotected { reason, ignored } if !ignored.is_empty() => Some(format!(
                "管理者設定 policy.toml は保護されていないため、次の設定を無視しました: {}（理由: {reason}）/ the administrator policy file is not protected, so these settings were ignored",
                ignored.join(", ")
            )),
            _ => None,
        }
    }
}

pub const CAPABILITY_NAMES: &[&str] = &[
    "fs.read", "fs.write", "fs.delete", "ui.interact", "io.stdin", "checkpoint.read", "checkpoint.write", "ai.local", "ai.cloud", "rag.read",
    "rag.write", "skill.read", "skill.execute", "window.inspect", "window.control",
];

impl Policy {
    pub fn load(path: &Path) -> Result<Policy, String> {
        Policy::load_with(path, crate::winsys::policy_required(), crate::winsys::admin_only_file)
    }

    /// `required`: an administrator marked this computer as managed, so a protected
    /// policy file must exist. `protection` judges whether only administrators can
    /// change the file.
    pub fn load_with(path: &Path, required: bool, protection: impl Fn(&Path) -> Result<(), String>) -> Result<Policy, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && required => {
                return Err("this computer is marked as managed (PolicyRequired), but the administrator policy file is missing".to_string());
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Policy::default()),
            Err(e) => return Err(format!("cannot read the administrator policy: {e}")),
        };
        let mut policy = Policy::parse(&text)?;
        match protection(path) {
            Ok(()) => policy.source = PolicySource::Protected,
            Err(reason) if required => {
                return Err(format!("this computer is marked as managed (PolicyRequired), but the administrator policy file is not protected: {reason}"));
            }
            Err(reason) => {
                let mut ignored = Vec::new();
                if std::mem::take(&mut policy.allow_browsers) {
                    ignored.push("window.allow_browsers".to_string());
                }
                if std::mem::take(&mut policy.dev_mode) {
                    ignored.push("runtime.dev_mode".to_string());
                }
                if !std::mem::take(&mut policy.signature.trusted_signers).is_empty() {
                    ignored.push("packages.trusted_signers".to_string());
                }
                policy.source = PolicySource::Unprotected { reason, ignored };
            }
        }
        Ok(policy)
    }

    pub fn parse(text: &str) -> Result<Policy, String> {
        let value: toml::Table = toml::from_str(text).map_err(|e| format!("administrator policy is not valid TOML: {e}"))?;
        let doc = serde_json::to_value(value).map_err(|e| e.to_string())?;
        let mut policy = Policy::default();
        let Json::Object(top) = &doc else { return Err("administrator policy must be a table".into()) };
        for (key, section) in top {
            match (key.as_str(), section) {
                ("capabilities", Json::Object(s)) => {
                    for (k, v) in s {
                        match (k.as_str(), v) {
                            ("deny", Json::Array(items)) => {
                                for item in items {
                                    let name = item.as_str().ok_or("capabilities.deny must be a list of strings")?;
                                    if !CAPABILITY_NAMES.contains(&name) {
                                        return Err(format!("administrator policy: unknown capability `{name}`"));
                                    }
                                    policy.denied_capabilities.insert(name.to_string());
                                }
                            }
                            _ => return Err(format!("administrator policy: unknown or malformed key capabilities.{k}")),
                        }
                    }
                }
                ("window", Json::Object(s)) => {
                    for (k, v) in s {
                        match (k.as_str(), v) {
                            ("allow_browsers", Json::Bool(b)) => policy.allow_browsers = *b,
                            _ => return Err(format!("administrator policy: unknown or malformed key window.{k}")),
                        }
                    }
                }
                ("runtime", Json::Object(s)) => {
                    for (k, v) in s {
                        match (k.as_str(), v) {
                            ("dev_mode", Json::Bool(b)) => policy.dev_mode = *b,
                            _ => return Err(format!("administrator policy: unknown or malformed key runtime.{k}")),
                        }
                    }
                }
                ("packages", Json::Object(s)) => {
                    for (k, v) in s {
                        match (k.as_str(), v) {
                            ("require_signature", Json::Bool(b)) => policy.signature.require_signature = *b,
                            ("trusted_signers", Json::Object(signers)) => {
                                for (name, key) in signers {
                                    let bytes: [u8; 32] = key
                                        .as_str()
                                        .and_then(carat_pkg::unhex)
                                        .and_then(|b| b.try_into().ok())
                                        .ok_or_else(|| format!("administrator policy: packages.trusted_signers.{name} must be 64 hex digits (an Ed25519 public key)"))?;
                                    policy.signature.trusted_signers.insert(name.clone(), bytes);
                                }
                            }
                            _ => return Err(format!("administrator policy: unknown or malformed key packages.{k}")),
                        }
                    }
                }
                ("ai", Json::Object(s)) => {
                    for (k, v) in s {
                        let number = |max: u64| v.as_u64().filter(|n| (1..=max).contains(n)).ok_or_else(|| format!("administrator policy: ai.{k} must be a whole number from 1 to {max}"));
                        match (k.as_str(), v) {
                            ("allow_disk_cache", Json::Bool(b)) => policy.ai.deny_disk_cache = !*b,
                            ("allow_cloud_disk_cache", Json::Bool(b)) => policy.ai.deny_cloud_disk_cache = !*b,
                            ("require_revocation_check", Json::Bool(b)) => policy.ai.require_revocation_check = *b,
                            ("disk_cache_days", _) => policy.ai.disk_cache_days = Some(number(7)?),
                            ("disk_cache_max_entries", _) => policy.ai.disk_cache_max_entries = Some(number(2000)?),
                            ("disk_cache_max_mib", _) => policy.ai.disk_cache_max_mib = Some(number(64)?),
                            ("cloud_destinations", Json::Array(items)) => {
                                let mut list = Vec::new();
                                for item in items {
                                    let bad = || "administrator policy: every ai.cloud_destinations entry needs host (lower-case DNS name) and may have port, ca_sha256 (64 hex digits) and address (an IP address)".to_string();
                                    let Json::Object(entry) = item else { return Err(bad()) };
                                    if entry.keys().any(|key| !["host", "port", "ca_sha256", "address"].contains(&key.as_str())) {
                                        return Err(bad());
                                    }
                                    let host = entry.get("host").and_then(Json::as_str).filter(|h| crate::cloud::parse_url(&format!("https://{h}")).is_ok()).ok_or_else(bad)?;
                                    let port = match entry.get("port") {
                                        None => 443,
                                        Some(p) => p.as_u64().filter(|p| (1..=65535).contains(p)).ok_or_else(bad)? as u16,
                                    };
                                    let ca_sha256 = match entry.get("ca_sha256") {
                                        None => None,
                                        Some(c) => Some(c.as_str().filter(|c| c.len() == 64 && c.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))).ok_or_else(bad)?.to_string()),
                                    };
                                    let address = match entry.get("address") {
                                        None => None,
                                        Some(a) => Some(a.as_str().and_then(|a| a.parse::<std::net::IpAddr>().ok()).ok_or_else(bad)?.to_string()),
                                    };
                                    list.push(CloudDestination { host: host.to_string(), port, ca_sha256, address });
                                }
                                policy.ai.cloud_destinations = Some(list);
                            }
                            _ => return Err(format!("administrator policy: unknown or malformed key ai.{k}")),
                        }
                    }
                }
                // An unknown section could be a restriction this build does not understand:
                // refusing is the safe reading.
                _ => return Err(format!("administrator policy: unknown or malformed section `{key}`")),
            }
        }
        Ok(policy)
    }
}

// ---- Grants ------------------------------------------------------------------------

/// One remembered approval. It applies only to exactly this program id, this
/// code+manifest hash, this capability and this scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub id: String,
    pub program_id: String,
    pub program_version: String,
    pub program_hash: String,
    pub capability: String,
    /// Absolute directory the grant is bound to: the workspace root or an extra
    /// path for `fs.*`, the program directory for every other capability.
    pub scope: String,
    pub created_utc: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct GrantFile {
    version: u32,
    grants: Vec<Grant>,
}

/// Case-insensitive comparison of two absolute Windows paths given as strings.
pub fn same_scope(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.trim_end_matches(['\\', '/']).replace('/', "\\").to_lowercase();
    norm(a) == norm(b)
}

pub struct GrantStore {
    file: PathBuf,
    cached: Vec<Grant>,
    stamp: Option<(std::time::SystemTime, u64)>,
}

impl GrantStore {
    pub fn open(file: PathBuf) -> Result<GrantStore, String> {
        let mut store = GrantStore { file, cached: Vec::new(), stamp: None };
        store.reload()?;
        Ok(store)
    }

    fn stamp_now(&self) -> Option<(std::time::SystemTime, u64)> {
        let meta = std::fs::metadata(&self.file).ok()?;
        Some((meta.modified().ok()?, meta.len()))
    }

    /// Re-read the file when it changed, so `carat approve revoke` takes effect for a
    /// running program at its next permission check.
    pub fn refresh(&mut self) -> Result<(), String> {
        if self.stamp_now() != self.stamp {
            self.reload()?;
        }
        Ok(())
    }

    fn reload(&mut self) -> Result<(), String> {
        let stamp = self.stamp_now();
        match std::fs::read(&self.file) {
            Ok(bytes) => {
                let parsed: GrantFile = serde_json::from_slice(&bytes)
                    .map_err(|e| format!("the grant store is damaged ({e}); the Runtime will not guess approvals. Inspect or remove {}", self.file.display()))?;
                if parsed.version != 1 {
                    return Err(format!("the grant store has unsupported version {}", parsed.version));
                }
                self.cached = parsed.grants;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => self.cached.clear(),
            Err(e) => return Err(format!("cannot read the grant store: {e}")),
        }
        self.stamp = stamp;
        Ok(())
    }

    fn save(&mut self) -> Result<(), String> {
        let dir = self.file.parent().ok_or("grant store has no parent directory")?;
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create the Runtime state directory: {e}"))?;
        let doc = GrantFile { version: 1, grants: self.cached.clone() };
        let bytes = serde_json::to_vec_pretty(&doc).map_err(|e| e.to_string())?;
        let tmp = dir.join(format!("grants.{}.tmp", crate::winsys::random_hex(8)));
        let write = || -> std::io::Result<()> {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            std::fs::rename(&tmp, &self.file)
        };
        if let Err(e) = write() {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("cannot write the grant store: {e}"));
        }
        self.stamp = self.stamp_now();
        Ok(())
    }

    pub fn all(&self) -> &[Grant] {
        &self.cached
    }

    pub fn find(&self, program_id: &str, program_hash: &str, capability: &str, scope: &str) -> Option<&Grant> {
        self.cached.iter().find(|g| g.program_id == program_id && g.program_hash == program_hash && g.capability == capability && same_scope(&g.scope, scope))
    }

    /// Record an approval the user just gave in the Runtime approval dialog.
    pub fn add(&mut self, program_id: &str, program_version: &str, program_hash: &str, capability: &str, scope: &str) -> Result<String, String> {
        self.refresh()?;
        if let Some(g) = self.find(program_id, program_hash, capability, scope) {
            return Ok(g.id.clone());
        }
        // Grants of an older code hash of the same program for the same capability and
        // scope can never match again; drop them so the list stays readable.
        self.cached.retain(|g| !(g.program_id == program_id && g.capability == capability && same_scope(&g.scope, scope)));
        let id = format!("g-{}", crate::winsys::random_hex(6));
        self.cached.push(Grant {
            id: id.clone(),
            program_id: program_id.to_string(),
            program_version: program_version.to_string(),
            program_hash: program_hash.to_string(),
            capability: capability.to_string(),
            scope: scope.to_string(),
            created_utc: crate::winsys::utc_now_iso(),
        });
        self.save()?;
        Ok(id)
    }

    /// Remove grants selected by `keep == false`. Returns the removed grants.
    pub fn revoke(&mut self, mut selected: impl FnMut(&Grant) -> bool) -> Result<Vec<Grant>, String> {
        self.refresh()?;
        let (removed, kept): (Vec<Grant>, Vec<Grant>) = std::mem::take(&mut self.cached).into_iter().partition(|g| selected(g));
        self.cached = kept;
        if !removed.is_empty() {
            self.save()?;
        }
        Ok(removed)
    }
}

// ---- Audit log -----------------------------------------------------------------------

pub use crate::audit::Audit;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("carat-state-test-{tag}-{}", crate::winsys::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_ai_section_only_narrows() {
        let text = format!("[ai]\nallow_disk_cache = false\nallow_cloud_disk_cache = false\nrequire_revocation_check = true\ndisk_cache_days = 1\ndisk_cache_max_entries = 10\ndisk_cache_max_mib = 2\ncloud_destinations = [{{host = \"api.example.com\"}}, {{host = \"gw.example.co.jp\", port = 8443, ca_sha256 = \"{}\", address = \"10.0.0.5\"}}]\n", "ab".repeat(32));
        let p = Policy::parse(&text).unwrap();
        assert!(p.ai.deny_disk_cache && p.ai.deny_cloud_disk_cache && p.ai.require_revocation_check);
        assert_eq!((p.ai.disk_cache_days, p.ai.disk_cache_max_entries, p.ai.disk_cache_max_mib), (Some(1), Some(10), Some(2)));
        let list = p.ai.cloud_destinations.unwrap();
        assert_eq!(list[0], CloudDestination { host: "api.example.com".into(), port: 443, ca_sha256: None, address: None });
        assert_eq!(list[1], CloudDestination { host: "gw.example.co.jp".into(), port: 8443, ca_sha256: Some("ab".repeat(32)), address: Some("10.0.0.5".into()) });
        // An empty list is "no destination", not "no restriction".
        assert_eq!(Policy::parse("[ai]\ncloud_destinations = []\n").unwrap().ai.cloud_destinations, Some(Vec::new()));
        assert_eq!(Policy::parse("").unwrap().ai, AiPolicy::default());
        // The limits can be lowered, never raised; a malformed entry is an error, not "unset".
        for bad in ["[ai]\ndisk_cache_days = 30\n", "[ai]\ndisk_cache_max_entries = 0\n", "[ai]\ndisk_cache_max_mib = 1000\n", "[ai]\ncloud_destinations = [{host = \"10.0.0.5\"}]\n", "[ai]\ncloud_destinations = [{host = \"api.example.com\", wildcard = true}]\n", "[ai]\ncloud_destinations = \"all\"\n", "[ai]\nunknown = 1\n"] {
            assert!(Policy::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn policy_defaults_and_parsing() {
        assert_eq!(Policy::parse("").unwrap(), Policy::default());
        let p = Policy::parse("[capabilities]\ndeny = [\"fs.delete\"]\n[window]\nallow_browsers = true\n[runtime]\ndev_mode = false\n").unwrap();
        assert!(p.denied_capabilities.contains("fs.delete"));
        assert!(p.allow_browsers);
        assert!(Policy::parse("[capabilities]\ndeny = [\"fs.everything\"]").is_err());
        assert!(Policy::parse("[capabilities]\nallow = [\"fs.read\"]").is_err());
        assert!(Policy::parse("[future]\nx = 1").is_err());
        assert!(Policy::parse("not toml [").is_err());
    }

    #[test]
    fn an_unprotected_policy_file_restricts_but_never_widens() {
        let dir = temp_dir("policy-trust");
        let file = dir.join("policy.toml");
        let key = "ab".repeat(32);
        std::fs::write(&file, format!("[capabilities]\ndeny = [\"fs.delete\"]\n[window]\nallow_browsers = true\n[runtime]\ndev_mode = true\n[packages]\nrequire_signature = true\n[packages.trusted_signers]\n\"Me\" = \"{key}\"\n")).unwrap();
        let unprotected = |_: &Path| Err("owned by a user".to_string());
        let protected = |_: &Path| Ok(());

        let p = Policy::load_with(&file, false, unprotected).unwrap();
        assert!(p.denied_capabilities.contains("fs.delete") && p.signature.require_signature, "restrictions apply");
        assert!(!p.allow_browsers && !p.dev_mode && p.signature.trusted_signers.is_empty(), "nothing is widened");
        let PolicySource::Unprotected { ignored, .. } = &p.source else { panic!("{:?}", p.source) };
        assert_eq!(ignored, &["window.allow_browsers", "runtime.dev_mode", "packages.trusted_signers"]);
        assert!(p.source.warning().unwrap().contains("runtime.dev_mode"));

        let p = Policy::load_with(&file, false, protected).unwrap();
        assert!(p.allow_browsers && p.dev_mode && p.signature.trusted_signers.contains_key("Me"));
        assert_eq!(p.source, PolicySource::Protected);

        // A managed computer: a missing or unprotected policy stops the Runtime.
        assert!(Policy::load_with(&file, true, unprotected).unwrap_err().contains("not protected"));
        assert!(Policy::load_with(&file, true, protected).is_ok());
        assert!(Policy::load_with(&dir.join("none.toml"), true, protected).unwrap_err().contains("missing"));
        assert_eq!(Policy::load_with(&dir.join("none.toml"), false, unprotected).unwrap(), Policy::default());

        // A restriction-only file from a user is applied without a warning.
        std::fs::write(&file, "[capabilities]\ndeny = [\"fs.delete\"]\n").unwrap();
        let p = Policy::load_with(&file, false, unprotected).unwrap();
        assert!(p.source.warning().is_none() && p.denied_capabilities.contains("fs.delete"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_created_by_this_user_is_not_administrator_protected() {
        // Real Windows security information: this test process is an ordinary
        // (non-elevated) user, or an elevated one whose temp directory it owns.
        let dir = temp_dir("policy-acl");
        let file = dir.join("policy.toml");
        std::fs::write(&file, "").unwrap();
        let verdict = crate::winsys::admin_only_file(&file);
        assert!(verdict.is_err(), "a file in the user's own temp directory must not count as protected");
        // The Windows directory itself is administrator-only on every supported system.
        let windir = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap());
        assert_eq!(crate::winsys::admin_only_file(&windir.join("System32").join("kernel32.dll")), Ok(()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_policy_file_is_default_but_unreadable_is_error() {
        let dir = temp_dir("policy");
        assert_eq!(Policy::load(&dir.join("policy.toml")).unwrap(), Policy::default());
        std::fs::write(dir.join("policy.toml"), "[[[").unwrap();
        assert!(Policy::load(&dir.join("policy.toml")).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn grants_are_bound_to_id_hash_capability_and_scope() {
        let dir = temp_dir("grants");
        let mut store = GrantStore::open(dir.join("state").join("grants.json")).unwrap();
        let id = store.add("a.b", "1.0.0", "h1", "fs.read", r"C:\ws").unwrap();
        assert!(id.starts_with("g-"));
        assert!(store.find("a.b", "h1", "fs.read", r"c:\WS\").is_some(), "scope comparison ignores case and a trailing separator");
        assert!(store.find("a.b", "h2", "fs.read", r"C:\ws").is_none(), "a different code hash never matches");
        assert!(store.find("a.c", "h1", "fs.read", r"C:\ws").is_none());
        assert!(store.find("a.b", "h1", "fs.write", r"C:\ws").is_none());
        assert!(store.find("a.b", "h1", "fs.read", r"C:\ws2").is_none());
        assert_eq!(store.add("a.b", "1.0.0", "h1", "fs.read", r"C:\ws").unwrap(), id, "adding twice keeps one grant");
        // Re-approval after a code change replaces the stale grant.
        store.add("a.b", "1.0.1", "h2", "fs.read", r"C:\ws").unwrap();
        assert_eq!(store.all().len(), 1);
        assert!(store.find("a.b", "h1", "fs.read", r"C:\ws").is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn revocation_by_another_process_is_seen_on_refresh() {
        let dir = temp_dir("revoke");
        let file = dir.join("grants.json");
        let mut running = GrantStore::open(file.clone()).unwrap();
        let id = running.add("a.b", "1.0.0", "h", "fs.write", r"C:\ws").unwrap();
        let mut cli = GrantStore::open(file).unwrap();
        let removed = cli.revoke(|g| g.id == id).unwrap();
        assert_eq!(removed.len(), 1);
        running.refresh().unwrap();
        assert!(running.find("a.b", "h", "fs.write", r"C:\ws").is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn damaged_store_is_an_error_not_an_empty_store() {
        let dir = temp_dir("damaged");
        let file = dir.join("grants.json");
        std::fs::write(&file, b"{ not json").unwrap();
        assert!(GrantStore::open(file.clone()).is_err());
        std::fs::write(&file, br#"{"version": 2, "grants": []}"#).unwrap();
        assert!(GrantStore::open(file).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn audit_appends_json_lines_without_payloads() {
        let dir = temp_dir("audit");
        let mut audit = Audit::new(dir.join("state").join("audit.jsonl"), "r-1".into(), Some("a.b".into()));
        audit.record("denied", json!({"api": "FILE.READ", "reason": "path"}));
        audit.record("approval", json!({"choice": "remember"}));
        let text = std::fs::read_to_string(dir.join("state").join("audit.jsonl")).unwrap();
        let lines: Vec<Json> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["event"], "denied");
        assert_eq!(lines[0]["run_id"], "r-1");
        assert_eq!(lines[1]["choice"], "remember");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn state_directories_are_protected() {
        let dirs = StateDirs::under(Path::new(r"C:\Users\u\AppData\Local"), Path::new(r"C:\ProgramData"));
        assert_eq!(dirs.grants_file(), PathBuf::from(r"C:\Users\u\AppData\Local\Carat\state\grants.json"));
        assert_eq!(dirs.protected()[..2], [PathBuf::from(r"C:\Users\u\AppData\Local\Carat"), PathBuf::from(r"C:\ProgramData\Carat")]);
    }

    #[test]
    fn physical_location_of_the_state_directory_is_protected_without_a_namespace_prefix() {
        let dir = temp_dir("physical");
        let dirs = StateDirs::under(&dir, &dir.join("machine"));
        std::fs::create_dir_all(&dirs.state).unwrap();
        for p in dirs.protected() {
            let text = p.display().to_string();
            assert!(!text.starts_with(r"\\"), "protected paths are plain drive paths: {text}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
