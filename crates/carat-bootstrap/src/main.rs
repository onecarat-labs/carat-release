//! The bootstrap: `carat.exe` in the install root.
//!
//! It starts the Runtime of the active slot with the same arguments, standard streams,
//! environment and current directory, waits for it and ends with its exit code. Before
//! that it undoes a switch that an update or rollback began and did not finish (see the
//! library). It has no arguments, environment variables or settings of its own, reads
//! nothing but `runtime\selection.json` and `runtime\journal.json` beside itself, and
//! is not replaced by `carat runtime update`.

use std::process::ExitCode;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::core::{BOOL, PCWSTR};

/// "Runtime internal error" of `api/cli.json`.
const EXIT_INTERNAL: u8 = 120;

/// Ctrl+C and Ctrl+Break reach the Runtime directly (same console). The bootstrap must
/// outlive it to pass on its exit code, so it handles the signal by doing nothing. A
/// handler function, unlike the "ignore Ctrl+C" flag, is not inherited by the Runtime.
unsafe extern "system" fn keep_waiting(_signal: u32) -> BOOL {
    BOOL(1)
}

/// Puts this process into a job that ends everything in it when the bootstrap ends:
/// if the bootstrap is killed, the Runtime it started does not stay behind unattended.
/// The handle is kept open (leaked on purpose) for the life of the process.
fn end_children_with_me() {
    // SAFETY: plain Win32 calls on a handle this function owns; the struct is plain data.
    unsafe {
        let Ok(job) = CreateJobObjectW(None, PCWSTR::null()) else { return };
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let set = SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as *const core::ffi::c_void, std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32);
        if set.is_err() || AssignProcessToJobObject(job, HANDLE(GetCurrentProcess().0)).is_err() {
            let _ = CloseHandle(job);
        }
    }
}

fn fail(message: &str) -> ExitCode {
    eprintln!("carat: Runtimeを起動できません / cannot start the Runtime: {message}");
    eprintln!("carat: 導入先の runtime フォルダーを確認するか、配布物から導入し直してください / check the runtime directory of the installation or install again from the distribution");
    ExitCode::from(EXIT_INTERNAL)
}

fn main() -> ExitCode {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => return fail(&format!("the location of carat.exe is unknown: {e}")),
    };
    let Some(root) = exe.parent() else { return fail("carat.exe has no directory") };
    let dir = root.join(carat_bootstrap::RUNTIME_DIR);
    let decision = match carat_bootstrap::decide(&dir) {
        Ok(d) => d,
        Err(e) => return fail(&e),
    };
    if decision.recovered {
        eprintln!("carat: 中断されたRuntimeの切替を取り消し、以前の版で起動します（carat runtime status で確認できます）/ an interrupted Runtime switch was undone; starting the previous version");
    }
    let runtime = carat_bootstrap::runtime_exe(&dir, &decision.slot);
    if !runtime.is_file() {
        return fail(&format!("{} is missing", runtime.display()));
    }
    // SAFETY: registers a handler that only returns a constant.
    unsafe {
        let _ = windows::Win32::System::Console::SetConsoleCtrlHandler(Some(keep_waiting), true);
    }
    end_children_with_me();
    match std::process::Command::new(&runtime).args(std::env::args_os().skip(1)).status() {
        // Windows exit codes are 32 bits; the Runtime's own are 0-255.
        Ok(status) => std::process::exit(status.code().unwrap_or(i32::from(EXIT_INTERNAL))),
        Err(e) => fail(&format!("{}: {e}", runtime.display())),
    }
}
