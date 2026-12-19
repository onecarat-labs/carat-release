//! End-to-end tests of the WINDOW layer against the real test application
//! (`tools/testapp`) through real UI Automation. No mocks.
//!
//! The tests need an interactive, unlocked desktop. Without one they FAIL (a test
//! that did nothing must not be reported as passed); set
//! `CARAT_TEST_ALLOW_UI_SKIP=1` to skip them deliberately. Run with `cargo test -p carat-winuia -- --test-threads=1 --nocapture`.

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use carat_winuia::{
    ApiError, ControlDecl, Selector, TargetDecl, WindowInfo, WindowPolicy, WindowSession, validate_target,
};

const TITLE: &str = "Carat Test App";
const MAX: usize = 1024 * 1024;

static SERIAL: Mutex<()> = Mutex::new(());

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").canonicalize().expect("repo root")
}

/// Path of the test application; built with tools/testapp/build.ps1 when missing.
fn testapp_exe() -> PathBuf {
    let dir = repo_root().join("tools").join("testapp");
    let exe = dir.join("bin").join("CaratTestApp.exe");
    if !exe.exists() {
        let status = Command::new("powershell.exe")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(dir.join("build.ps1"))
            .status()
            .expect("run build.ps1");
        assert!(status.success(), "tools/testapp/build.ps1 failed");
    }
    assert!(exe.exists(), "test app was not built");
    let s = exe.to_string_lossy().into_owned();
    PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s))
}

fn interactive_desktop() -> bool {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::StationsAndDesktops::{
        GetProcessWindowStation, GetUserObjectInformationW, UOI_FLAGS, USEROBJECTFLAGS,
    };
    // SAFETY: plain queries with a correctly sized out buffer.
    unsafe {
        let Ok(station) = GetProcessWindowStation() else { return false };
        let mut flags = USEROBJECTFLAGS::default();
        let ok = GetUserObjectInformationW(
            HANDLE(station.0),
            UOI_FLAGS,
            Some(&mut flags as *mut _ as *mut core::ffi::c_void),
            std::mem::size_of::<USEROBJECTFLAGS>() as u32,
            None,
        );
        ok.is_ok() && (flags.dwFlags & 1) != 0 // WSF_VISIBLE
    }
}

/// Name of the desktop that currently receives input: "Default" for an unlocked
/// session. A locked screen or a UAC prompt shows another desktop, which this process
/// cannot open (None).
fn input_desktop_name() -> Option<String> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS, GetUserObjectInformationW, OpenInputDesktop, UOI_NAME,
    };
    // SAFETY: plain queries with a correctly sized out buffer; the handle is closed.
    unsafe {
        let desk = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_ACCESS_FLAGS(0x0001)).ok()?; // DESKTOP_READOBJECTS
        let mut buf = [0u16; 128];
        let ok = GetUserObjectInformationW(
            HANDLE(desk.0),
            UOI_NAME,
            Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
            (buf.len() * 2) as u32,
            None,
        );
        let _ = CloseDesktop(desk);
        ok.ok()?;
        let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

/// Serialises the tests. Without an interactive, unlocked desktop the test fails,
/// unless skipping was asked for explicitly.
fn guard(test: &str) -> Option<MutexGuard<'static, ()>> {
    let g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let desktop = input_desktop_name();
    let usable = interactive_desktop() && desktop.as_deref().is_some_and(|d| d.eq_ignore_ascii_case("Default"));
    if !usable {
        let why = format!(
            "{test}: no usable desktop (window station visible: {}, input desktop: {:?}; a locked screen shows None)",
            interactive_desktop(),
            desktop
        );
        if std::env::var_os("CARAT_TEST_ALLOW_UI_SKIP").is_some_and(|v| v == "1") {
            eprintln!("SKIPPED {why}");
            return None;
        }
        drop(g);
        panic!("NOT RUN {why}");
    }
    // Visible with --nocapture, and in the failure output of a failed test.
    println!("DESKTOP {test}: input desktop {:?}", desktop);
    Some(g)
}

/// A test-app process that is always killed when the test ends.
struct App(Child);

