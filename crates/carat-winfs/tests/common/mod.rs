//! Shared fixtures for the integration tests (real NTFS, no mocks).
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use carat_winfs::{ApiError, ApiResult, ExtraPath, FsScope, Resolved};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// A fresh fixture tree under the (canonicalised) temp directory:
/// `ws` (workspace), `extra` (approved extra path), `outside` (not approved),
/// `ws2` (prefix trap), `ws\.carat\state` and `rt-state` (protected).
pub struct Fx {
    pub base: PathBuf,
    pub ws: PathBuf,
    pub extra: PathBuf,
    pub outside: PathBuf,
    pub state: PathBuf,
    pub scope: FsScope,
}

impl Fx {
    pub fn new(tag: &str) -> Fx {
        let temp = carat_winfs::canonical_dir(&std::env::temp_dir()).expect("canonical temp dir");
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let base = temp.join(format!(
            "carat-winfs-{tag}-{}-{}-{nanos:x}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let ws = base.join("ws");
        let extra = base.join("extra");
        let outside = base.join("outside");
        let state = ws.join(".carat").join("state");
        for d in [
            &ws,
            &extra,
            &outside,
            &state,
            &base.join("ws2"),
            &base.join("rt-state"),
        ] {
            std::fs::create_dir_all(d).expect("fixture dir");
        }
        std::fs::write(state.join("approvals.db"), "STATE-SECRET").expect("state file");
        std::fs::write(outside.join("secret.txt"), "SECRET").expect("outside file");
        let scope = FsScope {
            workspace: Some(ws.clone()),
            extra: vec![ExtraPath {
                path: extra.clone(),
                read: true,
                write: true,
                delete: true,
            }],
            protected: vec![state.clone(), base.join("rt-state")],
        };
        Fx {
            base,
            ws,
            extra,
            outside,
            state,
            scope,
        }
    }

    pub fn r(&self, p: &str) -> Resolved {
        self.scope
            .resolve(p)
            .unwrap_or_else(|e| panic!("resolve({p:?}) failed: {e}"))
    }

    pub fn put(&self, rel: &str, content: &str) {
        let p = self.ws.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).expect("fixture parent");
        }
        std::fs::write(p, content).expect("fixture file");
    }

    pub fn get(&self, rel: &str) -> String {
        std::fs::read_to_string(self.ws.join(rel)).expect("fixture read")
    }

    /// Names of leftover temp files anywhere under the fixture.
    pub fn leftovers(&self) -> Vec<PathBuf> {
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            let Ok(rd) = std::fs::read_dir(dir) else {
                return;
            };
            for e in rd.flatten() {
                let Ok(ft) = e.file_type() else { continue };
                if e.file_name().to_string_lossy().starts_with(".~carat-") {
                    out.push(e.path());
                }
                if ft.is_dir() && !ft.is_symlink() {
                    walk(&e.path(), out);
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.base, &mut out);
        out
    }
}

impl Drop for Fx {
    fn drop(&mut self) {
        // Links are removed as links by std (never followed).
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

/// `mklink /J link target` (test code only; the product never spawns processes).
pub fn junction(link: &Path, target: &Path) {
    let out = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .expect("spawn cmd");
    assert!(
        out.status.success(),
        "mklink /J failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

pub fn assert_forbidden<T: std::fmt::Debug>(r: ApiResult<T>, what: &str) -> ApiError {
    match r {
        Err(e) if e.kind == "PermissionError" && e.code == "E_PATH_FORBIDDEN" => e,
        other => panic!("{what}: expected PermissionError/E_PATH_FORBIDDEN, got {other:?}"),
    }
}

pub fn assert_err<T: std::fmt::Debug>(
    r: ApiResult<T>,
    kind: &str,
    code: &str,
    what: &str,
) -> ApiError {
    match r {
        Err(e) if e.kind == kind && e.code == code => e,
        other => panic!("{what}: expected {kind}/{code}, got {other:?}"),
    }
}
