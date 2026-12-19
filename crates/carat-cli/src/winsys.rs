//! Small Windows system queries used by the Runtime itself (not reachable as APIs).

use std::path::PathBuf;

use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_Profile, FOLDERID_ProgramData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::core::GUID;

fn known_folder(id: &GUID, what: &str) -> Result<PathBuf, String> {
    // SAFETY: SHGetKnownFolderPath returns a CoTaskMem-allocated, NUL-terminated wide
    // string that we copy and then free exactly once.
    unsafe {
        let raw = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).map_err(|e| format!("cannot locate {what}: {e}"))?;
        let text = raw.to_string().map_err(|e| format!("cannot locate {what}: {e}"));
        CoTaskMemFree(Some(raw.0 as *const _));
        text.map(PathBuf::from)
    }
}

pub fn known_folder_local_app_data() -> Result<PathBuf, String> {
    known_folder(&FOLDERID_LocalAppData, "the per-user application data folder")
}

/// The profile directory of the current Windows user, as Windows reports it.
pub fn known_folder_profile() -> Result<PathBuf, String> {
    known_folder(&FOLDERID_Profile, "the user profile folder")
}

pub fn known_folder_program_data() -> Result<PathBuf, String> {
    known_folder(&FOLDERID_ProgramData, "the machine-wide application data folder")
}

/// `bytes` random bytes from the system RNG as lowercase hex.
/// Random bytes for a secret. None when the system generator fails: a secret is never
/// replaced by something guessable.
pub fn random_secret(bytes: usize) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; bytes];
    // SAFETY: the buffer is valid for its whole length.
    let status = unsafe { BCryptGenRandom(None, &mut buf, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    status.is_ok().then_some(buf)
}

pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    // SAFETY: the buffer is valid for its whole length.
    let status = unsafe { BCryptGenRandom(None, &mut buf, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    if status.is_err() {
        // The system RNG does not fail on supported Windows; ids are identifiers, not
        // secrets, so fall back to something unique rather than abort.
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let seed = nanos ^ ((std::process::id() as u128) << 64);
        for (i, b) in buf.iter_mut().enumerate() {
            *b = (seed >> ((i % 16) * 8)) as u8;
        }
    }
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

static CANCEL_FLAG: std::sync::OnceLock<std::sync::Arc<std::sync::atomic::AtomicBool>> = std::sync::OnceLock::new();

unsafe extern "system" fn console_handler(_event: u32) -> windows::core::BOOL {
    if let Some(flag) = CANCEL_FLAG.get() {
        flag.store(true, std::sync::atomic::Ordering::Relaxed);
        // Handled: the run ends by itself at its next check (exit code 104).
        return windows::core::BOOL(1);
    }
    windows::core::BOOL(0)
}

/// Set `flag` when the console sends Ctrl+C, Ctrl+Break or a close event, instead of
/// letting Windows end the process at once.
pub fn cancel_on_console_signal(flag: std::sync::Arc<std::sync::atomic::AtomicBool>) {
    if CANCEL_FLAG.set(flag).is_ok() {
        // SAFETY: the handler is a plain function that only touches an atomic.
        unsafe {
            let _ = windows::Win32::System::Console::SetConsoleCtrlHandler(Some(console_handler), true);
        }
    }
}

/// Creation time of a process as FILETIME ticks, or None when it does not exist (or
/// cannot be queried). Together with the pid this identifies one process instance.
pub fn process_start_ticks(pid: u32) -> Option<u64> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: the handle is checked, used for two queries and closed exactly once.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut created, mut exited, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        let times = GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user);
        let mut code = 0u32;
        let running = GetExitCodeProcess(handle, &mut code).is_ok() && code == 259;
        let _ = CloseHandle(handle);
        if times.is_err() || !running {
            return None;
        }
        Some(ticks_from_filetime(created) as u64)
    }
}

/// Civil date from days since 1970-01-01 (proleptic Gregorian).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

pub fn utc_iso(unix_seconds: i64) -> String {
    let (y, m, d) = civil_from_days(unix_seconds.div_euclid(86_400));
    let s = unix_seconds.rem_euclid(86_400);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", s / 3600, s % 3600 / 60, s % 60)
}

pub fn utc_now_iso() -> String {
    utc_iso(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0))
}

const FILETIME_UNIX_EPOCH: i64 = 116_444_736_000_000_000;

