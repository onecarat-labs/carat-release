//! UI Automation client. Every action on a foreign control goes through a UIA
//! control pattern; this module never synthesises mouse or keyboard input, never
//! posts window messages and never changes focus.

use carat_winbase::{ApiError, ApiResult};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;
use windows::core::{BSTR, HRESULT, Interface};

use crate::{ControlDecl, ControlInfo, Selector};

/// Upper bound for one cross-process UIA call (connection and transaction).
const UIA_TIMEOUT_MS: u32 = 5000;

const HR_UIA_TIMEOUT: HRESULT = HRESULT(UIA_E_TIMEOUT as i32);
const HR_UIA_ELEMENT_NOT_AVAILABLE: HRESULT = HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32);
const HR_UIA_ELEMENT_NOT_ENABLED: HRESULT = HRESULT(UIA_E_ELEMENTNOTENABLED as i32);

/// Catalog `control_selector.type` strings and their UIA control type ids.
const CONTROL_TYPES: &[(&str, UIA_CONTROLTYPE_ID)] = &[
    ("button", UIA_ButtonControlTypeId),
    ("edit", UIA_EditControlTypeId),
    ("text", UIA_TextControlTypeId),
    ("checkbox", UIA_CheckBoxControlTypeId),
    ("radio", UIA_RadioButtonControlTypeId),
    ("combobox", UIA_ComboBoxControlTypeId),
    ("listitem", UIA_ListItemControlTypeId),
    ("menuitem", UIA_MenuItemControlTypeId),
    ("tabitem", UIA_TabItemControlTypeId),
    ("hyperlink", UIA_HyperlinkControlTypeId),
    ("document", UIA_DocumentControlTypeId),
];

pub(crate) fn control_type_id(name: &str) -> Option<UIA_CONTROLTYPE_ID> {
    CONTROL_TYPES.iter().find(|(n, _)| *n == name).map(|(_, id)| *id)
}

fn control_type_name(id: UIA_CONTROLTYPE_ID) -> &'static str {
    CONTROL_TYPES.iter().find(|(_, i)| *i == id).map(|(n, _)| *n).unwrap_or("other")
}

fn map_err(e: &windows::core::Error, what: &str) -> ApiError {
    let code = e.code();
    if code == HR_UIA_TIMEOUT {
        ApiError::timeout(format!("the target application did not answer the UI Automation call in time ({what})"))
    } else if code == HR_UIA_ELEMENT_NOT_AVAILABLE {
        ApiError::window("E_CONTROL_NOT_FOUND", format!("the control is no longer available ({what})"))
    } else if code == HR_UIA_ELEMENT_NOT_ENABLED {
        ApiError::window("E_CONTROL_DISABLED", format!("the control is disabled ({what})"))
    } else {
        ApiError::window(
            "E_WINDOW_UIA_FAILED",
            format!("UI Automation call failed ({what}, HRESULT 0x{:08X})", code.0 as u32),
        )
    }
}

/// windows-rs reports a null interface result as an error carrying a success code.
fn is_null_result(e: &windows::core::Error) -> bool {
    e.code().is_ok()
}

pub(crate) struct Uia {
    automation: Option<IUIAutomation2>,
    cache: Option<IUIAutomationCacheRequest>,
    com_owned: bool,
}

