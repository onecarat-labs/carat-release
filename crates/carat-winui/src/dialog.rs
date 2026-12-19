//! Window machinery shared by the `UI.*` dialogs and the approval dialog.
//!
//! Plain top-level windows with standard child controls and our own modal loop
//! (`IsDialogMessageW` gives Tab / Enter / Esc handling). All state lives on the
//! stack of the calling thread and is reached from the window procedure through
//! `GWLP_USERDATA`; every field the procedure touches is a `Cell`, so re-entrant
//! messages are harmless.

use std::cell::Cell;
use std::ffi::c_void;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, COLOR_BTNFACE, COLOR_WINDOW, COLOR_WINDOWTEXT, CreateFontIndirectW, CreateSolidBrush,
    DEFAULT_GUI_FONT, DT_CALCRECT, DT_EDITCONTROL, DT_NOPREFIX, DT_SINGLELINE, DT_WORDBREAK, DeleteObject,
    DrawTextW, EndPaint, FillRect, GetDC, GetStockObject, GetSysColor, GetSysColorBrush, HBRUSH, HDC, HFONT,
    HGDIOBJ, PAINTSTRUCT, ReleaseDC, SelectObject, SetBkColor, SetTextColor,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::StationsAndDesktops::{
    GetProcessWindowStation, GetThreadDesktop, GetUserObjectInformationW, UOI_FLAGS, USEROBJECTFLAGS,
};
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForWindow, GetSystemMetricsForDpi, SystemParametersInfoForDpi,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus, IsWindowEnabled, SetActiveWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetClientRect, GetDlgItem,
    GetMessageW, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, HMENU, IDC_ARROW, IsChild,
    IsDialogMessageW, KillTimer, LoadCursorW, MSG, NONCLIENTMETRICSW, PostQuitMessage, RegisterClassExW,
    SM_CXVSCROLL, SPI_GETNONCLIENTMETRICS, SPI_GETWORKAREA, SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOZORDER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SendMessageW, SetForegroundWindow, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW, TranslateMessage, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_ACTIVATE, WM_CLOSE, WM_COMMAND, WM_CTLCOLORBTN, WM_CTLCOLORSTATIC, WM_PAINT, WM_SETFOCUS,
    WM_SETFONT, WM_TIMER, WNDCLASSEXW,
};
use windows::core::{PCWSTR, w};

use crate::text::{inert_line, inert_multiline, wide};
use crate::{
    APPROVAL_ARM_DELAY, APPROVAL_BANNER, APPROVAL_CAPTION, APPROVAL_FIELD_MAX_CHARS, APPROVAL_MAX_ITEMS,
    APPROVAL_WINDOW_CLASS, ASK_WINDOW_CLASS, ApprovalChoice, ApprovalRequest, CONFIRM_WINDOW_CLASS, DialogEnd,
    ID_ALLOW, ID_APPROVAL_BANNER, ID_APPROVAL_ITEMS, ID_APPROVAL_NOTE, ID_APPROVAL_OPERATION,
    ID_APPROVAL_PROGRAM, ID_APPROVAL_SUMMARY, ID_CANCEL, ID_DENY, ID_HEADER, ID_INPUT, ID_LIST, ID_NO, ID_OK,
    ID_RADIO_ONCE, ID_RADIO_REMEMBER, ID_RADIO_SESSION, ID_TEXT, ID_YES, LABEL_FIELD_MAX_CHARS,
    MESSAGE_WINDOW_CLASS, ProgramLabel, SELECT_WINDOW_CLASS, TITLE_MAX_CHARS, UI_CAPTION_SUFFIX, UI_HEADER_PREFIX,
};

// Raw style / message values (kept local so the code does not depend on which
// `windows` module happens to export each newtype).
const WS_POPUP: u32 = 0x8000_0000;
const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_DISABLED: u32 = 0x0800_0000;
const WS_CLIPCHILDREN: u32 = 0x0200_0000;
const WS_CAPTION: u32 = 0x00C0_0000;
const WS_BORDER: u32 = 0x0080_0000;
const WS_VSCROLL: u32 = 0x0020_0000;
const WS_HSCROLL: u32 = 0x0010_0000;
const WS_SYSMENU: u32 = 0x0008_0000;
const WS_GROUP: u32 = 0x0002_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const WS_EX_DLGMODALFRAME: u32 = 0x0001;
const WS_EX_TOPMOST: u32 = 0x0008;
const WS_EX_CLIENTEDGE: u32 = 0x0200;
const WS_EX_CONTROLPARENT: u32 = 0x0001_0000;
const BS_DEFPUSHBUTTON: u32 = 0x1;
const BS_AUTORADIOBUTTON: u32 = 0x9;
const SS_ETCHEDHORZ: u32 = 0x10;
const SS_NOPREFIX: u32 = 0x80;
const SS_EDITCONTROL: u32 = 0x2000;
const ES_MULTILINE: u32 = 0x4;
const ES_AUTOVSCROLL: u32 = 0x40;
const ES_AUTOHSCROLL: u32 = 0x80;
const ES_READONLY: u32 = 0x800;
const LBS_NOTIFY: u32 = 0x1;
const LBS_NOINTEGRALHEIGHT: u32 = 0x100;
const BM_GETCHECK: u32 = 0xF0;
const BM_SETCHECK: u32 = 0xF1;
const EM_SETSEL: u32 = 0xB1;
const LB_ADDSTRING: u32 = 0x180;
const LB_GETCURSEL: u32 = 0x188;
const LB_SETHORIZONTALEXTENT: u32 = 0x194;
const LB_GETITEMHEIGHT: u32 = 0x1A1;
const LBN_SELCHANGE: u32 = 1;
const LBN_DBLCLK: u32 = 2;
const BN_CLICKED: u32 = 0;
const DM_GETDEFID: u32 = 0x400;
const DC_HASDEFID: isize = 0x534B;
const WSF_VISIBLE: u32 = 1;