fn filetime_from_ticks(ticks: i64) -> FILETIME {
    FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 }
}

fn ticks_from_filetime(ft: FILETIME) -> i64 {
    (i64::from(ft.dwHighDateTime) << 32) | i64::from(ft.dwLowDateTime)
}

/// Offset of the user's local time zone from UTC, in seconds, at the given instant
/// (daylight saving rules of that date applied). 0 when Windows cannot answer.
pub fn local_utc_offset_seconds(unix_seconds: f64) -> i32 {
    if !unix_seconds.is_finite() {
        return 0;
    }
    let ticks = (unix_seconds.floor() as i64).saturating_mul(10_000_000).saturating_add(FILETIME_UNIX_EPOCH);
    if ticks < 0 {
        return 0;
    }
    let utc_ft = filetime_from_ticks(ticks);
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    let mut local_ft = FILETIME::default();
    // SAFETY: all pointers refer to live stack values of the right types.
    unsafe {
        if FileTimeToSystemTime(&utc_ft, &mut utc).is_err() {
            return 0;
        }
        if SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err() {
            return 0;
        }
        if SystemTimeToFileTime(&local, &mut local_ft).is_err() {
            return 0;
        }
    }
    ((ticks_from_filetime(local_ft) - ticks_from_filetime(utc_ft)) / 10_000_000) as i32
}

#[repr(C)]
struct OsVersionInfo {
    size: u32,
    major: u32,
    minor: u32,
    build: u32,
    platform: u32,
    csd: [u16; 128],
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn RtlGetVersion(info: *mut OsVersionInfo) -> i32;
}

/// "major.minor.build", e.g. "10.0.26300" (the real version, not the compatibility one).
pub fn os_build() -> String {
    let mut info = OsVersionInfo { size: std::mem::size_of::<OsVersionInfo>() as u32, major: 0, minor: 0, build: 0, platform: 0, csd: [0; 128] };
    // SAFETY: `info` has the layout of OSVERSIONINFOW and its size field is set.
    let status = unsafe { RtlGetVersion(&mut info) };
    if status == 0 { format!("{}.{}.{}", info.major, info.minor, info.build) } else { "unknown".to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_timestamps() {
        assert_eq!(utc_iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc_iso(1_796_724_735), "2026-12-08T10:12:15Z");
        assert_eq!(utc_iso(951_782_400), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn random_ids_differ() {
        let a = random_hex(8);
        assert_eq!(a.len(), 16);
        assert_ne!(a, random_hex(8));
    }

    #[test]
    fn known_folders_are_absolute_and_ignore_the_environment() {
        let before = known_folder_local_app_data().unwrap();
        assert!(before.is_absolute());
        // SAFETY: test-only; no other thread of this test binary reads this variable.
        unsafe { std::env::set_var("LOCALAPPDATA", r"C:\attacker") };
        assert_eq!(known_folder_local_app_data().unwrap(), before);
        assert!(known_folder_program_data().unwrap().is_absolute());
    }

    #[test]
    fn local_offset_is_plausible() {
        let offset = local_utc_offset_seconds(1_796_724_735.0);
        assert!((-12 * 3600..=14 * 3600).contains(&offset));
        assert_eq!(offset % 900, 0);
        assert!(os_build().starts_with("10."));
    }
}

// ---- Protection of the administrator policy ------------------------------------------

/// Accounts whose write access does not make a file user-controlled: the local
/// String SID of the Windows user this process runs as.
pub fn current_user_sid() -> Option<String> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    // SAFETY: the token handle is opened and closed here; the buffer is 8-byte aligned,
    // larger than any TOKEN_USER with its SID, and outlives the use of the pointer in it.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let mut buf = vec![0u64; 64];
        let mut len = 0u32;
        let read = GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr().cast()), (buf.len() * 8) as u32, &mut len);
        let _ = CloseHandle(token);
        read.ok()?;
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        sid_text(user.User.Sid)
    }
}

/// Administrators group, LocalSystem and TrustedInstaller.
const ADMIN_SIDS: &[&str] = &["S-1-5-32-544", "S-1-5-18", "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"];

/// Access rights that let their holder change, replace or delete the object, or
/// change who may.
const WRITE_RIGHTS: u32 = 0x0002 | 0x0004 | 0x0040 | 0x0001_0000 | 0x0004_0000 | 0x0008_0000 | 0x4000_0000 | 0x1000_0000;

