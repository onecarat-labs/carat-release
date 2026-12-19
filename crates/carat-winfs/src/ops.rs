//! The FILE.* / DIR.* operations. Capabilities are checked by the caller;
//! everything here re-validates the real object by handle.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};

use carat_winbase::{ApiError, ApiResult};

use crate::enc;
use crate::path::{Lex, forbidden};
use crate::recycle;
use crate::sys::{self, Handle, Info, Obj};
use crate::{Encoding, FsScope, ReadNewline, Resolved, RootRef, Stat, WriteNewline};

const TEMP_PREFIX: &str = ".~carat-";
const TEMP_SUFFIX: &str = ".tmp";

fn abs_of(scope: &FsScope, p: &Resolved) -> ApiResult<(Lex, String)> {
    let lex = scope.recheck(p)?;
    let abs = lex.abs();
    Ok((lex, abs))
}

fn is_dir_err(display: &str, hint: &str) -> ApiError {
    ApiError::file("E_IO", format!("'{display}' is a directory{hint}"))
}

/// Existing target → its info; missing → `None`; forbidden → error.
fn probe(scope: &FsScope, abs: &str, display: &str) -> ApiResult<Option<Info>> {
    match sys::open_checked(
        scope,
        abs,
        display,
        sys::FILE_READ_ATTRIBUTES,
        sys::SHARE_ALL,
    ) {
        Ok(o) => Ok(Some(o.info)),
        Err(e) if sys::is_not_found_err(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Opens and validates the parent directory and pins it: the handle has a data
/// access right and no delete sharing, so neither it nor any ancestor can be
/// renamed, deleted or swapped for a link while it is held.
fn hold_parent<'a>(
    scope: &FsScope,
    lex: &Lex,
    abs: &'a str,
    display: &str,
) -> ApiResult<(Obj, &'a str)> {
    if scope.is_scope_root(lex) {
        return Err(is_dir_err(display, " (an approved root)"));
    }
    let parent = sys::parent_of(abs).ok_or_else(|| is_dir_err(display, " (a volume root)"))?;
    let missing = || {
        ApiError::not_found(format!(
            "the parent directory of '{display}' does not exist"
        ))
    };
    let obj = sys::open_checked(
        scope,
        parent,
        display,
        sys::FILE_LIST_DIRECTORY | sys::FILE_READ_ATTRIBUTES,
        sys::SHARE_PIN,
    )
    .map_err(|e| {
        if sys::is_not_found_err(&e) {
            missing()
        } else {
            e
        }
    })?;
    if !obj.info.is_dir() {
        return Err(missing());
    }
    Ok((obj, parent))
}

/// A temp file in the destination directory; deleted on drop unless committed.
struct TempFile {
    h: Handle,
    committed: bool,
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if !self.committed {
            let _ = sys::dispose(&self.h);
        }
    }
}

fn random_token() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    // RandomState is seeded from OS randomness; mix in a counter and the pid.
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    hasher.write_u32(std::process::id());
    format!("{:016x}", hasher.finish())
}

fn create_temp(scope: &FsScope, parent_abs: &str, display: &str) -> ApiResult<TempFile> {
    for _ in 0..16 {
        let abs = sys::join(
            parent_abs,
            &format!("{TEMP_PREFIX}{}{TEMP_SUFFIX}", random_token()),
        );
        match sys::raw_open(
            &abs,
            sys::GENERIC_WRITE | sys::DELETE | sys::FILE_READ_ATTRIBUTES,
            // Readers may open the file the instant it is renamed into place.
            sys::SHARE_READ | sys::SHARE_DELETE,
            sys::CREATE_NEW,
            sys::ATTR_NORMAL,
        ) {
            Ok(h) => {
                let temp = TempFile {
                    h,
                    committed: false,
                };
                // The created object itself must be where we expect it.
                sys::validate(scope, &temp.h, &abs, display)?;
                return Ok(temp);
            }
            Err(code) if sys::is_exists(code) => continue,
            Err(code) => return Err(sys::io_err("create temporary file", display, code)),
        }
    }
    Err(ApiError::file(
        "E_IO",
        format!("could not create a temporary file for '{display}'"),
    ))
}