const TIMER_DEADLINE: usize = 1;
const TIMER_ARM: usize = 2;
const TIMER_SELECT_SYNC: usize = 3;

/// Banner background, RGB(0x9B, 0x2D, 0x1F) as a COLORREF (0x00BBGGRR).
const BANNER_COLOR: u32 = 0x001F_2D9B;
const BANNER_TEXT: u32 = 0x00FF_FFFF;

const RADIOS: [i32; 3] = [ID_RADIO_ONCE, ID_RADIO_SESSION, ID_RADIO_REMEMBER];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Message,
    Ask,
    Confirm,
    Select,
    Approval,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Outcome {
    /// A button ended the dialog. For the approval dialog an accepted 許可 is
    /// reported as the ID of the radio button that was checked at that moment.
    Command(i32),
    Closed,
    TimedOut,
}

struct State {
    kind: Kind,
    outcome: Cell<Option<Outcome>>,
    deadline: Instant,
    def_id: Cell<i32>,
    last_focus: Cell<HWND>,
    /// Approval only: 許可 is ignored before this instant.
    armed_at: Cell<Option<Instant>>,
    banner: Cell<HWND>,
    banner_h: Cell<i32>,
    banner_brush: HBRUSH,
}

impl State {
    fn finish(&self, outcome: Outcome) {
        if self.outcome.get().is_none() {
            self.outcome.set(Some(outcome));
        }
    }
}

fn send(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    unsafe { SendMessageW(hwnd, msg, Some(WPARAM(wp)), Some(LPARAM(lp))).0 }
}

fn item(parent: HWND, id: i32) -> Option<HWND> {
    unsafe { GetDlgItem(Some(parent), id).ok().filter(|h| !h.0.is_null()) }
}

fn checked_radio(hwnd: HWND) -> Option<i32> {
    RADIOS.into_iter().find(|&id| item(hwnd, id).is_some_and(|h| send(h, BM_GETCHECK, 0, 0) == 1))
}

fn list_selection(hwnd: HWND) -> Option<usize> {
    let sel = item(hwnd, ID_LIST).map(|l| send(l, LB_GETCURSEL, 0, 0)).unwrap_or(-1);
    usize::try_from(sel).ok()
}

/// Keeps the OK button of the select dialog enabled exactly when a row is chosen.
fn sync_select_ok(hwnd: HWND) {
    if let Some(ok) = item(hwnd, ID_OK) {
        let want = list_selection(hwnd).is_some();
        unsafe {
            if IsWindowEnabled(ok).as_bool() != want {
                let _ = EnableWindow(ok, want);
            }
        }
    }
}

fn set_deadline_timer(hwnd: HWND, deadline: Instant) {
    let ms = deadline.saturating_duration_since(Instant::now()).as_millis().clamp(10, 0x7FFF_FFFF) as u32;
    unsafe {
        SetTimer(Some(hwnd), TIMER_DEADLINE, ms, None);
    }
}

fn on_timer(hwnd: HWND, st: &State, id: usize) {
    match id {
        TIMER_DEADLINE => {
            if Instant::now() >= st.deadline {
                st.finish(Outcome::TimedOut);
            } else {
                set_deadline_timer(hwnd, st.deadline);
            }
        }
        TIMER_ARM => {
            if st.armed_at.get().is_some_and(|t| Instant::now() >= t) {
                unsafe {
                    let _ = KillTimer(Some(hwnd), TIMER_ARM);
                    if RADIOS.into_iter().any(|id| item(hwnd, id).is_some())
                        && let Some(allow) = item(hwnd, ID_ALLOW)
                    {
                        let _ = EnableWindow(allow, true);
                    }
                }
            }
        }
        TIMER_SELECT_SYNC => sync_select_ok(hwnd),
        _ => {}
    }
}

