//! `UI.NOTIFY`: a balloon notification through a temporary notification-area icon
//! (`Shell_NotifyIconW` + `NIF_INFO`), which Windows 10/11 presents as a toast.
//!
//! Nothing is written to the registry and no Start-menu shortcut is created, so
//! there is no AppUserModelID: Windows attributes the toast to the running
//! executable. A small helper thread owns a message-only window and the icon; the
//! icon is removed when the balloon times out or is clicked (at the latest after
//! `ICON_LIFETIME_MS`), or by `notify_shutdown`.

use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NIM_SETVERSION, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HWND_MESSAGE, IDI_INFORMATION, KillTimer,
    LoadIconW, MSG, RegisterClassExW, SendMessageW, SetTimer, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_TIMER,
    WNDCLASSEXW,
};
use windows::core::{PCWSTR, w};

use crate::text::{inert_line, wide};
use crate::{ApiError, ApiResult, NOTIFY_WINDOW_CLASS, ProgramLabel, interactive_desktop_available};

const WM_REQUEST: u32 = WM_APP + 1;
const WM_TRAY: u32 = WM_APP + 2;
const WM_REMOVE: u32 = WM_APP + 3;
const ICON_ID: u32 = 1;
const ICON_LIFETIME_MS: u32 = 60_000;
const NOTIFYICON_VERSION_4: u32 = 4;
const NIN_BALLOONSHOW: u32 = 0x402;
const NIN_BALLOONHIDE: u32 = 0x403;
const NIN_BALLOONTIMEOUT: u32 = 0x404;
const NIN_BALLOONUSERCLICK: u32 = 0x405;

/// Limits of `NOTIFYICONDATAW` (63 / 255 characters plus the terminator).
const TITLE_UNITS: usize = 63;
const TEXT_UNITS: usize = 255;

static SINK: Mutex<Option<isize>> = Mutex::new(None);
static ICON_PRESENT: AtomicBool = AtomicBool::new(false);
static ACCEPTED: AtomicU32 = AtomicU32::new(0);
static SHOWN: AtomicU32 = AtomicU32::new(0);
static HIDDEN: AtomicU32 = AtomicU32::new(0);
static TIMED_OUT: AtomicU32 = AtomicU32::new(0);
static CLICKED: AtomicU32 = AtomicU32::new(0);

/// What the shell has reported back about notifications of this process.
/// Diagnostic only; `shown` counts `NIN_BALLOONSHOW` callbacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NotifyStats {
    /// Requests for which `Shell_NotifyIconW` returned success.
    pub accepted: u32,
    /// `NIN_BALLOONSHOW` callbacks: the shell says it displayed the balloon.
    pub shown: u32,
    /// `NIN_BALLOONHIDE` callbacks.
    pub hidden: u32,
    /// `NIN_BALLOONTIMEOUT` callbacks.
    pub timed_out: u32,
    /// `NIN_BALLOONUSERCLICK` callbacks.
    pub clicked: u32,
    /// Whether the notification-area icon currently exists.
    pub icon_present: bool,
}

pub fn notify_stats() -> NotifyStats {
    NotifyStats {
        accepted: ACCEPTED.load(Ordering::SeqCst),
        shown: SHOWN.load(Ordering::SeqCst),
        hidden: HIDDEN.load(Ordering::SeqCst),
        timed_out: TIMED_OUT.load(Ordering::SeqCst),
        clicked: CLICKED.load(Ordering::SeqCst),
        icon_present: ICON_PRESENT.load(Ordering::SeqCst),
    }
}

struct Request {
    title: Vec<u16>,
    text: Vec<u16>,
}

fn unavailable(message: &str) -> ApiError {
    ApiError::headless("E_NOTIFY_UNAVAILABLE", message)
}

/// Copies at most `dst.len() - 1` UTF-16 units, never splitting a surrogate pair.
fn copy_units(dst: &mut [u16], src: &[u16]) {
    let mut n = src.len().min(dst.len() - 1);
    if n > 0 && n < src.len() && (0xD800..0xDC00).contains(&src[n - 1]) {
        n -= 1;
    }
    dst[..n].copy_from_slice(&src[..n]);
    dst[n] = 0;
}

/// Truncates to `units` UTF-16 units, marking the cut with "…".
fn fit(s: &str, units: usize) -> Vec<u16> {
    let all: Vec<u16> = s.encode_utf16().collect();
    if all.len() <= units {
        return all;
    }
    let mut n = units - 1;
    if (0xD800..0xDC00).contains(&all[n - 1]) {
        n -= 1;
    }
    let mut out = all[..n].to_vec();
    out.push(0x2026);
    out
}

fn base_data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ICON_ID,
        ..Default::default()
    }
}

fn remove_icon(hwnd: HWND) {
    if ICON_PRESENT.swap(false, Ordering::SeqCst) {
        unsafe {
            let _ = KillTimer(Some(hwnd), 1);
            let _ = Shell_NotifyIconW(NIM_DELETE, &base_data(hwnd));
        }
    }
}

fn show(hwnd: HWND, request: &Request) -> bool {
    unsafe {
        if !ICON_PRESENT.load(Ordering::SeqCst) {
            let mut nid = base_data(hwnd);
            nid.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE | NIF_SHOWTIP;
            nid.uCallbackMessage = WM_TRAY;
            nid.hIcon = LoadIconW(None, IDI_INFORMATION).unwrap_or_default();
            copy_units(&mut nid.szTip, &"Carat".encode_utf16().collect::<Vec<_>>());
            if !Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                return false;
            }
            ICON_PRESENT.store(true, Ordering::SeqCst);
            let mut ver = base_data(hwnd);
            ver.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &ver);
        }
        let mut nid = base_data(hwnd);
        nid.uFlags = NIF_INFO;
        nid.dwInfoFlags = NIIF_INFO;
        copy_units(&mut nid.szInfoTitle, &request.title);
        copy_units(&mut nid.szInfo, &request.text);
        if !Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool() {
            remove_icon(hwnd);
            return false;
        }
        SetTimer(Some(hwnd), 1, ICON_LIFETIME_MS, None);
        true
    }
}

