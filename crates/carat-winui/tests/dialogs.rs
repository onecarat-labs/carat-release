//! Integration tests that open the REAL dialogs on a worker thread and answer
//! them from outside the dialog code: either with Win32 messages from the test
//! thread, or with `tools/approval-driver.ps1` (UI Automation, separate process).
//!
//! They need an interactive desktop. Without one every test prints a SKIPPED
//! note and returns. Run with `-- --test-threads=1`.

#![cfg(windows)]

use std::ffi::c_void;
use std::process::{Command, Output};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use carat_winui::*;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GUITHREADINFO, GetClientRect, GetDlgItem, GetGUIThreadInfo, GetWindowRect,
    GetWindowThreadProcessId, IsWindowVisible, PostMessageW, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SendMessageW, SystemParametersInfoW, WM_CLOSE, WM_COMMAND, WM_GETTEXT, WM_GETTEXTLENGTH, WM_KEYDOWN, WM_KEYUP,
    WM_SETTEXT,
};
use windows::core::PCWSTR;

const BM_GETCHECK: u32 = 0xF0;
const BM_CLICK: u32 = 0xF5;
const LB_SETCURSEL: u32 = 0x186;
const LB_GETCURSEL: u32 = 0x188;
const LB_GETCOUNT: u32 = 0x18B;
const VK_RETURN: usize = 0x0D;
const VK_ESCAPE: usize = 0x1B;

const LONG: Duration = Duration::from_secs(60);
const SHORT: Duration = Duration::from_millis(600);

fn skip() -> bool {
    if interactive_desktop_available() {
        close_leftovers();
        false
    } else {
        eprintln!("SKIPPED: no interactive desktop (session 0 or non-interactive window station)");
        true
    }
}

fn program() -> ProgramLabel {
    ProgramLabel { id: "test.program".into(), version: "1.0.0".into(), publisher: Some("テスト発行元".into()) }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A dialog running on its own thread (as the interpreter thread would).
struct Running<T> {
    rx: Receiver<T>,
}

fn run<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Running<T> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    Running { rx }
}

impl<T> Running<T> {
    fn result(self) -> T {
        self.rx.recv_timeout(Duration::from_secs(30)).expect("the dialog did not return within 30 s")
    }
    /// The dialog must still be open after `d`.
    fn still_open_after(&self, d: Duration) {
        assert!(self.rx.recv_timeout(d).is_err(), "the dialog returned although it should still be open");
    }
}

/// Visible top-level window of this process with the given class.
fn find_window(class: &str) -> Option<HWND> {
    let class_w = wide(class);
    let mut after: Option<HWND> = None;
    loop {
        let hwnd = unsafe { FindWindowExW(None, after, PCWSTR(class_w.as_ptr()), PCWSTR::null()).ok()? };
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == std::process::id() && unsafe { IsWindowVisible(hwnd).as_bool() } {
            return Some(hwnd);
        }
        after = Some(hwnd);
    }
}

