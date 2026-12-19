//! Thin, checked wrappers over the Win32 handle APIs plus the by-handle
//! validation every operation goes through.

use std::mem::{offset_of, size_of};

use carat_winbase::{ApiError, ApiResult};
use windows::Win32::Foundation::{CloseHandle, GetLastError, HANDLE};
use windows::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateDirectoryW, CreateFileW, FILE_CREATION_DISPOSITION,
    FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX, FILE_DISPOSITION_INFO_EX_FLAGS,
    FILE_FLAGS_AND_ATTRIBUTES, FILE_ID_BOTH_DIR_INFO, FILE_RENAME_INFO, FILE_SHARE_MODE,
    FileDispositionInfo, FileDispositionInfoEx, FileIdBothDirectoryInfo,
    FileIdBothDirectoryRestartInfo, FileRenameInfo, FileRenameInfoEx, FlushFileBuffers,
    GETFINALPATHNAMEBYHANDLE_FLAGS, GetFileInformationByHandle, GetFileInformationByHandleEx,
    GetFinalPathNameByHandleW, ReadFile, SetFileInformationByHandle, WriteFile,
};
use windows::core::PCWSTR;

use crate::FsScope;
use crate::path::{Lex, fold, forbidden};

// Access rights.
pub(crate) const GENERIC_READ: u32 = 0x8000_0000;
pub(crate) const GENERIC_WRITE: u32 = 0x4000_0000;
pub(crate) const DELETE: u32 = 0x0001_0000;
pub(crate) const FILE_READ_ATTRIBUTES: u32 = 0x80;
pub(crate) const FILE_LIST_DIRECTORY: u32 = 0x1;
pub(crate) const FILE_APPEND_DATA: u32 = 0x4;
// Share modes.
pub(crate) const SHARE_NONE: u32 = 0;
pub(crate) const SHARE_READ: u32 = 1;
pub(crate) const SHARE_WRITE: u32 = 2;
pub(crate) const SHARE_DELETE: u32 = 4;
pub(crate) const SHARE_ALL: u32 = SHARE_READ | SHARE_WRITE | SHARE_DELETE;
/// Read+write sharing but no delete sharing: while such a handle (opened with a
/// data access right) is held, the object cannot be renamed or deleted.
pub(crate) const SHARE_PIN: u32 = SHARE_READ | SHARE_WRITE;
// Creation dispositions.
pub(crate) const CREATE_NEW: u32 = 1;
pub(crate) const OPEN_EXISTING: u32 = 3;
// Attributes / flags.
pub(crate) const ATTR_READONLY: u32 = 0x1;
pub(crate) const ATTR_DIRECTORY: u32 = 0x10;
pub(crate) const ATTR_NORMAL: u32 = 0x80;
pub(crate) const ATTR_REPARSE_POINT: u32 = 0x400;
const FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
// Win32 error codes used for classification.
pub(crate) const ERROR_INVALID_FUNCTION: u32 = 1;
pub(crate) const ERROR_FILE_NOT_FOUND: u32 = 2;
pub(crate) const ERROR_PATH_NOT_FOUND: u32 = 3;
pub(crate) const ERROR_NOT_SAME_DEVICE: u32 = 17;
const ERROR_NO_MORE_FILES: u32 = 18;
pub(crate) const ERROR_NOT_SUPPORTED: u32 = 50;
pub(crate) const ERROR_FILE_EXISTS: u32 = 80;
pub(crate) const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INVALID_NAME: u32 = 123;
pub(crate) const ERROR_DIR_NOT_EMPTY: u32 = 145;
const ERROR_BAD_PATHNAME: u32 = 161;
pub(crate) const ERROR_ALREADY_EXISTS: u32 = 183;
const ERROR_DIRECTORY: u32 = 267;

pub(crate) fn is_not_found(code: u32) -> bool {
    matches!(
        code,
        ERROR_FILE_NOT_FOUND
            | ERROR_PATH_NOT_FOUND
            | ERROR_INVALID_NAME
            | ERROR_BAD_PATHNAME
            | ERROR_DIRECTORY
    )
}

pub(crate) fn is_exists(code: u32) -> bool {
    matches!(code, ERROR_FILE_EXISTS | ERROR_ALREADY_EXISTS)
}