fn on_command(hwnd: HWND, st: &State, id: i32, code: u32) {
    let clicked = code == BN_CLICKED;
    match (st.kind, id) {
        (Kind::Message, ID_OK) if clicked => st.finish(Outcome::Command(ID_OK)),
        (Kind::Message, ID_CANCEL) => st.finish(Outcome::Closed),
        (Kind::Ask, ID_OK | ID_CANCEL) if clicked => st.finish(Outcome::Command(id)),
        (Kind::Confirm, ID_YES | ID_NO) if clicked => st.finish(Outcome::Command(id)),
        (Kind::Confirm, ID_CANCEL) => st.finish(Outcome::Closed),
        (Kind::Select, ID_LIST) => {
            if code == LBN_SELCHANGE {
                sync_select_ok(hwnd);
            } else if code == LBN_DBLCLK && list_selection(hwnd).is_some() {
                st.finish(Outcome::Command(ID_OK));
            }
        }
        (Kind::Select, ID_OK) if clicked => {
            if list_selection(hwnd).is_some() {
                st.finish(Outcome::Command(ID_OK));
            }
        }
        (Kind::Select, ID_CANCEL) if clicked => st.finish(Outcome::Command(ID_CANCEL)),
        (Kind::Approval, ID_ALLOW) if clicked => {
            // Accepted only when the arming delay has passed, the button is
            // really enabled, and an offered scope is checked. A WM_COMMAND
            // posted from elsewhere before that is ignored.
            let armed = st.armed_at.get().is_some_and(|t| Instant::now() >= t);
            let enabled = item(hwnd, ID_ALLOW).is_some_and(|h| unsafe { IsWindowEnabled(h).as_bool() });
            if armed
                && enabled
                && let Some(radio) = checked_radio(hwnd)
            {
                st.finish(Outcome::Command(radio));
            }
        }
        (Kind::Approval, ID_DENY) if clicked => st.finish(Outcome::Command(ID_DENY)),
        (Kind::Approval, ID_CANCEL) => st.finish(Outcome::Closed),
        _ => {}
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let st = &*ptr;
        match msg {
            WM_CLOSE => {
                st.finish(Outcome::Closed);
                LRESULT(0)
            }
            WM_TIMER => {
                on_timer(hwnd, st, wp.0);
                LRESULT(0)
            }
            WM_COMMAND => {
                on_command(hwnd, st, (wp.0 & 0xFFFF) as i32, ((wp.0 >> 16) & 0xFFFF) as u32);
                LRESULT(0)
            }
            DM_GETDEFID => LRESULT((DC_HASDEFID << 16) | st.def_id.get() as isize),
            WM_ACTIVATE => {
                if wp.0 & 0xFFFF == 0 {
                    let focus = GetFocus();
                    if !focus.0.is_null() && IsChild(hwnd, focus).as_bool() {
                        st.last_focus.set(focus);
                    }
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_SETFOCUS => {
                let focus = st.last_focus.get();
                if !focus.0.is_null() {
                    let _ = SetFocus(Some(focus));
                }
                LRESULT(0)
            }
            WM_PAINT if st.kind == Kind::Approval => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                rc.bottom = st.banner_h.get();
                FillRect(hdc, &rc, st.banner_brush);
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLORBTN if st.kind == Kind::Approval => {
                let hdc = HDC(wp.0 as *mut c_void);
                if lp.0 == st.banner.get().0 as isize {
                    SetTextColor(hdc, COLORREF(BANNER_TEXT));
                    SetBkColor(hdc, COLORREF(BANNER_COLOR));
                    LRESULT(st.banner_brush.0 as isize)
                } else {
                    SetTextColor(hdc, COLORREF(GetSysColor(COLOR_WINDOWTEXT)));
                    SetBkColor(hdc, COLORREF(GetSysColor(COLOR_WINDOW)));
                    LRESULT(GetSysColorBrush(COLOR_WINDOW).0 as isize)
                }
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

// ---- layout helper -----------------------------------------------------------

struct Ui {
    hwnd: HWND,
    hinst: HINSTANCE,
    dpi: u32,
    font: HFONT,
    bold: HFONT,
    big: HFONT,
    mono: HFONT,
    work_w: i32,
    work_h: i32,
    nc_w: i32,
    nc_h: i32,
}

struct Built {
    client_w: i32,
    client_h: i32,
    focus: HWND,
    def_id: i32,
    banner: HWND,
    banner_h: i32,
}

impl Ui {
    fn px(&self, dp: i32) -> i32 {
        (dp as i64 * self.dpi as i64 / 96) as i32
    }

    /// Height available for the client area on the primary work area.
    fn avail_h(&self) -> i32 {
        self.work_h - self.nc_h - self.px(8)
    }

    /// Content width: `dp` scaled, but never wider than the work area allows.
    fn content_w(&self, dp: i32, margin: i32) -> i32 {
        self.px(dp).min(self.work_w - self.nc_w - 2 * margin - self.px(8)).max(self.px(120))
    }

    #[allow(clippy::too_many_arguments)]
    fn add(
        &self,
        class: PCWSTR,
        text: &str,
        style: u32,
        ex: u32,
        id: i32,
        font: HFONT,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    ) -> HWND {
        let text = wide(text);
        unsafe {
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(ex),
                class,
                PCWSTR(text.as_ptr()),
                WINDOW_STYLE(WS_CHILD | WS_VISIBLE | style),
                x,
                y,
                w,
                h,
                Some(self.hwnd),
                Some(HMENU(id as isize as *mut c_void)),
                Some(self.hinst),
                None,
            )
            .unwrap_or_default();
            send(hwnd, WM_SETFONT, font.0 as usize, 1);
            hwnd
        }
    }

    fn draw_calc(&self, font: HFONT, text: &str, width: i32, single: bool) -> (i32, i32) {
        let mut buf: Vec<u16> = text.encode_utf16().collect();
        if buf.is_empty() {
            buf.push(u16::from(b' '));
        }
        unsafe {
            let hdc = GetDC(Some(self.hwnd));
            let old = SelectObject(hdc, HGDIOBJ(font.0));
            let mut rc = RECT { left: 0, top: 0, right: width, bottom: 0 };
            let format = if single {
                DT_CALCRECT | DT_NOPREFIX | DT_SINGLELINE
            } else {
                DT_CALCRECT | DT_NOPREFIX | DT_WORDBREAK | DT_EDITCONTROL
            };
            DrawTextW(hdc, &mut buf, &mut rc, format);
            SelectObject(hdc, old);
            ReleaseDC(Some(self.hwnd), hdc);
            (rc.right - rc.left, rc.bottom - rc.top)
        }
    }

    /// Size of `text` wrapped to `width`.
    fn measure(&self, font: HFONT, text: &str, width: i32) -> (i32, i32) {
        self.draw_calc(font, text, width, false)
    }

    fn line_w(&self, font: HFONT, text: &str) -> i32 {
        self.draw_calc(font, text, 0, true).0
    }

    fn line_h(&self, font: HFONT) -> i32 {
        self.draw_calc(font, "Ag漢", 0, true).1
    }

    /// Wrapped inert text. A STATIC when it fits into `max_h`; otherwise a
    /// read-only multi-line EDIT with a vertical scrollbar. Returns the height used.
    #[allow(clippy::too_many_arguments)]
    fn text_block(&self, id: i32, text: &str, font: HFONT, x: i32, y: i32, w: i32, max_h: i32) -> i32 {
        let (mw, mh) = self.measure(font, text, w);
        let h = mh + self.px(2);
        if mw <= w && h <= max_h {
            self.add(w!("STATIC"), text, SS_NOPREFIX | SS_EDITCONTROL, 0, id, font, x, y, w, h);
            return h;
        }
        let scrollbar = unsafe { GetSystemMetricsForDpi(SM_CXVSCROLL, self.dpi) };
        let inner = (w - scrollbar - self.px(12)).max(self.px(40));
        let (iw, ih) = self.measure(font, text, inner);
        let estimate = if iw > inner { (iw / inner + 2) * self.line_h(font) } else { ih } + self.px(10);
        let h = estimate.min(max_h).max(self.px(40));
        self.add(
            w!("EDIT"),
            text,
            ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL | WS_VSCROLL | WS_BORDER,
            0,
            id,
            font,
            x,
            y,
            w,
            h,
        );
        h
    }

    fn label(&self, text: &str, x: i32, y: i32, w: i32) -> i32 {
        let h = self.line_h(self.font) + self.px(2);
        self.add(w!("STATIC"), text, SS_NOPREFIX, 0, -1, self.font, x, y, w, h);
        h
    }

    fn button_size(&self) -> (i32, i32) {
        (self.px(100), self.line_h(self.font) + self.px(12))
    }

    /// A right-aligned row of push buttons, created left to right (= Tab order).
    /// Each entry is (id, label, extra style).
    fn button_row(&self, buttons: &[(i32, &str, u32)], margin: i32, y: i32, content_w: i32) -> Vec<HWND> {
        let (bw, bh) = self.button_size();
        let gap = self.px(10);
        let total = buttons.len() as i32 * bw + (buttons.len() as i32 - 1) * gap;
        let mut x = margin + content_w - total;
        let mut out = Vec::new();
        for &(id, text, style) in buttons {
            out.push(self.add(w!("BUTTON"), text, WS_TABSTOP | style, 0, id, self.font, x, y, bw, bh));
            x += bw + gap;
        }
        out
    }
}

struct Fonts {
    font: HFONT,
    bold: HFONT,
    big: HFONT,
    mono: HFONT,
    owned: bool,
}

fn make_fonts(dpi: u32) -> Fonts {
    unsafe {
        let mut ncm = NONCLIENTMETRICSW { cbSize: size_of::<NONCLIENTMETRICSW>() as u32, ..Default::default() };
        let ok = SystemParametersInfoForDpi(
            SPI_GETNONCLIENTMETRICS.0,
            ncm.cbSize,
            Some(&mut ncm as *mut _ as *mut c_void),
            0,
            dpi,
        )
        .is_ok();
        if !ok {
            let f = HFONT(GetStockObject(DEFAULT_GUI_FONT).0);
            return Fonts { font: f, bold: f, big: f, mono: f, owned: false };
        }
        let base = ncm.lfMessageFont;
        let mut bold = base;
        bold.lfWeight = 700;
        let mut big = bold;
        big.lfHeight = base.lfHeight * 4 / 3;
        let mut mono = base;
        mono.lfFaceName = [0; 32];
        for (dst, src) in mono.lfFaceName.iter_mut().zip("Consolas".encode_utf16()) {
            *dst = src;
        }
        Fonts {
            font: CreateFontIndirectW(&base),
            bold: CreateFontIndirectW(&bold),
            big: CreateFontIndirectW(&big),
            mono: CreateFontIndirectW(&mono),
            owned: true,
        }
    }
}

fn work_area() -> RECT {
    let mut rc = RECT::default();
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut rc as *mut _ as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
    };
    if !ok || rc.right <= rc.left || rc.bottom <= rc.top {
        rc = RECT { left: 0, top: 0, right: 1024, bottom: 768 };
    }
    rc
}

/// Creates the window, runs the modal loop and destroys the window again.
/// `collect` runs after the dialog ended but before destruction, to read
/// control contents. `None` means the window could not be created.
fn run_dialog<E>(
    kind: Kind,
    class: &str,
    caption: &str,
    timeout: Duration,
    build: impl FnOnce(&Ui) -> Built,
    collect: impl FnOnce(HWND) -> E,
) -> Option<(Outcome, E)> {
    unsafe {
        let hinst = HINSTANCE(GetModuleHandleW(None).ok()?.0);
        let approval = kind == Kind::Approval;
        let class_w = wide(class);
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: GetSysColorBrush(if approval { COLOR_WINDOW } else { COLOR_BTNFACE }),
            lpszClassName: PCWSTR(class_w.as_ptr()),
            ..Default::default()
        };
        // Fails harmlessly with ERROR_CLASS_ALREADY_EXISTS on every later call.
        RegisterClassExW(&wc);

        let work = work_area();
        let style = WINDOW_STYLE(WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN);
        let ex = WINDOW_EX_STYLE(
            WS_EX_DLGMODALFRAME | WS_EX_CONTROLPARENT | if approval { WS_EX_TOPMOST } else { 0 },
        );
        let caption_w = wide(caption);
        // Created on the primary work area so the window DPI is the DPI it is laid out for.
        let hwnd = CreateWindowExW(
            ex,
            PCWSTR(class_w.as_ptr()),
            PCWSTR(caption_w.as_ptr()),
            style,
            work.left,
            work.top,
            200,
            100,
            None,
            None,
            Some(hinst),
            None,
        )
        .ok()?;

        let dpi = match GetDpiForWindow(hwnd) {
            0 => 96,
            d => d,
        };
        let mut nc = RECT::default();
        let _ = AdjustWindowRectExForDpi(&mut nc, style, false, ex, dpi);
        let fonts = make_fonts(dpi);
        let ui = Ui {
            hwnd,
            hinst,
            dpi,
            font: fonts.font,
            bold: fonts.bold,
            big: fonts.big,
            mono: fonts.mono,
            work_w: work.right - work.left,
            work_h: work.bottom - work.top,
            nc_w: nc.right - nc.left,
            nc_h: nc.bottom - nc.top,
        };
        let built = build(&ui);

        let banner_brush = if approval { CreateSolidBrush(COLORREF(BANNER_COLOR)) } else { HBRUSH::default() };
        let now = Instant::now();
        let state = State {
            kind,
            outcome: Cell::new(None),
            deadline: now.checked_add(timeout).unwrap_or(now + Duration::from_secs(10 * 365 * 86400)),
            def_id: Cell::new(built.def_id),
            last_focus: Cell::new(built.focus),
            armed_at: Cell::new(None),
            banner: Cell::new(built.banner),
            banner_h: Cell::new(built.banner_h),
            banner_brush,
        };

        let w = (built.client_w + ui.nc_w).min(ui.work_w);
        let h = (built.client_h + ui.nc_h).min(ui.work_h);
        let x = work.left + (ui.work_w - w) / 2;
        let y = work.top + (ui.work_h - h) / 2;
        let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, &state as *const State as isize);

        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd); // best effort
        let _ = SetActiveWindow(hwnd);
        if !built.focus.0.is_null() {
            let _ = SetFocus(Some(built.focus));
        }
        set_deadline_timer(hwnd, state.deadline);
        match kind {
            Kind::Approval => {
                state.armed_at.set(Some(Instant::now() + APPROVAL_ARM_DELAY));
                SetTimer(Some(hwnd), TIMER_ARM, 50, None);
            }
            Kind::Select => {
                SetTimer(Some(hwnd), TIMER_SELECT_SYNC, 100, None);
            }
            _ => {}
        }

        let mut msg = MSG::default();
        while state.outcome.get().is_none() {
            let r = GetMessageW(&mut msg, None, 0, 0).0;
            if r == 0 {
                // WM_QUIT is not ours to swallow: pass it on to the outer loop.
                PostQuitMessage(msg.wParam.0 as i32);
                state.finish(Outcome::Closed);
                break;
            }
            if r == -1 {
                state.finish(Outcome::Closed);
                break;
            }
            if !IsDialogMessageW(hwnd, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let outcome = state.outcome.get().unwrap_or(Outcome::Closed);
        let extra = collect(hwnd);

        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hwnd);
        if fonts.owned {
            for f in [fonts.font, fonts.bold, fonts.big, fonts.mono] {
                let _ = DeleteObject(HGDIOBJ(f.0));
            }
        }
        if approval {
            let _ = DeleteObject(HGDIOBJ(banner_brush.0));
        }
        Some((outcome, extra))
    }
}

// ---- UI.* dialogs -------------------------------------------------------------

const UI_TEXT_MAX_CHARS: usize = 8000;

fn ui_caption(title: &str) -> String {
    // A program must not be able to put the Runtime's own wording into a caption.
    let shown = inert_line(title, TITLE_MAX_CHARS);
    let lowered = shown.to_lowercase();
    let imitates = lowered.contains("runtime") || shown.contains("ランタイム") || shown.contains("許可の確認") || shown.contains("承認");
    let shown = if imitates { "（題名は表示されません）".to_string() } else { shown };
    format!("{shown}{UI_CAPTION_SUFFIX}")
}

fn program_detail(program: &ProgramLabel) -> String {
    format!(
        "（バージョン: {}／発行元: {}）",
        inert_line(&program.version, LABEL_FIELD_MAX_CHARS),
        program.publisher.as_deref().map(|p| inert_line(p, LABEL_FIELD_MAX_CHARS)).unwrap_or_else(|| "不明".into()),
    )
}

/// Header ("プログラムからのメッセージ: <id>"), separator and the program text.
/// `below` is the height still needed under the text. Returns (margin, content
/// width, y below the text).
fn ui_top(ui: &Ui, program: &ProgramLabel, text: &str, below: i32) -> (i32, i32, i32) {
    let m = ui.px(14);
    let cw = ui.content_w(460, m);
    let mut y = m;
    let header = format!("{}{}", UI_HEADER_PREFIX, inert_line(&program.id, LABEL_FIELD_MAX_CHARS));
    y += ui.text_block(ID_HEADER, &header, ui.bold, m, y, cw, ui.px(64)) + ui.px(2);
    y += ui.text_block(crate::ID_PROGRAM_DETAIL, &program_detail(program), ui.font, m, y, cw, ui.px(64)) + ui.px(8);
    ui.add(w!("STATIC"), "", SS_ETCHEDHORZ, 0, -1, ui.font, m, y, cw, 2);
    y += ui.px(10);
    let cap = (ui.avail_h() - y - below - ui.px(14)).clamp(ui.px(40), ui.px(380));
    y += ui.text_block(ID_TEXT, &inert_multiline(text, UI_TEXT_MAX_CHARS), ui.font, m, y, cw, cap) + ui.px(14);
    (m, cw, y)
}

fn built(ui: &Ui, m: i32, cw: i32, y_buttons: i32, focus: HWND, def_id: i32) -> Built {
    Built {
        client_w: cw + 2 * m,
        client_h: y_buttons + ui.button_size().1 + m,
        focus,
        def_id,
        banner: HWND::default(),
        banner_h: 0,
    }
}

pub(crate) fn message(program: &ProgramLabel, title: &str, text: &str, timeout: Duration) -> DialogEnd<()> {
    let result = run_dialog(
        Kind::Message,
        MESSAGE_WINDOW_CLASS,
        &ui_caption(title),
        timeout,
        |ui| {
            let below = ui.button_size().1 + ui.px(14);
            let (m, cw, y) = ui_top(ui, program, text, below);
            let b = ui.button_row(&[(ID_OK, "OK", BS_DEFPUSHBUTTON)], m, y, cw);
            built(ui, m, cw, y, b[0], ID_OK)
        },
        |_| (),
    );
    match result {
        None => DialogEnd::Cancelled,
        Some((Outcome::TimedOut, _)) => DialogEnd::TimedOut,
        Some(_) => DialogEnd::Value(()),
    }
}

fn window_text(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd).max(0) as usize;
        let mut buf = vec![0u16; len + 1];
        let n = GetWindowTextW(hwnd, &mut buf).max(0) as usize;
        String::from_utf16_lossy(&buf[..n.min(len)])
    }
}