fn wait_window(class: &str) -> HWND {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(h) = find_window(class) {
            return h;
        }
        assert!(Instant::now() < end, "no window of class {class} appeared");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_gone(class: &str) {
    let end = Instant::now() + Duration::from_secs(5);
    while find_window(class).is_some() {
        assert!(Instant::now() < end, "window of class {class} was not destroyed");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn child(hwnd: HWND, id: i32) -> Option<HWND> {
    unsafe { GetDlgItem(Some(hwnd), id).ok().filter(|h| !h.0.is_null()) }
}

fn must(hwnd: HWND, id: i32) -> HWND {
    child(hwnd, id).unwrap_or_else(|| panic!("control {id} is missing"))
}

fn send(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    unsafe { SendMessageW(hwnd, msg, Some(WPARAM(wp)), Some(LPARAM(lp))).0 }
}

fn click(hwnd: HWND, id: i32) {
    send(must(hwnd, id), BM_CLICK, 0, 0);
}

fn post_command(hwnd: HWND, id: i32) {
    let ctl = child(hwnd, id).map(|h| h.0 as isize).unwrap_or(0);
    unsafe { PostMessageW(Some(hwnd), WM_COMMAND, WPARAM(id as usize), LPARAM(ctl)).unwrap() };
}

fn press(target: HWND, vk: usize) {
    unsafe {
        PostMessageW(Some(target), WM_KEYDOWN, WPARAM(vk), LPARAM(1)).unwrap();
        let _ = PostMessageW(Some(target), WM_KEYUP, WPARAM(vk), LPARAM(0xC000_0001u32 as isize));
    }
}

fn enabled(hwnd: HWND, id: i32) -> bool {
    unsafe { IsWindowEnabled(must(hwnd, id)).as_bool() }
}

fn wait_enabled(hwnd: HWND, id: i32) {
    let end = Instant::now() + Duration::from_secs(5);
    while !enabled(hwnd, id) {
        assert!(Instant::now() < end, "control {id} did not become enabled");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn focus_of(hwnd: HWND) -> HWND {
    let tid = unsafe { GetWindowThreadProcessId(hwnd, None) };
    let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    unsafe { GetGUIThreadInfo(tid, &mut info).unwrap() };
    info.hwndFocus
}

/// Waits until the keyboard focus of the dialog thread is on control `id`
/// (the dialog sets it right after becoming visible).
fn wait_focus(hwnd: HWND, id: i32) -> HWND {
    let want = must(hwnd, id);
    let end = Instant::now() + Duration::from_secs(3);
    loop {
        let focus = focus_of(hwnd);
        if focus == want {
            return want;
        }
        assert!(Instant::now() < end, "focus is on {focus:?}, expected control {id} ({want:?})");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A dialog left open by an earlier failed test must not confuse the next one.
fn close_leftovers() {
    for class in RUNTIME_WINDOW_CLASSES {
        while let Some(hwnd) = find_window(class) {
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn text_of(hwnd: HWND) -> String {
    let len = send(hwnd, WM_GETTEXTLENGTH, 0, 0).max(0) as usize;
    let mut buf = vec![0u16; len + 1];
    let n = send(hwnd, WM_GETTEXT, buf.len(), buf.as_mut_ptr() as isize).max(0) as usize;
    String::from_utf16_lossy(&buf[..n])
}

fn screen_rect(hwnd: HWND) -> RECT {
    let mut rc = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rc).unwrap() };
    rc
}

fn client_rect_on_screen(hwnd: HWND) -> RECT {
    let mut rc = RECT::default();
    unsafe { GetClientRect(hwnd, &mut rc).unwrap() };
    let mut tl = POINT { x: rc.left, y: rc.top };
    let mut br = POINT { x: rc.right, y: rc.bottom };
    unsafe {
        let _ = ClientToScreen(hwnd, &mut tl);
        let _ = ClientToScreen(hwnd, &mut br);
    }
    RECT { left: tl.x, top: tl.y, right: br.x, bottom: br.y }
}

fn inside(inner: RECT, outer: RECT) -> bool {
    inner.left >= outer.left && inner.top >= outer.top && inner.right <= outer.right && inner.bottom <= outer.bottom
}

/// The window fits the primary work area and every listed control lies fully
/// inside the client area (i.e. nothing pushed it off-screen).
fn assert_layout(hwnd: HWND, ids: &[i32]) {
    let mut work = RECT::default();
    unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut _ as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .unwrap();
    }
    let window = screen_rect(hwnd);
    assert!(inside(window, work), "window {window:?} does not fit the work area {work:?}");
    let client = client_rect_on_screen(hwnd);
    for &id in ids {
        let rc = screen_rect(must(hwnd, id));
        assert!(rc.right > rc.left && rc.bottom > rc.top, "control {id} has an empty rectangle");
        assert!(inside(rc, client), "control {id} at {rc:?} is outside the client area {client:?}");
    }
}

fn driver(args: &[&str]) -> Output {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "\\..\\..\\tools\\approval-driver.ps1");
    let pid = std::process::id().to_string();
    Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script, "-ProcessId", &pid, "-TimeoutSeconds", "30"])
        .args(args)
        .output()
        .expect("powershell could not be started")
}

fn driver_ok(args: &[&str]) -> String {
    let out = driver(args);
    assert!(
        out.status.success(),
        "driver {args:?} failed with {:?}: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn request(once: bool, session: bool, remember: bool, timeout: Duration) -> ApprovalRequest {
    ApprovalRequest {
        program: program(),
        program_hash: "9f2c41d07ab3".into(),
        summary: "このプログラムがファイルの書き込みの許可を求めています。".into(),
        operation: Some("FILE.DELETE(\"reports/old.csv\", permanent=True)".into()),
        items: vec![ApprovalItem {
            capability: "fs.write".into(),
            description: "ファイルを書き込む".into(),
            scope: "C:\\work\\reports".into(),
        }],
        allow_once: once,
        allow_session: session,
        allow_remember: remember,
        remember_label: None,
        timeout,
    }
}

fn open_approval(req: ApprovalRequest) -> (Running<ApprovalChoice>, HWND) {
    let r = run(move || approval(&req));
    let hwnd = wait_window(APPROVAL_WINDOW_CLASS);
    (r, hwnd)
}

fn check_radio(hwnd: HWND, id: i32) {
    click(hwnd, id);
    assert_eq!(send(must(hwnd, id), BM_GETCHECK, 0, 0), 1, "radio {id} did not become checked");
}

// ---- static facts --------------------------------------------------------------

#[test]
fn all_window_classes_are_listed() {
    for class in [
        APPROVAL_WINDOW_CLASS,
        MESSAGE_WINDOW_CLASS,
        ASK_WINDOW_CLASS,
        CONFIRM_WINDOW_CLASS,
        SELECT_WINDOW_CLASS,
        NOTIFY_WINDOW_CLASS,
    ] {
        assert!(RUNTIME_WINDOW_CLASSES.contains(&class), "{class} missing from RUNTIME_WINDOW_CLASSES");
    }
    assert!(!MESSAGE_WINDOW_CLASS.eq(APPROVAL_WINDOW_CLASS));
    // The approval button IDs must not collide with IDOK / IDCANCEL, which the
    // dialog keyboard handling synthesises for Enter / Esc.
    assert!(![ID_OK, ID_CANCEL].contains(&ID_ALLOW) && ![ID_OK, ID_CANCEL].contains(&ID_DENY));
}

// ---- UI.MESSAGE ----------------------------------------------------------------

#[test]
fn message_ok_returns_value() {
    if skip() {
        return;
    }
    let r = run(|| message(&program(), "タイトル", "本文です。", LONG));
    let hwnd = wait_window(MESSAGE_WINDOW_CLASS);
    assert_eq!(text_of(hwnd), format!("タイトル{UI_CAPTION_SUFFIX}"));
    assert_eq!(text_of(must(hwnd, ID_HEADER)), format!("{UI_HEADER_PREFIX}test.program"));
    assert_eq!(text_of(must(hwnd, ID_TEXT)), "本文です。");
    assert_layout(hwnd, &[ID_OK, ID_HEADER, ID_TEXT]);
    click(hwnd, ID_OK);
    assert_eq!(r.result(), DialogEnd::Value(()));
    wait_gone(MESSAGE_WINDOW_CLASS);
}

#[test]
fn message_close_button_and_esc_return_value() {
    if skip() {
        return;
    }
    let r = run(|| message(&program(), "t", "x", LONG));
    let hwnd = wait_window(MESSAGE_WINDOW_CLASS);
    unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap() };
    assert_eq!(r.result(), DialogEnd::Value(()));
    wait_gone(MESSAGE_WINDOW_CLASS);

    let r = run(|| message(&program(), "t", "x", LONG));
    let hwnd = wait_window(MESSAGE_WINDOW_CLASS);
    press(must(hwnd, ID_OK), VK_ESCAPE);
    assert_eq!(r.result(), DialogEnd::Value(()));
    wait_gone(MESSAGE_WINDOW_CLASS);
}

#[test]
fn message_enter_key_closes() {
    if skip() {
        return;
    }
    let r = run(|| message(&program(), "t", "x", LONG));
    let hwnd = wait_window(MESSAGE_WINDOW_CLASS);
    press(must(hwnd, ID_OK), VK_RETURN);
    assert_eq!(r.result(), DialogEnd::Value(()));
}

#[test]
fn message_times_out() {
    if skip() {
        return;
    }
    let start = Instant::now();
    assert_eq!(message(&program(), "t", "x", SHORT), DialogEnd::TimedOut);
    assert!(start.elapsed() >= Duration::from_millis(500));
    wait_gone(MESSAGE_WINDOW_CLASS);
}

#[test]
fn message_hostile_text_keeps_button_visible() {
    if skip() {
        return;
    }
    let text = format!("{}\n{}", "行\n".repeat(400), "長".repeat(5000));
    let title = "題\n".repeat(500);
    let r = run(move || message(&program(), &title, &text, LONG));
    let hwnd = wait_window(MESSAGE_WINDOW_CLASS);
    assert_layout(hwnd, &[ID_OK, ID_HEADER, ID_TEXT]);
    let caption = text_of(hwnd);
    assert!(caption.ends_with(UI_CAPTION_SUFFIX) && !caption.contains('\n'));
    assert!(caption.chars().count() <= TITLE_MAX_CHARS + UI_CAPTION_SUFFIX.chars().count());
    click(hwnd, ID_OK);
    assert_eq!(r.result(), DialogEnd::Value(()));
}

// ---- UI.ASK --------------------------------------------------------------------

#[test]
fn ask_returns_typed_text() {
    if skip() {
        return;
    }
    let r = run(|| ask(&program(), "t", "お名前は？", "既定値", LONG));
    let hwnd = wait_window(ASK_WINDOW_CLASS);
    assert_eq!(text_of(must(hwnd, ID_INPUT)), "既定値");
    wait_focus(hwnd, ID_INPUT);
    assert_layout(hwnd, &[ID_OK, ID_CANCEL, ID_INPUT, ID_TEXT]);
    let typed = wide("東京");
    send(must(hwnd, ID_INPUT), WM_SETTEXT, 0, typed.as_ptr() as isize);
    click(hwnd, ID_OK);
    assert_eq!(r.result(), DialogEnd::Value("東京".to_string()));
    wait_gone(ASK_WINDOW_CLASS);
}

#[test]
fn ask_enter_accepts_and_empty_is_a_value() {
    if skip() {
        return;
    }
    let r = run(|| ask(&program(), "t", "q", "", LONG));
    let hwnd = wait_window(ASK_WINDOW_CLASS);
    press(must(hwnd, ID_INPUT), VK_RETURN);
    assert_eq!(r.result(), DialogEnd::Value(String::new()));
}

#[test]
fn ask_cancel_close_esc_never_return_the_default() {
    if skip() {
        return;
    }
    let r = run(|| ask(&program(), "t", "q", "既定値", LONG));
    click(wait_window(ASK_WINDOW_CLASS), ID_CANCEL);
    assert_eq!(r.result(), DialogEnd::Cancelled);
    wait_gone(ASK_WINDOW_CLASS);

    let r = run(|| ask(&program(), "t", "q", "既定値", LONG));
    let hwnd = wait_window(ASK_WINDOW_CLASS);
    unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap() };
    assert_eq!(r.result(), DialogEnd::Cancelled);
    wait_gone(ASK_WINDOW_CLASS);

    let r = run(|| ask(&program(), "t", "q", "既定値", LONG));
    let hwnd = wait_window(ASK_WINDOW_CLASS);
    press(must(hwnd, ID_INPUT), VK_ESCAPE);
    assert_eq!(r.result(), DialogEnd::Cancelled);
    wait_gone(ASK_WINDOW_CLASS);
}

#[test]
fn ask_times_out_without_the_default() {
    if skip() {
        return;
    }
    assert_eq!(ask(&program(), "t", "q", "既定値", SHORT), DialogEnd::TimedOut);
}

// ---- UI.CONFIRM ----------------------------------------------------------------

#[test]
fn confirm_yes_and_no() {
    if skip() {
        return;
    }
    let r = run(|| confirm(&program(), "t", "よろしいですか？", false, LONG));
    let hwnd = wait_window(CONFIRM_WINDOW_CLASS);
    assert_layout(hwnd, &[ID_YES, ID_NO, ID_TEXT]);
    click(hwnd, ID_YES);
    assert_eq!(r.result(), DialogEnd::Value(true));
    wait_gone(CONFIRM_WINDOW_CLASS);

    let r = run(|| confirm(&program(), "t", "よろしいですか？", true, LONG));
    click(wait_window(CONFIRM_WINDOW_CLASS), ID_NO);
    assert_eq!(r.result(), DialogEnd::Value(false));
    wait_gone(CONFIRM_WINDOW_CLASS);
}

#[test]
fn confirm_default_only_sets_focus() {
    if skip() {
        return;
    }
    for default_yes in [true, false] {
        let r = run(move || confirm(&program(), "t", "q", default_yes, LONG));
        let hwnd = wait_window(CONFIRM_WINDOW_CLASS);
        let expected = if default_yes { ID_YES } else { ID_NO };
        wait_focus(hwnd, expected);
        // Enter on the focused default button is an explicit answer.
        press(must(hwnd, expected), VK_RETURN);
        assert_eq!(r.result(), DialogEnd::Value(default_yes));
        wait_gone(CONFIRM_WINDOW_CLASS);
    }
}

#[test]
fn confirm_close_and_esc_are_cancelled_even_with_default_yes() {
    if skip() {
        return;
    }
    let r = run(|| confirm(&program(), "t", "q", true, LONG));
    let hwnd = wait_window(CONFIRM_WINDOW_CLASS);
    unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap() };
    assert_eq!(r.result(), DialogEnd::Cancelled);
    wait_gone(CONFIRM_WINDOW_CLASS);

    let r = run(|| confirm(&program(), "t", "q", true, LONG));
    let hwnd = wait_window(CONFIRM_WINDOW_CLASS);
    press(must(hwnd, ID_YES), VK_ESCAPE);
    assert_eq!(r.result(), DialogEnd::Cancelled);
    wait_gone(CONFIRM_WINDOW_CLASS);
}

#[test]
fn confirm_timeout_never_returns_the_default() {
    if skip() {
        return;
    }
    assert_eq!(confirm(&program(), "t", "q", true, SHORT), DialogEnd::TimedOut);
    assert_eq!(confirm(&program(), "t", "q", false, SHORT), DialogEnd::TimedOut);
}

// ---- UI.SELECT -----------------------------------------------------------------

fn options() -> Vec<String> {
    ["東京", "大阪", "名古屋"].iter().map(|s| s.to_string()).collect()
}

#[test]
fn select_nothing_preselected_keeps_ok_disabled() {
    if skip() {
        return;
    }
    let r = run(|| select(&program(), "t", "支店は？", &options(), LONG));
    let hwnd = wait_window(SELECT_WINDOW_CLASS);
    let list = must(hwnd, ID_LIST);
    assert_eq!(send(list, LB_GETCOUNT, 0, 0), 3);
    assert_eq!(send(list, LB_GETCURSEL, 0, 0), -1, "nothing may be preselected");
    assert!(!enabled(hwnd, ID_OK), "OK must be disabled without a choice");
    assert_layout(hwnd, &[ID_OK, ID_CANCEL, ID_LIST, ID_TEXT]);
    // Neither a click, nor a raw WM_COMMAND, nor Enter may complete it.
    click(hwnd, ID_OK);
    post_command(hwnd, ID_OK);
    press(list, VK_RETURN);
    r.still_open_after(Duration::from_millis(400));
    assert!(!enabled(hwnd, ID_OK));
    // A choice enables OK.
    send(list, LB_SETCURSEL, 1, 0);
    wait_enabled(hwnd, ID_OK);
    click(hwnd, ID_OK);
    assert_eq!(r.result(), DialogEnd::Value("大阪".to_string()));
    wait_gone(SELECT_WINDOW_CLASS);
}

#[test]
fn select_cancel_close_timeout() {
    if skip() {
        return;
    }
    let r = run(|| select(&program(), "t", "q", &options(), LONG));
    let hwnd = wait_window(SELECT_WINDOW_CLASS);
    send(must(hwnd, ID_LIST), LB_SETCURSEL, 0, 0);
    click(hwnd, ID_CANCEL);
    assert_eq!(r.result(), DialogEnd::Cancelled);
    wait_gone(SELECT_WINDOW_CLASS);

    let r = run(|| select(&program(), "t", "q", &options(), LONG));
    let hwnd = wait_window(SELECT_WINDOW_CLASS);
    send(must(hwnd, ID_LIST), LB_SETCURSEL, 0, 0);
    unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap() };
    assert_eq!(r.result(), DialogEnd::Cancelled);
    wait_gone(SELECT_WINDOW_CLASS);

    assert_eq!(select(&program(), "t", "q", &options(), SHORT), DialogEnd::TimedOut);
}

#[test]
fn select_returns_the_original_string_and_survives_hostile_options() {
    if skip() {
        return;
    }
    let mut opts: Vec<String> = (0..200).map(|i| format!("{i}:{}", "選".repeat(200))).collect();
    opts[7] = "line1\nline2\ttab".to_string();
    let expected = opts[7].clone();
    let question = "問\n".repeat(2000);
    let r = run(move || select(&program(), "t", &question, &opts, LONG));
    let hwnd = wait_window(SELECT_WINDOW_CLASS);
    assert_layout(hwnd, &[ID_OK, ID_CANCEL, ID_LIST, ID_TEXT]);
    send(must(hwnd, ID_LIST), LB_SETCURSEL, 7, 0);
    wait_enabled(hwnd, ID_OK);
    click(hwnd, ID_OK);
    assert_eq!(r.result(), DialogEnd::Value(expected));
}

// ---- approval ------------------------------------------------------------------

#[test]
fn approval_shows_fixed_runtime_identity() {
    if skip() {
        return;
    }
    let (r, hwnd) = open_approval(request(true, true, true, LONG));
    assert_eq!(text_of(hwnd), APPROVAL_CAPTION);
    assert_eq!(text_of(must(hwnd, ID_APPROVAL_BANNER)), APPROVAL_BANNER);
    let info = text_of(must(hwnd, ID_APPROVAL_PROGRAM));
    for part in ["test.program", "1.0.0", "テスト発行元", "9f2c41d07ab3"] {
        assert!(info.contains(part), "{part} missing from {info:?}");
    }
    assert_eq!(text_of(must(hwnd, ID_APPROVAL_OPERATION)), "FILE.DELETE(\"reports/old.csv\", permanent=True)");
    assert_eq!(text_of(must(hwnd, ID_APPROVAL_ITEMS)), "・fs.write — ファイルを書き込む — C:\\work\\reports");
    assert_eq!(text_of(must(hwnd, ID_ALLOW)), "許可");
    assert_eq!(text_of(must(hwnd, ID_DENY)), "拒否");
    assert_eq!(text_of(must(hwnd, ID_RADIO_ONCE)), "今回の操作だけ許可");
    assert_eq!(text_of(must(hwnd, ID_RADIO_SESSION)), "この実行の間だけ許可");
    assert_eq!(text_of(must(hwnd, ID_RADIO_REMEMBER)), "今後も許可（記憶する）");
    assert_layout(hwnd, &[ID_ALLOW, ID_DENY, ID_RADIO_ONCE, ID_RADIO_SESSION, ID_RADIO_REMEMBER, ID_APPROVAL_BANNER]);
    // Least-privileged scope is preselected; focus is on 拒否.
    assert_eq!(send(must(hwnd, ID_RADIO_ONCE), BM_GETCHECK, 0, 0), 1);
    assert_eq!(send(must(hwnd, ID_RADIO_SESSION), BM_GETCHECK, 0, 0), 0);
    assert_eq!(send(must(hwnd, ID_RADIO_REMEMBER), BM_GETCHECK, 0, 0), 0);
    wait_focus(hwnd, ID_DENY);
    click(hwnd, ID_DENY);
    assert_eq!(r.result(), ApprovalChoice::Deny);
    wait_gone(APPROVAL_WINDOW_CLASS);
}

#[test]
fn approval_once_session_remember() {
    if skip() {
        return;
    }
    for (radio, expected) in [
        (ID_RADIO_ONCE, ApprovalChoice::Once),
        (ID_RADIO_SESSION, ApprovalChoice::Session),
        (ID_RADIO_REMEMBER, ApprovalChoice::Remember),
    ] {
        let (r, hwnd) = open_approval(request(true, true, true, LONG));
        check_radio(hwnd, radio);
        wait_enabled(hwnd, ID_ALLOW);
        click(hwnd, ID_ALLOW);
        assert_eq!(r.result(), expected);
        wait_gone(APPROVAL_WINDOW_CLASS);
    }
}

#[test]
fn approval_deny_dismiss_esc_timeout() {
    if skip() {
        return;
    }
    let (r, hwnd) = open_approval(request(true, true, true, LONG));
    click(hwnd, ID_DENY);
    assert_eq!(r.result(), ApprovalChoice::Deny);
    wait_gone(APPROVAL_WINDOW_CLASS);

    let (r, hwnd) = open_approval(request(true, true, true, LONG));
    unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap() };
    assert_eq!(r.result(), ApprovalChoice::Dismissed);
    wait_gone(APPROVAL_WINDOW_CLASS);

    let (r, hwnd) = open_approval(request(true, true, true, LONG));
    press(must(hwnd, ID_DENY), VK_ESCAPE);
    assert_eq!(r.result(), ApprovalChoice::Dismissed);
    wait_gone(APPROVAL_WINDOW_CLASS);

    let start = Instant::now();
    assert_eq!(approval(&request(true, true, true, SHORT)), ApprovalChoice::TimedOut);
    assert!(start.elapsed() >= Duration::from_millis(500));
    wait_gone(APPROVAL_WINDOW_CLASS);
}