fn commit(mut temp: TempFile, dst_abs: &str, replace: bool, display: &str) -> ApiResult<()> {
    sys::flush(&temp.h).map_err(|c| sys::io_err("flush", display, c))?;
    match sys::rename_handle(&temp.h, dst_abs, replace) {
        Ok(()) => {
            temp.committed = true;
            Ok(())
        }
        Err(code) if sys::is_exists(code) && !replace => {
            Err(ApiError::exists(format!("'{display}' already exists")))
        }
        Err(
            code @ (sys::ERROR_NOT_SAME_DEVICE
            | sys::ERROR_NOT_SUPPORTED
            | sys::ERROR_INVALID_FUNCTION),
        ) => Err(ApiError::file(
            "E_ATOMIC_UNSUPPORTED",
            format!("atomic replace is not possible for '{display}' (Win32 error {code})"),
        )),
        Err(code) => Err(sys::io_err("replace", display, code)),
    }
}

/// Checks an existing destination before it is replaced.
fn check_destination(scope: &FsScope, abs: &str, display: &str, overwrite: bool) -> ApiResult<()> {
    if let Some(info) = probe(scope, abs, display)? {
        if !overwrite {
            return Err(ApiError::exists(format!("'{display}' already exists")));
        }
        if info.is_dir() {
            return Err(is_dir_err(display, ""));
        }
    }
    Ok(())
}

pub fn read(
    scope: &FsScope,
    p: &Resolved,
    enc: Encoding,
    nl: ReadNewline,
    max_bytes: u64,
) -> ApiResult<String> {
    let (_, abs) = abs_of(scope, p)?;
    let d = &p.display;
    let obj = sys::open_checked(scope, &abs, d, sys::GENERIC_READ, sys::SHARE_ALL)?;
    if obj.info.is_dir() {
        return Err(ApiError::not_found(format!(
            "'{d}' is a directory, not a file"
        )));
    }
    let too_large = || {
        ApiError::file(
            "E_FILE_TOO_LARGE",
            format!("'{d}' exceeds the read limit of {max_bytes} bytes"),
        )
    };
    if obj.info.size > max_bytes {
        return Err(too_large());
    }
    let bytes = sys::read_to_end(&obj.h, obj.info.size, max_bytes)
        .map_err(|c| sys::io_err("read", d, c))?
        .ok_or_else(too_large)?;
    Ok(enc::read_newlines(enc::decode(&bytes, enc)?, nl))
}

pub fn write(
    scope: &FsScope,
    p: &Resolved,
    content: &str,
    enc: Encoding,
    nl: WriteNewline,
    overwrite: bool,
) -> ApiResult<()> {
    let (lex, abs) = abs_of(scope, p)?;
    let d = &p.display;
    let bytes = enc::encode(&enc::write_newlines(content, nl), enc)?;
    let (_parent, parent_abs) = hold_parent(scope, &lex, &abs, d)?;
    check_destination(scope, &abs, d, overwrite)?;
    let temp = create_temp(scope, parent_abs, d)?;
    sys::write_all(&temp.h, &bytes).map_err(|c| sys::io_err("write", d, c))?;
    commit(temp, &abs, overwrite, d)
}