pub(crate) fn ask(
    program: &ProgramLabel,
    title: &str,
    question: &str,
    default: &str,
    timeout: Duration,
) -> DialogEnd<String> {
    let result = run_dialog(
        Kind::Ask,
        ASK_WINDOW_CLASS,
        &ui_caption(title),
        timeout,
        |ui| {
            let input_h = ui.line_h(ui.font) + ui.px(10);
            let below = input_h + ui.px(14) + ui.button_size().1 + ui.px(14);
            let (m, cw, mut y) = ui_top(ui, program, question, below);
            let input = ui.add(
                w!("EDIT"),
                &inert_line(default, 4000),
                WS_TABSTOP | ES_AUTOHSCROLL,
                WS_EX_CLIENTEDGE,
                ID_INPUT,
                ui.font,
                m,
                y,
                cw,
                input_h,
            );
            send(input, EM_SETSEL, 0, -1);
            y += input_h + ui.px(14);
            ui.button_row(&[(ID_OK, "OK", BS_DEFPUSHBUTTON), (ID_CANCEL, "キャンセル", 0)], m, y, cw);
            built(ui, m, cw, y, input, ID_OK)
        },
        |hwnd| item(hwnd, ID_INPUT).map(window_text).unwrap_or_default(),
    );
    match result {
        Some((Outcome::Command(ID_OK), text)) => DialogEnd::Value(text),
        Some((Outcome::TimedOut, _)) => DialogEnd::TimedOut,
        _ => DialogEnd::Cancelled,
    }
}