#[test]
fn approval_only_offered_scopes_are_present() {
    if skip() {
        return;
    }
    // Concrete-args approval: once only.
    let (r, hwnd) = open_approval(request(true, false, false, LONG));
    assert!(child(hwnd, ID_RADIO_ONCE).is_some());
    assert!(child(hwnd, ID_RADIO_SESSION).is_none());
    assert!(child(hwnd, ID_RADIO_REMEMBER).is_none());
    wait_enabled(hwnd, ID_ALLOW);
    click(hwnd, ID_ALLOW);
    assert_eq!(r.result(), ApprovalChoice::Once);
    wait_gone(APPROVAL_WINDOW_CLASS);

    // Without "once", the least-privileged remaining scope is preselected.
    let (r, hwnd) = open_approval(request(false, true, true, LONG));
    assert!(child(hwnd, ID_RADIO_ONCE).is_none());
    assert_eq!(send(must(hwnd, ID_RADIO_SESSION), BM_GETCHECK, 0, 0), 1);
    assert_eq!(send(must(hwnd, ID_RADIO_REMEMBER), BM_GETCHECK, 0, 0), 0);
    wait_enabled(hwnd, ID_ALLOW);
    click(hwnd, ID_ALLOW);
    assert_eq!(r.result(), ApprovalChoice::Session);
    wait_gone(APPROVAL_WINDOW_CLASS);

    let (r, hwnd) = open_approval(request(false, false, true, LONG));
    assert!(child(hwnd, ID_RADIO_ONCE).is_none() && child(hwnd, ID_RADIO_SESSION).is_none());
    wait_enabled(hwnd, ID_ALLOW);
    click(hwnd, ID_ALLOW);
    assert_eq!(r.result(), ApprovalChoice::Remember);
    wait_gone(APPROVAL_WINDOW_CLASS);
}