impl Uia {
    pub fn new() -> ApiResult<Self> {
        // SAFETY: standard COM initialisation for the calling thread. A thread that
        // already uses another apartment model keeps it (RPC_E_CHANGED_MODE) and we
        // then do not own an initialisation to undo.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let mut this = Uia { automation: None, cache: None, com_owned: hr.is_ok() };
        // SAFETY: in-process activation of the system UI Automation client object.
        let automation: IUIAutomation2 = unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| ApiError::window("E_WINDOW_UIA_UNAVAILABLE", format!("UI Automation is not available: {e}")))?;
        // SAFETY: valid interface pointers; plain configuration calls.
        let cache = unsafe {
            automation.SetConnectionTimeout(UIA_TIMEOUT_MS).map_err(|e| map_err(&e, "configure"))?;
            automation.SetTransactionTimeout(UIA_TIMEOUT_MS).map_err(|e| map_err(&e, "configure"))?;
            let cache = automation.CreateCacheRequest().map_err(|e| map_err(&e, "configure"))?;
            let raw = automation.RawViewCondition().map_err(|e| map_err(&e, "configure"))?;
            cache.SetTreeFilter(&raw).map_err(|e| map_err(&e, "configure"))?;
            for prop in [
                UIA_AutomationIdPropertyId,
                UIA_NamePropertyId,
                UIA_ControlTypePropertyId,
                UIA_IsPasswordPropertyId,
                UIA_IsEnabledPropertyId,
                UIA_IsInvokePatternAvailablePropertyId,
                UIA_IsTogglePatternAvailablePropertyId,
                UIA_IsSelectionItemPatternAvailablePropertyId,
                UIA_IsExpandCollapsePatternAvailablePropertyId,
                UIA_IsValuePatternAvailablePropertyId,
                UIA_ValueIsReadOnlyPropertyId,
            ] {
                cache.AddProperty(prop).map_err(|e| map_err(&e, "configure"))?;
            }
            cache
        };
        this.automation = Some(automation);
        this.cache = Some(cache);
        Ok(this)
    }

    fn automation(&self) -> &IUIAutomation2 {
        self.automation.as_ref().expect("automation is present until drop")
    }

    fn cache(&self) -> &IUIAutomationCacheRequest {
        self.cache.as_ref().expect("cache request is present until drop")
    }

    fn selector_condition(&self, selector: &Selector) -> ApiResult<IUIAutomationCondition> {
        let a = self.automation();
        // SAFETY: valid interface pointer and VARIANTs that live across the calls.
        unsafe {
            match selector {
                Selector::Id(id) => a
                    .CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from(BSTR::from(id.as_str())))
                    .map_err(|e| map_err(&e, "condition")),
                Selector::NameType { name, control_type } => {
                    let type_id = control_type_id(control_type).ok_or_else(|| {
                        ApiError::permission("E_CONTROL_UNDECLARED", "the control is not declared for this target")
                    })?;
                    let by_name = a
                        .CreatePropertyCondition(UIA_NamePropertyId, &VARIANT::from(BSTR::from(name.as_str())))
                        .map_err(|e| map_err(&e, "condition"))?;
                    let by_type = a
                        .CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(type_id.0))
                        .map_err(|e| map_err(&e, "condition"))?;
                    a.CreateAndCondition(&by_name, &by_type).map_err(|e| map_err(&e, "condition"))
                }
            }
        }
    }

    /// Restricts a condition to elements provided by the bound process, so content
    /// hosted inside the window by another process is never reached.
    fn in_process(&self, pid: u32, condition: &IUIAutomationCondition) -> ApiResult<IUIAutomationCondition> {
        let a = self.automation();
        // SAFETY: valid interface pointers.
        unsafe {
            let by_pid = a
                .CreatePropertyCondition(UIA_ProcessIdPropertyId, &VARIANT::from(pid as i32))
                .map_err(|e| map_err(&e, "condition"))?;
            a.CreateAndCondition(&by_pid, condition).map_err(|e| map_err(&e, "condition"))
        }
    }

    fn root(&self, hwnd: isize) -> ApiResult<IUIAutomationElement> {
        // SAFETY: valid interface pointer; a stale HWND makes the call fail.
        unsafe { self.automation().ElementFromHandle(HWND(hwnd as *mut core::ffi::c_void)) }
            .map_err(|e| map_err(&e, "window"))
    }

    /// The one descendant of the window matching the selector. Two or more matches are
    /// refused: acting on "the first" could read or change a control the program did
    /// not mean. The search runs on every call, so this is the check right before the
    /// action.
    pub fn find_control(&self, hwnd: isize, pid: u32, selector: &Selector) -> ApiResult<IUIAutomationElement> {
        let root = self.root(hwnd)?;
        let condition = self.in_process(pid, &self.selector_condition(selector)?)?;
        let missing = || ApiError::window("E_CONTROL_NOT_FOUND", "the declared control is not present in the window");
        // SAFETY: valid interface pointers.
        unsafe {
            let found = match root.FindAllBuildCache(TreeScope_Descendants, &condition, self.cache()) {
                Ok(f) => f,
                Err(e) if is_null_result(&e) => return Err(missing()),
                Err(e) => return Err(map_err(&e, "find control")),
            };
            match found.Length().map_err(|e| map_err(&e, "find control"))? {
                0 => Err(missing()),
                1 => found.GetElement(0).map_err(|e| map_err(&e, "find control")),
                _ => Err(ApiError::window(
                    "E_CONTROL_AMBIGUOUS",
                    "more than one control in the window matches this selector; nothing was read or changed",
                )),
            }
        }
    }

    /// Declared, present, non-password controls in UIA tree order. Only elements that
    /// match a declared selector are requested from the target at all.
    pub fn list_declared(&self, hwnd: isize, pid: u32, decls: &[ControlDecl]) -> ApiResult<Vec<ControlInfo>> {
        let a = self.automation();
        let mut any: Option<IUIAutomationCondition> = None;
        for decl in decls {
            let c = self.selector_condition(&decl.selector)?;
            any = Some(match any {
                None => c,
                // SAFETY: valid interface pointers.
                Some(prev) => unsafe { a.CreateOrCondition(&prev, &c) }.map_err(|e| map_err(&e, "condition"))?,
            });
        }
        let Some(any) = any else { return Ok(Vec::new()) };
        let condition = self.in_process(pid, &any)?;
        let root = self.root(hwnd)?;
        let mut out: Vec<ControlInfo> = Vec::new();
        // SAFETY: valid interface pointers; cached getters only read the snapshot
        // fetched by FindAllBuildCache.
        unsafe {
            let found = match root.FindAllBuildCache(TreeScope_Descendants, &condition, self.cache()) {
                Ok(f) => f,
                Err(e) if is_null_result(&e) => return Ok(out),
                Err(e) => return Err(map_err(&e, "list controls")),
            };
            let len = found.Length().map_err(|e| map_err(&e, "list controls"))?;
            for i in 0..len {
                let el = found.GetElement(i).map_err(|e| map_err(&e, "list controls"))?;
                // Unknown counts as password: omit.
                if el.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(true) {
                    continue;
                }
                let automation_id = el.CachedAutomationId().map(|b| b.to_string()).unwrap_or_default();
                let name = el.CachedName().map(|b| b.to_string()).unwrap_or_default();
                let type_id = el.CachedControlType().unwrap_or_default();
                let type_name = control_type_name(type_id);

                let (mut click, mut input, mut read, mut selector) = (false, false, false, None);
                for decl in decls {
                    let hit = match &decl.selector {
                        Selector::Id(id) => !id.is_empty() && *id == automation_id,
                        Selector::NameType { name: n, control_type } => *n == name && control_type == type_name,
                    };
                    if hit {
                        if selector.is_none() {
                            selector = Some(decl.selector.clone());
                        }
                        if selector.as_ref() == Some(&decl.selector) {
                            click |= decl.click;
                            input |= decl.input;
                            read |= decl.read;
                        }
                    }
                }
                let Some(selector) = selector else { continue };
                // A selector matched by more than one element cannot be used with
                // click/input/read: it stays listed once, with no actions.
                if let Some(first) = out.iter_mut().find(|c| c.selector == selector) {
                    first.actions.clear();
                    continue;
                }
                let flag = |prop: UIA_PROPERTY_ID| {
                    el.GetCachedPropertyValue(prop).ok().and_then(|v| bool::try_from(&v).ok()).unwrap_or(false)
                };
                let can_click = flag(UIA_IsInvokePatternAvailablePropertyId)
                    || flag(UIA_IsTogglePatternAvailablePropertyId)
                    || flag(UIA_IsSelectionItemPatternAvailablePropertyId)
                    || flag(UIA_IsExpandCollapsePatternAvailablePropertyId);
                let can_input =
                    flag(UIA_IsValuePatternAvailablePropertyId) && !flag(UIA_ValueIsReadOnlyPropertyId);
                let mut actions = Vec::new();
                if click && can_click {
                    actions.push("click");
                }
                if input && can_input {
                    actions.push("input");
                }
                if read {
                    actions.push("read");
                }
                out.push(ControlInfo {
                    selector,
                    name,
                    control_type: type_name.to_string(),
                    enabled: el.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(false),
                    actions,
                });
            }
        }
        Ok(out)
    }
}