fn sid_text(sid: windows::Win32::Security::PSID) -> Option<String> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    let mut text = windows::core::PWSTR::null();
    // SAFETY: valid SID pointer from a security descriptor we hold; the string is
    // LocalAlloc-ed by the call and freed exactly once.
    unsafe {
        ConvertSidToStringSidW(sid, &mut text).ok()?;
        let out = text.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(text.0 as *mut core::ffi::c_void)));
        out
    }
}

/// Ok when only administrators can change this file or directory: it is not a link,
/// its owner is an administrative account, and its access list gives no other account
/// a right to write, delete or re-permission it. Err carries the reason.
fn admin_only_object(path: &std::path::Path) -> Result<(), String> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
    use windows::Win32::Security::{ACL, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID};
    const READ_CONTROL: u32 = 0x0002_0000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    const INHERIT_ONLY_ACE: u8 = 0x08;
    let shown = path.display();
    let file = std::fs::OpenOptions::new()
        .access_mode(READ_CONTROL)
        .share_mode(7)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|e| format!("{shown}: cannot read its security information ({e})"))?;
    let attributes = file.metadata().map_err(|e| format!("{shown}: {e}"))?.file_attributes();
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(format!("{shown} is a link or another reparse point"));
    }
    let mut owner = PSID::default();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: valid handle; the out pointers point into "descriptor", which is freed
    // once below after the last use of "owner" and "dacl".
    let status = unsafe {
        GetSecurityInfo(HANDLE(file.as_raw_handle()), SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION, Some(&mut owner), None, Some(&mut dacl), None, Some(&mut descriptor))
    };
    if status != ERROR_SUCCESS {
        return Err(format!("{shown}: cannot read its security information (error {})", status.0));
    }
    let verdict = (|| {
        let owner_text = sid_text(owner).ok_or_else(|| format!("{shown}: its owner cannot be identified"))?;
        if !ADMIN_SIDS.contains(&owner_text.as_str()) {
            return Err(format!("{shown} is owned by {owner_text}, not by an administrator account"));
        }
        if dacl.is_null() {
            return Err(format!("{shown} has no access list: everyone can change it"));
        }
        // SAFETY: "dacl" points to a valid ACL inside the descriptor. Every read stays
        // inside AclSize, and inside each entry's own AceSize.
        unsafe {
            let base = dacl as *const u8;
            let acl_size = u16::from_le_bytes([*base.add(2), *base.add(3)]) as usize;
            let count = u16::from_le_bytes([*base.add(4), *base.add(5)]) as usize;
            let mut at = 8usize;
            for _ in 0..count {
                if at + 4 > acl_size {
                    return Err(format!("{shown}: its access list is malformed"));
                }
                let ace = base.add(at);
                let (kind, flags) = (*ace, *ace.add(1));
                let size = u16::from_le_bytes([*ace.add(2), *ace.add(3)]) as usize;
                if size < 4 || at + size > acl_size {
                    return Err(format!("{shown}: its access list is malformed"));
                }
                at += size;
                // Deny entries only take rights away. Entries that apply only to
                // objects created later do not affect this object.
                if kind == 1 || flags & INHERIT_ONLY_ACE != 0 {
                    continue;
                }
                // 0: access allowed, 9: access allowed (callback). Same layout.
                if (kind != 0 && kind != 9) || size < 16 {
                    return Err(format!("{shown}: its access list has an entry of a kind the Runtime does not evaluate ({kind})"));
                }
                let mask = u32::from_le_bytes([*ace.add(4), *ace.add(5), *ace.add(6), *ace.add(7)]);
                if mask & WRITE_RIGHTS == 0 {
                    continue;
                }
                let who = sid_text(PSID(ace.add(8) as *mut core::ffi::c_void)).ok_or_else(|| format!("{shown}: an account in its access list cannot be identified"))?;
                if !ADMIN_SIDS.contains(&who.as_str()) {
                    return Err(format!("{shown} can be changed by {who}, which is not an administrator account"));
                }
            }
        }
        Ok(())
    })();
    // SAFETY: allocated by GetSecurityInfo, freed exactly once.
    unsafe {
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
    }
    verdict
}