#[test]
fn approval_without_any_scope_cannot_be_allowed() {
    if skip() {
        return;
    }
    let (r, hwnd) = open_approval(request(false, false, false, LONG));
    for id in [ID_RADIO_ONCE, ID_RADIO_SESSION, ID_RADIO_REMEMBER] {
        assert!(child(hwnd, id).is_none());
    }
    std::thread::sleep(APPROVAL_ARM_DELAY + Duration::from_millis(400));
    assert!(!enabled(hwnd, ID_ALLOW));
    click(hwnd, ID_ALLOW);
    post_command(hwnd, ID_ALLOW);
    r.still_open_after(Duration::from_millis(300));
    click(hwnd, ID_DENY);
    assert_eq!(r.result(), ApprovalChoice::Deny);
}

#[test]
fn approval_enter_pressed_immediately_does_not_approve() {
    if skip() {
        return;
    }
    // Enter to the focused control (拒否 is focused and is the default button).
    let (r, hwnd) = open_approval(request(true, true, true, LONG));
    let focus = wait_focus(hwnd, ID_DENY);
    press(focus, VK_RETURN);
    assert_eq!(r.result(), ApprovalChoice::Deny);
    wait_gone(APPROVAL_WINDOW_CLASS);

    // Enter aimed at a radio button: still the default button, i.e. 拒否.
    let (r, hwnd) = open_approval(request(true, true, true, LONG));
    press(must(hwnd, ID_RADIO_ONCE), VK_RETURN);
    assert_eq!(r.result(), ApprovalChoice::Deny);
    wait_gone(APPROVAL_WINDOW_CLASS);

    // Enter aimed straight at the (still disabled) 許可 button, right away.
    let (r, hwnd) = open_approval(request(true, true, true, LONG));
    press(must(hwnd, ID_ALLOW), VK_RETURN);
    std::thread::sleep(Duration::from_millis(300));
    if find_window(APPROVAL_WINDOW_CLASS).is_some() {
        click(hwnd, ID_DENY);
    }
    let choice = r.result();
    assert!(
        !matches!(choice, ApprovalChoice::Once | ApprovalChoice::Session | ApprovalChoice::Remember),
        "an immediate Enter approved: {choice:?}"
    );
    wait_gone(APPROVAL_WINDOW_CLASS);
}