impl Drop for Uia {
    fn drop(&mut self) {
        self.cache = None;
        self.automation = None;
        if self.com_owned {
            // SAFETY: balances the successful CoInitializeEx in `new` on this thread
            // (the type is !Send); all COM pointers owned here were released above.
            unsafe { CoUninitialize() };
        }
    }
}

/// Password controls are refused for every action. An element whose IsPassword
/// property cannot be read is treated as a password control.
pub(crate) fn refuse_password(el: &IUIAutomationElement) -> ApiResult<()> {
    let refused = || ApiError::permission("E_CONTROL_PASSWORD", "password controls cannot be read or operated");
    // SAFETY: valid interface pointer.
    match unsafe { el.CurrentIsPassword() } {
        Ok(b) if !b.as_bool() => Ok(()),
        Ok(_) => Err(refused()),
        Err(e) if e.code() == HR_UIA_TIMEOUT || e.code() == HR_UIA_ELEMENT_NOT_AVAILABLE => {
            Err(map_err(&e, "inspect control"))
        }
        Err(_) => Err(refused()),
    }
}

fn require_enabled(el: &IUIAutomationElement) -> ApiResult<()> {
    // SAFETY: valid interface pointer.
    let enabled = unsafe { el.CurrentIsEnabled() }.map_err(|e| map_err(&e, "inspect control"))?;
    if enabled.as_bool() { Ok(()) } else { Err(ApiError::window("E_CONTROL_DISABLED", "the control is disabled")) }
}