unsafe extern "system" fn sink_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_REQUEST => {
                let request = &*(lp.0 as *const Request);
                LRESULT(show(hwnd, request) as isize)
            }
            WM_TRAY => {
                match (lp.0 as u32) & 0xFFFF {
                    NIN_BALLOONSHOW => {
                        SHOWN.fetch_add(1, Ordering::SeqCst);
                    }
                    NIN_BALLOONHIDE => {
                        HIDDEN.fetch_add(1, Ordering::SeqCst);
                    }
                    NIN_BALLOONTIMEOUT => {
                        TIMED_OUT.fetch_add(1, Ordering::SeqCst);
                        remove_icon(hwnd);
                    }
                    NIN_BALLOONUSERCLICK => {
                        CLICKED.fetch_add(1, Ordering::SeqCst);
                        remove_icon(hwnd);
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_TIMER | WM_REMOVE => {
                remove_icon(hwnd);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn sink_thread(ready: std::sync::mpsc::Sender<Option<isize>>) {
    unsafe {
        let created = (|| {
            let hinst = HINSTANCE(GetModuleHandleW(None).ok()?.0);
            let class = wide(NOTIFY_WINDOW_CLASS);
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(sink_proc),
                hInstance: hinst,
                lpszClassName: PCWSTR(class.as_ptr()),
                ..Default::default()
            };
            RegisterClassExW(&wc);
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class.as_ptr()),
                w!("Carat"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(hinst),
                None,
            )
            .ok()
        })();
        let _ = ready.send(created.map(|h| h.0 as isize));
        if created.is_none() {
            return;
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            DispatchMessageW(&msg);
        }
    }
}

fn sink() -> Option<HWND> {
    let mut guard = SINK.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new().name("carat-notify".into()).spawn(move || sink_thread(tx)).ok()?;
        *guard = rx.recv().ok().flatten();
    }
    guard.map(|h| HWND(h as *mut c_void))
}

/// The per-user switch "Get notifications from apps and other senders".
/// Read-only registry query; absent value means enabled.
fn toasts_disabled_by_user() -> bool {
    let mut data = 1u32;
    let mut size = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\PushNotifications"),
            w!("ToastEnabled"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut c_void),
            Some(&mut size),
        )
    };
    status.is_ok() && data == 0
}

/// `UI.NOTIFY`: queues a Windows notification and returns without waiting.
///
/// `Ok(())` means `Shell_NotifyIconW` accepted the balloon; it does not mean the
/// user saw it (Focus Assist / Do Not Disturb can still hold it back silently).
/// The title is cut to 63 and the body (prefixed with the program id) to 255
/// UTF-16 units, the limits of the balloon API. The notification disappears when
/// the process exits; see `notify_shutdown`.
pub fn notify(program: &ProgramLabel, title: &str, text: &str) -> ApiResult<()> {
    if !interactive_desktop_available() {
        return Err(unavailable("no interactive desktop session for a notification"));
    }
    if toasts_disabled_by_user() {
        return Err(unavailable("Windows notifications are turned off for this user"));
    }
    let hwnd = sink().ok_or_else(|| unavailable("the notification window could not be created"))?;
    let title = match inert_line(title, 100) {
        t if t.is_empty() => "Carat".to_string(),
        t => t,
    };
    let body = format!("[{}] {}", inert_line(&program.id, 40), inert_line(text, 500));
    let request = Request { title: fit(&title, TITLE_UNITS), text: fit(&body, TEXT_UNITS) };
    // Synchronous cross-thread send: `request` stays alive until the helper has
    // copied it into the shell structure.
    let accepted = unsafe {
        SendMessageW(hwnd, WM_REQUEST, Some(WPARAM(0)), Some(LPARAM(&request as *const Request as isize))).0 != 0
    };
    if accepted {
        ACCEPTED.fetch_add(1, Ordering::SeqCst);
        Ok(())
    } else {
        Err(unavailable("Windows refused the notification"))
    }
}

/// Removes the notification-area icon (and with it a balloon still on screen).
/// Waits up to `grace` for the shell to report that the balloon ended on its
/// own first. Meant to be called once by the Runtime before the process exits;
/// without it Windows leaves a stale icon until the pointer moves over it.
pub fn notify_shutdown(grace: Duration) {
    let end = Instant::now() + grace;
    while ICON_PRESENT.load(Ordering::SeqCst) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    let hwnd = *SINK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(h) = hwnd {
        unsafe {
            SendMessageW(HWND(h as *mut c_void), WM_REMOVE, None, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_marks_truncation_and_respects_surrogates() {
        assert_eq!(fit("abc", 3), "abc".encode_utf16().collect::<Vec<_>>());
        assert_eq!(String::from_utf16(&fit("abcd", 3)).unwrap(), "ab…");
        let s = "😀😀😀"; // 6 units
        let cut = fit(s, 4);
        assert!(String::from_utf16(&cut).is_ok());
        assert!(cut.len() <= 4);
    }

    #[test]
    fn copy_units_terminates() {
        let mut dst = [1u16; 4];
        copy_units(&mut dst, &[65, 66, 67, 68, 69]);
        assert_eq!(dst, [65, 66, 67, 0]);
    }
}
