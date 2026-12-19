//! Entry-name rules shared by the ZIP and the directory form of a package.

use std::collections::{BTreeMap, BTreeSet};

use crate::{Limits, PkgError, PkgResult};

const DEVICE_NAMES: &[&str] = &["con", "prn", "aux", "nul", "conin$", "conout$", "clock$"];

fn is_device_name(component: &str) -> bool {
    // Windows resolves `NUL.txt`, `COM1.anything` and `con ` to the device.
    let stem = component.split('.').next().unwrap_or("").trim_end_matches(' ').to_lowercase();
    if DEVICE_NAMES.contains(&stem.as_str()) {
        return true;
    }
    let mut chars = stem.chars();
    let (prefix, rest): (String, Vec<char>) = (chars.by_ref().take(3).collect(), chars.collect());
    (prefix == "com" || prefix == "lpt") && rest.len() == 1 && (rest[0].is_ascii_digit() || matches!(rest[0], '\u{b9}' | '\u{b2}' | '\u{b3}'))
}

fn looks_like_short_name(component: &str) -> bool {
    // `PROGRA~1`: could alias another entry's automatically generated 8.3 name.
    let bytes = component.as_bytes();
    bytes.windows(2).any(|w| w[0] == b'~' && w[1].is_ascii_digit())
}

fn forbidden_char(c: char) -> bool {
    c.is_control()
        || matches!(c, '<' | '>' | '"' | '|' | '?' | '*' | ':' | '\\')
        // zero-width and bidirectional controls: the displayed name could differ from the real one
        || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

/// Check one entry name (`/`-separated, no trailing `/`). Returns its components.
pub fn check_entry_name<'a>(name: &'a str, limits: &Limits) -> PkgResult<Vec<&'a str>> {
    let bad = |code: &'static str, why: &str| PkgError::new(code, format!("entry name {name:?} is refused: {why}"));
    if name.is_empty() {
        return Err(bad("E_PKG_NAME", "empty name"));
    }
    if name.contains('\\') {
        return Err(bad("E_PKG_PATH", "backslash in an entry name"));
    }
    if name.starts_with('/') {
        return Err(bad("E_PKG_PATH", "absolute path"));
    }
    let mut chars = name.chars();
    if let (Some(first), Some(':')) = (chars.next(), chars.next()) {
        if first.is_ascii_alphabetic() {
            return Err(bad("E_PKG_PATH", "drive-qualified path"));
        }
    }
    if name.contains(':') {
        return Err(bad("E_PKG_ADS", "`:` names an NTFS alternate data stream"));
    }
    if name.chars().count() > limits.max_path_chars {
        return Err(bad("E_PKG_NAME", "path too long"));
    }
    let components: Vec<&str> = name.split('/').collect();
    if components.len() > limits.max_depth {
        return Err(bad("E_PKG_NAME", "path too deep"));
    }
    for c in &components {
        if c.is_empty() {
            return Err(bad("E_PKG_PATH", "empty path component"));
        }
        if *c == ".." {
            return Err(bad("E_PKG_PATH", "`..` component"));
        }
        if *c == "." {
            return Err(bad("E_PKG_PATH", "`.` component"));
        }
        if c.chars().any(forbidden_char) {
            return Err(bad("E_PKG_NAME", "forbidden character"));
        }
        if c.ends_with('.') || c.ends_with(' ') || c.starts_with(' ') {
            return Err(bad("E_PKG_NAME", "component starts with a space or ends with a dot or space"));
        }
        if is_device_name(c) {
            return Err(bad("E_PKG_RESERVED_NAME", "Windows device name"));
        }
        if looks_like_short_name(c) {
            return Err(bad("E_PKG_NAME", "looks like an 8.3 short name"));
        }
        if c.encode_utf16().count() > 255 {
            return Err(bad("E_PKG_NAME", "component too long"));
        }
    }
    Ok(components)
}

/// `names`: (path, is_directory). Refuses two entries whose names are equal when
/// case is ignored, and a file that another entry uses as a directory.
pub fn check_collisions(names: &[(String, bool)]) -> PkgResult<()> {
    let fold = |s: &str| s.to_lowercase();
    let mut seen: BTreeMap<String, (&str, bool)> = BTreeMap::new();
    let mut implied_dirs: BTreeSet<String> = BTreeSet::new();
    for (name, is_dir) in names {
        let key = fold(name);
        if let Some((other, other_dir)) = seen.get(&key) {
            // The same directory may be listed again with identical spelling.
            if !(*is_dir && *other_dir && *other == name.as_str()) {
                let code = if *other == name.as_str() { "E_PKG_DUPLICATE" } else { "E_PKG_CASE_COLLISION" };
                return Err(PkgError::new(code, format!("entries {other:?} and {name:?} would be the same file on Windows")));
            }
        }
        seen.insert(key, (name.as_str(), *is_dir));
        let mut end = 0;
        while let Some(i) = name[end..].find('/') {
            end += i;
            implied_dirs.insert(name[..end].to_string());
            end += 1;
        }
    }
    // Parent directories must be spelled the same way everywhere and must not be files.
    let mut dir_spelling: BTreeMap<String, &String> = BTreeMap::new();
    for dir in &implied_dirs {
        let key = fold(dir);
        if let Some(other) = dir_spelling.get(&key) {
            if *other != dir {
                return Err(PkgError::new("E_PKG_CASE_COLLISION", format!("directories {other:?} and {dir:?} differ only by case")));
            }
        }
        dir_spelling.insert(key.clone(), dir);
        if let Some((other, is_dir)) = seen.get(&key) {
            if !is_dir {
                return Err(PkgError::new("E_PKG_DUPLICATE", format!("{other:?} is a file but is also used as a directory")));
            }
            if *other != dir.as_str() {
                return Err(PkgError::new("E_PKG_CASE_COLLISION", format!("directories {other:?} and {dir:?} differ only by case")));
            }
        }
    }
    Ok(())
}