fn pattern<T: Interface>(el: &IUIAutomationElement, id: UIA_PATTERN_ID) -> ApiResult<Option<T>> {
    // SAFETY: valid interface pointer; `T` is the interface that belongs to `id`.
    match unsafe { el.GetCurrentPatternAs::<T>(id) } {
        Ok(p) => Ok(Some(p)),
        Err(e) if e.code() == HR_UIA_TIMEOUT || e.code() == HR_UIA_ELEMENT_NOT_AVAILABLE => {
            Err(map_err(&e, "query pattern"))
        }
        Err(_) => Ok(None),
    }
}

/// Invoke, else Toggle, else SelectionItem.Select, else ExpandCollapse.
///
/// A control can advertise a pattern and still reject the call (observed: a WinForms
/// list item exposing Invoke answers "invalid operation" while its SelectionItem
/// works). A rejected pattern therefore falls through to the next supported one; a
/// time-out does not (the action may have happened). If every supported pattern
/// rejects the call, the first error is reported.
pub(crate) fn click(el: &IUIAutomationElement) -> ApiResult<()> {
    refuse_password(el)?;
    require_enabled(el)?;
    let mut first_error: Option<ApiError> = None;
    let mut attempt = |result: ApiResult<()>| -> Option<ApiResult<()>> {
        match result {
            Ok(()) => Some(Ok(())),
            Err(e) if e.kind == "TimeoutError" => Some(Err(e)),
            Err(e) => {
                first_error.get_or_insert(e);
                None
            }
        }
    };
    // SAFETY (all blocks below): valid pattern interface pointers obtained just above.
    if let Some(p) = pattern::<IUIAutomationInvokePattern>(el, UIA_InvokePatternId)? {
        if let Some(done) = attempt(unsafe { p.Invoke() }.map_err(|e| map_err(&e, "Invoke"))) {
            return done;
        }
    }
    if let Some(p) = pattern::<IUIAutomationTogglePattern>(el, UIA_TogglePatternId)? {
        if let Some(done) = attempt(unsafe { p.Toggle() }.map_err(|e| map_err(&e, "Toggle"))) {
            return done;
        }
    }
    if let Some(p) = pattern::<IUIAutomationSelectionItemPattern>(el, UIA_SelectionItemPatternId)? {
        if let Some(done) = attempt(unsafe { p.Select() }.map_err(|e| map_err(&e, "Select"))) {
            return done;
        }
    }
    if let Some(p) = pattern::<IUIAutomationExpandCollapsePattern>(el, UIA_ExpandCollapsePatternId)? {
        let state = unsafe { p.CurrentExpandCollapseState() }.map_err(|e| map_err(&e, "ExpandCollapse"))?;
        let result = if state == ExpandCollapseState_Collapsed || state == ExpandCollapseState_PartiallyExpanded {
            Some(unsafe { p.Expand() }.map_err(|e| map_err(&e, "Expand")))
        } else if state == ExpandCollapseState_Expanded {
            Some(unsafe { p.Collapse() }.map_err(|e| map_err(&e, "Collapse")))
        } else {
            None
        };
        if let Some(done) = result.and_then(&mut attempt) {
            return done;
        }
    }
    Err(first_error.unwrap_or_else(|| ApiError::window("E_CONTROL_UNSUPPORTED", "the control supports none of Invoke, Toggle, SelectionItem and ExpandCollapse")))
}