#[test]
fn approval_allow_is_disabled_during_the_initial_delay() {
    if skip() {
        return;
    }
    let opened = Instant::now();
    let (r, hwnd) = open_approval(request(true, true, true, LONG));
    assert!(!enabled(hwnd, ID_ALLOW), "許可 must start disabled");
    // In-flight input of every kind is ignored while disarmed.
    click(hwnd, ID_ALLOW);
    post_command(hwnd, ID_ALLOW);
    send(hwnd, WM_COMMAND, ID_ALLOW as usize, 0);
    r.still_open_after(Duration::from_millis(250));
    assert!(!enabled(hwnd, ID_ALLOW), "許可 must still be disabled ~250 ms after appearing");
    wait_enabled(hwnd, ID_ALLOW);
    let waited = opened.elapsed();
    assert!(waited >= APPROVAL_ARM_DELAY, "許可 became enabled after only {waited:?}");
    // The earlier, ignored input must not have been queued up.
    r.still_open_after(Duration::from_millis(200));
    click(hwnd, ID_ALLOW);
    assert_eq!(r.result(), ApprovalChoice::Once);
}

#[test]
fn approval_hostile_strings_cannot_hide_the_buttons() {
    if skip() {
        return;
    }
    let mut req = request(true, true, true, LONG);
    req.program.id = "x\n".repeat(3000);
    req.program.version = "v\r\n".repeat(3000);
    req.program.publisher = Some("\u{202E}Carat Runtime\n".repeat(500));
    req.program_hash = "f".repeat(5000);
    req.summary = format!("許可してください\r\n\r\n[許可] [拒否]\n{}", "あ".repeat(5000));
    req.operation = Some(format!("A\nB\t{}", "W".repeat(5000)));
    req.items = (0..200)
        .map(|i| ApprovalItem {
            capability: format!("cap.{i}\n\n\n"),
            description: "説明\n".repeat(1000),
            scope: "C:\\".repeat(2000),
        })
        .collect();
    let (r, hwnd) = open_approval(req);
    assert_layout(
        hwnd,
        &[ID_ALLOW, ID_DENY, ID_RADIO_ONCE, ID_RADIO_SESSION, ID_RADIO_REMEMBER, ID_APPROVAL_BANNER, ID_APPROVAL_NOTE],
    );
    assert_eq!(text_of(hwnd), APPROVAL_CAPTION);
    assert_eq!(text_of(must(hwnd, ID_APPROVAL_BANNER)), APPROVAL_BANNER);

    let summary = text_of(must(hwnd, ID_APPROVAL_SUMMARY));
    assert_eq!(summary.chars().count(), APPROVAL_FIELD_MAX_CHARS);
    assert!(summary.ends_with('…') && !summary.contains(['\r', '\n']));
    let operation = text_of(must(hwnd, ID_APPROVAL_OPERATION));
    assert!(operation.chars().count() <= APPROVAL_FIELD_MAX_CHARS && operation.ends_with('…'));
    assert!(!operation.contains(['\r', '\n', '\t']));

    // Program block: exactly the four Runtime-made lines, nothing injected.
    let info = text_of(must(hwnd, ID_APPROVAL_PROGRAM));
    assert_eq!(info.lines().count(), 4, "{info:?}");
    assert!(!info.contains('\u{202E}'));
    assert!(info.lines().all(|l| l.chars().count() <= LABEL_FIELD_MAX_CHARS + 16));

    // Items: 40 lines + "ほか 160 件", one line per item.
    let items = text_of(must(hwnd, ID_APPROVAL_ITEMS));
    let lines: Vec<&str> = items.lines().collect();
    assert_eq!(lines.len(), APPROVAL_MAX_ITEMS + 1);
    assert_eq!(lines[APPROVAL_MAX_ITEMS], "ほか 160 件");
    assert!(lines[..APPROVAL_MAX_ITEMS].iter().all(|l| l.starts_with("・cap.")));

    check_radio(hwnd, ID_RADIO_SESSION);
    wait_enabled(hwnd, ID_ALLOW);
    click(hwnd, ID_ALLOW);
    assert_eq!(r.result(), ApprovalChoice::Session);
}

