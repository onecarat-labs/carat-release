//! Launching a registered external EXE Skill.
//!
//! Only this module starts a process, and only for a Skill the user registered in
//! the Runtime approval dialog. The executable is a fixed file whose SHA-256 is
//! re-checked immediately before every launch (the file stays open, without write or
//! delete sharing, from the check until the process exists). Arguments are a fixed
//! vector passed to `CreateProcess` as separate elements: no shell, no command
//! string, and a parameter value can never add or split an element.
//!
//! The child is created suspended, placed in a Job Object and only then resumed (if that
//! fails it is terminated before running). The job is closed with the Runtime, so a Skill process
//! (and its descendants) does not outlive the Runtime unsupervised. That is process
//! management, not isolation: the EXE has the user's full operating-system rights.

use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::Value as Json;
use sha2::{Digest, Sha256};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
    TerminateJobObject,
};
use windows::Win32::System::Threading::{CreateEventW, SetEvent};
use windows::core::{HSTRING, PCWSTR};

/// Largest stdout a Skill may produce. More than this is never a valid result.
pub const MAX_OUTPUT_BYTES: usize = 16 << 20;
/// How long a Skill gets to stop by itself after the cancel event was signalled.
pub const CANCEL_GRACE: Duration = Duration::from_secs(5);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CREATE_SUSPENDED: u32 = 0x0000_0004;
const FILE_SHARE_READ: u32 = 1;

/// Name of the manual-reset event a Skill with `cancel_mode` other than `none` may
/// wait on. Signalled once when the Runtime asks the Skill to stop.
pub fn cancel_event_name(execution_id: &str) -> String {
    format!("Local\\carat-skill-cancel-{execution_id}")
}

/// File names that are command interpreters, script hosts or generic launchers.
/// Registering one of them would turn a fixed-EXE Skill into arbitrary execution.
/// This catches the obvious mistake; it is not a security boundary (a renamed copy
/// is not detected) — the registration dialog shows the path and hash to the user.
const INTERPRETERS: &[&str] = &[
    "cmd.exe", "powershell.exe", "pwsh.exe", "powershell_ise.exe", "wscript.exe", "cscript.exe", "mshta.exe", "rundll32.exe", "regsvr32.exe", "msiexec.exe",
    "bash.exe", "sh.exe", "wsl.exe", "wt.exe", "conhost.exe", "explorer.exe", "python.exe", "pythonw.exe", "py.exe", "node.exe", "ruby.exe", "perl.exe",
    "php.exe", "java.exe", "javaw.exe", "schtasks.exe", "at.exe", "reg.exe", "sc.exe", "net.exe", "certutil.exe", "bitsadmin.exe", "curl.exe", "ftp.exe",
    "ssh.exe", "installutil.exe", "msbuild.exe", "forfiles.exe", "runas.exe", "start.exe", "carat.exe",
];

pub fn is_interpreter_name(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or("").to_ascii_lowercase();
    INTERPRETERS.contains(&name.as_str())
}

/// Open the executable so that nobody can replace it while we hold the handle,
/// and verify its SHA-256. The returned handle must be kept until after the spawn.
pub fn open_verified(path: &Path, expected_sha256: &str) -> Result<std::fs::File, String> {
    let mut file = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(path).map_err(|e| format!("the Skill executable cannot be opened: {e}"))?;
    if !file.metadata().map(|m| m.is_file()).unwrap_or(false) {
        return Err("the Skill executable is not a regular file".to_string());
    }
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf).map_err(|e| format!("the Skill executable cannot be read: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let actual: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if actual != expected_sha256 {
        return Err("the Skill executable changed after it was registered (SHA-256 mismatch)".to_string());
    }
    Ok(file)
}

/// Split one template element into its literal and its optional placeholder name.
pub fn split_template(element: &str) -> Result<(&str, Option<&str>), String> {
    match element.find('{') {
        None if element.contains('}') => Err(format!("stray `}}` in argument template {element:?}")),
        None => Ok((element, None)),
        Some(open) => {
            let rest = &element[open + 1..];
            let name = rest.strip_suffix('}').ok_or_else(|| format!("argument template {element:?}: a placeholder must be the last thing in its element"))?;
            let valid = !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') && !name.starts_with(|c: char| c.is_ascii_digit());
            if !valid || element[..open].contains('}') {
                return Err(format!("argument template {element:?} is malformed"));
            }
            Ok((&element[..open], Some(name)))
        }
    }
}