/// The owner (string SID) of a file or directory that is not a link.
pub fn owner_sid(path: &std::path::Path) -> Result<String, String> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
    use windows::Win32::Security::{OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID};
    let shown = path.display();
    // READ_CONTROL; backup semantics (directories) and open-reparse-point (never follow).
    let file = std::fs::OpenOptions::new().access_mode(0x0002_0000).share_mode(7).custom_flags(0x0200_0000 | 0x0020_0000).open(path).map_err(|e| format!("{shown}: cannot read its security information ({e})"))?;
    if file.metadata().map_err(|e| format!("{shown}: {e}"))?.file_attributes() & 0x400 != 0 {
        return Err(format!("{shown} is a link or another reparse point"));
    }
    let mut owner = PSID::default();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: valid handle; "owner" points into "descriptor", which is freed once
    // below, after the last use of "owner".
    let status = unsafe { GetSecurityInfo(HANDLE(file.as_raw_handle()), SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION, Some(&mut owner), None, None, None, Some(&mut descriptor)) };
    if status != ERROR_SUCCESS {
        return Err(format!("{shown}: cannot read its security information (error {})", status.0));
    }
    let text = sid_text(owner).ok_or_else(|| format!("{shown}: its owner cannot be identified"));
    // SAFETY: allocated by GetSecurityInfo, freed exactly once.
    unsafe {
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
    }
    text
}

/// The accounts (string SIDs) to which the access list of a file or directory grants
/// anything at all, including entries that only apply to what is created inside it.
/// Err when the object is a link, has no access list, or has an entry of a kind that
/// is not evaluated here: the caller must not read that as "nobody else".
pub fn accounts_with_access(path: &std::path::Path) -> Result<Vec<String>, String> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
    use windows::Win32::Security::{ACL, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID};
    let shown = path.display();
    let file = std::fs::OpenOptions::new().access_mode(0x0002_0000).share_mode(7).custom_flags(0x0200_0000 | 0x0020_0000).open(path).map_err(|e| format!("{shown}: cannot read its security information ({e})"))?;
    if file.metadata().map_err(|e| format!("{shown}: {e}"))?.file_attributes() & 0x400 != 0 {
        return Err(format!("{shown} is a link or another reparse point"));
    }
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: valid handle; "dacl" points into "descriptor", freed once below after
    // the last use of "dacl".
    let status = unsafe { GetSecurityInfo(HANDLE(file.as_raw_handle()), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, None, None, Some(&mut dacl), None, Some(&mut descriptor)) };
    if status != ERROR_SUCCESS {
        return Err(format!("{shown}: cannot read its security information (error {})", status.0));
    }
    let verdict = (|| {
        if dacl.is_null() {
            return Err(format!("{shown} has no access list: everyone has access"));
        }
        let mut accounts: Vec<String> = Vec::new();
        // SAFETY: "dacl" points to a valid ACL inside the descriptor. Every read stays
        // inside AclSize, and inside each entry's own AceSize.
        unsafe {
            let base = dacl as *const u8;
            let acl_size = u16::from_le_bytes([*base.add(2), *base.add(3)]) as usize;
            let count = u16::from_le_bytes([*base.add(4), *base.add(5)]) as usize;
            let mut at = 8usize;
            for _ in 0..count {
                if at + 4 > acl_size {
                    return Err(format!("{shown}: its access list is malformed"));
                }
                let ace = base.add(at);
                let kind = *ace;
                let size = u16::from_le_bytes([*ace.add(2), *ace.add(3)]) as usize;
                if size < 4 || at + size > acl_size {
                    return Err(format!("{shown}: its access list is malformed"));
                }
                at += size;
                if kind == 1 {
                    continue; // a deny entry only takes rights away
                }
                if (kind != 0 && kind != 9) || size < 16 {
                    return Err(format!("{shown}: its access list has an entry of a kind that is not evaluated ({kind})"));
                }
                let mask = u32::from_le_bytes([*ace.add(4), *ace.add(5), *ace.add(6), *ace.add(7)]);
                if mask == 0 {
                    continue;
                }
                let who = sid_text(PSID(ace.add(8) as *mut core::ffi::c_void)).ok_or_else(|| format!("{shown}: an account in its access list cannot be identified"))?;
                if !accounts.contains(&who) {
                    accounts.push(who);
                }
            }
        }
        Ok(accounts)
    })();
    // SAFETY: allocated by GetSecurityInfo, freed exactly once.
    unsafe {
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
    }
    verdict
}