pub fn append(
    scope: &FsScope,
    p: &Resolved,
    content: &str,
    enc: Encoding,
    nl: WriteNewline,
) -> ApiResult<()> {
    let (lex, abs) = abs_of(scope, p)?;
    let d = &p.display;
    let body = enc::encode_body(&enc::write_newlines(content, nl), enc)?;
    let (_parent, _) = hold_parent(scope, &lex, &abs, d)?;
    for _ in 0..4 {
        match sys::raw_open(
            &abs,
            sys::FILE_APPEND_DATA | sys::FILE_READ_ATTRIBUTES,
            sys::SHARE_NONE,
            sys::OPEN_EXISTING,
            0,
        ) {
            Ok(h) => {
                let info = sys::validate(scope, &h, &abs, d)?;
                if info.is_dir() {
                    return Err(is_dir_err(d, ""));
                }
                sys::write_all(&h, &body).map_err(|c| sys::io_err("append", d, c))?;
                return sys::flush(&h).map_err(|c| sys::io_err("flush", d, c));
            }
            Err(code) if sys::is_not_found(code) => {}
            Err(code) => return Err(sys::io_err("open", d, code)),
        }
        match sys::raw_open(
            &abs,
            sys::FILE_APPEND_DATA | sys::DELETE | sys::FILE_READ_ATTRIBUTES,
            sys::SHARE_NONE,
            sys::CREATE_NEW,
            sys::ATTR_NORMAL,
        ) {
            Ok(h) => {
                if let Err(e) = sys::validate(scope, &h, &abs, d) {
                    let _ = sys::dispose(&h);
                    return Err(e);
                }
                if enc == Encoding::Utf8Sig {
                    sys::write_all(&h, &enc::UTF8_BOM).map_err(|c| sys::io_err("append", d, c))?;
                }
                sys::write_all(&h, &body).map_err(|c| sys::io_err("append", d, c))?;
                return sys::flush(&h).map_err(|c| sys::io_err("flush", d, c));
            }
            Err(code) if sys::is_exists(code) => continue, // created concurrently: open it
            Err(code) => return Err(sys::io_err("create", d, code)),
        }
    }
    Err(ApiError::file(
        "E_IO",
        format!("'{d}' kept appearing and disappearing"),
    ))
}

pub fn file_exists(scope: &FsScope, p: &Resolved) -> ApiResult<bool> {
    let (_, abs) = abs_of(scope, p)?;
    Ok(probe(scope, &abs, &p.display)?.is_some_and(|i| !i.is_dir()))
}

pub fn dir_exists(scope: &FsScope, p: &Resolved) -> ApiResult<bool> {
    let (_, abs) = abs_of(scope, p)?;
    Ok(probe(scope, &abs, &p.display)?.is_some_and(|i| i.is_dir()))
}

pub fn stat(scope: &FsScope, p: &Resolved) -> ApiResult<Stat> {
    let (_, abs) = abs_of(scope, p)?;
    let obj = sys::open_checked(
        scope,
        &abs,
        &p.display,
        sys::FILE_READ_ATTRIBUTES,
        sys::SHARE_ALL,
    )?;
    let dir = obj.info.is_dir();
    Ok(Stat {
        path: p.display.clone(),
        is_file: !dir,
        is_dir: dir,
        size: if dir { 0 } else { obj.info.size },
        modified_utc: sys::iso_utc(obj.info.modified),
        created_utc: sys::iso_utc(obj.info.created),
        readonly: obj.info.attrs & sys::ATTR_READONLY != 0,
    })
}

fn child_display(parent_display: &str, name: &str, root: RootRef) -> String {
    match root {
        RootRef::Workspace if parent_display == "." => name.to_string(),
        RootRef::Workspace => format!("{parent_display}/{name}"),
        RootRef::Extra(_) => sys::join(parent_display, name),
    }
}

fn open_dir_for_list(scope: &FsScope, abs: &str, display: &str) -> ApiResult<Obj> {
    let obj = sys::open_checked(
        scope,
        abs,
        display,
        sys::FILE_LIST_DIRECTORY | sys::FILE_READ_ATTRIBUTES,
        sys::SHARE_ALL,
    )?;
    if !obj.info.is_dir() {
        return Err(ApiError::not_found(format!(
            "'{display}' is not a directory"
        )));
    }
    Ok(obj)
}

fn sort_listing(mut v: Vec<String>) -> Vec<String> {
    v.sort_by_cached_key(|s| crate::path::fold(s));
    v
}

fn list_too_large(display: &str, limit: usize) -> ApiError {
    ApiError::file(
        "E_LIST_TOO_LARGE",
        format!("listing of '{display}' exceeds the limit of {limit} entries"),
    )
}