impl App {
    fn start(title: Option<&str>) -> App {
        Self::start_with(title, &[])
    }
    fn start_with(title: Option<&str>, extra: &[&str]) -> App {
        let mut cmd = Command::new(testapp_exe());
        cmd.args(["--exit-after", "120"]);
        cmd.args(extra);
        if let Some(t) = title {
            cmd.args(["--title", t]);
        }
        App(cmd.spawn().expect("start test app"))
    }
    fn pid(&self) -> u32 {
        self.0.id()
    }
    fn stop(mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn id(s: &str) -> Selector {
    Selector::Id(s.to_string())
}

fn ctl(name: &str, actions: &str) -> ControlDecl {
    ControlDecl {
        selector: id(name),
        click: actions.contains('c'),
        input: actions.contains('i'),
        read: actions.contains('r'),
    }
}

fn target(controls: Vec<ControlDecl>) -> TargetDecl {
    TargetDecl {
        id: "testapp".to_string(),
        exe: testapp_exe(),
        publisher: None,
        title: Some(TITLE.to_string()),
        class_name: None,
        controls,
    }
}

/// The three controls of samples/SC04_windows/carat.toml.
fn sc04_controls() -> Vec<ControlDecl> {
    vec![ctl("nameInput", "ir"), ctl("submitButton", "c"), ctl("resultText", "r")]
}

fn session(controls: Vec<ControlDecl>) -> WindowSession {
    let s = WindowSession::new(vec![target(controls)], WindowPolicy::default()).expect("session");
    wait_no_windows(&s_probe());
    s
}

fn s_probe() -> TargetDecl {
    let mut t = target(vec![ctl("nameInput", "r")]);
    t.title = None;
    t
}

/// Waits until no test-app window (from an earlier test) is left.
fn wait_no_windows(probe: &TargetDecl) {
    let mut s = WindowSession::new(vec![probe.clone()], WindowPolicy::default()).expect("probe session");
    let start = Instant::now();
    while !s.list(None).expect("list").is_empty() {
        assert!(start.elapsed() < Duration::from_secs(20), "a test app window from elsewhere is still open");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn never() -> bool {
    false
}

fn find(s: &mut WindowSession) -> WindowInfo {
    s.find("testapp", None, Duration::from_secs(20), &never).expect("test app window")
}

fn assert_err<T: std::fmt::Debug>(r: Result<T, ApiError>, kind: &str, code: &str) {
    match r {
        Ok(v) => panic!("expected {kind}/{code}, got Ok({v:?})"),
        Err(e) => assert_eq!((e.kind, e.code), (kind, code), "unexpected error: {e}"),
    }
}

fn eventually(what: &str, mut f: impl FnMut() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(start.elapsed() < Duration::from_secs(10), "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn list_find_controls() {
    let Some(_g) = guard("list_find_controls") else { return };
    let mut s = session(sc04_controls());
    assert!(s.list(None).unwrap().is_empty(), "nothing listed before the app runs");
    let app = App::start(None);
    let w = find(&mut s);
    assert_eq!(w.target, "testapp");
    assert_eq!(w.title, TITLE);
    assert!(w.process_name.eq_ignore_ascii_case("CaratTestApp.exe"));
    assert!(!w.class_name.is_empty());
    assert!(w.window_id.len() == 18 && w.window_id.starts_with("w-"));
    assert!(w.window_id[2..].chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)));

    let listed = s.list(None).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0], w, "the same window keeps its id inside one session");
    assert_eq!(s.list(Some("testapp")).unwrap(), listed);

    let controls = s.controls(&w.window_id).unwrap();
    println!("controls: {controls:?}");
    let summary: Vec<(Selector, Vec<&str>)> = controls.iter().map(|c| (c.selector.clone(), c.actions.clone())).collect();
    assert_eq!(
        summary,
        vec![
            (id("nameInput"), vec!["input", "read"]),
            (id("submitButton"), vec!["click"]),
            (id("resultText"), vec!["read"]),
        ],
        "declared controls in UIA tree order with declared and supported actions"
    );
    assert_eq!(controls[0].control_type, "edit");
    assert_eq!(controls[1].control_type, "button");
    assert_eq!(controls[1].name, "送信");
    assert!(controls.iter().all(|c| c.enabled));
    app.stop();
}

#[test]
fn sc04_flow_synthesises_no_input_events() {
    let Some(_g) = guard("sc04_flow_synthesises_no_input_events") else { return };
    let mut controls = sc04_controls();
    controls.push(ctl("inputEventCount", "r"));
    let mut s = session(controls);
    let app = App::start(None);
    let w = find(&mut s);
    for name in ["山田", "鈴木 一郎", "O'Brien", ""] {
        s.input(&w.window_id, &id("nameInput"), name).unwrap();
        assert_eq!(s.read(&w.window_id, &id("nameInput"), MAX).unwrap(), name);
        s.click(&w.window_id, &id("submitButton")).unwrap();
        let expected = format!("こんにちは、{name}さん");
        eventually("result text", || s.read(&w.window_id, &id("resultText"), MAX).unwrap() == expected);
    }
    assert_eq!(
        s.read(&w.window_id, &id("inputEventCount"), MAX).unwrap(),
        "mouse=0 key=0",
        "WINDOW.CLICK / WINDOW.INPUT must not synthesise mouse or keyboard events"
    );
    app.stop();
}

/// Proves the recorder used above really counts input messages: this test (not the
/// product code) posts a key and a mouse message and the counter moves.
#[test]
fn recorder_counts_real_input_messages() {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_KEYDOWN, WM_RBUTTONUP};
    use windows::core::HSTRING;

    let Some(_g) = guard("recorder_counts_real_input_messages") else { return };
    let mut s = session(vec![ctl("inputEventCount", "r")]);
    let title = "Carat Test App - recorder";
    let app = App::start(Some(title));
    let w = find(&mut s);
    assert_eq!(s.read(&w.window_id, &id("inputEventCount"), MAX).unwrap(), "mouse=0 key=0");
    // SAFETY: posting two harmless messages to the test app's own top-level window.
    unsafe {
        let hwnd = FindWindowW(None, &HSTRING::from(title)).expect("test app hwnd");
        PostMessageW(Some(hwnd), WM_KEYDOWN, WPARAM(0x10), LPARAM(1)).unwrap(); // VK_SHIFT
        PostMessageW(Some(hwnd), WM_RBUTTONUP, WPARAM(0), LPARAM(0)).unwrap();
    }
    eventually("recorder", || s.read(&w.window_id, &id("inputEventCount"), MAX).unwrap() == "mouse=1 key=1");
    app.stop();
}

