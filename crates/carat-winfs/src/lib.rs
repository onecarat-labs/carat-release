//! File-system layer behind the Carat `FILE.*` / `DIR.*` APIs.
//!
//! Two stages protect every operation:
//!
//! 1. [`FsScope::resolve`] is purely lexical (no file-system access) and maps a
//!    user path onto the approved workspace / extra paths, refusing every form
//!    that Windows could reinterpret (UNC, device paths, streams, reserved
//!    names, trailing dot/space, `..` escapes, protected Runtime directories).
//! 2. Every operation opens the real object without following a final reparse
//!    point and validates it *by handle* (reparse attribute, final path name,
//!    hard-link count, protected directories) before using that same handle.
//!
//! Capability checks and approvals belong to the caller (the Runtime gate),
//! between `resolve` and the operation.
//!
//! This is a path-boundary guard for a cooperative Runtime, not an OS sandbox.

#![cfg(windows)]

mod enc;
mod ops;
mod path;
mod recycle;
mod sys;

use std::path::PathBuf;

pub use carat_winbase::{ApiError, ApiResult};
pub use enc::{decode, encode};
pub use ops::{
    append, copy_file, create_dir, delete_dir, delete_file, dir_exists, file_exists, list_dirs,
    list_files, move_file, read, stat, write,
};
pub use path::{canonical_dir, validate_extra_path};

/// An approved extra directory (`[files].extra_paths`) with its granted rights.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtraPath {
    /// Absolute directory (drive-letter form).
    pub path: PathBuf,
    pub read: bool,
    pub write: bool,
    pub delete: bool,
}

/// The file-system scope of one program run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FsScope {
    /// Absolute workspace root; `None` = standalone script (everything refused).
    pub workspace: Option<PathBuf>,
    /// Approved extra paths only.
    pub extra: Vec<ExtraPath>,
    /// Runtime state/policy directories: always refused, even inside the
    /// workspace or an extra path.
    pub protected: Vec<PathBuf>,
}

/// Which approved root a resolved path belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootRef {
    Workspace,
    /// Index into [`FsScope::extra`].
    Extra(usize),
}

/// Result of the lexical stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// Lexically normalised absolute path (drive-letter form).
    pub absolute: PathBuf,
    /// Workspace-relative with `/` (`.` for the root itself), or absolute with
    /// `\` for extra paths.
    pub display: String,
    pub root: RootRef,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf8Sig,
    Cp932,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadNewline {
    Normalize,
    Keep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteNewline {
    Lf,
    Crlf,
    Keep,
}

/// `FILE.STAT` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stat {
    pub path: String,
    pub is_file: bool,
    pub is_dir: bool,
    /// Bytes; 0 for directories.
    pub size: u64,
    /// `YYYY-MM-DDTHH:MM:SSZ`
    pub modified_utc: String,
    pub created_utc: String,
    pub readonly: bool,
}