pub fn list_files(
    scope: &FsScope,
    p: &Resolved,
    pattern: &str,
    recursive: bool,
    limit: usize,
) -> ApiResult<Vec<String>> {
    if pattern.is_empty() || pattern.contains(['/', '\\']) {
        return Err(ApiError::value(
            "E_ARG_VALUE",
            "pattern must be a non-empty file-name glob without path separators",
        ));
    }
    let glob = Glob::new(pattern);
    let (lex, abs) = abs_of(scope, p)?;
    let mut out = Vec::new();
    // (lex, abs, display); an explicit stack keeps deep trees off the call stack.
    let mut pending = vec![(lex, abs, p.display.clone())];
    let mut first = true;
    while let Some((dir_lex, dir_abs, dir_display)) = pending.pop() {
        let dir = match open_dir_for_list(scope, &dir_abs, &dir_display) {
            Ok(o) => o,
            Err(e) if first => return Err(e),
            // A subdirectory that vanished or turned into something forbidden
            // since it was enumerated is simply not part of the listing.
            // The same goes for a subdirectory the user may not open (access denied):
            // it is omitted, it does not fail the whole listing.
            Err(_) => continue,
        };
        let entries = match sys::read_dir(&dir.h) {
            Ok(entries) => entries,
            Err(c) if first => return Err(sys::io_err("list", &dir_display, c)),
            Err(_) => continue,
        };
        first = false;
        for entry in entries {
            if entry.attrs & sys::ATTR_REPARSE_POINT != 0 {
                continue; // never listed, never followed
            }
            let mut child_lex = dir_lex.clone();
            child_lex.comps.push(entry.name.clone());
            if scope.is_protected(&child_lex) {
                continue;
            }
            let child_abs = sys::join(&dir_abs, &entry.name);
            let child_disp = child_display(&dir_display, &entry.name, p.root);
            if entry.attrs & sys::ATTR_DIRECTORY != 0 {
                if recursive {
                    pending.push((child_lex, child_abs, child_disp));
                }
                continue;
            }
            if is_temp_name(&entry.name) || !glob.matches(&entry.name) {
                continue;
            }
            // Link count and final path are only known by handle.
            match sys::open_checked(
                scope,
                &child_abs,
                &child_disp,
                sys::FILE_READ_ATTRIBUTES,
                sys::SHARE_ALL,
            ) {
                Ok(o) if !o.info.is_dir() => out.push(child_disp),
                _ => continue,
            }
            if out.len() > limit {
                return Err(list_too_large(&p.display, limit));
            }
        }
    }
    Ok(sort_listing(out))
}

pub fn list_dirs(scope: &FsScope, p: &Resolved, limit: usize) -> ApiResult<Vec<String>> {
    let (lex, abs) = abs_of(scope, p)?;
    let dir = open_dir_for_list(scope, &abs, &p.display)?;
    let entries = sys::read_dir(&dir.h).map_err(|c| sys::io_err("list", &p.display, c))?;
    let mut out = Vec::new();
    for entry in entries {
        if entry.attrs & sys::ATTR_REPARSE_POINT != 0 || entry.attrs & sys::ATTR_DIRECTORY == 0 {
            continue;
        }
        let mut child_lex = lex.clone();
        child_lex.comps.push(entry.name.clone());
        if scope.is_protected(&child_lex) {
            continue;
        }
        out.push(child_display(&p.display, &entry.name, p.root));
        if out.len() > limit {
            return Err(list_too_large(&p.display, limit));
        }
    }
    Ok(sort_listing(out))
}

fn is_temp_name(name: &str) -> bool {
    name.starts_with(TEMP_PREFIX) && name.ends_with(TEMP_SUFFIX)
}

fn open_source(scope: &FsScope, abs: &str, display: &str, access: u32) -> ApiResult<Obj> {
    let src = sys::open_checked(
        scope,
        abs,
        display,
        access | sys::FILE_READ_ATTRIBUTES,
        sys::SHARE_READ,
    )?;
    if src.info.is_dir() {
        return Err(is_dir_err(display, ""));
    }
    Ok(src)
}