/// Build the argument vector. Every template element yields exactly one argument.
pub fn build_argv(template: &[String], params: &Json, execution_id: &str) -> Result<Vec<String>, String> {
    let mut argv = Vec::with_capacity(template.len());
    for element in template {
        let (literal, placeholder) = split_template(element)?;
        let mut arg = literal.to_string();
        if let Some(name) = placeholder {
            let text = if name == "execution_id" {
                execution_id.to_string()
            } else {
                match params.get(name) {
                    Some(Json::String(s)) => s.clone(),
                    Some(Json::Bool(b)) => b.to_string(),
                    Some(Json::Number(n)) => n.to_string(),
                    _ => return Err(format!("parameter `{name}` is missing or is not a string, number or boolean")),
                }
            };
            if text.contains('\0') {
                return Err(format!("parameter `{name}` contains a NUL character"));
            }
            arg.push_str(&text);
        }
        argv.push(arg);
    }
    Ok(argv)
}

pub struct Launch {
    pub exe: PathBuf,
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    /// Bytes written to the child's stdin, which is then closed. None: no stdin.
    pub stdin: Option<Vec<u8>>,
    /// Create the cancel event for this execution id.
    pub cancel_event_for: Option<String>,
    pub timeout: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// The Skill's own timeout.
    Timeout,
    /// The run was cancelled (Ctrl+C) or reached its wall-clock limit.
    RunEnding,
}

#[derive(Debug)]
pub enum End {
    /// The process could not be created: nothing ran.
    LaunchFailed(String),
    /// The process ended by itself.
    Exited { code: i32, stdout: Vec<u8>, overflow: bool },
    /// The Runtime asked it to stop. `exit_code` is set when it then ended by itself
    /// within the grace period, None when it had to be terminated.
    Stopped { reason: StopReason, exit_code: Option<i32>, stdout: Vec<u8>, signalled: bool },
}

struct Job(HANDLE);