#[test]
fn undeclared_control_and_action_are_refused() {
    let Some(_g) = guard("undeclared_control_and_action_are_refused") else { return };
    let mut s = session(sc04_controls());
    let app = App::start(None);
    let w = find(&mut s);
    let wid = w.window_id.as_str();
    for name in ["dangerButton", "deleteAllButton", "noSuchControl", "agreeCheck"] {
        assert_err(s.click(wid, &id(name)), "PermissionError", "E_CONTROL_UNDECLARED");
        assert_err(s.read(wid, &id(name), MAX), "PermissionError", "E_CONTROL_UNDECLARED");
        assert_err(s.input(wid, &id(name), "x"), "PermissionError", "E_CONTROL_UNDECLARED");
    }
    let by_name = Selector::NameType { name: "危険".to_string(), control_type: "button".to_string() };
    assert_err(s.click(wid, &by_name), "PermissionError", "E_CONTROL_UNDECLARED");
    // Declared control, undeclared action.
    assert_err(s.click(wid, &id("resultText")), "PermissionError", "E_CONTROL_UNDECLARED");
    assert_err(s.click(wid, &id("nameInput")), "PermissionError", "E_CONTROL_UNDECLARED");
    assert_err(s.input(wid, &id("submitButton"), "x"), "PermissionError", "E_CONTROL_UNDECLARED");
    assert_err(s.read(wid, &id("submitButton"), MAX), "PermissionError", "E_CONTROL_UNDECLARED");
    assert_err(s.input(wid, &id("resultText"), "x"), "PermissionError", "E_CONTROL_UNDECLARED");

    std::thread::sleep(Duration::from_millis(300));
    let listed = s.list(None).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].title, TITLE, "the danger button was never activated");
    assert_eq!(s.read(wid, &id("resultText"), MAX).unwrap(), "", "the app state is unchanged");
    assert!(s.controls(wid).unwrap().iter().all(|c| c.selector != id("dangerButton")));
    app.stop();
}

/// R08: a selector that matches two controls is refused; nothing is read, typed or
/// clicked, and the unambiguous controls of the same window keep working.
#[test]
fn ambiguous_control_selector_is_refused_without_acting() {
    let Some(_g) = guard("ambiguous_control_selector_is_refused_without_acting") else { return };
    let mut controls = sc04_controls();
    controls.push(ctl("twinButton", "c"));
    controls.push(ctl("twinInput", "ir"));
    controls.push(ctl("inputEventCount", "r"));
    let by_name = Selector::NameType { name: "複製".to_string(), control_type: "button".to_string() };
    controls.push(ControlDecl { selector: by_name.clone(), click: true, input: false, read: false });
    let mut s = session(controls);

    // Without the twins every selector is unique (or absent): the same declarations work.
    let app = App::start(None);
    let w = find(&mut s);
    assert_err(s.click(&w.window_id, &id("twinButton")), "WindowError", "E_CONTROL_NOT_FOUND");
    app.stop();
    wait_no_windows(&s_probe());

    let app = App::start_with(None, &["--twins"]);
    let w = find(&mut s);
    let wid = w.window_id.as_str();
    assert_err(s.click(wid, &id("twinButton")), "WindowError", "E_CONTROL_AMBIGUOUS");
    assert_err(s.click(wid, &by_name), "WindowError", "E_CONTROL_AMBIGUOUS");
    assert_err(s.read(wid, &id("twinInput"), MAX), "WindowError", "E_CONTROL_AMBIGUOUS");
    assert_err(s.input(wid, &id("twinInput"), "changed"), "WindowError", "E_CONTROL_AMBIGUOUS");
    let message = s.read(wid, &id("twinInput"), MAX).unwrap_err().to_string();
    assert!(!message.contains("twin-value"), "the refusal does not disclose a value: {message}");

    // Listed once, with no usable action.
    let listed = s.controls(wid).unwrap();
    for name in ["twinButton", "twinInput"] {
        let hits: Vec<_> = listed.iter().filter(|c| c.selector == id(name)).collect();
        assert_eq!(hits.len(), 1, "{name} is listed once");
        assert!(hits[0].actions.is_empty(), "{name} offers no action: {:?}", hits[0].actions);
    }

    // The window is still valid and its unique controls work.
    s.input(wid, &id("nameInput"), "一意").unwrap();
    s.click(wid, &id("submitButton")).unwrap();
    eventually("submit result", || s.read(wid, &id("resultText"), MAX).unwrap().contains("一意"));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(s.list(None).unwrap()[0].title, TITLE, "no twin button was clicked");
    assert!(s.read(wid, &id("inputEventCount"), MAX).unwrap().ends_with(" key=0"), "no key input reached the app");
    app.stop();
}

