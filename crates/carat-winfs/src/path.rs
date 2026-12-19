//! Lexical path stage. Nothing in `resolve` touches the file system.

use std::path::{Path, PathBuf};

use carat_winbase::{ApiError, ApiResult};

use crate::sys;
use crate::{FsScope, Resolved, RootRef};

pub(crate) fn forbidden(reason: &str) -> ApiError {
    ApiError::permission("E_PATH_FORBIDDEN", format!("path is not allowed: {reason}"))
}

/// Case-insensitive comparison key (never used for display).
pub(crate) fn fold(s: &str) -> String {
    s.chars().flat_map(char::to_lowercase).collect()
}

/// A drive-letter absolute path split into components.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Lex {
    pub drive: char,
    pub comps: Vec<String>,
}

impl Lex {
    /// Parses an already-absolute `X:\a\b` path (either separator, `.`/`..`
    /// resolved). `None` for anything else.
    pub(crate) fn parse_abs(s: &str) -> Option<Lex> {
        let (lex, floor) = split_user(s, None).ok()?;
        debug_assert_eq!(floor, 0);
        Some(lex)
    }

    pub(crate) fn from_path(p: &Path) -> Option<Lex> {
        Lex::parse_abs(p.to_str()?)
    }

    pub(crate) fn abs(&self) -> String {
        format!("{}:\\{}", self.drive, self.comps.join("\\"))
    }

    /// Component-wise, case-insensitive "equal to or inside `root`".
    pub(crate) fn is_under(&self, root: &Lex) -> bool {
        self.drive.eq_ignore_ascii_case(&root.drive)
            && self.comps.len() >= root.comps.len()
            && self
                .comps
                .iter()
                .zip(&root.comps)
                .all(|(a, b)| fold(a) == fold(b))
    }

    pub(crate) fn same(&self, other: &Lex) -> bool {
        self.comps.len() == other.comps.len() && self.is_under(other)
    }
}

