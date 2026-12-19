//! `WINDOW.*` host layer: UI Automation control of explicitly declared applications.
//!
//! The caller (the Runtime's permission gate) checks the `window.inspect` /
//! `window.control` capabilities. Everything else is enforced here and holds even if
//! the caller is wrong: only declared target executables, the unconditional exclusion
//! list, session-bound window ids that are re-validated before every use, declared
//! controls and actions only, no password controls, and UIA patterns as the only way
//! to act (no synthesised input, no window messages, no focus changes, no process
//! creation).
//!
//! This is defence against a Carat program exceeding its declared scope. It is not an
//! OS sandbox: the target application and any other process of the same user are
//! outside its control.

mod exclusion;
mod trust;
mod uia;
mod win;

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub use carat_winbase::{ApiError, ApiResult};

/// How a control is addressed: by UI Automation AutomationId, or by Name plus control
/// type (one of the catalog `control_selector.type` strings).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Selector {
    Id(String),
    NameType { name: String, control_type: String },
}

/// One control declared for a target, with the actions the manifest allows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlDecl {
    pub selector: Selector,
    pub click: bool,
    pub input: bool,
    pub read: bool,
}

/// One `[[window.targets]]` entry. `exe` must be absolute (the caller resolves
/// workspace-relative manifest paths).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetDecl {
    pub id: String,
    pub exe: PathBuf,
    pub publisher: Option<String>,
    pub title: Option<String>,
    pub class_name: Option<String>,
    pub controls: Vec<ControlDecl>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowPolicy {
    /// Admin policy switch; browsers are refused when false.
    pub allow_browsers: bool,
    /// Window classes of the Runtime's own dialogs (approval UI etc.); never matched.
    pub runtime_window_classes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub window_id: String,
    pub target: String,
    pub title: String,
    pub class_name: String,
    pub process_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlInfo {
    pub selector: Selector,
    pub name: String,
    pub control_type: String,
    pub enabled: bool,
    /// Subset of `click`, `input`, `read`: declared and supported by the control.
    pub actions: Vec<&'static str>,
}

const FORBIDDEN: &str = "E_WINDOW_TARGET_FORBIDDEN";

/// Manifest-load check of one target declaration.
///
/// Refuses (PermissionError / `E_WINDOW_TARGET_FORBIDDEN`) executables on the
/// unconditional exclusion list and the Runtime's own executable; refuses
/// (PermissionError / `E_WINDOW_PUBLISHER_UNVERIFIED`) a target whose `publisher`
/// does not equal the verified Authenticode signer of the executable; refuses
/// (ValueError / `E_WINDOW_TARGET_INVALID`) a non-absolute path or an unknown control
/// type.
pub fn validate_target(decl: &TargetDecl, policy: &WindowPolicy) -> ApiResult<()> {
    if !decl.exe.is_absolute() {
        return Err(ApiError::value("E_WINDOW_TARGET_INVALID", "window target exe must be an absolute path"));
    }
    let declared_name = win::file_name_of(&decl.exe);
    if declared_name.is_empty() || declared_name.contains(':') {
        return Err(ApiError::value("E_WINDOW_TARGET_INVALID", "window target exe must name an executable file"));
    }
    let key = win::canon_key(&decl.exe);
    let resolved_name = key.rsplit('\\').next().unwrap_or_default().to_string();
    for name in [declared_name.as_str(), resolved_name.as_str()] {
        if let Some(group) = exclusion::forbidden_exe_name(name, policy.allow_browsers) {
            return Err(ApiError::permission(
                FORBIDDEN,
                format!("window target '{}' is refused: {} can never be a WINDOW target", decl.id, group),
            ));
        }
    }
    if win::SelfInfo::current().exe_key.as_deref() == Some(key.as_str()) {
        return Err(ApiError::permission(
            FORBIDDEN,
            format!("window target '{}' is refused: the Carat Runtime can never be a WINDOW target", decl.id),
        ));
    }
    for control in &decl.controls {
        if let Selector::NameType { control_type, .. } = &control.selector
            && uia::control_type_id(control_type).is_none()
        {
            return Err(ApiError::value(
                "E_WINDOW_TARGET_INVALID",
                format!("window target '{}' declares an unknown control type", decl.id),
            ));
        }
    }
    if let Some(publisher) = &decl.publisher
        && !trust::publisher_matches(&decl.exe, publisher)
    {
        return Err(ApiError::permission(
            "E_WINDOW_PUBLISHER_UNVERIFIED",
            format!(
                "window target '{}' is refused: the executable's Authenticode signer could not be verified as the declared publisher",
                decl.id
            ),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct IdEntry {
    hwnd: isize,
    pid: u32,
    ctime: u64,
    target: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Click,
    Input,
    Read,
}

/// Window access for one program run. Not `Send`: create and use it on one thread.
pub struct WindowSession {
    targets: Vec<TargetDecl>,
    policy: WindowPolicy,
    me: win::SelfInfo,
    ids: HashMap<String, IdEntry>,
    uia: Option<uia::Uia>,
}

fn gone() -> ApiError {
    ApiError::window(
        "E_WINDOW_GONE",
        "the window id is not valid (window closed, changed, or id not issued by this run)",
    )
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

fn well_formed_id(id: &str) -> bool {
    id.len() == 18 && id.starts_with("w-") && id[2..].bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl WindowSession {
    /// Validates every target again (`validate_target`) and rejects duplicate ids.
    /// UI Automation is initialised on first use.
    pub fn new(targets: Vec<TargetDecl>, policy: WindowPolicy) -> ApiResult<Self> {
        for (i, t) in targets.iter().enumerate() {
            validate_target(t, &policy)?;
            if targets[..i].iter().any(|o| o.id == t.id) {
                return Err(ApiError::value(
                    "E_WINDOW_TARGET_INVALID",
                    format!("window target '{}' is declared twice", t.id),
                ));
            }
        }
        Ok(WindowSession { targets, policy, me: win::SelfInfo::current(), ids: HashMap::new(), uia: None })
    }

    fn target_index(&self, target: &str) -> ApiResult<usize> {
        self.targets.iter().position(|t| t.id == target).ok_or_else(|| {
            ApiError::value("E_WINDOW_TARGET_UNDECLARED", "the window target is not declared in the manifest")
        })
    }

    /// Does the (already exclusion-checked) window belong to the target?
    fn matches(target: &TargetDecl, target_key: &str, probe: &win::Probe) -> bool {
        probe.image_key == target_key
            && target.title.as_deref().is_none_or(|t| contains_ci(&probe.title, t))
            && target.class_name.as_deref().is_none_or(|c| c.eq_ignore_ascii_case(&probe.class_name))
    }

    fn id_for(&mut self, entry: IdEntry, image_path: &std::path::Path) -> ApiResult<Option<String>> {
        if let Some((id, _)) = self.ids.iter().find(|(_, e)| **e == entry) {
            return Ok(Some(id.clone()));
        }
        // New process instance / window: when a publisher is required, verify the
        // image that is actually running before issuing an id for it.
        if let Some(publisher) = &self.targets[entry.target].publisher
            && !trust::publisher_matches(image_path, publisher)
        {
            return Ok(None);
        }
        if self.ids.len() >= 4096 {
            let (policy, me) = (&self.policy, &self.me);
            let mut cache = HashMap::new();
            self.ids.retain(|_, e| {
                win::probe(e.hwnd, policy, me, &mut cache).is_some_and(|p| p.pid == e.pid && p.ctime == e.ctime)
            });
        }
        loop {
            let random = win::os_random_u64().ok_or_else(|| {
                ApiError::window("E_WINDOW_INTERNAL", "the operating system random number generator failed")
            })?;
            let id = format!("w-{random:016x}");
            if !self.ids.contains_key(&id) {
                self.ids.insert(id.clone(), entry);
                return Ok(Some(id));
            }
        }
    }

    fn enumerate(&mut self, only: Option<usize>, title: Option<&str>) -> ApiResult<Vec<WindowInfo>> {
        let keys: Vec<String> = self.targets.iter().map(|t| win::canon_key(&t.exe)).collect();
        let mut cache = HashMap::new();
        let mut out = Vec::new();
        for hwnd in win::top_level_windows() {
            let Some(probe) = win::probe(hwnd, &self.policy, &self.me, &mut cache) else { continue };
            for (index, key) in keys.iter().enumerate() {
                if only.is_some_and(|o| o != index) || !Self::matches(&self.targets[index], key, &probe) {
                    continue;
                }
                if title.is_some_and(|t| !contains_ci(&probe.title, t)) {
                    continue;
                }
                let entry = IdEntry { hwnd, pid: probe.pid, ctime: probe.ctime, target: index };
                let Some(window_id) = self.id_for(entry, &probe.image_path)? else { continue };
                out.push(WindowInfo {
                    window_id,
                    target: self.targets[index].id.clone(),
                    title: probe.title.clone(),
                    class_name: probe.class_name.clone(),
                    process_name: probe.process_name.clone(),
                });
            }
        }
        Ok(out)
    }

    /// Windows of the declared targets (all, or one target id) that are open now.
    pub fn list(&mut self, target: Option<&str>) -> ApiResult<Vec<WindowInfo>> {
        let only = match target {
            Some(t) => Some(self.target_index(t)?),
            None => None,
        };
        self.enumerate(only, None)
    }

    /// Waits until exactly one window of `target` (optionally narrowed by a
    /// case-insensitive title substring) exists. Never starts the application.
    pub fn find(
        &mut self,
        target: &str,
        title: Option<&str>,
        timeout: Duration,
        cancelled: &dyn Fn() -> bool,
    ) -> ApiResult<WindowInfo> {
        let index = self.target_index(target)?;
        let started = Instant::now();
        loop {
            let mut found = self.enumerate(Some(index), title)?;
            match found.len() {
                1 => return Ok(found.remove(0)),
                0 => {}
                _ => {
                    return Err(ApiError::value(
                        "E_WINDOW_AMBIGUOUS",
                        "more than one window matches; narrow with `title` or use WINDOW.LIST",
                    ));
                }
            }
            if cancelled() {
                return Err(ApiError::new("CancelledError", "E_CANCELLED", "WINDOW.FIND was cancelled"));
            }
            let elapsed = started.elapsed();
            if elapsed >= timeout {
                return Err(ApiError::timeout("no matching window appeared within the timeout"));
            }
            std::thread::sleep((timeout - elapsed).min(Duration::from_millis(100)));
        }
    }

    /// Re-validates the identity bound to `window_id`. Any mismatch invalidates the
    /// id for the rest of the session.
    fn revalidate(&mut self, window_id: &str) -> ApiResult<IdEntry> {
        if !well_formed_id(window_id) {
            return Err(gone());
        }
        let entry = self.ids.get(window_id).cloned().ok_or_else(gone)?;
        let target = &self.targets[entry.target];
        let mut cache = HashMap::new();
        let ok = win::probe(entry.hwnd, &self.policy, &self.me, &mut cache).is_some_and(|p| {
            p.pid == entry.pid && p.ctime == entry.ctime && Self::matches(target, &win::canon_key(&target.exe), &p)
        });
        if !ok {
            self.ids.remove(window_id);
            return Err(gone());
        }
        Ok(entry)
    }

    fn check_declared(&self, target: usize, control: &Selector, action: Action) -> ApiResult<()> {
        let allowed = self.targets[target].controls.iter().any(|c| {
            c.selector == *control
                && match action {
                    Action::Click => c.click,
                    Action::Input => c.input,
                    Action::Read => c.read,
                }
        });
        if allowed {
            Ok(())
        } else {
            Err(ApiError::permission(
                "E_CONTROL_UNDECLARED",
                "the control is not declared for this action in the manifest",
            ))
        }
    }

    fn uia(&mut self) -> ApiResult<&uia::Uia> {
        if self.uia.is_none() {
            self.uia = Some(uia::Uia::new()?);
        }
        Ok(self.uia.as_ref().expect("initialised above"))
    }

    /// A UIA failure caused by the window disappearing mid-call is reported as
    /// `E_WINDOW_GONE`; permission errors are never rewritten.
    fn settle<T>(&mut self, window_id: &str, result: ApiResult<T>) -> ApiResult<T> {
        match result {
            Err(e) if e.kind != "PermissionError" => {
                self.revalidate(window_id)?;
                Err(e)
            }
            other => other,
        }
    }

    fn with_control<T>(
        &mut self,
        window_id: &str,
        control: &Selector,
        action: Action,
        act: impl FnOnce(&windows::Win32::UI::Accessibility::IUIAutomationElement) -> ApiResult<T>,
    ) -> ApiResult<T> {
        let entry = self.revalidate(window_id)?;
        // Declaration check before any UI Automation call: nothing about undeclared
        // controls (not even their existence) is observable.
        self.check_declared(entry.target, control, action)?;
        let result = (|| {
            let uia = self.uia()?;
            let element = uia.find_control(entry.hwnd, entry.pid, control)?;
            uia::refuse_password(&element)?;
            act(&element)
        })();
        self.settle(window_id, result)
    }

    /// Declared, present, non-password controls of the window in UIA tree order.
    pub fn controls(&mut self, window_id: &str) -> ApiResult<Vec<ControlInfo>> {
        let entry = self.revalidate(window_id)?;
        let decls = self.targets[entry.target].controls.clone();
        let result = (|| self.uia()?.list_declared(entry.hwnd, entry.pid, &decls))();
        self.settle(window_id, result)
    }

    /// Activates a declared control through a UIA pattern (Invoke, Toggle,
    /// SelectionItem.Select or ExpandCollapse).
    pub fn click(&mut self, window_id: &str, control: &Selector) -> ApiResult<()> {
        self.with_control(window_id, control, Action::Click, uia::click)
    }

    /// Sets a declared control's value through `ValuePattern.SetValue` and verifies it.
    pub fn input(&mut self, window_id: &str, control: &Selector, text: &str) -> ApiResult<()> {
        self.with_control(window_id, control, Action::Input, |el| uia::input(el, text))
    }

    /// Reads a declared control's text (at most `max_bytes` of UTF-8).
    pub fn read(&mut self, window_id: &str, control: &Selector, max_bytes: usize) -> ApiResult<String> {
        self.with_control(window_id, control, Action::Read, |el| uia::read(el, max_bytes))
    }
}
