//! Recycle Bin deletion through the Shell (`IFileOperation`). Never falls back
//! to permanent deletion: a progress sink vetoes any delete the Shell would
//! perform without the Recycle Bin.

use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};

use carat_winbase::{ApiError, ApiResult};
use windows::Win32::Foundation::{
    E_ABORT, E_NOINTERFACE, E_POINTER, ERROR_SUCCESS, RPC_E_CHANGED_MODE, S_OK,
};
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumeNameForVolumeMountPointW};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance, CoInitializeEx,
    CoUninitialize, IBindCtx,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW,
};
use windows::Win32::UI::Shell::{
    FOF_ALLOWUNDO, FOF_NO_UI, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FileOperation,
    IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Vtbl, IShellItem,
    SHCreateItemFromParsingName, SHQUERYRBINFO, SHQueryRecycleBinW, TSF_DELETE_RECYCLE_IF_POSSIBLE,
};
use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface, PCWSTR};

use crate::path::fold;
use crate::sys::{self, Handle};

const DRIVE_FIXED: u32 = 3;

fn unavailable(display: &str, why: &str) -> ApiError {
    ApiError::file(
        "E_RECYCLE_UNAVAILABLE",
        format!("the Recycle Bin is not available for '{display}' ({why}); nothing was deleted"),
    )
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn reg_dword(root: HKEY, key: &str, value: &str) -> Option<u32> {
    let (k, v) = (wide(key), wide(value));
    let mut data = 0u32;
    let mut size = 4u32;
    // SAFETY: NUL-terminated names; `data`/`size` describe a 4-byte buffer.
    let rc = unsafe {
        RegGetValueW(
            root,
            PCWSTR(k.as_ptr()),
            PCWSTR(v.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut data).cast()),
            Some(&mut size),
        )
    };
    (rc == ERROR_SUCCESS).then_some(data)
}

/// The volume must be a fixed drive whose Recycle Bin is enabled.
fn precheck_volume(abs: &str, display: &str) -> ApiResult<()> {
    let root: String = abs.chars().take(3).collect(); // "X:\"
    let root_w = wide(&root);
    // SAFETY: NUL-terminated root path.
    if unsafe { GetDriveTypeW(PCWSTR(root_w.as_ptr())) } != DRIVE_FIXED {
        return Err(unavailable(display, "not a fixed local drive"));
    }
    const POLICY: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer";
    if reg_dword(HKEY_CURRENT_USER, POLICY, "NoRecycleFiles") == Some(1)
        || reg_dword(HKEY_LOCAL_MACHINE, POLICY, "NoRecycleFiles") == Some(1)
    {
        return Err(unavailable(display, "disabled by policy"));
    }
    let mut vol = [0u16; 64];
    // SAFETY: NUL-terminated root path and a buffer slice with its length.
    if unsafe { GetVolumeNameForVolumeMountPointW(PCWSTR(root_w.as_ptr()), &mut vol) }.is_ok() {
        let name = String::from_utf16_lossy(&vol);
        if let (Some(a), Some(b)) = (name.find('{'), name.find('}'))
            && a < b
        {
            let key = format!(
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume\{}",
                &name[a..=b]
            );
            if reg_dword(HKEY_CURRENT_USER, &key, "NukeOnDelete") == Some(1) {
                return Err(unavailable(
                    display,
                    "the volume is set to delete immediately",
                ));
            }
        }
    }
    let mut info = SHQUERYRBINFO {
        cbSize: size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: NUL-terminated root path and a correctly sized out structure.
    if unsafe { SHQueryRecycleBinW(PCWSTR(root_w.as_ptr()), &mut info) }.is_err() {
        return Err(unavailable(display, "no usable Recycle Bin on the volume"));
    }
    Ok(())
}

/// Balanced COM initialisation for the calling thread.
struct ComInit {
    uninit: bool,
}

impl ComInit {
    fn new(display: &str) -> ApiResult<ComInit> {
        // SAFETY: plain COM initialisation of the current thread.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        if hr.is_ok() {
            Ok(ComInit { uninit: true }) // S_OK or S_FALSE: both need CoUninitialize
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(ComInit { uninit: false }) // already initialised as MTA by the host
        } else {
            Err(ApiError::file(
                "E_IO",
                format!(
                    "COM initialisation failed for '{display}' (0x{:08X})",
                    hr.0 as u32
                ),
            ))
        }
    }
}