fn is_unsupported(code: u32) -> bool {
    matches!(
        code,
        ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED | ERROR_INVALID_PARAMETER
    )
}

pub(crate) fn code_of(e: &windows::core::Error) -> u32 {
    let hr = e.code().0 as u32;
    if hr >> 16 == 0x8007 { hr & 0xFFFF } else { hr }
}

fn last_error() -> u32 {
    // SAFETY: reads the calling thread's last-error value; no preconditions.
    unsafe { GetLastError().0 }
}

pub(crate) fn io_err(what: &str, display: &str, code: u32) -> ApiError {
    ApiError::file(
        "E_IO",
        format!("{what} failed for '{display}' (Win32 error {code})"),
    )
}

/// Owned kernel handle, closed on drop.
pub(crate) struct Handle(HANDLE);

impl Handle {
    pub(crate) fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by this value and closed exactly once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// `\\?\X:\...` NUL-terminated: no Win32 re-interpretation of the name.
pub(crate) fn verbatim(abs: &str) -> Vec<u16> {
    r"\\?\"
        .encode_utf16()
        .chain(abs.encode_utf16())
        .chain(std::iter::once(0))
        .collect()
}

pub(crate) fn join(parent: &str, name: &str) -> String {
    if parent.ends_with('\\') {
        format!("{parent}{name}")
    } else {
        format!("{parent}\\{name}")
    }
}

/// Parent of a normalised absolute path; `None` for a drive root.
pub(crate) fn parent_of(abs: &str) -> Option<&str> {
    let idx = abs.rfind('\\')?;
    if idx + 1 == abs.len() {
        return None; // "X:\"
    }
    if idx == 2 {
        Some(&abs[..3])
    } else {
        Some(&abs[..idx])
    }
}

/// Opens without following a final reparse point; directories can be opened.
pub(crate) fn raw_open(
    abs: &str,
    access: u32,
    share: u32,
    disposition: u32,
    attrs: u32,
) -> Result<Handle, u32> {
    let wide = verbatim(abs);
    // SAFETY: `wide` is NUL-terminated and outlives the call.
    let r = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            access,
            FILE_SHARE_MODE(share),
            None,
            FILE_CREATION_DISPOSITION(disposition),
            FILE_FLAGS_AND_ATTRIBUTES(FLAG_OPEN_REPARSE_POINT | FLAG_BACKUP_SEMANTICS | attrs),
            None,
        )
    };
    r.map(Handle).map_err(|e| code_of(&e))
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Info {
    pub attrs: u32,
    pub size: u64,
    pub links: u32,
    /// FILETIME ticks (100 ns since 1601-01-01 UTC).
    pub created: u64,
    pub modified: u64,
}

impl Info {
    pub(crate) fn is_dir(&self) -> bool {
        self.attrs & ATTR_DIRECTORY != 0
    }
    pub(crate) fn is_reparse(&self) -> bool {
        self.attrs & ATTR_REPARSE_POINT != 0
    }
}

pub(crate) fn handle_info(h: &Handle) -> Result<Info, u32> {
    let mut bi = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: valid handle and a correctly sized out structure.
    unsafe { GetFileInformationByHandle(h.raw(), &mut bi) }.map_err(|e| code_of(&e))?;
    let ft = |t: windows::Win32::Foundation::FILETIME| {
        ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64
    };
    Ok(Info {
        attrs: bi.dwFileAttributes,
        size: ((bi.nFileSizeHigh as u64) << 32) | bi.nFileSizeLow as u64,
        links: bi.nNumberOfLinks,
        created: ft(bi.ftCreationTime),
        modified: ft(bi.ftLastWriteTime),
    })
}

/// Final normalised DOS path of the object behind the handle, without the
/// `\\?\` prefix. `Ok(None)` when it is a network (UNC) object.
pub(crate) fn final_path(h: &Handle) -> Result<Option<String>, u32> {
    let mut buf = vec![0u16; 1024];
    loop {
        // SAFETY: the buffer slice carries its length.
        let n = unsafe {
            GetFinalPathNameByHandleW(h.raw(), &mut buf, GETFINALPATHNAMEBYHANDLE_FLAGS(0))
        } as usize;
        if n == 0 {
            return Err(last_error());
        }
        if n >= buf.len() {
            buf.resize(n + 1, 0);
            continue;
        }
        let s = String::from_utf16_lossy(&buf[..n]);
        let Some(rest) = s.strip_prefix(r"\\?\") else {
            return Ok(None);
        };
        if rest.len() >= 4 && rest[..4].eq_ignore_ascii_case(r"UNC\") {
            return Ok(None);
        }
        return Ok(Some(rest.to_string()));
    }
}