impl Job {
    fn new() -> Option<Job> {
        // SAFETY: plain Win32 calls on a handle we own; the struct is plain data.
        unsafe {
            let job = CreateJobObjectW(None, PCWSTR::null()).ok()?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let set = SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as *const core::ffi::c_void, std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32);
            if set.is_err() {
                let _ = CloseHandle(job);
                return None;
            }
            Some(Job(job))
        }
    }
    fn assign(&self, child: &std::process::Child) -> bool {
        // SAFETY: both handles are valid for the duration of the call.
        unsafe { AssignProcessToJobObject(self.0, HANDLE(child.as_raw_handle())).is_ok() }
    }
    fn terminate(&self) {
        // SAFETY: valid job handle.
        unsafe {
            let _ = TerminateJobObject(self.0, 1);
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: closed exactly once. Closing the last handle ends every process still in the job.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct Event(HANDLE);

impl Event {
    fn create(name: &str) -> Option<Event> {
        // SAFETY: the name is a valid NUL-terminated wide string for the call.
        unsafe { CreateEventW(None, true, false, &HSTRING::from(name)).ok().map(Event) }
    }
    fn signal(&self) -> bool {
        // SAFETY: valid event handle.
        unsafe { SetEvent(self.0).is_ok() }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: closed exactly once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Resume the (single, initial) thread of a process that was created suspended.
/// True when exactly the threads found were resumed and there was at least one.
fn resume_process(pid: u32) -> bool {
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next};
    use windows::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};
    // SAFETY: plain Win32 calls; every handle opened here is closed here.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) else { return false };
        let mut entry = THREADENTRY32 { dwSize: std::mem::size_of::<THREADENTRY32>() as u32, ..Default::default() };
        let (mut found, mut resumed) = (0u32, 0u32);
        let mut more = Thread32First(snapshot, &mut entry).is_ok();
        while more {
            if entry.th32OwnerProcessID == pid {
                found += 1;
                if let Ok(thread) = OpenThread(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID) {
                    if ResumeThread(thread) != u32::MAX {
                        resumed += 1;
                    }
                    let _ = CloseHandle(thread);
                }
            }
            more = Thread32Next(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
        found > 0 && found == resumed
    }
}

fn read_capped(mut source: impl Read, cap: usize) -> (Vec<u8>, bool) {
    let mut out = Vec::new();
    let mut overflow = false;
    let mut buf = [0u8; 8192];
    loop {
        match source.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = cap.saturating_sub(out.len());
                out.extend_from_slice(&buf[..n.min(room)]);
                overflow |= n > room;
            }
        }
    }
    (out, overflow)
}

fn minimal_environment() -> Vec<(String, String)> {
    // The Skill gets a small fixed environment, not the Runtime's: nothing the caller
    // of `carat run` put in the environment reaches it.
    let mut env = Vec::new();
    for name in ["SystemRoot", "SystemDrive", "windir", "TEMP", "TMP", "USERPROFILE", "LOCALAPPDATA", "APPDATA", "ProgramData", "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE"] {
        if let Ok(value) = std::env::var(name) {
            env.push((name.to_string(), value));
        }
    }
    if let Ok(root) = std::env::var("SystemRoot") {
        env.push(("PATH".to_string(), format!("{root}\\System32;{root}")));
    }
    env
}

/// A long-running process the Runtime owns (a registered inference engine). It is
/// inside a job from before its first instruction and ends, with everything it
/// started, when this value is dropped or the Runtime dies.
pub struct Managed {
    child: std::process::Child,
    job: Job,
}

impl Managed {
    pub fn pid(&self) -> u32 {
        self.child.id()
    }
    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Managed {
    fn drop(&mut self) {
        self.job.terminate();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Start a verified executable as a managed process. `held` is the handle from
/// [`open_verified`]. No shell, fixed argument array, minimal environment, no
/// window; its output is discarded.
pub fn spawn_managed(exe: &Path, held: std::fs::File, argv: &[String]) -> Result<Managed, String> {
    let job = Job::new().ok_or("cannot create a job object for the managed process")?;
    let mut command = Command::new(exe);
    command
        .args(argv)
        .current_dir(exe.parent().unwrap_or(Path::new(".")))
        .env_clear()
        .envs(minimal_environment())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    drop(held);
    if !job.assign(&child) {
        let _ = child.kill();
        let _ = child.wait();
        return Err("the process could not be placed under Runtime control (job object), so it was not allowed to start".to_string());
    }
    if !resume_process(child.id()) {
        job.terminate();
        let _ = child.kill();
        let _ = child.wait();
        return Err("the process could not be resumed after it was placed under Runtime control; it never ran".to_string());
    }
    Ok(Managed { child, job })
}

/// Start the process exactly once and wait for its end. `held` is the handle from
/// [`open_verified`]; `on_spawn` is called right after the process exists (to
/// persist the launch before anything else happens); `should_stop` is polled.
pub fn run(launch: Launch, held: std::fs::File, on_spawn: &mut dyn FnMut(u32), should_stop: &mut dyn FnMut() -> bool) -> End {
    let event = launch.cancel_event_for.as_deref().and_then(|id| Event::create(&cancel_event_name(id)));
    let job = Job::new();
    let mut command = Command::new(&launch.exe);
    command
        .args(&launch.argv)
        .current_dir(&launch.cwd)
        .env_clear()
        .envs(minimal_environment())
        .stdin(if launch.stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Created suspended: not one instruction of the Skill runs before the process
        // is inside the job that ends it (and everything it starts) with the Runtime.
        .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => return End::LaunchFailed(e.to_string()),
    };
    drop(held);
    let in_job = job.as_ref().is_some_and(|j| j.assign(&child));
    if !in_job {
        // Still suspended: ending it here means nothing ran.
        let _ = child.kill();
        let _ = child.wait();
        return End::LaunchFailed("the Skill process could not be placed under Runtime control (job object), so it was not allowed to start".to_string());
    }
    on_spawn(child.id());
    if !resume_process(child.id()) {
        if let Some(j) = &job {
            j.terminate();
        }
        let _ = child.kill();
        let _ = child.wait();
        return End::LaunchFailed("the Skill process could not be resumed after it was placed under Runtime control; it never ran".to_string());
    }

    let (tx, rx) = mpsc::channel();
    let stdout = child.stdout.take().expect("piped");
    std::thread::spawn(move || {
        let _ = tx.send(read_capped(stdout, MAX_OUTPUT_BYTES));
    });
    let stderr = child.stderr.take().expect("piped");
    std::thread::spawn(move || {
        let _ = read_capped(stderr, 0);
    });
    if let (Some(mut pipe), Some(bytes)) = (child.stdin.take(), launch.stdin) {
        // Written from its own thread: a Skill that never reads must not block the Runtime.
        std::thread::spawn(move || {
            let _ = pipe.write_all(&bytes);
            let _ = pipe.flush();
        });
    }

    let kill = |child: &mut std::process::Child| {
        if in_job {
            if let Some(j) = &job {
                j.terminate();
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    };
    let collect = |child: &mut std::process::Child| -> (Vec<u8>, bool) {
        // The reader ends when every writer of the pipe is gone. A descendant that kept
        // the pipe open is ended with the job so that the Runtime never hangs here.
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(out) => out,
            Err(_) => {
                kill(child);
                rx.recv_timeout(Duration::from_secs(5)).unwrap_or((Vec::new(), true))
            }
        }
    };

    let started = Instant::now();
    let reason = loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let (stdout, overflow) = collect(&mut child);
                return End::Exited { code: status.code().unwrap_or(-1), stdout, overflow };
            }
            Ok(None) => {}
            Err(_) => break StopReason::RunEnding,
        }
        if should_stop() {
            break StopReason::RunEnding;
        }
        if started.elapsed() >= launch.timeout {
            break StopReason::Timeout;
        }
        std::thread::sleep(Duration::from_millis(15));
    };

    // Stop: ask (when the Skill supports it), wait briefly, then terminate.
    let signalled = event.as_ref().is_some_and(Event::signal);
    let mut exit_code = None;
    if signalled {
        let asked = Instant::now();
        while asked.elapsed() < CANCEL_GRACE {
            if let Ok(Some(status)) = child.try_wait() {
                exit_code = Some(status.code().unwrap_or(-1));
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    if exit_code.is_none() {
        kill(&mut child);
    }
    let (stdout, _) = collect(&mut child);
    End::Stopped { reason, exit_code, stdout, signalled }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn argument_templates_keep_every_value_in_its_own_element() {
        let template: Vec<String> = ["--mode", "--name={name}", "{count}", "--id={execution_id}", "plain", "{flag}"].iter().map(|s| s.to_string()).collect();
        let params = json!({"name": "a b\" --evil & calc.exe", "count": 3, "flag": true});
        let argv = build_argv(&template, &params, "x-00").unwrap();
        assert_eq!(argv, ["--mode", "--name=a b\" --evil & calc.exe", "3", "--id=x-00", "plain", "true"]);
        assert_eq!(argv.len(), template.len(), "input can never add or remove an argument");
        assert!(build_argv(&template, &json!({"name": "x", "count": 3}), "x-00").is_err(), "missing parameter");
        assert!(build_argv(&template, &json!({"name": ["x"], "count": 3, "flag": true}), "x-00").is_err(), "non-scalar parameter");
        assert!(build_argv(&template, &json!({"name": "a\0b", "count": 3, "flag": true}), "x-00").is_err());
    }

    #[test]
    fn malformed_templates_are_refused() {
        for bad in ["{a}{b}", "{a}tail", "a}b", "{}", "{A}", "{1a}", "x{a", "}{a}"] {
            assert!(split_template(bad).is_err(), "{bad}");
        }
        assert_eq!(split_template("--k={v_1}").unwrap(), ("--k=", Some("v_1")));
        assert_eq!(split_template("literal").unwrap(), ("literal", None));
    }

    #[test]
    fn interpreters_are_recognised_by_file_name() {
        assert!(is_interpreter_name(r"C:\Windows\System32\cmd.exe"));
        assert!(is_interpreter_name("tools/PowerShell.EXE"));
        assert!(!is_interpreter_name(r"C:\tools\report.exe"));
    }
}