/// ValuePattern.SetValue followed by a read-back that must equal `text`.
pub(crate) fn input(el: &IUIAutomationElement, text: &str) -> ApiResult<()> {
    refuse_password(el)?;
    require_enabled(el)?;
    let Some(p) = pattern::<IUIAutomationValuePattern>(el, UIA_ValuePatternId)? else {
        return Err(ApiError::window("E_CONTROL_UNSUPPORTED", "the control has no ValuePattern"));
    };
    // SAFETY: valid pattern interface pointer.
    unsafe {
        if p.CurrentIsReadOnly().map_err(|e| map_err(&e, "Value.IsReadOnly"))?.as_bool() {
            return Err(ApiError::window("E_CONTROL_DISABLED", "the control is read-only"));
        }
        p.SetValue(&BSTR::from(text)).map_err(|e| map_err(&e, "Value.SetValue"))?;
        let now = p.CurrentValue().map_err(|e| map_err(&e, "Value.Value"))?;
        let expected: Vec<u16> = text.encode_utf16().collect();
        if *now != *expected.as_slice() {
            return Err(ApiError::window(
                "E_INPUT_NOT_APPLIED",
                "the control did not keep the value that was set (read-back differs)",
            ));
        }
    }
    Ok(())
}

/// ValuePattern.Value, else TextPattern document text, else the Name property.
pub(crate) fn read(el: &IUIAutomationElement, max_bytes: usize) -> ApiResult<String> {
    refuse_password(el)?;
    let too_large = || ApiError::window("E_CONTROL_TEXT_TOO_LARGE", "the control text exceeds the size limit");
    // SAFETY: valid interface pointers.
    let text: BSTR = unsafe {
        if let Some(p) = pattern::<IUIAutomationValuePattern>(el, UIA_ValuePatternId)? {
            p.CurrentValue().map_err(|e| map_err(&e, "Value.Value"))?
        } else if let Some(p) = pattern::<IUIAutomationTextPattern>(el, UIA_TextPatternId)? {
            // One UTF-16 unit is at least one UTF-8 byte, so max_bytes + 1 units are
            // enough to detect an over-limit text without fetching all of it.
            let limit = i32::try_from(max_bytes.saturating_add(1)).unwrap_or(i32::MAX);
            let range = p.DocumentRange().map_err(|e| map_err(&e, "Text.DocumentRange"))?;
            range.GetText(limit).map_err(|e| map_err(&e, "Text.GetText"))?
        } else {
            el.CurrentName().map_err(|e| map_err(&e, "Name"))?
        }
    };
    if text.len() > max_bytes {
        return Err(too_large());
    }
    let s = String::from_utf16_lossy(&text);
    if s.len() > max_bytes {
        return Err(too_large());
    }
    Ok(s)
}