pub(crate) fn confirm(
    program: &ProgramLabel,
    title: &str,
    question: &str,
    default_yes: bool,
    timeout: Duration,
) -> DialogEnd<bool> {
    let result = run_dialog(
        Kind::Confirm,
        CONFIRM_WINDOW_CLASS,
        &ui_caption(title),
        timeout,
        |ui| {
            let below = ui.button_size().1 + ui.px(14);
            let (m, cw, y) = ui_top(ui, program, question, below);
            let (ys, ns) = if default_yes { (BS_DEFPUSHBUTTON, 0) } else { (0, BS_DEFPUSHBUTTON) };
            let b = ui.button_row(&[(ID_YES, "はい", ys), (ID_NO, "いいえ", ns)], m, y, cw);
            let (focus, def_id) = if default_yes { (b[0], ID_YES) } else { (b[1], ID_NO) };
            built(ui, m, cw, y, focus, def_id)
        },
        |_| (),
    );
    // Only an explicit button gives a bool; `default_yes` never leaks into the result.
    match result {
        Some((Outcome::Command(ID_YES), _)) => DialogEnd::Value(true),
        Some((Outcome::Command(ID_NO), _)) => DialogEnd::Value(false),
        Some((Outcome::TimedOut, _)) => DialogEnd::TimedOut,
        _ => DialogEnd::Cancelled,
    }
}