#[test]
fn password_control_is_refused_even_when_declared() {
    let Some(_g) = guard("password_control_is_refused_even_when_declared") else { return };
    let mut controls = sc04_controls();
    controls.push(ctl("secretInput", "cir"));
    let mut s = session(controls);
    let app = App::start(None);
    let w = find(&mut s);
    let wid = w.window_id.as_str();
    assert_err(s.read(wid, &id("secretInput"), MAX), "PermissionError", "E_CONTROL_PASSWORD");
    assert_err(s.input(wid, &id("secretInput"), "x"), "PermissionError", "E_CONTROL_PASSWORD");
    assert_err(s.click(wid, &id("secretInput")), "PermissionError", "E_CONTROL_PASSWORD");
    let controls = s.controls(wid).unwrap();
    assert_eq!(controls.len(), 3, "{controls:?}");
    assert!(controls.iter().all(|c| c.selector != id("secretInput")));
    app.stop();
}

#[test]
fn disabled_readonly_unsupported_and_too_large() {
    let Some(_g) = guard("disabled_readonly_unsupported_and_too_large") else { return };
    let mut s = session(vec![
        ctl("disabledButton", "cr"),
        ctl("readonlyInput", "ir"),
        ctl("statusText", "cir"),
        ctl("resultText", "r"),
        ctl("nameInput", "ir"),
        ctl("submitButton", "c"),
        ctl("ghostControl", "cir"),
    ]);
    let app = App::start(None);
    let w = find(&mut s);
    let wid = w.window_id.as_str();

    assert_err(s.click(wid, &id("disabledButton")), "WindowError", "E_CONTROL_DISABLED");
    assert_err(s.input(wid, &id("readonlyInput"), "x"), "WindowError", "E_CONTROL_DISABLED");
    assert_eq!(s.read(wid, &id("readonlyInput"), MAX).unwrap(), "読み取り専用");
    // A label has neither ValuePattern nor a click pattern; READ falls back to Name.
    assert_err(s.input(wid, &id("statusText"), "x"), "WindowError", "E_CONTROL_UNSUPPORTED");
    assert_err(s.click(wid, &id("statusText")), "WindowError", "E_CONTROL_UNSUPPORTED");
    assert_eq!(s.read(wid, &id("statusText"), MAX).unwrap(), "agree=false mode=モードA");
    // Declared but not present.
    assert_err(s.click(wid, &id("ghostControl")), "WindowError", "E_CONTROL_NOT_FOUND");
    assert_err(s.read(wid, &id("ghostControl"), MAX), "WindowError", "E_CONTROL_NOT_FOUND");

    let controls = s.controls(wid).unwrap();
    println!("controls: {controls:?}");
    let get = |name: &str| controls.iter().find(|c| c.selector == id(name)).unwrap_or_else(|| panic!("{name} listed"));
    assert!(!get("disabledButton").enabled);
    assert_eq!(get("readonlyInput").actions, vec!["read"], "input is not offered on a read-only control");
    assert_eq!(get("statusText").actions, vec!["read"]);
    assert!(controls.iter().all(|c| c.selector != id("ghostControl")));

    // Size limit: 4 ASCII bytes fit, the greeting (UTF-8 > 4 bytes) does not.
    s.input(wid, &id("nameInput"), "abcd").unwrap();
    assert_eq!(s.read(wid, &id("nameInput"), 4).unwrap(), "abcd");
    assert_err(s.read(wid, &id("nameInput"), 3), "WindowError", "E_CONTROL_TEXT_TOO_LARGE");
    s.input(wid, &id("nameInput"), "あ").unwrap();
    assert_err(s.read(wid, &id("nameInput"), 2), "WindowError", "E_CONTROL_TEXT_TOO_LARGE");
    assert_eq!(s.read(wid, &id("nameInput"), 3).unwrap(), "あ");

    assert_eq!(s.list(None).unwrap()[0].title, TITLE, "the disabled button was not activated");
    app.stop();
}