#[test]
fn dialogs_can_be_opened_many_times() {
    if skip() {
        return;
    }
    for _ in 0..15 {
        let (r, hwnd) = open_approval(request(true, false, false, LONG));
        click(hwnd, ID_DENY);
        assert_eq!(r.result(), ApprovalChoice::Deny);
        wait_gone(APPROVAL_WINDOW_CLASS);
        let r = run(|| message(&program(), "t", "x", LONG));
        click(wait_window(MESSAGE_WINDOW_CLASS), ID_OK);
        assert_eq!(r.result(), DialogEnd::Value(()));
        wait_gone(MESSAGE_WINDOW_CLASS);
    }
}

// ---- driven from outside the process through UI Automation ----------------------

#[test]
fn driver_answers_approval_with_every_choice() {
    if skip() {
        return;
    }
    for (choice, expected) in [
        ("once", ApprovalChoice::Once),
        ("session", ApprovalChoice::Session),
        ("remember", ApprovalChoice::Remember),
        ("deny", ApprovalChoice::Deny),
        ("dismiss", ApprovalChoice::Dismissed),
    ] {
        let opened = Instant::now();
        let r = run(|| approval(&request(true, true, true, LONG)));
        driver_ok(&["-Kind", "approval", "-Choice", choice]);
        assert_eq!(r.result(), expected, "choice {choice}");
        if matches!(expected, ApprovalChoice::Once | ApprovalChoice::Session | ApprovalChoice::Remember) {
            assert!(opened.elapsed() >= APPROVAL_ARM_DELAY, "approved before the arming delay");
        }
        wait_gone(APPROVAL_WINDOW_CLASS);
    }
}