impl Drop for ComInit {
    fn drop(&mut self) {
        if self.uninit {
            // SAFETY: balances the successful CoInitializeEx in `new` on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

#[derive(Default)]
struct SinkState {
    vetoed: AtomicBool,
    recycled: AtomicBool,
    delete_failed: AtomicBool,
    /// HRESULT reported by PostDeleteItem (0 until then).
    delete_hr: AtomicI32,
}

/// Hand-written COM object implementing `IFileOperationProgressSink`: it
/// vetoes every delete that would bypass the Recycle Bin. (Written by hand
/// because `windows::core::implement` needs a direct `windows-core` dependency.)
#[repr(C)]
struct SinkObj {
    vtbl: *const IFileOperationProgressSink_Vtbl,
    refs: AtomicU32,
    state: Arc<SinkState>,
}

type Raw = *mut c_void;

unsafe extern "system" fn sink_query(this: Raw, iid: *const GUID, out: *mut Raw) -> HRESULT {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    // SAFETY: COM contract: `iid` and `out` are valid; `this` is a live SinkObj.
    unsafe {
        if *iid == IUnknown::IID || *iid == IFileOperationProgressSink::IID {
            sink_addref(this);
            *out = this;
            S_OK
        } else {
            *out = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }
}

unsafe extern "system" fn sink_addref(this: Raw) -> u32 {
    // SAFETY: `this` is a live SinkObj created by `new_sink`.
    unsafe {
        (*this.cast::<SinkObj>())
            .refs
            .fetch_add(1, Ordering::AcqRel)
            + 1
    }
}

unsafe extern "system" fn sink_release(this: Raw) -> u32 {
    // SAFETY: `this` is a live SinkObj; the box is reclaimed exactly once, when
    // the last reference goes away.
    unsafe {
        let left = (*this.cast::<SinkObj>())
            .refs
            .fetch_sub(1, Ordering::AcqRel)
            - 1;
        if left == 0 {
            drop(Box::from_raw(this.cast::<SinkObj>()));
        }
        left
    }
}

unsafe extern "system" fn sink_ok0(_this: Raw) -> HRESULT {
    S_OK
}
unsafe extern "system" fn sink_finish(_this: Raw, _hr: HRESULT) -> HRESULT {
    S_OK
}
unsafe extern "system" fn sink_pre_rename(_this: Raw, _f: u32, _i: Raw, _n: PCWSTR) -> HRESULT {
    S_OK
}
unsafe extern "system" fn sink_post_rename(
    _t: Raw,
    _f: u32,
    _i: Raw,
    _n: PCWSTR,
    _h: HRESULT,
    _c: Raw,
) -> HRESULT {
    S_OK
}
unsafe extern "system" fn sink_pre_xfer(
    _this: Raw,
    _f: u32,
    _i: Raw,
    _d: Raw,
    _n: PCWSTR,
) -> HRESULT {
    S_OK
}
unsafe extern "system" fn sink_post_xfer(
    _this: Raw,
    _f: u32,
    _i: Raw,
    _d: Raw,
    _n: PCWSTR,
    _hr: HRESULT,
    _c: Raw,
) -> HRESULT {
    S_OK
}
unsafe extern "system" fn sink_pre_delete(this: Raw, flags: u32, _item: Raw) -> HRESULT {
    if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
        // The Shell is about to delete permanently: refuse.
        // SAFETY: `this` is a live SinkObj.
        unsafe {
            (&*this.cast::<SinkObj>())
                .state
                .vetoed
                .store(true, Ordering::SeqCst)
        };
        return E_ABORT;
    }
    S_OK
}
unsafe extern "system" fn sink_post_delete(
    this: Raw,
    _flags: u32,
    _item: Raw,
    hr: HRESULT,
    created: Raw,
) -> HRESULT {
    // SAFETY: `this` is a live SinkObj.
    let state = unsafe { &(*this.cast::<SinkObj>()).state };
    state.delete_hr.store(hr.0, Ordering::SeqCst);
    if hr.is_err() {
        state.delete_failed.store(true, Ordering::SeqCst);
    } else if !created.is_null() {
        // The Shell reports the item's new identity in the bin only when it was recycled.
        state.recycled.store(true, Ordering::SeqCst);
    }
    S_OK
}
unsafe extern "system" fn sink_pre_new(_this: Raw, _f: u32, _d: Raw, _n: PCWSTR) -> HRESULT {
    S_OK
}
unsafe extern "system" fn sink_post_new(
    _this: Raw,
    _f: u32,
    _d: Raw,
    _n: PCWSTR,
    _t: PCWSTR,
    _a: u32,
    _hr: HRESULT,
    _c: Raw,
) -> HRESULT {
    S_OK
}
unsafe extern "system" fn sink_progress(_this: Raw, _total: u32, _sofar: u32) -> HRESULT {
    S_OK
}

static SINK_VTBL: IFileOperationProgressSink_Vtbl = IFileOperationProgressSink_Vtbl {
    base__: IUnknown_Vtbl {
        QueryInterface: sink_query,
        AddRef: sink_addref,
        Release: sink_release,
    },
    StartOperations: sink_ok0,
    FinishOperations: sink_finish,
    PreRenameItem: sink_pre_rename,
    PostRenameItem: sink_post_rename,
    PreMoveItem: sink_pre_xfer,
    PostMoveItem: sink_post_xfer,
    PreCopyItem: sink_pre_xfer,
    PostCopyItem: sink_post_xfer,
    PreDeleteItem: sink_pre_delete,
    PostDeleteItem: sink_post_delete,
    PreNewItem: sink_pre_new,
    PostNewItem: sink_post_new,
    UpdateProgress: sink_progress,
    ResetTimer: sink_ok0,
    PauseTimer: sink_ok0,
    ResumeTimer: sink_ok0,
};

fn new_sink(state: Arc<SinkState>) -> IFileOperationProgressSink {
    let obj = Box::new(SinkObj {
        vtbl: &SINK_VTBL,
        refs: AtomicU32::new(1),
        state,
    });
    // SAFETY: SinkObj is #[repr(C)] with the vtable pointer first, i.e. a valid
    // COM object; the initial reference is transferred to the returned wrapper.
    unsafe { IFileOperationProgressSink::from_raw(Box::into_raw(obj).cast()) }
}

fn run_shell_delete(abs: &str, state: &Arc<SinkState>) -> windows::core::Result<bool> {
    let path = wide(abs);
    // SAFETY: COM is initialised on this thread by the caller; all interface
    // pointers are owned smart pointers; `path` is NUL-terminated.
    unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        op.SetOperationFlags(FOF_ALLOWUNDO | FOF_NO_UI | FOFX_RECYCLEONDELETE | FOFX_EARLYFAILURE)?;
        let item: IShellItem =
            SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None::<&IBindCtx>)?;
        let sink = new_sink(state.clone());
        let cookie = op.Advise(&sink)?;
        let result = op
            .DeleteItem(&item, None::<&IFileOperationProgressSink>)
            .and_then(|()| op.PerformOperations());
        let aborted = op
            .GetAnyOperationsAborted()
            .map(|b| b.as_bool())
            .unwrap_or(true);
        let _ = op.Unadvise(cookie);
        result.map(|()| aborted)
    }
}

/// Sends one validated file or directory (as one item) to the Recycle Bin.
/// `held` is the validated handle of that object (opened with full sharing);
/// it stays open so the outcome can be confirmed on the object itself.
pub(crate) fn recycle(abs: &str, display: &str, held: &Handle) -> ApiResult<()> {
    precheck_volume(abs, display)?;
    let _com = ComInit::new(display)?;
    let state = Arc::new(SinkState::default());
    let outcome = run_shell_delete(abs, &state);

    let still_there = match sys::raw_open(
        abs,
        sys::FILE_READ_ATTRIBUTES,
        sys::SHARE_ALL,
        sys::OPEN_EXISTING,
        0,
    ) {
        Ok(_) => true,
        Err(code) => !sys::is_not_found(code),
    };
    if state.vetoed.load(Ordering::SeqCst) {
        return Err(if still_there {
            unavailable(display, "Windows would have deleted the item permanently")
        } else {
            ApiError::file(
                "E_IO",
                format!("'{display}' disappeared while a permanent delete was being refused"),
            )
        });
    }
    if still_there {
        let detail = match &outcome {
            Err(e) => format!("0x{:08X}", e.code().0 as u32),
            Ok(_) if state.delete_failed.load(Ordering::SeqCst) => {
                format!("0x{:08X}", state.delete_hr.load(Ordering::SeqCst) as u32)
            }
            Ok(_) => "operation aborted".to_string(),
        };
        return Err(ApiError::file(
            "E_IO",
            format!(
                "'{display}' could not be moved to the Recycle Bin ({detail}); nothing was deleted"
            ),
        ));
    }
    // Gone from its path: confirm on the object itself that it now lives in a
    // Recycle Bin directory (or that the Shell reported its bin identity).
    let in_bin =
        matches!(sys::final_path(held), Ok(Some(p)) if fold(&p).contains("\\$recycle.bin\\"));
    if in_bin || state.recycled.load(Ordering::SeqCst) {
        Ok(())
    } else {
        Err(ApiError::file(
            "E_IO",
            format!(
                "'{display}' was removed but its arrival in the Recycle Bin could not be confirmed"
            ),
        ))
    }
}