/// Whether the registry value "PolicyRequired" exists under HKLM\SOFTWARE\Policies\Carat,
/// whatever its type or value. Err when that cannot be determined (for example access
/// denied): the caller must not read that as "absent".
pub fn policy_required_value_exists() -> Result<bool, String> {
    use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_ANY, RRF_SUBKEY_WOW6464KEY, RegGetValueW};
    use windows::core::w;
    let mut size = 0u32;
    // SAFETY: fixed strings; no data buffer, only the size is asked for.
    let status = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, w!("SOFTWARE\\Policies\\Carat"), w!("PolicyRequired"), RRF_RT_ANY | RRF_SUBKEY_WOW6464KEY, None, None, Some(&mut size)) };
    match status.0 {
        0 | 234 => Ok(true), // ERROR_SUCCESS, ERROR_MORE_DATA
        2 | 3 => Ok(false),  // ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND: no key or no value
        code => Err(format!("the registry cannot be read (error {code})")),
    }
}

/// A text value under HKEY_LOCAL_MACHINE. Ok(None): the key or value does not exist.
fn machine_registry_text(subkey: &str, name: &str) -> Result<Option<String>, String> {
    use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegGetValueW};
    use windows::core::HSTRING;
    let (subkey, name) = (HSTRING::from(subkey), HSTRING::from(name));
    let mut buffer = vec![0u16; 1024];
    let mut size = (buffer.len() * 2) as u32;
    // SAFETY: the out buffer is "size" bytes long; the strings are NUL-terminated HSTRINGs.
    let status = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, &subkey, &name, RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY, None, Some(buffer.as_mut_ptr() as *mut core::ffi::c_void), Some(&mut size)) };
    match status.0 {
        0 => {
            let units = (size as usize / 2).min(buffer.len());
            Ok(Some(String::from_utf16_lossy(&buffer[..units]).trim_end_matches('\0').to_string()))
        }
        2 | 3 => Ok(None),
        code => Err(format!("the registry cannot be read (error {code})")),
    }
}

/// The identifier Windows gave this installation. Used only as a short hash, to tell
/// "validated on this computer" from "validated elsewhere".
pub fn machine_guid() -> Result<String, String> {
    machine_registry_text("SOFTWARE\\Microsoft\\Cryptography", "MachineGuid")?.filter(|g| !g.is_empty()).ok_or_else(|| "this computer has no identifier".to_string())
}

/// Description and driver version of every display adapter Windows lists. Read-only.
/// Err when none can be read: the caller must not take that as "unchanged".
pub fn display_driver_versions() -> Result<Vec<String>, String> {
    let mut found = Vec::new();
    for index in 0..64 {
        let key = format!("SYSTEM\\CurrentControlSet\\Control\\Class\\{{4d36e968-e325-11ce-bfc1-08002be10318}}\\{index:04}");
        if let Some(version) = machine_registry_text(&key, "DriverVersion")? {
            let description = machine_registry_text(&key, "DriverDesc")?.unwrap_or_default();
            found.push(format!("{description}|{version}"));
        }
    }
    if found.is_empty() {
        return Err("no display driver entry can be read".to_string());
    }
    found.sort();
    Ok(found)
}

/// Is the administrator policy file protected, i.e. can only administrators change
/// it or the directory that holds it?
pub fn admin_only_file(file: &std::path::Path) -> Result<(), String> {
    let dir = file.parent().ok_or("the policy file has no directory")?;
    admin_only_object(dir)?;
    admin_only_object(file)
}

/// True when an administrator marked this computer as managed: the registry value
/// "PolicyRequired" (DWORD 1) under HKLM\SOFTWARE\Policies\Carat, a key ordinary users
/// cannot write. The Runtime then refuses to run without a protected policy file.
pub fn policy_required() -> bool {
    use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_SUBKEY_WOW6464KEY, RegGetValueW};
    use windows::core::w;
    let mut value = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: fixed strings; the out buffer is a u32 of the stated size.
    let status = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, w!("SOFTWARE\\Policies\\Carat"), w!("PolicyRequired"), RRF_RT_REG_DWORD | RRF_SUBKEY_WOW6464KEY, None, Some(&mut value as *mut u32 as *mut core::ffi::c_void), Some(&mut size))
    };
    status.is_ok() && value == 1
}