const RESERVED: &[&str] = &["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];

fn is_reserved(component: &str) -> bool {
    // Windows looks at the part before the first dot, ignoring trailing spaces.
    let base = component.split('.').next().unwrap_or("");
    let base = base.trim_end_matches(' ');
    let up: String = base.chars().map(|c| c.to_ascii_uppercase()).collect();
    if RESERVED.contains(&up.as_str()) {
        return true;
    }
    let mut chars = up.chars();
    let prefix: String = chars.by_ref().take(3).collect();
    if prefix == "COM" || prefix == "LPT" {
        let rest: Vec<char> = chars.collect();
        if rest.len() == 1 {
            let d = rest[0];
            return d.is_ascii_digit() || matches!(d, '\u{00B9}' | '\u{00B2}' | '\u{00B3}');
        }
    }
    false
}

fn check_component(c: &str) -> ApiResult<()> {
    if c.ends_with('.') || c.ends_with(' ') {
        return Err(forbidden("a path component ends with a dot or a space"));
    }
    if is_reserved(c) {
        return Err(forbidden("reserved device name"));
    }
    Ok(())
}

/// Shared lexical parser. With `base = Some(root)` a relative path is resolved
/// against `root` and `..` may not climb above it; an absolute path starts at
/// its drive root. Returns the normalised path and the `..` floor that applied.
fn split_user(user: &str, base: Option<&Lex>) -> ApiResult<(Lex, usize)> {
    if user.is_empty() {
        return Err(forbidden("empty path"));
    }
    if user.chars().any(|c| c.is_control()) {
        return Err(forbidden("control character in path"));
    }
    if user
        .chars()
        .any(|c| matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
    {
        // Also covers `\\?\` and `\??\` forms.
        return Err(forbidden("character not allowed in a path"));
    }
    let s = user.replace('/', "\\");
    if s.starts_with('\\') {
        return Err(forbidden(
            "UNC, device and drive-less rooted paths are not allowed",
        ));
    }
    let chars: Vec<char> = s.chars().collect();
    let has_drive = chars.len() >= 2 && chars[1] == ':' && chars[0].is_ascii_alphabetic();
    let (drive, rest): (Option<char>, String) = if has_drive {
        if chars.len() < 3 || chars[2] != '\\' {
            return Err(forbidden("drive-relative path"));
        }
        (
            Some(chars[0].to_ascii_uppercase()),
            chars[3..].iter().collect(),
        )
    } else {
        (None, s.clone())
    };
    if rest.contains(':') {
        return Err(forbidden("':' is only allowed as the drive separator"));
    }
    let (mut lex, floor) = match (drive, base) {
        (Some(d), _) => (
            Lex {
                drive: d,
                comps: Vec::new(),
            },
            0,
        ),
        (None, Some(b)) => (b.clone(), b.comps.len()),
        (None, None) => return Err(forbidden("an absolute path is required")),
    };
    for c in rest.split('\\') {
        match c {
            "" | "." => {}
            ".." => {
                if lex.comps.len() <= floor {
                    return Err(forbidden("'..' leaves the approved root"));
                }
                lex.comps.pop();
            }
            other => {
                check_component(other)?;
                lex.comps.push(other.to_string());
            }
        }
    }
    Ok((lex, floor))
}

fn display_for(target: &Lex, root: &Lex, root_ref: RootRef) -> String {
    match root_ref {
        RootRef::Workspace => {
            let rel = &target.comps[root.comps.len()..];
            if rel.is_empty() {
                ".".to_string()
            } else {
                rel.join("/")
            }
        }
        RootRef::Extra(_) => target.abs(),
    }
}

impl FsScope {
    pub(crate) fn workspace_lex(&self) -> ApiResult<Lex> {
        let ws = self.workspace.as_ref().ok_or_else(|| {
            ApiError::permission(
                "E_NO_WORKSPACE",
                "this program has no approved workspace; FILE and DIR are unavailable",
            )
        })?;
        Lex::from_path(ws)
            .ok_or_else(|| forbidden("the workspace root is not a valid absolute path"))
    }

    pub(crate) fn protected_lex(&self) -> Vec<Lex> {
        // A protected entry that cannot be parsed cannot be matched by any
        // resolvable path either (both go through the same parser).
        self.protected
            .iter()
            .filter_map(|p| Lex::from_path(p))
            .collect()
    }

    pub(crate) fn is_protected(&self, target: &Lex) -> bool {
        self.protected_lex().iter().any(|p| target.is_under(p))
    }

    /// True when some protected directory lies inside `target`.
    pub(crate) fn contains_protected(&self, target: &Lex) -> bool {
        self.protected_lex().iter().any(|p| p.is_under(target))
    }

    /// The approved root (and its reference) that contains `target`.
    pub(crate) fn root_of(&self, target: &Lex) -> ApiResult<(Lex, RootRef)> {
        let ws = self.workspace_lex()?;
        if target.is_under(&ws) {
            return Ok((ws, RootRef::Workspace));
        }
        let mut best: Option<(Lex, usize)> = None;
        for (i, e) in self.extra.iter().enumerate() {
            if let Some(root) = Lex::from_path(&e.path)
                && target.is_under(&root)
                && best
                    .as_ref()
                    .is_none_or(|(b, _)| root.comps.len() > b.comps.len())
            {
                best = Some((root, i));
            }
        }
        match best {
            Some((root, i)) => Ok((root, RootRef::Extra(i))),
            None => Err(forbidden("outside the approved workspace and extra paths")),
        }
    }

    pub(crate) fn is_scope_root(&self, target: &Lex) -> bool {
        self.workspace_lex().is_ok_and(|w| w.same(target))
            || self
                .extra
                .iter()
                .filter_map(|e| Lex::from_path(&e.path))
                .any(|r| r.same(target))
    }

    /// Purely lexical. No file-system access at all, so nothing is disclosed.
    pub fn resolve(&self, user_path: &str) -> ApiResult<Resolved> {
        let ws = self.workspace_lex()?;
        let (target, _) = split_user(user_path, Some(&ws))?;
        if self.is_protected(&target) {
            return Err(forbidden("Runtime-protected location"));
        }
        let (root, root_ref) = self.root_of(&target)?;
        Ok(Resolved {
            absolute: PathBuf::from(target.abs()),
            display: display_for(&target, &root, root_ref),
            root: root_ref,
        })
    }

    /// Defensive re-check of a `Resolved` handed back by the caller.
    pub(crate) fn recheck(&self, p: &Resolved) -> ApiResult<Lex> {
        let lex = Lex::from_path(&p.absolute).ok_or_else(|| forbidden("not a resolved path"))?;
        if self.is_protected(&lex) {
            return Err(forbidden("Runtime-protected location"));
        }
        self.root_of(&lex)?;
        Ok(lex)
    }
}

fn env_lex(name: &str) -> Option<Lex> {
    std::env::var(name).ok().and_then(|v| Lex::parse_abs(&v))
}

/// For `[files].extra_paths` at manifest load: refuses drive roots, the user
/// profile root (and its ancestors), Windows / Program Files / ProgramData
/// locations, UNC and device forms, and anything under `protected`.
/// Lexical only; returns the normalised absolute path.
pub fn validate_extra_path(path: &str, protected: &[PathBuf]) -> ApiResult<PathBuf> {
    let (lex, _) = split_user(path, None)?;
    if lex.comps.is_empty() {
        return Err(forbidden("a drive root cannot be an extra path"));
    }
    for name in ["USERPROFILE", "PUBLIC"] {
        if let Some(profile) = env_lex(name)
            && profile.is_under(&lex)
        {
            return Err(forbidden("the user profile root cannot be an extra path"));
        }
    }
    let first = fold(&lex.comps[0]);
    if matches!(
        first.as_str(),
        "windows"
            | "program files"
            | "program files (x86)"
            | "programdata"
            | "$recycle.bin"
            | "system volume information"
    ) {
        return Err(forbidden("system location cannot be an extra path"));
    }
    for name in [
        "SystemRoot",
        "windir",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "ProgramData",
    ] {
        if let Some(sys_dir) = env_lex(name)
            && (lex.is_under(&sys_dir) || sys_dir.is_under(&lex))
        {
            return Err(forbidden("system location cannot be an extra path"));
        }
    }
    for p in protected {
        if let Some(prot) = Lex::from_path(p)
            && lex.is_under(&prot)
        {
            return Err(forbidden("Runtime-protected location"));
        }
    }
    Ok(PathBuf::from(lex.abs()))
}

/// Canonical (final, long-name) form of an existing directory. Refuses a
/// reparse point in any component and network locations. Used to pin the
/// workspace root at approval time.
pub fn canonical_dir(path: &Path) -> ApiResult<PathBuf> {
    let lex = path
        .to_str()
        .and_then(Lex::parse_abs)
        .ok_or_else(|| forbidden("an absolute drive-letter path is required"))?;
    // Every component, from the drive root down, must be a plain directory.
    let mut cur = Lex {
        drive: lex.drive,
        comps: Vec::new(),
    };
    let mut last = None;
    for i in 0..=lex.comps.len() {
        if i > 0 {
            cur.comps.push(lex.comps[i - 1].clone());
        }
        let abs = cur.abs();
        let h = sys::raw_open(
            &abs,
            sys::FILE_READ_ATTRIBUTES,
            sys::SHARE_ALL,
            sys::OPEN_EXISTING,
            0,
        )
        .map_err(|code| {
            if sys::is_not_found(code) {
                ApiError::not_found("directory does not exist")
            } else {
                ApiError::file(
                    "E_IO",
                    format!("cannot open directory (Win32 error {code})"),
                )
            }
        })?;
        let info = sys::handle_info(&h).map_err(|code| {
            ApiError::file(
                "E_IO",
                format!("cannot query directory (Win32 error {code})"),
            )
        })?;
        if info.is_reparse() {
            return Err(forbidden("reparse point in the directory path"));
        }
        if !info.is_dir() {
            return Err(ApiError::not_found("not a directory"));
        }
        last = Some(h);
    }
    let h = last.ok_or_else(|| forbidden("an absolute drive-letter path is required"))?;
    let fin = sys::final_path(&h)
        .map_err(|code| {
            ApiError::file(
                "E_IO",
                format!("cannot query final path (Win32 error {code})"),
            )
        })?
        .ok_or_else(|| forbidden("network location"))?;
    let fin_lex = Lex::parse_abs(&fin).ok_or_else(|| forbidden("unsupported final path form"))?;
    Ok(PathBuf::from(fin_lex.abs()))
}