/// Copies `src` into a validated temp file next to the destination.
fn copy_to_temp(
    scope: &FsScope,
    src: &Obj,
    parent_abs: &str,
    display: &str,
) -> ApiResult<TempFile> {
    let temp = create_temp(scope, parent_abs, display)?;
    let copied = sys::copy_stream(&src.h, &temp.h).map_err(|c| sys::io_err("copy", display, c))?;
    let written = sys::handle_info(&temp.h)
        .map_err(|c| sys::io_err("verify", display, c))?
        .size;
    if copied != src.info.size || written != copied {
        return Err(ApiError::file(
            "E_IO",
            format!("copy verification failed for '{display}'"),
        ));
    }
    Ok(temp)
}

pub fn move_file(
    scope: &FsScope,
    src: &Resolved,
    dst: &Resolved,
    overwrite: bool,
) -> ApiResult<()> {
    let (_, src_abs) = abs_of(scope, src)?;
    let (dst_lex, dst_abs) = abs_of(scope, dst)?;
    let source = open_source(
        scope,
        &src_abs,
        &src.display,
        sys::GENERIC_READ | sys::DELETE,
    )?;
    let (_parent, parent_abs) = hold_parent(scope, &dst_lex, &dst_abs, &dst.display)?;
    check_destination(scope, &dst_abs, &dst.display, overwrite)?;
    match sys::rename_handle(&source.h, &dst_abs, overwrite) {
        Ok(()) => Ok(()),
        Err(code) if sys::is_exists(code) && !overwrite => Err(ApiError::exists(format!(
            "'{}' already exists",
            dst.display
        ))),
        Err(sys::ERROR_NOT_SAME_DEVICE) => {
            // Cross-volume: copy to a temp on the destination volume, flush,
            // rename into place (atomic there), then remove the source.
            let temp = copy_to_temp(scope, &source, parent_abs, &dst.display)?;
            commit(temp, &dst_abs, overwrite, &dst.display)?;
            sys::dispose(&source.h).map_err(|c| {
                ApiError::file(
                    "E_IO",
                    format!(
                        "'{}' was copied to '{}' but the source could not be removed (Win32 error {c})",
                        src.display, dst.display
                    ),
                )
            })
        }
        Err(code) => Err(sys::io_err("move", &src.display, code)),
    }
}

pub fn copy_file(
    scope: &FsScope,
    src: &Resolved,
    dst: &Resolved,
    overwrite: bool,
) -> ApiResult<()> {
    let (_, src_abs) = abs_of(scope, src)?;
    let (dst_lex, dst_abs) = abs_of(scope, dst)?;
    let source = open_source(scope, &src_abs, &src.display, sys::GENERIC_READ)?;
    let (_parent, parent_abs) = hold_parent(scope, &dst_lex, &dst_abs, &dst.display)?;
    check_destination(scope, &dst_abs, &dst.display, overwrite)?;
    let temp = copy_to_temp(scope, &source, parent_abs, &dst.display)?;
    commit(temp, &dst_abs, overwrite, &dst.display)
}

pub fn delete_file(scope: &FsScope, p: &Resolved, permanent: bool) -> ApiResult<()> {
    let (_, abs) = abs_of(scope, p)?;
    let d = &p.display;
    let obj = sys::open_checked(
        scope,
        &abs,
        d,
        sys::DELETE | sys::FILE_READ_ATTRIBUTES,
        sys::SHARE_ALL,
    )?;
    if obj.info.is_dir() {
        return Err(is_dir_err(d, " (use DIR.DELETE)"));
    }
    if permanent {
        sys::dispose(&obj.h).map_err(|c| sys::io_err("delete", d, c))
    } else {
        recycle::recycle(&abs, d, &obj.h)
    }
}