pub(crate) fn select(
    program: &ProgramLabel,
    title: &str,
    question: &str,
    options: &[String],
    timeout: Duration,
) -> DialogEnd<String> {
    let result = run_dialog(
        Kind::Select,
        SELECT_WINDOW_CLASS,
        &ui_caption(title),
        timeout,
        |ui| {
            let rows = (options.len() as i32).clamp(3, 10);
            let shown: Vec<String> = options.iter().map(|o| inert_line(o, 200)).collect();
            let scrollbar = unsafe { GetSystemMetricsForDpi(SM_CXVSCROLL, ui.dpi) };
            let list_est = (rows + 1) * (ui.line_h(ui.font) + ui.px(2)) + scrollbar + ui.px(8);
            let below = list_est + ui.px(14) + ui.button_size().1 + ui.px(14);
            let (m, cw, mut y) = ui_top(ui, program, question, below);
            let extent = shown.iter().map(|s| ui.line_w(ui.font, s)).max().unwrap_or(0) + ui.px(8);
            let wide_rows = extent > cw - scrollbar - ui.px(8);
            let list = ui.add(
                w!("LISTBOX"),
                "",
                WS_TABSTOP | WS_VSCROLL | LBS_NOTIFY | LBS_NOINTEGRALHEIGHT | if wide_rows { WS_HSCROLL } else { 0 },
                WS_EX_CLIENTEDGE,
                ID_LIST,
                ui.font,
                m,
                y,
                cw,
                list_est,
            );
            for s in &shown {
                let ws = wide(s);
                send(list, LB_ADDSTRING, 0, ws.as_ptr() as isize);
            }
            if wide_rows {
                send(list, LB_SETHORIZONTALEXTENT, extent as usize, 0);
            }
            let item_h = send(list, LB_GETITEMHEIGHT, 0, 0) as i32;
            let list_h = if item_h > 0 {
                (rows * item_h + ui.px(6) + if wide_rows { scrollbar } else { 0 }).min(list_est)
            } else {
                list_est
            };
            unsafe {
                let _ = SetWindowPos(list, None, 0, 0, cw, list_h, SWP_NOZORDER | SWP_NOMOVE | SWP_NOACTIVATE);
            }
            y += list_h + ui.px(14);
            // OK starts disabled: nothing is preselected.
            ui.button_row(&[(ID_OK, "OK", BS_DEFPUSHBUTTON | WS_DISABLED), (ID_CANCEL, "キャンセル", 0)], m, y, cw);
            built(ui, m, cw, y, list, ID_OK)
        },
        list_selection,
    );
    match result {
        Some((Outcome::Command(ID_OK), Some(index))) if index < options.len() => {
            DialogEnd::Value(options[index].clone())
        }
        Some((Outcome::TimedOut, _)) => DialogEnd::TimedOut,
        _ => DialogEnd::Cancelled,
    }
}

