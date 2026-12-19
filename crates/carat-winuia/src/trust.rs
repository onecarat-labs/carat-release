//! Authenticode check for targets that declare `publisher`.
//!
//! Offline only: no revocation checking and cache-only URL retrieval, so the check
//! never causes network traffic. Only signatures embedded in the file are accepted
//! (catalog-signed files do not verify here and are therefore refused when a
//! publisher is required).

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::Win32::Foundation::HWND;
use windows::Win32::Security::Cryptography::{CERT_NAME_SIMPLE_DISPLAY_TYPE, CertGetNameStringW};
use windows::Win32::Security::WinTrust::{
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_FILE_INFO, WTD_CACHE_ONLY_URL_RETRIEVAL,
    WTD_CHOICE_FILE, WTD_REVOCATION_CHECK_NONE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE,
    WTD_STATEACTION_VERIFY, WTD_UI_NONE, WTHelperGetProvCertFromChain, WTHelperGetProvSignerFromChain,
    WTHelperProvDataFromStateData, WinVerifyTrust,
};
use windows::core::PCWSTR;

/// Verifies the embedded Authenticode signature of `path` and returns the signer
/// certificate's simple display name (normally the subject CN). `None` when the file
/// is unsigned, the signature or chain does not verify, or the name cannot be read.
pub(crate) fn verified_signer(path: &Path) -> Option<String> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide.as_ptr()),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE,
        ..Default::default()
    };
    data.Anonymous.pFile = &mut file;
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let no_window = HWND(std::ptr::null_mut());

    // SAFETY: `data`, `file` and `wide` outlive both calls; the state handle opened
    // by VERIFY is closed by the CLOSE call below; provider pointers are only read
    // while the state is open and are null-checked.
    unsafe {
        let status = WinVerifyTrust(no_window, &mut action, &mut data as *mut _ as *mut c_void);
        let mut subject = None;
        if status == 0 {
            let prov = WTHelperProvDataFromStateData(data.hWVTStateData);
            if !prov.is_null() {
                let signer = WTHelperGetProvSignerFromChain(prov, 0, false, 0);
                if !signer.is_null() {
                    let cert = WTHelperGetProvCertFromChain(signer, 0);
                    if !cert.is_null() && !(*cert).pCert.is_null() {
                        let mut buf = [0u16; 512];
                        let n = CertGetNameStringW((*cert).pCert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, Some(&mut buf));
                        if n > 1 {
                            subject = Some(String::from_utf16_lossy(&buf[..(n as usize - 1)]));
                        }
                    }
                }
            }
        }
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        let _ = WinVerifyTrust(no_window, &mut action, &mut data as *mut _ as *mut c_void);
        subject
    }
}

/// The declared publisher must equal the verified signer name (case-insensitive,
/// surrounding whitespace ignored). Substring matching is deliberately not used:
/// "Contoso" must not accept a certificate issued to "Not Contoso Ltd".
pub(crate) fn publisher_matches(path: &Path, publisher: &str) -> bool {
    let wanted = publisher.trim();
    if wanted.is_empty() {
        return false;
    }
    match verified_signer(path) {
        Some(signer) => signer.trim().to_lowercase() == wanted.to_lowercase(),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Uses an Authenticode-signed executable that happens to exist on the machine
    /// (nothing is downloaded); prints SKIPPED when none verifies offline.
    #[test]
    fn signer_is_compared_by_equality() {
        let candidates = [
            r"C:\Program Files\nodejs\node.exe",
            r"C:\Program Files\Git\cmd\git.exe",
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        ];
        let Some((path, signer)) =
            candidates.iter().map(Path::new).find_map(|p| verified_signer(p).map(|s| (p, s)))
        else {
            println!("SKIPPED signer_is_compared_by_equality: no embedded-signed executable verified offline");
            return;
        };
        println!("verified signer of {}: {signer}", path.display());
        assert!(!signer.trim().is_empty());
        assert!(publisher_matches(path, &signer));
        assert!(publisher_matches(path, &format!("  {}  ", signer.to_uppercase())));
        assert!(!publisher_matches(path, &format!("Not {signer}")));
        assert!(!publisher_matches(path, &signer[..signer.len() - 1]));
        assert!(!publisher_matches(path, ""));
    }

    #[test]
    fn unsigned_or_missing_file_has_no_signer() {
        let me = std::env::current_exe().unwrap(); // a freshly built, unsigned test binary
        assert_eq!(verified_signer(&me), None);
        assert!(!publisher_matches(&me, "anyone"));
        assert_eq!(verified_signer(Path::new(r"C:\no\such\file.exe")), None);
    }
}