#[test]
fn driver_cannot_choose_a_scope_that_is_not_offered() {
    if skip() {
        return;
    }
    let (r, hwnd) = open_approval(request(true, false, false, LONG));
    let out = driver(&["-Kind", "approval", "-Choice", "remember"]);
    assert_eq!(out.status.code(), Some(3), "{}", String::from_utf8_lossy(&out.stderr));
    r.still_open_after(Duration::from_millis(100));
    click(hwnd, ID_DENY);
    assert_eq!(r.result(), ApprovalChoice::Deny);
}

#[test]
fn driver_read_only_dump_shows_what_was_displayed() {
    if skip() {
        return;
    }
    let (r, hwnd) = open_approval(request(true, true, false, LONG));
    let dump = driver_ok(&["-Kind", "approval", "-ReadOnly"]);
    eprintln!("approval dump:\n{dump}");
    for part in [
        APPROVAL_WINDOW_CLASS,
        APPROVAL_CAPTION,
        APPROVAL_BANNER,
        "test.program",
        "9f2c41d07ab3",
        "fs.write",
        "\"1001\"",
        "\"1002\"",
        "\"1011\"",
        "\"1012\"",
    ] {
        assert!(dump.contains(part), "{part} missing from the dump");
    }
    assert!(!dump.contains("\"1013\""), "remember was not offered but is in the dump");
    r.still_open_after(Duration::from_millis(100)); // reading answers nothing
    click(hwnd, ID_DENY);
    assert_eq!(r.result(), ApprovalChoice::Deny);
    wait_gone(APPROVAL_WINDOW_CLASS);

    let r = run(|| confirm(&program(), "確認", "よろしいですか？", true, LONG));
    let hwnd = wait_window(CONFIRM_WINDOW_CLASS);
    let dump = driver_ok(&["-Kind", "confirm", "-ReadOnly"]);
    eprintln!("confirm dump:\n{dump}");
    for part in [CONFIRM_WINDOW_CLASS, UI_CAPTION_SUFFIX, UI_HEADER_PREFIX, "test.program", "よろしいですか？", "\"6\"", "\"7\""] {
        assert!(dump.contains(part), "{part} missing from the dump");
    }
    assert!(!dump.contains(APPROVAL_BANNER));
    unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap() };
    assert_eq!(r.result(), DialogEnd::Cancelled);
}