pub fn delete_dir(
    scope: &FsScope,
    p: &Resolved,
    recursive: bool,
    permanent: bool,
) -> ApiResult<()> {
    let (lex, abs) = abs_of(scope, p)?;
    let d = &p.display;
    if scope.is_scope_root(&lex) {
        return Err(forbidden("an approved root itself cannot be deleted"));
    }
    if scope.contains_protected(&lex) {
        return Err(forbidden(
            "the directory contains a Runtime-protected location",
        ));
    }
    // Permanent deletion pins the directory; the Shell needs delete sharing.
    let share = if permanent {
        sys::SHARE_PIN
    } else {
        sys::SHARE_ALL
    };
    let obj = sys::open_checked(
        scope,
        &abs,
        d,
        sys::DELETE | sys::FILE_LIST_DIRECTORY | sys::FILE_READ_ATTRIBUTES,
        share,
    )?;
    if !obj.info.is_dir() {
        return Err(ApiError::not_found(format!("'{d}' is not a directory")));
    }
    let not_empty = || {
        ApiError::file(
            "E_DIR_NOT_EMPTY",
            format!("'{d}' is not empty (use recursive=True)"),
        )
    };
    if !recursive {
        let entries = sys::read_dir(&obj.h).map_err(|c| sys::io_err("list", d, c))?;
        if !entries.is_empty() {
            return Err(not_empty());
        }
    }
    if !permanent {
        return recycle::recycle(&abs, d, &obj.h);
    }
    if recursive {
        purge(&obj.h, &abs, d)?;
    }
    sys::dispose(&obj.h).map_err(|c| {
        if c == sys::ERROR_DIR_NOT_EMPTY {
            not_empty()
        } else {
            sys::io_err("delete", d, c)
        }
    })
}

/// Permanently removes everything inside the (validated, pinned) directory.
/// Children are opened without following links and checked by handle before
/// anything is removed; a reparse point is removed as a link, never traversed.
fn purge(root: &Handle, root_abs: &str, display: &str) -> ApiResult<()> {
    struct Frame {
        h: Option<Handle>, // None = the caller's root handle
        abs: String,
        entries: Vec<sys::Entry>,
        next: usize,
    }
    let list = |h: &Handle| sys::read_dir(h).map_err(|c| sys::io_err("list", display, c));
    let mut stack = vec![Frame {
        h: None,
        abs: root_abs.to_string(),
        entries: list(root)?,
        next: 0,
    }];
    while let Some(top) = stack.last_mut() {
        if top.next >= top.entries.len() {
            if let Some(done) = stack.pop()
                && let Some(h) = done.h
            {
                sys::dispose(&h).map_err(|c| sys::io_err("delete", display, c))?;
            }
            continue;
        }
        let child_abs = sys::join(&top.abs, &top.entries[top.next].name);
        top.next += 1;
        let h = match sys::raw_open(
            &child_abs,
            sys::DELETE | sys::FILE_LIST_DIRECTORY | sys::FILE_READ_ATTRIBUTES,
            sys::SHARE_PIN,
            sys::OPEN_EXISTING,
            0,
        ) {
            Ok(h) => h,
            Err(code) if sys::is_not_found(code) => continue,
            Err(code) => return Err(sys::io_err("delete", display, code)),
        };
        let info = sys::handle_info(&h).map_err(|c| sys::io_err("query", display, c))?;
        let fin = sys::final_path(&h).map_err(|c| sys::io_err("query", display, c))?;
        if fin.map(|f| crate::path::fold(&f)) != Some(crate::path::fold(&child_abs)) {
            return Err(forbidden(
                "the directory tree changed into a link while it was being deleted",
            ));
        }
        if info.is_dir() && !info.is_reparse() {
            let entries = list(&h)?;
            stack.push(Frame {
                h: Some(h),
                abs: child_abs,
                entries,
                next: 0,
            });
        } else {
            sys::dispose(&h).map_err(|c| sys::io_err("delete", display, c))?;
        }
    }
    Ok(())
}

