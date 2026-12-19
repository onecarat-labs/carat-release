//! Real Win32 dialogs for the Carat `UI.*` APIs and the Runtime approval dialog.
//!
//! Two deliberately different looks:
//!
//! * `UI.*` dialogs (`message`, `ask`, `confirm`, `select`) are ordinary grey
//!   windows whose caption ends in " — Carat プログラム" and whose first line says
//!   "プログラムからのメッセージ: <program id>". They can grant nothing.
//! * The approval dialog (`approval`) has its own window class, a fixed caption
//!   the program cannot influence, a coloured Runtime banner, and shows every
//!   program-supplied string as truncated inert text.
//!
//! Every function runs its own modal message loop on the calling thread and
//! returns only after its window is destroyed.
//!
//! There is intentionally **no** scripted answer path in this crate: no
//! environment variable, flag, pipe or file is ever consulted. Tests drive the
//! real windows from outside through the control IDs below (a Win32 control ID
//! is exposed by UI Automation as the AutomationId, as a decimal string).

#![cfg(windows)]

mod dialog;
mod notify;
mod text;

use std::time::Duration;

pub use carat_winbase::{ApiError, ApiResult};
pub use notify::{NotifyStats, notify, notify_shutdown, notify_stats};

/// Identity of the running program; shown on every dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramLabel {
    pub id: String,
    pub version: String,
    pub publisher: Option<String>,
}

/// How a `UI.*` dialog ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogEnd<T> {
    Value(T),
    Cancelled,
    TimedOut,
}