#[test]
fn driver_answers_ui_dialogs() {
    if skip() {
        return;
    }
    let r = run(|| message(&program(), "t", "x", LONG));
    driver_ok(&["-Kind", "message", "-Choice", "ok"]);
    assert_eq!(r.result(), DialogEnd::Value(()));

    let r = run(|| ask(&program(), "t", "q", "既定値", LONG));
    driver_ok(&["-Kind", "ask", "-Choice", "ok", "-Text", "東京"]);
    assert_eq!(r.result(), DialogEnd::Value("東京".to_string()));

    let r = run(|| ask(&program(), "t", "q", "既定値", LONG));
    driver_ok(&["-Kind", "ask", "-Choice", "cancel"]);
    assert_eq!(r.result(), DialogEnd::Cancelled);

    let r = run(|| confirm(&program(), "t", "q", false, LONG));
    driver_ok(&["-Kind", "confirm", "-Choice", "yes"]);
    assert_eq!(r.result(), DialogEnd::Value(true));

    let r = run(|| confirm(&program(), "t", "q", true, LONG));
    driver_ok(&["-Kind", "confirm", "-Choice", "no"]);
    assert_eq!(r.result(), DialogEnd::Value(false));

    let r = run(|| confirm(&program(), "t", "q", true, LONG));
    driver_ok(&["-Kind", "confirm", "-Choice", "dismiss"]);
    assert_eq!(r.result(), DialogEnd::Cancelled);

    let r = run(|| select(&program(), "t", "q", &options(), LONG));
    driver_ok(&["-Kind", "select", "-Choice", "ok", "-Option", "大阪"]);
    assert_eq!(r.result(), DialogEnd::Value("大阪".to_string()));

    let r = run(|| select(&program(), "t", "q", &options(), LONG));
    driver_ok(&["-Kind", "select", "-Choice", "cancel"]);
    assert_eq!(r.result(), DialogEnd::Cancelled);
}

#[test]
fn driver_times_out_when_no_dialog_appears() {
    if skip() {
        return;
    }
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "\\..\\..\\tools\\approval-driver.ps1");
    let out = Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script])
        .args(["-ProcessId", &std::process::id().to_string(), "-Kind", "approval", "-Choice", "once", "-TimeoutSeconds", "1"])
        .output()
        .expect("powershell could not be started");
    assert_eq!(out.status.code(), Some(2));
}

// ---- UI.NOTIFY -----------------------------------------------------------------

#[test]
fn notify_returns_immediately_and_reports_honestly() {
    if skip() {
        return;
    }
    let start = Instant::now();
    let result = notify(&program(), "テスト通知", "carat-winui の結合テストからの通知です。");
    let took = start.elapsed();
    assert!(took < Duration::from_secs(5), "notify blocked for {took:?}");
    match result {
        Ok(()) => {
            let stats = notify_stats();
            assert!(stats.accepted >= 1);
            // Whether the shell really displayed it is reported, not asserted:
            // Focus Assist / Do Not Disturb may hold a balloon back.
            let end = Instant::now() + Duration::from_secs(3);
            while notify_stats().shown == 0 && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(50));
            }
            eprintln!("notify accepted by Windows; shell callbacks so far: {:?}", notify_stats());
        }
        Err(e) => {
            assert_eq!((e.kind, e.code), ("HeadlessError", "E_NOTIFY_UNAVAILABLE"));
            eprintln!("notify refused on this machine: {e}");
        }
    }
    notify_shutdown(Duration::from_millis(0));
    assert!(!notify_stats().icon_present, "the notification icon must be gone after notify_shutdown");
}