#[test]
fn checkbox_and_combobox_through_patterns() {
    let Some(_g) = guard("checkbox_and_combobox_through_patterns") else { return };
    let item = |n: &str| Selector::NameType { name: n.to_string(), control_type: "listitem".to_string() };
    // The WinForms combo box exposes its drop-down button as an unnamed-id child button.
    let open = Selector::NameType { name: "開く".to_string(), control_type: "button".to_string() };
    let mut s = session(vec![
        ctl("agreeCheck", "cr"),
        ctl("modeCombo", "cir"),
        ControlDecl { selector: open.clone(), click: true, input: false, read: false },
        ctl("statusText", "r"),
        ctl("inputEventCount", "r"),
        ControlDecl { selector: item("モードB"), click: true, input: false, read: true },
        ControlDecl { selector: item("モードC"), click: true, input: false, read: false },
    ]);
    let app = App::start(None);
    let w = find(&mut s);
    let wid = w.window_id.as_str();
    let status = |s: &mut WindowSession| s.read(wid, &id("statusText"), MAX).unwrap();
    let count = |s: &mut WindowSession| s.read(wid, &id("inputEventCount"), MAX).unwrap();

    // Checkbox: Invoke/Toggle pattern.
    assert_eq!(status(&mut s), "agree=false mode=モードA");
    s.click(wid, &id("agreeCheck")).unwrap();
    eventually("checked", || status(&mut s) == "agree=true mode=モードA");
    s.click(wid, &id("agreeCheck")).unwrap();
    eventually("unchecked", || status(&mut s) == "agree=false mode=モードA");

    // Combo box, way 1: ValuePattern.SetValue. The control reports the new value.
    // (Observed: WinForms raises no SelectedIndexChanged for this, so the app's own
    // status label may lag; that is the application's behaviour and is only printed.)
    s.input(wid, &id("modeCombo"), "モードB").unwrap();
    assert_eq!(s.read(wid, &id("modeCombo"), MAX).unwrap(), "モードB");
    println!("status after SetValue on the combo box: {}", status(&mut s));

    // Combo box, way 2: Invoke the drop-down button, then SelectionItem.Select.
    assert!(s.controls(wid).unwrap().iter().all(|c| c.control_type != "listitem"), "list is closed");
    s.click(wid, &open).unwrap();
    eventually("list items present", || s.controls(wid).unwrap().iter().any(|c| c.selector == item("モードC")));
    // An item that is not declared stays out of reach.
    assert_err(s.click(wid, &item("モードA")), "PermissionError", "E_CONTROL_UNDECLARED");
    assert_eq!(count(&mut s), "mouse=0 key=0", "Invoke, Toggle and SetValue caused no input messages");

    s.click(wid, &item("モードC")).unwrap();
    eventually("mode C", || status(&mut s) == "agree=false mode=モードC");
    assert_eq!(s.read(wid, &id("modeCombo"), MAX).unwrap(), "モードC");

    // Windows reality (reported as a spec question): for a classic Win32 list box
    // item, the UI Automation proxy inside Windows implements SelectionItem.Select by
    // posting mouse-button messages to that list box. This crate sends nothing itself;
    // no keyboard message is ever seen. The observed count is printed, not hidden.
    let after = count(&mut s);
    println!("recorder after SelectionItem.Select on a Win32 list item: {after}");
    assert!(after.ends_with(" key=0"), "{after}");
    app.stop();
}

#[test]
fn stale_ids_after_close_and_restart() {
    let Some(_g) = guard("stale_ids_after_close_and_restart") else { return };
    let mut s = session(sc04_controls());
    let app = App::start(None);
    let first_pid = app.pid();
    let w = find(&mut s);
    s.input(&w.window_id, &id("nameInput"), "a").unwrap();
    app.stop();

    let all = |s: &mut WindowSession, wid: &str| {
        assert_err(s.controls(wid), "WindowError", "E_WINDOW_GONE");
        assert_err(s.click(wid, &id("submitButton")), "WindowError", "E_WINDOW_GONE");
        assert_err(s.input(wid, &id("nameInput"), "x"), "WindowError", "E_WINDOW_GONE");
        assert_err(s.read(wid, &id("resultText"), MAX), "WindowError", "E_WINDOW_GONE");
        // Staleness wins over the declaration check: nothing else is disclosed.
        assert_err(s.click(wid, &id("dangerButton")), "WindowError", "E_WINDOW_GONE");
    };
    all(&mut s, &w.window_id);

    let app2 = App::start(None);
    assert_ne!(app2.pid(), first_pid);
    let w2 = find(&mut s);
    assert_ne!(w2.window_id, w.window_id, "a restarted application gets a new id");
    all(&mut s, &w.window_id);
    s.input(&w2.window_id, &id("nameInput"), "b").unwrap();

    // An id issued by another session is not valid here.
    let mut other = WindowSession::new(vec![target(sc04_controls())], WindowPolicy::default()).unwrap();
    let w_other = find(&mut other);
    assert_ne!(w_other.window_id, w2.window_id);
    all(&mut s, &w_other.window_id);
    other.input(&w_other.window_id, &id("nameInput"), "c").unwrap();
    app2.stop();
    all(&mut s, &w2.window_id);
}

#[test]
fn guessed_and_malformed_ids() {
    let Some(_g) = guard("guessed_and_malformed_ids") else { return };
    let mut s = session(sc04_controls());
    let app = App::start(None);
    let w = find(&mut s);
    let mut flipped = w.window_id.clone().into_bytes();
    let last = flipped.len() - 1;
    flipped[last] = if flipped[last] == b'0' { b'1' } else { b'0' };
    let flipped = String::from_utf8(flipped).unwrap();
    for bad in ["w-0123456789abcdef", flipped.as_str(), "", "w-", "w-0123456789ABCDEF", "x-0123456789abcdef", "w-0123456789abcdef0", "12345"] {
        assert_err(s.controls(bad), "WindowError", "E_WINDOW_GONE");
        assert_err(s.click(bad, &id("submitButton")), "WindowError", "E_WINDOW_GONE");
        assert_err(s.input(bad, &id("nameInput"), "x"), "WindowError", "E_WINDOW_GONE");
        assert_err(s.read(bad, &id("resultText"), MAX), "WindowError", "E_WINDOW_GONE");
    }
    // The real id is still fine.
    assert_eq!(s.read(&w.window_id, &id("resultText"), MAX).unwrap(), "");
    app.stop();
}

