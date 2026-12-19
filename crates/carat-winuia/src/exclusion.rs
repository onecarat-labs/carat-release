//! Unconditional exclusion list for `WINDOW.*`.
//!
//! Applied twice: at manifest load (`validate_target`, by executable file name) and
//! at every call (by the actual process image name and the window class). A manifest
//! declaration can never lift these exclusions; only `allow_browsers` (admin policy)
//! lifts the browser group.

use crate::WindowPolicy;

/// Shells and terminals: a program that could type into them could run commands.
pub(crate) const SHELLS_AND_TERMINALS: &[&str] = &[
    "cmd.exe",
    "powershell.exe",
    "powershell_ise.exe",
    "pwsh.exe",
    "windowsterminal.exe",
    "wt.exe",
    "openconsole.exe",
    "conhost.exe",
    "bash.exe",
    "wsl.exe",
    "wslhost.exe",
    "mintty.exe",
];

/// Script hosts, launchers and system tools that start or reconfigure programs.
pub(crate) const SCRIPT_HOSTS_AND_LAUNCHERS: &[&str] = &[
    "wscript.exe",
    "cscript.exe",
    "mshta.exe",
    "rundll32.exe",
    "regsvr32.exe",
    "msiexec.exe",
    "schtasks.exe",
    "taskmgr.exe",
    "regedit.exe",
    "mmc.exe",
];

/// Explorer owns the desktop, the taskbar, file windows and the Run dialog.
pub(crate) const EXPLORER: &[&str] = &["explorer.exe"];

/// UAC consent, credential prompts and the logon / secure desktop.
pub(crate) const CREDENTIAL_UI: &[&str] = &[
    "consent.exe",
    "credentialuibroker.exe",
    "logonui.exe",
    "winlogon.exe",
    "lsass.exe",
];

/// Browsers: refused unless enabled by admin policy.
pub(crate) const BROWSERS: &[&str] = &[
    "chrome.exe",
    "msedge.exe",
    "msedgewebview2.exe",
    "firefox.exe",
    "brave.exe",
    "opera.exe",
    "vivaldi.exe",
    "iexplore.exe",
    "arc.exe",
];

/// Window classes that are never matched, whatever process owns them.
pub(crate) const FORBIDDEN_CLASSES: &[&str] = &[
    "ConsoleWindowClass",
    "CASCADIA_HOSTING_WINDOW_CLASS",
    "Credential Dialog Xaml Host",
];

/// Normalises a file name the way Win32 path parsing would before comparing:
/// lower case, trailing dots and spaces removed, `.exe` assumed when there is no
/// extension.
pub(crate) fn normalize_exe_name(name: &str) -> String {
    let mut n = name.trim_end_matches(['.', ' ']).to_lowercase();
    if !n.contains('.') {
        n.push_str(".exe");
    }
    n
}

/// Returns the name of the exclusion group the executable file name belongs to.
pub(crate) fn forbidden_exe_name(name: &str, allow_browsers: bool) -> Option<&'static str> {
    let n = normalize_exe_name(name);
    let n = n.as_str();
    if SHELLS_AND_TERMINALS.contains(&n) {
        Some("shell or terminal")
    } else if SCRIPT_HOSTS_AND_LAUNCHERS.contains(&n) {
        Some("script host or launcher")
    } else if EXPLORER.contains(&n) {
        Some("Explorer")
    } else if CREDENTIAL_UI.contains(&n) {
        Some("UAC or credential UI")
    } else if !allow_browsers && BROWSERS.contains(&n) {
        Some("browser (not enabled by admin policy)")
    } else {
        None
    }
}

/// Window class exclusion: built-in classes plus the Runtime's own dialog classes.
pub(crate) fn forbidden_class(class_name: &str, policy: &WindowPolicy) -> bool {
    FORBIDDEN_CLASSES.iter().any(|c| c.eq_ignore_ascii_case(class_name))
        || policy.runtime_window_classes.iter().any(|c| c.eq_ignore_ascii_case(class_name))
}