/// The by-handle validation: not a reparse point, final path identical to the
/// lexically expected path (catches links in any ancestor, 8.3 aliases and
/// drive indirections), no hard links for files, not under a protected dir.
pub(crate) fn validate(scope: &FsScope, h: &Handle, abs: &str, display: &str) -> ApiResult<Info> {
    validate_inner(scope, h, abs, display).map_err(|e| {
        e.unwrap_or_else(|| {
            ApiError::file(
                "E_IO",
                format!("'{display}' was replaced or deleted concurrently"),
            )
        })
    })
}

/// `Err(None)` = the object was unlinked (deleted, or atomically replaced by a
/// writer) after this handle was opened: the handle is stale, not forbidden.
fn validate_inner(
    scope: &FsScope,
    h: &Handle,
    abs: &str,
    display: &str,
) -> Result<Info, Option<ApiError>> {
    let info = handle_info(h).map_err(|c| Some(io_err("query", display, c)))?;
    if info.links == 0 {
        return Err(None);
    }
    if info.is_reparse() {
        return Err(Some(forbidden(
            "reparse point (junction, symbolic link, mount point or placeholder)",
        )));
    }
    let fin = match final_path(h) {
        Ok(Some(fin)) => fin,
        Ok(None) => return Err(Some(forbidden("network location"))),
        Err(code) => {
            let stale = handle_info(h).is_ok_and(|now| now.links == 0);
            return Err((!stale).then(|| io_err("query", display, code)));
        }
    };
    if fold(&fin) != fold(abs) {
        // An unlinked file reports a name in the volume's deleted-files area.
        if handle_info(h).is_ok_and(|now| now.links == 0) {
            return Err(None);
        }
        return Err(Some(forbidden(
            "the path does not name the object directly (link, short-name alias or drive indirection)",
        )));
    }
    if !info.is_dir() && info.links > 1 {
        return Err(Some(forbidden("hard-linked file (link count > 1)")));
    }
    match Lex::parse_abs(&fin) {
        Some(lex) if !scope.is_protected(&lex) => Ok(info),
        Some(_) => Err(Some(forbidden("Runtime-protected location"))),
        None => Err(Some(forbidden("unsupported final path form"))),
    }
}

/// When a name could not be opened, make sure the failure was not observed
/// through a link: the nearest existing ancestor must itself validate.
/// Otherwise "not found" vs "access denied" would disclose facts about the
/// link's target outside the scope.
pub(crate) fn check_ancestors(scope: &FsScope, abs: &str, display: &str) -> ApiResult<()> {
    let mut cur = parent_of(abs);
    while let Some(dir) = cur {
        if let Ok(h) = raw_open(dir, FILE_READ_ATTRIBUTES, SHARE_ALL, OPEN_EXISTING, 0) {
            return validate(scope, &h, dir, display).map(|_| ());
        }
        cur = parent_of(dir);
    }
    Ok(())
}

/// A validated open object.
pub(crate) struct Obj {
    pub h: Handle,
    pub info: Info,
}

/// Opens an existing object and validates it by handle. A handle that went
/// stale under a concurrent atomic replace is re-opened; every attempt is
/// validated in full.
pub(crate) fn open_checked(
    scope: &FsScope,
    abs: &str,
    display: &str,
    access: u32,
    share: u32,
) -> ApiResult<Obj> {
    for attempt in 0..16u64 {
        if attempt > 1 {
            std::thread::sleep(std::time::Duration::from_millis(attempt)); // let the writer finish
        }
        match raw_open(abs, access, share, OPEN_EXISTING, 0) {
            Ok(h) => match validate_inner(scope, &h, abs, display) {
                Ok(info) => return Ok(Obj { h, info }),
                Err(None) => continue,
                Err(Some(e)) => {
                    // Report the same error as for a missing name behind the
                    // same link, so the two cases cannot be told apart.
                    check_ancestors(scope, abs, display)?;
                    return Err(e);
                }
            },
            Err(code) => {
                check_ancestors(scope, abs, display)?;
                return if is_not_found(code) {
                    Err(ApiError::not_found(format!("'{display}' does not exist")))
                } else {
                    Err(io_err("open", display, code))
                };
            }
        }
    }
    Err(ApiError::file(
        "E_IO",
        format!("'{display}' kept being replaced concurrently"),
    ))
}