#[test]
fn id_dies_when_the_title_filter_stops_matching() {
    let Some(_g) = guard("id_dies_when_the_title_filter_stops_matching") else { return };
    // Here (and only here) the danger button is declared, to change the title.
    let mut s = session(vec![ctl("dangerButton", "c"), ctl("resultText", "r")]);
    let app = App::start(None);
    let w = find(&mut s);
    s.click(&w.window_id, &id("dangerButton")).unwrap();
    eventually("title changed", || s.list(None).unwrap().is_empty());
    assert_err(s.read(&w.window_id, &id("resultText"), MAX), "WindowError", "E_WINDOW_GONE");
    assert_err(s.find("testapp", None, Duration::from_millis(300), &never), "TimeoutError", "E_TIMEOUT");
    app.stop();
}

#[test]
fn ambiguity_and_title_narrowing() {
    let Some(_g) = guard("ambiguity_and_title_narrowing") else { return };
    let mut s = session(sc04_controls());
    let a = App::start(Some("Carat Test App - A"));
    let b = App::start(Some("Carat Test App - B"));
    eventually("two windows", || s.list(Some("testapp")).unwrap().len() == 2);
    assert_err(s.find("testapp", None, Duration::from_secs(2), &never), "ValueError", "E_WINDOW_AMBIGUOUS");
    let wb = s.find("testapp", Some("app - b"), Duration::from_secs(5), &never).unwrap();
    assert_eq!(wb.title, "Carat Test App - B");
    let wa = s.find("testapp", Some("- A"), Duration::from_secs(5), &never).unwrap();
    assert_eq!(wa.title, "Carat Test App - A");
    assert_ne!(wa.window_id, wb.window_id);
    assert_err(s.find("testapp", Some("- Z"), Duration::from_millis(300), &never), "TimeoutError", "E_TIMEOUT");

    // Each id drives its own window.
    s.input(&wa.window_id, &id("nameInput"), "A").unwrap();
    s.input(&wb.window_id, &id("nameInput"), "B").unwrap();
    assert_eq!(s.read(&wa.window_id, &id("nameInput"), MAX).unwrap(), "A");
    assert_eq!(s.read(&wb.window_id, &id("nameInput"), MAX).unwrap(), "B");
    a.stop();
    eventually("one window", || s.list(None).unwrap().len() == 1);
    assert_eq!(find(&mut s).window_id, wb.window_id);
    b.stop();
}

#[test]
fn find_times_out_is_cancellable_and_never_starts_the_app() {
    let Some(_g) = guard("find_times_out_is_cancellable_and_never_starts_the_app") else { return };
    let mut s = session(sc04_controls());
    let start = Instant::now();
    assert_err(s.find("testapp", None, Duration::from_millis(1200), &never), "TimeoutError", "E_TIMEOUT");
    let elapsed = start.elapsed();
    assert!(elapsed >= Duration::from_millis(1200) && elapsed < Duration::from_secs(5), "{elapsed:?}");

    let start = Instant::now();
    assert_err(s.find("testapp", None, Duration::from_secs(30), &|| true), "CancelledError", "E_CANCELLED");
    assert!(start.elapsed() < Duration::from_secs(3));

    assert_err(s.find("testapp", None, Duration::ZERO, &never), "TimeoutError", "E_TIMEOUT");
    assert!(s.list(None).unwrap().is_empty(), "find did not start the application");
}

#[test]
fn undeclared_target_id() {
    let Some(_g) = guard("undeclared_target_id") else { return };
    let mut s = session(sc04_controls());
    assert_err(s.list(Some("notepad")), "ValueError", "E_WINDOW_TARGET_UNDECLARED");
    assert_err(s.find("notepad", None, Duration::from_secs(5), &never), "ValueError", "E_WINDOW_TARGET_UNDECLARED");
    assert_err(s.find("", None, Duration::from_secs(5), &never), "ValueError", "E_WINDOW_TARGET_UNDECLARED");
}

fn decl_for(exe: &str) -> TargetDecl {
    TargetDecl {
        id: "t".to_string(),
        exe: PathBuf::from(exe),
        publisher: None,
        title: None,
        class_name: None,
        controls: vec![ctl("x", "r")],
    }
}