// ---- approval dialog -----------------------------------------------------------

fn approval_items_text(request: &ApprovalRequest) -> String {
    let mut lines: Vec<String> = request
        .items
        .iter()
        .take(APPROVAL_MAX_ITEMS)
        .map(|it| {
            format!(
                "・{} — {} — {}",
                inert_line(&it.capability, LABEL_FIELD_MAX_CHARS),
                inert_line(&it.description, APPROVAL_FIELD_MAX_CHARS),
                inert_line(&it.scope, APPROVAL_FIELD_MAX_CHARS),
            )
        })
        .collect();
    if request.items.len() > APPROVAL_MAX_ITEMS {
        lines.push(format!("ほか {} 件", request.items.len() - APPROVAL_MAX_ITEMS));
    }
    if lines.is_empty() {
        lines.push("（項目なし）".to_string());
    }
    lines.join("\r\n")
}

fn build_approval(ui: &Ui, request: &ApprovalRequest) -> Built {
    let m = ui.px(16);
    let cw = ui.content_w(540, m);
    let gap = ui.px(10);
    let line = ui.line_h(ui.font) + ui.px(2);
    let (_, bh) = ui.button_size();

    let offered: Vec<(i32, &str)> = [
        (request.allow_once, ID_RADIO_ONCE, "今回の操作だけ許可"),
        (request.allow_session, ID_RADIO_SESSION, "この実行の間だけ許可"),
        (request.allow_remember, ID_RADIO_REMEMBER, request.remember_label.as_deref().unwrap_or("今後も許可（記憶する）")),
    ]
    .into_iter()
    .filter(|(on, _, _)| *on)
    .map(|(_, id, text)| (id, text))
    .collect();
    let radio_h = ui.line_h(ui.font) + ui.px(8);
    let note = "この画面は Carat Runtime が表示しています。上のプログラムが表示したものではありません。";
    let note_h = ui.measure(ui.font, note, cw).1 + ui.px(2);

    // Banner band (painted by the parent) with the banner text on top of it.
    let banner_line = ui.line_h(ui.big);
    let banner_h = banner_line + ui.px(22);
    let banner = ui.add(
        w!("STATIC"),
        APPROVAL_BANNER,
        SS_NOPREFIX,
        0,
        ID_APPROVAL_BANNER,
        ui.big,
        m,
        (banner_h - banner_line) / 2,
        cw,
        banner_line,
    );

    // Everything below the item list has a fixed height; the four text blocks
    // above share what is left of the work area, so the buttons always fit.
    let scope_h = line + offered.len().max(1) as i32 * radio_h;
    let fixed_below = gap + scope_h + gap + note_h + ui.px(14) + bh + m;
    let labels = if request.operation.is_some() { 2 * line } else { line };
    let avail = ui.avail_h() - banner_h - ui.px(12) - labels - 4 * gap - fixed_below;
    let block_cap = (avail / 4).max(ui.px(40));

    let mut y = banner_h + ui.px(12);
    let info = format!(
        "プログラム: {}\r\nバージョン: {}\r\n発行元: {}\r\nコードハッシュ: {}",
        inert_line(&request.program.id, LABEL_FIELD_MAX_CHARS),
        inert_line(&request.program.version, LABEL_FIELD_MAX_CHARS),
        request
            .program
            .publisher
            .as_deref()
            .map(|p| inert_line(p, LABEL_FIELD_MAX_CHARS))
            .unwrap_or_else(|| "不明".into()),
        inert_line(&request.program_hash, LABEL_FIELD_MAX_CHARS),
    );
    y += ui.text_block(ID_APPROVAL_PROGRAM, &info, ui.font, m, y, cw, block_cap) + gap;
    let summary = inert_line(&request.summary, APPROVAL_FIELD_MAX_CHARS);
    y += ui.text_block(ID_APPROVAL_SUMMARY, &summary, ui.bold, m, y, cw, block_cap) + gap;
    if let Some(op) = &request.operation {
        y += ui.label("実行される操作:", m, y, cw);
        let op = inert_line(op, APPROVAL_FIELD_MAX_CHARS);
        y += ui.text_block(ID_APPROVAL_OPERATION, &op, ui.mono, m, y, cw, block_cap) + gap;
    }
    y += ui.label("要求されている権限（権限 — 内容 — 対象）:", m, y, cw);
    let items_cap = (ui.avail_h() - y - fixed_below).clamp(ui.px(48), ui.px(180));
    y += ui.text_block(ID_APPROVAL_ITEMS, &approval_items_text(request), ui.font, m, y, cw, items_cap) + gap;

    y += ui.label("許可の範囲:", m, y, cw);
    if offered.is_empty() {
        y += ui.label("（許可できる範囲が指定されていないため、許可できません）", m, y, cw);
    }
    for (i, (id, text)) in offered.iter().enumerate() {
        // The least-privileged offered scope is first and is the one preselected.
        let style = BS_AUTORADIOBUTTON | if i == 0 { WS_GROUP | WS_TABSTOP } else { 0 };
        let radio = ui.add(w!("BUTTON"), text, style, 0, *id, ui.font, m + ui.px(8), y, cw - ui.px(8), radio_h);
        if i == 0 {
            send(radio, BM_SETCHECK, 1, 0);
        }
        y += radio_h;
    }
    y += gap;
    ui.add(w!("STATIC"), note, SS_NOPREFIX | SS_EDITCONTROL, 0, ID_APPROVAL_NOTE, ui.font, m, y, cw, note_h);
    y += note_h + ui.px(14);

    // 許可 starts disabled (armed by a timer); 拒否 is the default button and has
    // the initial focus, so Enter never approves by itself.
    let b = ui.button_row(
        &[(ID_ALLOW, "許可", WS_GROUP | WS_DISABLED), (ID_DENY, "拒否", BS_DEFPUSHBUTTON)],
        m,
        y,
        cw,
    );
    Built { client_w: cw + 2 * m, client_h: y + bh + m, focus: b[1], def_id: ID_DENY, banner, banner_h }
}