pub(crate) fn is_not_found_err(e: &ApiError) -> bool {
    e.kind == "FileNotFoundError"
}

pub(crate) fn create_directory(abs: &str) -> Result<(), u32> {
    let wide = verbatim(abs);
    // SAFETY: `wide` is NUL-terminated and outlives the call.
    unsafe { CreateDirectoryW(PCWSTR(wide.as_ptr()), None) }.map_err(|e| code_of(&e))
}

pub(crate) fn flush(h: &Handle) -> Result<(), u32> {
    // SAFETY: valid owned handle.
    unsafe { FlushFileBuffers(h.raw()) }.map_err(|e| code_of(&e))
}

pub(crate) fn write_all(h: &Handle, mut data: &[u8]) -> Result<(), u32> {
    while !data.is_empty() {
        let chunk = &data[..data.len().min(1 << 20)];
        let mut written = 0u32;
        // SAFETY: slice and out pointer are valid for the duration of the call.
        unsafe { WriteFile(h.raw(), Some(chunk), Some(&mut written), None) }
            .map_err(|e| code_of(&e))?;
        if written == 0 {
            return Err(ERROR_INVALID_FUNCTION);
        }
        data = &data[written as usize..];
    }
    Ok(())
}

/// Reads from the current position to EOF, refusing to return more than `cap` bytes.
pub(crate) fn read_to_end(h: &Handle, size_hint: u64, cap: u64) -> Result<Option<Vec<u8>>, u32> {
    let mut out = Vec::with_capacity(size_hint.min(cap).min(1 << 26) as usize);
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let mut got = 0u32;
        // SAFETY: slice and out pointer are valid for the duration of the call.
        unsafe { ReadFile(h.raw(), Some(&mut buf), Some(&mut got), None) }
            .map_err(|e| code_of(&e))?;
        if got == 0 {
            return Ok(Some(out));
        }
        if out.len() as u64 + got as u64 > cap {
            return Ok(None);
        }
        out.extend_from_slice(&buf[..got as usize]);
    }
}

/// Copies `src` (from its current position) to `dst`; returns the byte count.
pub(crate) fn copy_stream(src: &Handle, dst: &Handle) -> Result<u64, u32> {
    let mut buf = vec![0u8; 1 << 18];
    let mut total = 0u64;
    loop {
        let mut got = 0u32;
        // SAFETY: slice and out pointer are valid for the duration of the call.
        unsafe { ReadFile(src.raw(), Some(&mut buf), Some(&mut got), None) }
            .map_err(|e| code_of(&e))?;
        if got == 0 {
            return Ok(total);
        }
        write_all(dst, &buf[..got as usize])?;
        total += got as u64;
    }
}

/// Renames the object behind `h` (opened with DELETE access) to `dst_abs`.
/// With `replace`, an existing file is replaced atomically.
pub(crate) fn rename_handle(h: &Handle, dst_abs: &str, replace: bool) -> Result<(), u32> {
    let name: Vec<u16> = r"\\?\"
        .encode_utf16()
        .chain(dst_abs.encode_utf16())
        .collect();
    let name_off = offset_of!(FILE_RENAME_INFO, FileName);
    let bytes = (name_off + (name.len() + 1) * 2).max(size_of::<FILE_RENAME_INFO>());
    let mut buf = vec![0u64; bytes.div_ceil(8)];
    let base = buf.as_mut_ptr().cast::<u8>();
    let set = |flags: u32, class| {
        // SAFETY: `buf` is 8-byte aligned, zeroed and at least `bytes` long; the
        // header fields and the name are written inside that range.
        unsafe {
            let info = base.cast::<FILE_RENAME_INFO>();
            (*info).Anonymous.Flags = flags;
            (*info).RootDirectory = HANDLE(std::ptr::null_mut());
            (*info).FileNameLength = (name.len() * 2) as u32;
            std::ptr::copy_nonoverlapping(
                name.as_ptr(),
                base.add(name_off).cast::<u16>(),
                name.len(),
            );
            SetFileInformationByHandle(h.raw(), class, base.cast(), bytes as u32)
        }
        .map_err(|e| code_of(&e))
    };
    if !replace {
        return set(0, FileRenameInfo);
    }
    // FILE_RENAME_FLAG_REPLACE_IF_EXISTS | FILE_RENAME_FLAG_POSIX_SEMANTICS:
    // one atomic directory-entry swap, readers of the old file keep it.
    match set(0x1 | 0x2, FileRenameInfoEx) {
        Err(code) if is_unsupported(code) => set(1, FileRenameInfo),
        other => other,
    }
}

