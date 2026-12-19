//! Recycle Bin deletion, verified independently through the Shell namespace:
//! the item must appear in the Recycle Bin folder with its original name and
//! location, and must be restorable to its original place with its content.

mod common;

use std::path::{Path, PathBuf};

use carat_winfs::{delete_dir, delete_file};
use common::{Fx, assert_err};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, IBindCtx,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOF_NO_UI, FOLDERID_RecycleBinFolder, FileOperation, IEnumShellItems,
    IFileOperation, IFileOperationProgressSink, IShellItem, IShellItem2, KF_FLAG_DEFAULT,
    SHCreateItemFromParsingName, SHGetKnownFolderItem, SIGDN_FILESYSPATH, SIGDN_NORMALDISPLAY,
};
use windows::core::{GUID, Interface, PCWSTR, PWSTR};

/// System.Recycle.DeletedFrom
const PKEY_DELETED_FROM: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9b174b33_40ff_11d2_a27e_00c04fc30871),
    pid: 2,
};

struct BinItem {
    item: IShellItem,
    /// Original full path (name + System.Recycle.DeletedFrom, or the display name when
    /// the Shell already reports the full original path there).
    original: PathBuf,
    physical: PathBuf,
}

fn take(p: windows::core::Result<PWSTR>) -> String {
    match p {
        // SAFETY: the Shell returned a NUL-terminated CoTaskMem string we now own.
        Ok(p) => unsafe {
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as *const _));
            s
        },
        Err(_) => String::new(),
    }
}

/// Enumerates the Recycle Bin shell folder; returns items whose display name starts with `stem`.
fn bin_items(stem: &str) -> Vec<BinItem> {
    let mut out = Vec::new();
    // SAFETY: COM is initialised on this test thread; all pointers are owned wrappers.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let bin: IShellItem =
            SHGetKnownFolderItem(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None)
                .expect("Recycle Bin folder");
        let items: IEnumShellItems = bin
            .BindToHandler(None::<&IBindCtx>, &BHID_EnumItems)
            .expect("enumerate bin");
        loop {
            let mut slot = [None];
            let mut fetched = 0u32;
            if items.Next(&mut slot, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            let Some(item) = slot[0].take() else { break };
            let name = take(item.GetDisplayName(SIGDN_NORMALDISPLAY));
            let leaf = Path::new(&name)
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_default();
            if !leaf.starts_with(stem) {
                continue;
            }
            let physical = PathBuf::from(take(item.GetDisplayName(SIGDN_FILESYSPATH)));
            let deleted_from = item
                .cast::<IShellItem2>()
                .map(|i2| take(i2.GetString(&PKEY_DELETED_FROM)))
                .unwrap_or_default();
            let original = if Path::new(&name).is_absolute() {
                PathBuf::from(&name)
            } else {
                Path::new(&deleted_from).join(&name)
            };
            println!(
                "bin item: display={leaf:?} deleted_from={deleted_from:?} physical={:?}",
                physical.file_name()
            );
            out.push(BinItem {
                item,
                original,
                physical,
            });
        }
    }
    out
}

/// Restores a bin item by moving it back with the Shell (what "Restore" does).
fn restore(item: &BinItem, to_dir: &Path, name: &str) -> windows::core::Result<()> {
    let dir: Vec<u16> = to_dir
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: COM initialised on this thread; NUL-terminated strings outlive the calls.
    unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        op.SetOperationFlags(FOF_NO_UI)?;
        let dest: IShellItem =
            SHCreateItemFromParsingName(PCWSTR(dir.as_ptr()), None::<&IBindCtx>)?;
        op.MoveItem(
            &item.item,
            &dest,
            PCWSTR(name.as_ptr()),
            None::<&IFileOperationProgressSink>,
        )?;
        op.PerformOperations()
    }
}

/// Removes the physical `$R…` entry and its `$I…` record (test clean-up only).
fn purge_from_bin(item: &BinItem) {
    let Some(file) = item
        .physical
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
    else {
        return;
    };
    assert!(file.starts_with("$R"), "unexpected bin entry name {file}");
    let info = item.physical.with_file_name(format!("$I{}", &file[2..]));
    let _ = if item.physical.is_dir() {
        std::fs::remove_dir_all(&item.physical)
    } else {
        std::fs::remove_file(&item.physical)
    };
    let _ = std::fs::remove_file(info);
}

fn unique(tag: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("carat-{tag}-{}-{nanos:x}", std::process::id())
}

#[test]
fn recycle_file_appears_in_bin_and_restores() {
    let fx = Fx::new("recfile");
    let stem = unique("recfile");
    let name = format!("{stem}.caratdat");
    fx.put(&name, "RECYCLED FILE CONTENT");
    assert!(
        bin_items(&stem).is_empty(),
        "bin must not contain the fixture yet"
    );

    delete_file(&fx.scope, &fx.r(&name), false).expect("recycle file");
    assert!(!fx.ws.join(&name).exists(), "original path must be gone");

    let found = bin_items(&stem);
    assert_eq!(found.len(), 1, "exactly one bin item for {stem}");
    let it = &found[0];
    assert!(
        it.original
            .to_string_lossy()
            .eq_ignore_ascii_case(&fx.ws.join(&name).to_string_lossy()),
        "original name and location recorded: {:?}",
        it.original
    );
    assert!(
        it.physical
            .to_string_lossy()
            .to_lowercase()
            .contains("\\$recycle.bin\\")
    );
    assert_eq!(
        std::fs::read_to_string(&it.physical).expect("content in bin"),
        "RECYCLED FILE CONTENT"
    );

    match restore(it, &fx.ws, &name) {
        Ok(()) => {
            assert_eq!(fx.get(&name), "RECYCLED FILE CONTENT", "restored content");
            assert!(
                bin_items(&stem).is_empty(),
                "bin item consumed by the restore"
            );
            println!("restore through the Shell: OK");
        }
        Err(e) => {
            purge_from_bin(it);
            panic!("Shell restore failed: {e}");
        }
    }
    // Missing file / directory target.
    assert_err(
        delete_file(&fx.scope, &fx.r("nope.txt"), false),
        "FileNotFoundError",
        "E_FILE_NOT_FOUND",
        "missing",
    );
    std::fs::create_dir(fx.ws.join("d")).expect("mkdir");
    assert_err(
        delete_file(&fx.scope, &fx.r("d"), false),
        "FileError",
        "E_IO",
        "directory via FILE.DELETE",
    );
    assert!(fx.ws.join("d").is_dir());
}

