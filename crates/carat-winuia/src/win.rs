//! Read-only window and process inspection (no UI Automation, no messages sent).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND, LPARAM};
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GA_ROOT, GetAncestor, GetClassNameW, GetWindowTextW, GetWindowThreadProcessId, IsWindow,
    IsWindowVisible,
};
use windows::core::{BOOL, PWSTR};

use crate::WindowPolicy;
use crate::exclusion;

/// Facts about one top-level window that passed every unconditional exclusion.
#[derive(Debug, Clone)]
pub(crate) struct Probe {
    pub pid: u32,
    /// Process creation time (FILETIME as u64).
    pub ctime: u64,
    /// Process image path as reported by the OS.
    pub image_path: PathBuf,
    /// Canonical, lower-cased image path used for comparison.
    pub image_key: String,
    pub process_name: String,
    pub title: String,
    pub class_name: String,
}

/// Identity of the Runtime process itself (never a WINDOW target).
pub(crate) struct SelfInfo {
    pub pid: u32,
    pub exe_key: Option<String>,
}

impl SelfInfo {
    pub fn current() -> Self {
        // SAFETY: no preconditions.
        let pid = unsafe { GetCurrentProcessId() };
        let exe_key = std::env::current_exe().ok().map(|p| canon_key(&p));
        SelfInfo { pid, exe_key }
    }
}

/// Canonical comparison key of a path: symlinks/junctions resolved when the file
/// exists, verbatim prefix removed, lower case. Falls back to a lexical form when the
/// file cannot be resolved (it then cannot equal any running image's key unless the
/// strings are identical).
pub(crate) fn canon_key(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = resolved.to_string_lossy().replace('/', "\\");
    let s = if let Some(rest) = s.strip_prefix("\\\\?\\UNC\\") {
        format!("\\\\{rest}")
    } else if let Some(rest) = s.strip_prefix("\\\\?\\") {
        rest.to_string()
    } else {
        s
    };
    s.to_lowercase()
}

pub(crate) fn file_name_of(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn from_hwnd(hwnd: isize) -> HWND {
    HWND(hwnd as *mut core::ffi::c_void)
}

unsafe extern "system" fn collect_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is the address of the Vec owned by `top_level_windows`, which
    // is alive for the whole synchronous EnumWindows call.
    let list = unsafe { &mut *(lparam.0 as *mut Vec<isize>) };
    list.push(hwnd.0 as isize);
    BOOL(1)
}

/// All top-level windows of the current desktop, in Z order.
pub(crate) fn top_level_windows() -> Vec<isize> {
    let mut list: Vec<isize> = Vec::new();
    // SAFETY: the callback only touches `list`, which outlives the call.
    unsafe {
        let _ = EnumWindows(Some(collect_window), LPARAM(&mut list as *mut Vec<isize> as isize));
    }
    list
}

struct OwnedHandle(HANDLE);
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: the handle was returned by OpenProcess and is closed exactly once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn window_text(hwnd: HWND) -> String {
    let mut buf = vec![0u16; 1024];
    // SAFETY: valid buffer. For a window of another process GetWindowTextW reads the
    // caption kept by the window manager; it does not send a message to the window.
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..(n.max(0) as usize).min(buf.len())])
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 260];
    // SAFETY: valid buffer.
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..(n.max(0) as usize).min(buf.len())])
}

/// Inspects one window. Returns `None` for anything that must never be reported or
/// touched: not a visible top-level window, the Runtime itself, an excluded class or
/// process, or a process that cannot be opened for query (e.g. protected processes).
pub(crate) fn probe(
    hwnd: isize,
    policy: &WindowPolicy,
    me: &SelfInfo,
    key_cache: &mut HashMap<PathBuf, String>,
) -> Option<Probe> {
    let h = from_hwnd(hwnd);
    // SAFETY: plain queries on a window handle; a stale handle makes them fail.
    unsafe {
        if !IsWindow(Some(h)).as_bool() || !IsWindowVisible(h).as_bool() {
            return None;
        }
        if GetAncestor(h, GA_ROOT) != h {
            return None;
        }
    }
    let class_name = class_name(h);
    if exclusion::forbidden_class(&class_name, policy) {
        return None;
    }
    let mut pid = 0u32;
    // SAFETY: valid out pointer.
    let tid = unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    if tid == 0 || pid == 0 || pid == me.pid {
        return None;
    }
    // SAFETY: query-only access; failure (higher privilege, protected, exited) means
    // "not a match".
    let handle = OwnedHandle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?);

    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: valid handle and out pointers.
    unsafe { GetProcessTimes(handle.0, &mut created, &mut exited, &mut kernel, &mut user) }.ok()?;
    let ctime = ((created.dwHighDateTime as u64) << 32) | created.dwLowDateTime as u64;

    let mut buf = vec![0u16; 32768];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` has `len` elements.
    unsafe { QueryFullProcessImageNameW(handle.0, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.ok()?;
    let image_path = PathBuf::from(String::from_utf16_lossy(&buf[..len as usize]));
    drop(handle);

    let image_key = key_cache.entry(image_path.clone()).or_insert_with(|| canon_key(&image_path)).clone();
    let process_name = file_name_of(&image_path);
    let resolved_name = image_key.rsplit('\\').next().unwrap_or_default().to_string();
    if exclusion::forbidden_exe_name(&process_name, policy.allow_browsers).is_some()
        || exclusion::forbidden_exe_name(&resolved_name, policy.allow_browsers).is_some()
    {
        return None;
    }
    if me.exe_key.as_deref() == Some(image_key.as_str()) {
        return None;
    }
    // The owner process must still be the one we inspected.
    let mut pid_again = 0u32;
    // SAFETY: valid out pointer.
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid_again)) };
    if pid_again != pid {
        return None;
    }
    Some(Probe { pid, ctime, image_path, image_key, process_name, title: window_text(h), class_name })
}

/// 8 bytes from the operating system's CSPRNG.
pub(crate) fn os_random_u64() -> Option<u64> {
    let mut bytes = [0u8; 8];
    // SAFETY: valid buffer; the system-preferred RNG needs no algorithm handle.
    let status = unsafe { BCryptGenRandom(None, &mut bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    status.is_ok().then(|| u64::from_ne_bytes(bytes))
}