pub fn create_dir(scope: &FsScope, p: &Resolved, exist_ok: bool) -> ApiResult<()> {
    let (lex, _) = abs_of(scope, p)?;
    let d = &p.display;
    let (root, _) = scope.root_of(&lex)?;
    let open = |abs: &str| {
        sys::open_checked(
            scope,
            abs,
            d,
            sys::FILE_LIST_DIRECTORY | sys::FILE_READ_ATTRIBUTES,
            sys::SHARE_PIN,
        )
    };
    let exists = || ApiError::exists(format!("'{d}' already exists"));
    let mut cur_abs = root.abs();
    // Each level is validated and pinned before the next one is created in it.
    let mut cur = open(&cur_abs)?;
    if !cur.info.is_dir() {
        return Err(ApiError::not_found("the approved root is not a directory"));
    }
    let rel = &lex.comps[root.comps.len()..];
    if rel.is_empty() {
        return if exist_ok { Ok(()) } else { Err(exists()) };
    }
    for (i, name) in rel.iter().enumerate() {
        let next_abs = sys::join(&cur_abs, name);
        let mut created = false;
        let mut attempts = 0;
        let obj = loop {
            match open(&next_abs) {
                Ok(o) => break o,
                Err(e) if sys::is_not_found_err(&e) && attempts < 4 => {
                    attempts += 1;
                    match sys::create_directory(&next_abs) {
                        Ok(()) => created = true,
                        Err(code) if sys::is_exists(code) => {}
                        Err(code) => return Err(sys::io_err("create directory", d, code)),
                    }
                }
                Err(e) => return Err(e),
            }
        };
        if !obj.info.is_dir() {
            return Err(ApiError::exists(format!(
                "a file exists on the path of '{d}'"
            )));
        }
        if i + 1 == rel.len() && !created && !exist_ok {
            return Err(exists());
        }
        cur = obj; // releases the previous level, keeps this one pinned
        cur_abs = next_abs;
    }
    drop(cur);
    Ok(())
}

/// Case-insensitive file-name glob: `*`, `?`, `[abc]`, `[a-z]`, `[!x]`.
struct Glob {
    pat: Vec<char>,
}

impl Glob {
    fn new(pattern: &str) -> Glob {
        Glob {
            pat: pattern.chars().flat_map(char::to_lowercase).collect(),
        }
    }

    fn matches(&self, name: &str) -> bool {
        let text: Vec<char> = name.chars().flat_map(char::to_lowercase).collect();
        let (p, t) = (&self.pat, &text);
        let (mut pi, mut ti) = (0usize, 0usize);
        let mut star: Option<(usize, usize)> = None;
        while ti < t.len() {
            let step = if pi < p.len() {
                match p[pi] {
                    '*' => {
                        star = Some((pi, ti));
                        pi += 1;
                        continue;
                    }
                    '?' => Some(pi + 1),
                    '[' => match class_match(p, pi, t[ti]) {
                        Some((true, next)) => Some(next),
                        Some((false, _)) => None,
                        None => (t[ti] == '[').then_some(pi + 1), // unterminated: literal
                    },
                    c => (c == t[ti]).then_some(pi + 1),
                }
            } else {
                None
            };
            match (step, star) {
                (Some(next), _) => {
                    pi = next;
                    ti += 1;
                }
                (None, Some((sp, st))) => {
                    pi = sp + 1;
                    ti = st + 1;
                    star = Some((sp, st + 1));
                }
                (None, None) => return false,
            }
        }
        p[pi..].iter().all(|&c| c == '*')
    }
}

/// Matches `c` against the class starting at `p[start] == '['`. Returns
/// (matched, index after the class) or `None` when the class is unterminated.
fn class_match(p: &[char], start: usize, c: char) -> Option<(bool, usize)> {
    let mut i = start + 1;
    let negate = matches!(p.get(i), Some('!') | Some('^'));
    if negate {
        i += 1;
    }
    let first = i;
    let mut hit = false;
    loop {
        let &lo = p.get(i)?;
        if lo == ']' && i > first {
            return Some((hit != negate, i + 1));
        }
        if p.get(i + 1) == Some(&'-') && p.get(i + 2).is_some_and(|&e| e != ']') {
            let hi = p[i + 2];
            hit |= lo <= c && c <= hi;
            i += 3;
        } else {
            hit |= lo == c;
            i += 1;
        }
    }
}