/// One requested capability line of the approval dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalItem {
    /// e.g. `fs.write`
    pub capability: String,
    /// Japanese one-liner
    pub description: String,
    /// concrete path / target / "—"
    pub scope: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRequest {
    pub program: ProgramLabel,
    /// Short hex of the code + dependency hash; displayed.
    pub program_hash: String,
    /// Japanese sentence: what is being asked.
    pub summary: String,
    /// API id and concrete arguments for a per-operation approval.
    pub operation: Option<String>,
    pub items: Vec<ApprovalItem>,
    pub allow_once: bool,
    pub allow_session: bool,
    pub allow_remember: bool,
    /// Text of the "remember" choice when the default wording ("今後も許可（記憶する）")
    /// would mislead, e.g. for registering a Skill. None keeps the default.
    pub remember_label: Option<String>,
    pub timeout: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalChoice {
    Once,
    Session,
    Remember,
    Deny,
    Dismissed,
    TimedOut,
}

// ---- window classes ---------------------------------------------------------

/// Class of the Runtime approval dialog.
pub const APPROVAL_WINDOW_CLASS: &str = "CaratRuntimeApproval";
/// Class of the `UI.MESSAGE` dialog.
pub const MESSAGE_WINDOW_CLASS: &str = "CaratUiMessage";
/// Class of the `UI.ASK` dialog.
pub const ASK_WINDOW_CLASS: &str = "CaratUiAsk";
/// Class of the `UI.CONFIRM` dialog.
pub const CONFIRM_WINDOW_CLASS: &str = "CaratUiConfirm";
/// Class of the `UI.SELECT` dialog.
pub const SELECT_WINDOW_CLASS: &str = "CaratUiSelect";
/// Class of the hidden message-only window that owns the `UI.NOTIFY` tray icon.
pub const NOTIFY_WINDOW_CLASS: &str = "CaratUiNotifySink";

/// Window class names of every window this crate creates (approval and UI.*),
/// so the WINDOW.* layer can exclude Runtime windows unconditionally.
pub const RUNTIME_WINDOW_CLASSES: &[&str] = &[
    APPROVAL_WINDOW_CLASS,
    MESSAGE_WINDOW_CLASS,
    ASK_WINDOW_CLASS,
    CONFIRM_WINDOW_CLASS,
    SELECT_WINDOW_CLASS,
    NOTIFY_WINDOW_CLASS,
];

/// Caption of the approval dialog. Fixed; no program-supplied text is mixed in.
pub const APPROVAL_CAPTION: &str = "Carat Runtime — 許可の確認";
/// Text of the coloured banner of the approval dialog.
pub const APPROVAL_BANNER: &str = "Carat Runtime による確認";
/// Suffix appended to the program-supplied title of every `UI.*` dialog.
pub const UI_CAPTION_SUFFIX: &str = " — Carat プログラム";
/// Start of the header line of every `UI.*` dialog; the program id follows.
pub const UI_HEADER_PREFIX: &str = "プログラムからのメッセージ: ";

/// How long 「許可」 stays disabled after the approval dialog appears.
pub const APPROVAL_ARM_DELAY: Duration = Duration::from_millis(700);

// ---- control IDs (= UI Automation AutomationId, as a decimal string) --------

/// `UI.MESSAGE` / `UI.ASK` / `UI.SELECT`: OK button (same value as `IDOK`).
pub const ID_OK: i32 = 1;
/// `UI.ASK` / `UI.SELECT`: キャンセル button (same value as `IDCANCEL`).
pub const ID_CANCEL: i32 = 2;
/// `UI.CONFIRM`: はい button (same value as `IDYES`).
pub const ID_YES: i32 = 6;
/// `UI.CONFIRM`: いいえ button (same value as `IDNO`).
pub const ID_NO: i32 = 7;
/// Approval: 許可 button.
pub const ID_ALLOW: i32 = 1001;
/// Approval: 拒否 button (the default button).
pub const ID_DENY: i32 = 1002;
/// Approval: radio 今回の操作だけ許可.
pub const ID_RADIO_ONCE: i32 = 1011;
/// Approval: radio この実行の間だけ許可.
pub const ID_RADIO_SESSION: i32 = 1012;
/// Approval: radio 今後も許可（記憶する）.
pub const ID_RADIO_REMEMBER: i32 = 1013;
/// `UI.ASK`: the single-line input box.
pub const ID_INPUT: i32 = 1101;
/// `UI.SELECT`: the list box of options.
pub const ID_LIST: i32 = 1102;
/// `UI.*`: header line "プログラムからのメッセージ: <program id>".
pub const ID_HEADER: i32 = 1201;
/// `UI.*`: the program-supplied text / question (STATIC, or read-only EDIT when long).
pub const ID_TEXT: i32 = 1202;
/// `UI.*`: second header line with program version and publisher.
pub const ID_PROGRAM_DETAIL: i32 = 1203;
/// Approval: banner text.
pub const ID_APPROVAL_BANNER: i32 = 1210;
/// Approval: program id / version / publisher / code hash block.
pub const ID_APPROVAL_PROGRAM: i32 = 1211;
/// Approval: summary sentence.
pub const ID_APPROVAL_SUMMARY: i32 = 1212;
/// Approval: operation line (monospace); absent when there is no operation.
pub const ID_APPROVAL_OPERATION: i32 = 1213;
/// Approval: list of "capability — description — scope" lines (read-only EDIT).
pub const ID_APPROVAL_ITEMS: i32 = 1214;
/// Approval: footer note.
pub const ID_APPROVAL_NOTE: i32 = 1215;

// ---- display limits ---------------------------------------------------------

/// Maximum characters shown per program-supplied field of the approval dialog.
pub const APPROVAL_FIELD_MAX_CHARS: usize = 300;
/// Maximum characters shown for program id / version / publisher / hash.
pub const LABEL_FIELD_MAX_CHARS: usize = 80;
/// Maximum number of items listed in the approval dialog.
pub const APPROVAL_MAX_ITEMS: usize = 40;
/// Maximum characters of the program-supplied title used in a caption.
pub const TITLE_MAX_CHARS: usize = 100;

// ---- functions ---------------------------------------------------------------

/// False in session 0, on a non-interactive window station, or without a desktop.
pub fn interactive_desktop_available() -> bool {
    dialog::interactive_desktop_available()
}

/// `UI.MESSAGE`. OK, Esc and the close button all end with `Value(())`
/// (catalog: "returns when the user closes it by OK or the close button");
/// `Cancelled` is returned only when the window could not be created.
pub fn message(program: &ProgramLabel, title: &str, text: &str, timeout: Duration) -> DialogEnd<()> {
    dialog::message(program, title, text, timeout)
}

/// `UI.ASK`. `default` is only the initial text of the input box.
pub fn ask(
    program: &ProgramLabel,
    title: &str,
    question: &str,
    default: &str,
    timeout: Duration,
) -> DialogEnd<String> {
    dialog::ask(program, title, question, default, timeout)
}

/// `UI.CONFIRM`. `default_yes` only selects the initially focused button; the
/// close button and Esc give `Cancelled`, a timeout gives `TimedOut`, never a bool.
pub fn confirm(
    program: &ProgramLabel,
    title: &str,
    question: &str,
    default_yes: bool,
    timeout: Duration,
) -> DialogEnd<bool> {
    dialog::confirm(program, title, question, default_yes, timeout)
}

/// `UI.SELECT`. Nothing is preselected and OK is disabled until a choice exists.
/// The returned string is the original element of `options`.
pub fn select(
    program: &ProgramLabel,
    title: &str,
    question: &str,
    options: &[String],
    timeout: Duration,
) -> DialogEnd<String> {
    dialog::select(program, title, question, options, timeout)
}

/// The Runtime approval dialog.
pub fn approval(request: &ApprovalRequest) -> ApprovalChoice {
    dialog::approval(request)
}