/// Pure checks: no desktop needed.
#[test]
fn validate_target_refuses_every_exclusion_class() {
    let policy = WindowPolicy::default();
    let forbidden = [
        // shells and terminals
        r"C:\Windows\System32\cmd.exe",
        r"C:\Windows\SysWOW64\cmd.exe",
        r"C:\WINDOWS\system32\CMD.EXE",
        r"C:\Windows\System32\cmd.exe.",
        r"C:\Windows\System32\cmd",
        r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
        r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell_ise.exe",
        r"C:\Program Files\PowerShell\7\pwsh.exe",
        r"C:\Program Files\WindowsApps\Microsoft.WindowsTerminal_1.0.0.0_x64__8wekyb3d8bbwe\WindowsTerminal.exe",
        r"C:\Users\someone\AppData\Local\Microsoft\WindowsApps\wt.exe",
        r"C:\Program Files\WindowsApps\Microsoft.WindowsTerminal_1.0.0.0_x64__8wekyb3d8bbwe\OpenConsole.exe",
        r"C:\Windows\System32\conhost.exe",
        r"C:\Windows\System32\bash.exe",
        r"C:\Windows\System32\wsl.exe",
        r"C:\Windows\System32\wslhost.exe",
        r"C:\Program Files\Git\usr\bin\mintty.exe",
        // script hosts and launchers
        r"C:\Windows\System32\wscript.exe",
        r"C:\Windows\System32\cscript.exe",
        r"C:\Windows\System32\mshta.exe",
        r"C:\Windows\System32\rundll32.exe",
        r"C:\Windows\System32\regsvr32.exe",
        r"C:\Windows\System32\msiexec.exe",
        r"C:\Windows\System32\schtasks.exe",
        r"C:\Windows\System32\Taskmgr.exe",
        r"C:\Windows\regedit.exe",
        r"C:\Windows\System32\mmc.exe",
        // Explorer (and with it the Run dialog)
        r"C:\Windows\explorer.exe",
        // UAC / credential UI / logon
        r"C:\Windows\System32\consent.exe",
        r"C:\Windows\System32\CredentialUIBroker.exe",
        r"C:\Windows\System32\LogonUI.exe",
        r"C:\Windows\System32\winlogon.exe",
        r"C:\Windows\System32\lsass.exe",
    ];
    for exe in forbidden {
        assert_err(validate_target(&decl_for(exe), &policy), "PermissionError", "E_WINDOW_TARGET_FORBIDDEN");
        // No policy switch lifts these.
        let lax = WindowPolicy { allow_browsers: true, runtime_window_classes: vec![] };
        assert_err(validate_target(&decl_for(exe), &lax), "PermissionError", "E_WINDOW_TARGET_FORBIDDEN");
        assert_err(
            WindowSession::new(vec![decl_for(exe)], WindowPolicy::default()).map(|_| ()),
            "PermissionError",
            "E_WINDOW_TARGET_FORBIDDEN",
        );
    }

    let browsers = [
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files (x86)\Microsoft\EdgeWebView\Application\1.0.0.0\msedgewebview2.exe",
        r"C:\Program Files\Mozilla Firefox\firefox.exe",
        r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe",
        r"C:\Users\someone\AppData\Local\Programs\Opera\opera.exe",
        r"C:\Users\someone\AppData\Local\Vivaldi\Application\vivaldi.exe",
        r"C:\Program Files\Internet Explorer\iexplore.exe",
        r"C:\Users\someone\AppData\Local\Microsoft\WindowsApps\Arc.exe",
    ];
    let allow = WindowPolicy { allow_browsers: true, runtime_window_classes: vec![] };
    for exe in browsers {
        assert_err(validate_target(&decl_for(exe), &policy), "PermissionError", "E_WINDOW_TARGET_FORBIDDEN");
        validate_target(&decl_for(exe), &allow).expect("browser allowed by admin policy");
    }

    // The Runtime itself (here: this test executable).
    let me = std::env::current_exe().unwrap();
    assert_err(
        validate_target(&decl_for(&me.to_string_lossy()), &policy),
        "PermissionError",
        "E_WINDOW_TARGET_FORBIDDEN",
    );

    // Accepted: the test app, and Notepad (declaring an ordinary application is fine).
    validate_target(&target(sc04_controls()), &policy).expect("test app accepted");
    validate_target(&decl_for(r"C:\Windows\System32\notepad.exe"), &policy).expect("notepad may be declared");

    // Invalid declarations.
    assert_err(validate_target(&decl_for(r"testapp\CaratTestApp.exe"), &policy), "ValueError", "E_WINDOW_TARGET_INVALID");
    let mut bad_type = target(vec![]);
    bad_type.controls.push(ControlDecl {
        selector: Selector::NameType { name: "x".into(), control_type: "window".into() },
        click: true,
        input: false,
        read: false,
    });
    assert_err(validate_target(&bad_type, &policy), "ValueError", "E_WINDOW_TARGET_INVALID");
    assert_err(
        WindowSession::new(vec![target(sc04_controls()), target(sc04_controls())], WindowPolicy::default()).map(|_| ()),
        "ValueError",
        "E_WINDOW_TARGET_INVALID",
    );

    // The test app is not Authenticode-signed: a publisher requirement is never ignored.
    let mut signed = target(sc04_controls());
    signed.publisher = Some("Onecarat".to_string());
    assert_err(validate_target(&signed, &policy), "PermissionError", "E_WINDOW_PUBLISHER_UNVERIFIED");
    assert_err(
        WindowSession::new(vec![signed], WindowPolicy::default()).map(|_| ()),
        "PermissionError",
        "E_WINDOW_PUBLISHER_UNVERIFIED",
    );
}

fn notepad_pids() -> Vec<u32> {
    let out = Command::new("tasklist.exe")
        .args(["/FI", "IMAGENAME eq Notepad.exe", "/FO", "CSV", "/NH"])
        .output()
        .expect("tasklist");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let mut cols = l.split(',').map(|c| c.trim_matches('"'));
            let name = cols.next()?;
            let pid = cols.next()?.parse::<u32>().ok()?;
            name.eq_ignore_ascii_case("notepad.exe").then_some(pid)
        })
        .collect()
}