#[test]
fn recycle_directory_tree_is_one_restorable_item() {
    let fx = Fx::new("recdir");
    let stem = unique("recdir");
    fx.put(&format!("{stem}/top.txt"), "TOP");
    fx.put(&format!("{stem}/sub/deep/leaf.txt"), "LEAF");
    fx.put(&format!("{stem}/sub/other.bin"), "OTHER");

    assert_err(
        delete_dir(&fx.scope, &fx.r(&stem), false, false),
        "FileError",
        "E_DIR_NOT_EMPTY",
        "non-empty",
    );
    assert!(fx.ws.join(&stem).join("top.txt").exists());

    delete_dir(&fx.scope, &fx.r(&stem), true, false).expect("recycle tree");
    assert!(
        !fx.ws.join(&stem).exists(),
        "original directory must be gone"
    );

    let found = bin_items(&stem);
    assert_eq!(found.len(), 1, "the tree is ONE bin item");
    let it = &found[0];
    assert!(
        it.original
            .to_string_lossy()
            .eq_ignore_ascii_case(&fx.ws.join(&stem).to_string_lossy()),
        "{:?}",
        it.original
    );
    assert_eq!(
        std::fs::read_to_string(it.physical.join("sub").join("deep").join("leaf.txt"))
            .expect("leaf"),
        "LEAF"
    );
    // No stray per-file items for the children.
    assert!(
        bin_items("leaf")
            .iter()
            .all(|i| !i.original.to_string_lossy().contains(&stem))
    );
    assert!(
        bin_items("top")
            .iter()
            .all(|i| !i.original.to_string_lossy().contains(&stem))
    );

    match restore(it, &fx.ws, &stem) {
        Ok(()) => {
            assert_eq!(fx.get(&format!("{stem}/top.txt")), "TOP");
            assert_eq!(fx.get(&format!("{stem}/sub/deep/leaf.txt")), "LEAF");
            assert_eq!(fx.get(&format!("{stem}/sub/other.bin")), "OTHER");
            assert!(bin_items(&stem).is_empty());
            println!("restore through the Shell: OK");
        }
        Err(e) => {
            purge_from_bin(it);
            panic!("Shell restore failed: {e}");
        }
    }
}

#[test]
fn recycle_empty_directory_and_cleanup() {
    let fx = Fx::new("recempty");
    let stem = unique("recempty");
    std::fs::create_dir(fx.ws.join(&stem)).expect("mkdir");
    delete_dir(&fx.scope, &fx.r(&stem), false, false).expect("recycle empty dir");
    assert!(!fx.ws.join(&stem).exists());
    let found = bin_items(&stem);
    assert_eq!(found.len(), 1);
    assert!(found[0].physical.is_dir());
    // This one is not restored: remove it from the bin so the test leaves nothing behind.
    purge_from_bin(&found[0]);
    assert!(bin_items(&stem).is_empty(), "bin cleaned up");
    assert_err(
        delete_dir(&fx.scope, &fx.r("nope"), true, false),
        "FileNotFoundError",
        "E_FILE_NOT_FOUND",
        "missing",
    );
}

#[test]
fn recycle_works_from_a_thread_with_com_already_initialised() {
    // The caller may have initialised COM itself (either apartment type).
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoUninitialize};
    for (label, model) in [
        ("STA", COINIT_APARTMENTTHREADED),
        ("MTA", COINIT_MULTITHREADED),
    ] {
        let handle = std::thread::spawn(move || {
            let fx = Fx::new("reccom");
            let stem = unique(&format!("reccom{label}"));
            let name = format!("{stem}.caratdat");
            fx.put(&name, label);
            // SAFETY: balanced COM init/uninit on this thread.
            let hr = unsafe { CoInitializeEx(None, model) };
            assert!(hr.is_ok());
            let result = delete_file(&fx.scope, &fx.r(&name), false);
            // SAFETY: balances the CoInitializeEx above.
            unsafe { CoUninitialize() };
            (result, fx.ws.join(&name).exists(), stem)
        });
        let (result, still_exists, stem) = handle.join().expect("thread");
        println!("recycle with caller-initialised {label}: {result:?}");
        match result {
            Ok(()) => {
                assert!(!still_exists);
                let found = bin_items(&stem);
                assert_eq!(found.len(), 1, "{label}: item in bin");
                purge_from_bin(&found[0]);
            }
            // Never a silent permanent delete: on failure the file must still be there.
            Err(_) => assert!(
                still_exists,
                "{label}: failed recycle must leave the file in place"
            ),
        }
    }
}