/// Marks the object behind `h` (opened with DELETE access) for deletion. A
/// reparse point opened by this crate is removed as a link, never followed.
pub(crate) fn dispose(h: &Handle) -> Result<(), u32> {
    // FILE_DISPOSITION_FLAG_DELETE | POSIX_SEMANTICS | IGNORE_READONLY_ATTRIBUTE
    let ex = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_INFO_EX_FLAGS(0x1 | 0x2 | 0x10),
    };
    // SAFETY: pointer and size describe `ex`, which lives across the call.
    let r = unsafe {
        SetFileInformationByHandle(
            h.raw(),
            FileDispositionInfoEx,
            (&raw const ex).cast(),
            size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
        )
    }
    .map_err(|e| code_of(&e));
    match r {
        Err(code) if is_unsupported(code) => {
            let legacy = FILE_DISPOSITION_INFO { DeleteFile: true };
            // SAFETY: pointer and size describe `legacy`, which lives across the call.
            unsafe {
                SetFileInformationByHandle(
                    h.raw(),
                    FileDispositionInfo,
                    (&raw const legacy).cast(),
                    size_of::<FILE_DISPOSITION_INFO>() as u32,
                )
            }
            .map_err(|e| code_of(&e))
        }
        other => other,
    }
}

pub(crate) struct Entry {
    pub name: String,
    pub attrs: u32,
}

/// Enumerates a directory through its (already validated) handle.
pub(crate) fn read_dir(h: &Handle) -> Result<Vec<Entry>, u32> {
    let mut out = Vec::new();
    let mut buf = vec![0u64; 8192];
    let buf_bytes = buf.len() * 8;
    let mut class = FileIdBothDirectoryRestartInfo;
    loop {
        // SAFETY: the buffer is valid for `buf_bytes` bytes and 8-byte aligned.
        let r = unsafe {
            GetFileInformationByHandleEx(h.raw(), class, buf.as_mut_ptr().cast(), buf_bytes as u32)
        };
        class = FileIdBothDirectoryInfo;
        if let Err(e) = r {
            let code = code_of(&e);
            return if code == ERROR_NO_MORE_FILES
                || (code == ERROR_FILE_NOT_FOUND && out.is_empty())
            {
                Ok(out)
            } else {
                Err(code)
            };
        }
        let base = buf.as_ptr().cast::<u8>();
        let name_off = offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
        let mut off = 0usize;
        loop {
            if off + name_off > buf_bytes {
                break;
            }
            // SAFETY: the kernel filled a chain of FILE_ID_BOTH_DIR_INFO records
            // inside the buffer; every read is bounds-checked against `buf_bytes`.
            let (next, attrs, name) = unsafe {
                let rec = base.add(off).cast::<FILE_ID_BOTH_DIR_INFO>();
                let next = std::ptr::read_unaligned(&raw const (*rec).NextEntryOffset) as usize;
                let attrs = std::ptr::read_unaligned(&raw const (*rec).FileAttributes);
                let len = std::ptr::read_unaligned(&raw const (*rec).FileNameLength) as usize;
                if off + name_off + len > buf_bytes {
                    break;
                }
                let units =
                    std::slice::from_raw_parts(base.add(off + name_off).cast::<u16>(), len / 2);
                (next, attrs, String::from_utf16_lossy(units))
            };
            if name != "." && name != ".." {
                out.push(Entry { name, attrs });
            }
            if next == 0 {
                break;
            }
            off += next;
        }
    }
}

/// `YYYY-MM-DDTHH:MM:SSZ` from FILETIME ticks.
pub(crate) fn iso_utc(filetime: u64) -> String {
    let secs = (filetime / 10_000_000) as i64 - 11_644_473_600;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil-from-days (proleptic Gregorian).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}