#[test]
fn undeclared_application_is_never_matched() {
    let Some(_g) = guard("undeclared_application_is_never_matched") else { return };
    let mut s = session(sc04_controls());

    // Make sure some undeclared application window exists: Notepad. If one is
    // already running it is used as is; otherwise one is started and closed again.
    let before = notepad_pids();
    let notepad = Path::new(r"C:\Windows\System32\notepad.exe");
    let mut started: Vec<u32> = Vec::new();
    let mut stub: Option<Child> = None;
    if before.is_empty() && notepad.exists() {
        stub = Command::new(notepad).spawn().ok();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            started = notepad_pids().into_iter().filter(|p| !before.contains(p)).collect();
            if !started.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        std::thread::sleep(Duration::from_millis(1500));
    }
    let notepad_running = !notepad_pids().is_empty();
    println!("notepad: already running = {}, started by this test = {:?}", !before.is_empty(), started);

    let app = App::start(None);
    let w = find(&mut s);
    let listed = s.list(None).unwrap();
    assert_eq!(listed.len(), 1, "only the declared application is listed: {listed:?}");
    assert_eq!(listed[0].window_id, w.window_id);
    assert!(listed[0].process_name.eq_ignore_ascii_case("CaratTestApp.exe"));
    assert_err(s.list(Some("notepad")), "ValueError", "E_WINDOW_TARGET_UNDECLARED");
    app.stop();
    eventually("test app closed", || s.list(None).unwrap().is_empty());
    // With the declared app closed and Notepad (if any) still open, nothing matches.
    assert_err(s.find("testapp", None, Duration::from_millis(500), &never), "TimeoutError", "E_TIMEOUT");

    for pid in &started {
        let _ = Command::new("taskkill.exe").args(["/PID", &pid.to_string(), "/F"]).output();
    }
    if let Some(mut c) = stub {
        let _ = c.kill();
        let _ = c.wait();
    }
    if !notepad_running {
        println!("SKIPPED (partially) undeclared_application_is_never_matched: Notepad could not be started; only the test app was present");
    }
}

#[test]
fn runtime_window_classes_are_never_matched() {
    let Some(_g) = guard("runtime_window_classes_are_never_matched") else { return };
    let mut plain = session(sc04_controls());
    let app = App::start(None);
    let w = find(&mut plain);
    println!("test app window class: {}", w.class_name);

    // Same declared executable, but its window class is one of the "Runtime's own
    // dialog" classes: the window must not be reported or reachable.
    let policy = WindowPolicy { allow_browsers: false, runtime_window_classes: vec![w.class_name.to_uppercase()] };
    let mut guarded = WindowSession::new(vec![target(sc04_controls())], policy).unwrap();
    assert!(guarded.list(None).unwrap().is_empty());
    assert!(guarded.list(Some("testapp")).unwrap().is_empty());
    assert_err(guarded.find("testapp", None, Duration::from_millis(500), &never), "TimeoutError", "E_TIMEOUT");
    // An id of the plain session does not work in the guarded one.
    assert_err(guarded.controls(&w.window_id), "WindowError", "E_WINDOW_GONE");
    assert_err(guarded.click(&w.window_id, &id("submitButton")), "WindowError", "E_WINDOW_GONE");
    assert_err(guarded.read(&w.window_id, &id("resultText"), MAX), "WindowError", "E_WINDOW_GONE");

    // The plain session still works.
    assert_eq!(plain.read(&w.window_id, &id("resultText"), MAX).unwrap(), "");
    app.stop();
}

#[test]
fn class_and_title_filters_of_the_declaration() {
    let Some(_g) = guard("class_and_title_filters_of_the_declaration") else { return };
    let mut probe = session(sc04_controls());
    let app = App::start(None);
    let class = find(&mut probe).class_name;

    let mut right = target(sc04_controls());
    right.class_name = Some(class);
    right.title = Some("carat test".to_string()); // case-insensitive substring
    let mut wrong_class = target(sc04_controls());
    wrong_class.id = "wrongclass".to_string();
    wrong_class.class_name = Some("Notepad".to_string());
    let mut wrong_title = target(sc04_controls());
    wrong_title.id = "wrongtitle".to_string();
    wrong_title.title = Some("Some Other Title".to_string());
    let mut s = WindowSession::new(vec![right, wrong_class, wrong_title], WindowPolicy::default()).unwrap();
    let listed = s.list(None).unwrap();
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0].target, "testapp");
    assert!(s.list(Some("wrongclass")).unwrap().is_empty());
    assert!(s.list(Some("wrongtitle")).unwrap().is_empty());
    app.stop();
}

/// The product code must act through UI Automation patterns only.
#[test]
fn source_contains_no_input_synthesis_or_process_creation() {
    let banned = [
        "SendInput",
        "keybd_event",
        "mouse_event",
        "PostMessage",
        "PostThreadMessage",
        "SendMessage",
        "SendNotifyMessage",
        "SetCursorPos",
        "SetForegroundWindow",
        "SetFocus",
        "SetActiveWindow",
        "CreateProcess",
        "ShellExecute",
        "WinExec",
        "std::process",
        "process::Command",
        "Command::new",
        "DoDefaultAction",
        "LegacyIAccessible",
    ];
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = 0;
    for entry in std::fs::read_dir(&src).unwrap() {
        let path = entry.unwrap().path();
        assert!(path.is_file(), "src/ is expected to be flat; extend this test for {path:?}");
        let text = std::fs::read_to_string(&path).unwrap();
        files += 1;
        for word in banned {
            assert!(!text.contains(word), "{} contains the banned identifier {word}", path.display());
        }
    }
    assert!(files >= 5, "expected the crate sources, found {files} files");
}