pub(crate) fn approval(request: &ApprovalRequest) -> ApprovalChoice {
    let result = run_dialog(
        Kind::Approval,
        APPROVAL_WINDOW_CLASS,
        APPROVAL_CAPTION,
        request.timeout,
        |ui| build_approval(ui, request),
        |_| (),
    );
    match result {
        Some((Outcome::Command(ID_RADIO_ONCE), _)) if request.allow_once => ApprovalChoice::Once,
        Some((Outcome::Command(ID_RADIO_SESSION), _)) if request.allow_session => ApprovalChoice::Session,
        Some((Outcome::Command(ID_RADIO_REMEMBER), _)) if request.allow_remember => ApprovalChoice::Remember,
        Some((Outcome::Command(ID_DENY), _)) => ApprovalChoice::Deny,
        Some((Outcome::TimedOut, _)) => ApprovalChoice::TimedOut,
        _ => ApprovalChoice::Dismissed,
    }
}

// ---- environment ---------------------------------------------------------------

pub(crate) fn interactive_desktop_available() -> bool {
    unsafe {
        let mut session = 0u32;
        if ProcessIdToSessionId(GetCurrentProcessId(), &mut session).is_err() || session == 0 {
            return false;
        }
        let Ok(winsta) = GetProcessWindowStation() else { return false };
        let mut flags = USEROBJECTFLAGS::default();
        if GetUserObjectInformationW(
            HANDLE(winsta.0),
            UOI_FLAGS,
            Some(&mut flags as *mut _ as *mut c_void),
            size_of::<USEROBJECTFLAGS>() as u32,
            None,
        )
        .is_err()
        {
            return false;
        }
        if flags.dwFlags & WSF_VISIBLE == 0 {
            return false;
        }
        GetThreadDesktop(GetCurrentThreadId()).is_ok()
    }
}
