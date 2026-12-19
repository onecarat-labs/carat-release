//! Handle stage: links, aliases, protected directories, TOCTOU.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use carat_winfs::{
    Encoding, ReadNewline, Resolved, WriteNewline, append, copy_file, create_dir, delete_dir,
    delete_file, dir_exists, file_exists, list_dirs, list_files, move_file, read, stat, write,
};
use common::{Fx, assert_err, assert_forbidden, junction};

const MAX: u64 = 1 << 20;

fn rd(fx: &Fx, p: &Resolved) -> carat_winfs::ApiResult<String> {
    read(&fx.scope, p, Encoding::Utf8, ReadNewline::Keep, MAX)
}

fn wr(fx: &Fx, p: &Resolved, s: &str) -> carat_winfs::ApiResult<()> {
    write(&fx.scope, p, s, Encoding::Utf8, WriteNewline::Keep, true)
}

/// Every API must refuse `p` (an existing or creatable name behind a link).
fn assert_all_refuse(fx: &Fx, p: &str, what: &str) {
    let r = fx.r(p);
    fx.put("plain-src.txt", "plain");
    let plain = fx.r("plain-src.txt");
    let s = &fx.scope;
    assert_forbidden(rd(fx, &r), &format!("{what}: read"));
    assert_forbidden(wr(fx, &r, "x"), &format!("{what}: write"));
    assert_forbidden(
        write(s, &r, "x", Encoding::Utf8, WriteNewline::Keep, false),
        &format!("{what}: write no-overwrite"),
    );
    assert_forbidden(
        append(s, &r, "x", Encoding::Utf8, WriteNewline::Keep),
        &format!("{what}: append"),
    );
    assert_forbidden(file_exists(s, &r), &format!("{what}: file_exists"));
    assert_forbidden(dir_exists(s, &r), &format!("{what}: dir_exists"));
    assert_forbidden(stat(s, &r), &format!("{what}: stat"));
    assert_forbidden(
        list_files(s, &r, "*", true, 100),
        &format!("{what}: list_files"),
    );
    assert_forbidden(list_dirs(s, &r, 100), &format!("{what}: list_dirs"));
    assert_forbidden(
        move_file(s, &r, &fx.r("moved-out.txt"), true),
        &format!("{what}: move from"),
    );
    assert_forbidden(
        move_file(s, &plain, &r, true),
        &format!("{what}: move onto"),
    );
    assert_forbidden(
        copy_file(s, &r, &fx.r("copied-out.txt"), true),
        &format!("{what}: copy from"),
    );
    assert_forbidden(
        copy_file(s, &plain, &r, true),
        &format!("{what}: copy onto"),
    );
    assert_forbidden(
        delete_file(s, &r, true),
        &format!("{what}: delete permanent"),
    );
    assert_forbidden(
        delete_file(s, &r, false),
        &format!("{what}: delete recycle"),
    );
    assert_forbidden(
        delete_dir(s, &r, true, true),
        &format!("{what}: rmdir permanent"),
    );
    assert_forbidden(
        delete_dir(s, &r, true, false),
        &format!("{what}: rmdir recycle"),
    );
    assert_forbidden(create_dir(s, &r, true), &format!("{what}: create_dir"));
    assert!(!fx.ws.join("moved-out.txt").exists() && !fx.ws.join("copied-out.txt").exists());
    assert_eq!(
        fx.get("plain-src.txt"),
        "plain",
        "{what}: source of refused move must stay"
    );
    assert!(
        fx.leftovers().is_empty(),
        "{what}: temp files left: {:?}",
        fx.leftovers()
    );
}

fn outside_untouched(fx: &Fx) {
    assert_eq!(
        std::fs::read_to_string(fx.outside.join("secret.txt")).expect("secret"),
        "SECRET"
    );
    let names: Vec<_> = std::fs::read_dir(&fx.outside)
        .expect("outside")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["secret.txt"], "outside directory must be untouched");
}

#[test]
fn junction_last_component_pointing_outside() {
    let fx = Fx::new("jlast");
    junction(&fx.ws.join("j"), &fx.outside);
    assert_all_refuse(&fx, "j", "junction itself");
    let e = assert_forbidden(rd(&fx, &fx.r("j")), "msg");
    assert!(
        e.message.contains("reparse point"),
        "message should say reparse point: {}",
        e.message
    );
    assert!(
        fx.ws.join("j").exists(),
        "junction must survive refused deletes"
    );
    outside_untouched(&fx);
}

#[test]
fn junction_middle_component_pointing_outside() {
    let fx = Fx::new("jmid");
    junction(&fx.ws.join("j"), &fx.outside);
    assert_all_refuse(&fx, "j/secret.txt", "existing file behind junction");
    assert_all_refuse(&fx, "j/absent.txt", "missing file behind junction");
    assert_all_refuse(
        &fx,
        "j/absent-dir/deeper/x.txt",
        "missing chain behind junction",
    );
    // Two levels down as well.
    std::fs::create_dir(fx.ws.join("real")).expect("mkdir");
    junction(&fx.ws.join("real").join("j2"), &fx.outside);
    assert_all_refuse(&fx, "real/j2/secret.txt", "nested junction");
    outside_untouched(&fx);
}

#[test]
fn junction_pointing_inside_the_workspace_is_refused_too() {
    let fx = Fx::new("jin");
    fx.put("target/in.txt", "inside");
    junction(&fx.ws.join("alias"), &fx.ws.join("target"));
    assert_all_refuse(&fx, "alias", "inside junction itself");
    assert_all_refuse(&fx, "alias/in.txt", "file behind inside junction");
    assert_eq!(
        rd(&fx, &fx.r("target/in.txt")).expect("direct read"),
        "inside"
    );
}

#[test]
fn junction_to_protected_state_is_refused() {
    let fx = Fx::new("jstate");
    junction(&fx.ws.join("st"), &fx.state);
    assert_all_refuse(&fx, "st", "junction to state");
    assert_all_refuse(&fx, "st/approvals.db", "state file through junction");
    assert_eq!(
        std::fs::read_to_string(fx.state.join("approvals.db")).expect("state"),
        "STATE-SECRET"
    );
}

#[test]
fn symlinks_if_privileged() {
    let fx = Fx::new("symlink");
    fx.put("real.txt", "real");
    let file_link = fx.ws.join("flink.txt");
    if let Err(e) = std::os::windows::fs::symlink_file(fx.outside.join("secret.txt"), &file_link) {
        println!("NOTE: SKIPPED symlink sub-cases: cannot create symlinks in this process ({e})");
        return;
    }
    std::os::windows::fs::symlink_dir(&fx.outside, fx.ws.join("dlink")).expect("dir symlink");
    std::os::windows::fs::symlink_file(fx.ws.join("real.txt"), fx.ws.join("inlink.txt"))
        .expect("inside symlink");
    std::os::windows::fs::symlink_file(
        fx.outside.join("nothing-here.txt"),
        fx.ws.join("dangling.txt"),
    )
    .expect("dangling symlink");
    assert_all_refuse(&fx, "flink.txt", "file symlink to outside");
    assert_all_refuse(&fx, "dlink", "dir symlink");
    assert_all_refuse(&fx, "dlink/secret.txt", "file behind dir symlink");
    assert_all_refuse(&fx, "dlink/absent.txt", "missing behind dir symlink");
    assert_all_refuse(&fx, "inlink.txt", "file symlink to inside");
    assert_all_refuse(&fx, "dangling.txt", "dangling symlink");
    // Listings omit all of them and do not descend.
    let files = list_files(&fx.scope, &fx.r("."), "*", true, 100).expect("list");
    assert_eq!(files, ["plain-src.txt", "real.txt"]);
    assert_eq!(
        list_dirs(&fx.scope, &fx.r("."), 100).expect("dirs"),
        [".carat"]
    );
    outside_untouched(&fx);
    println!("symlink sub-cases RAN (file, dir, inside, dangling)");
}

#[test]
fn hard_links_are_refused_and_not_listed() {
    let fx = Fx::new("hardlink");
    fx.put("orig.txt", "linked content");
    fx.put("solo.txt", "solo");
    // One link inside the workspace, one outside: both names have link count 3.
    std::fs::hard_link(fx.ws.join("orig.txt"), fx.ws.join("twin.txt")).expect("hard link");
    std::fs::hard_link(fx.ws.join("orig.txt"), fx.outside.join("elsewhere.txt"))
        .expect("hard link out");
    for name in ["orig.txt", "twin.txt"] {
        let r = fx.r(name);
        let s = &fx.scope;
        let e = assert_forbidden(rd(&fx, &r), "read");
        assert!(e.message.contains("hard-linked"), "{}", e.message);
        assert_forbidden(wr(&fx, &r, "overwrite"), "write");
        assert_forbidden(
            append(s, &r, "x", Encoding::Utf8, WriteNewline::Keep),
            "append",
        );
        assert_forbidden(file_exists(s, &r), "file_exists");
        assert_forbidden(dir_exists(s, &r), "dir_exists");
        assert_forbidden(stat(s, &r), "stat");
        assert_forbidden(move_file(s, &r, &fx.r("m.txt"), true), "move from");
        assert_forbidden(move_file(s, &fx.r("solo.txt"), &r, true), "move onto");
        assert_forbidden(copy_file(s, &r, &fx.r("c.txt"), true), "copy from");
        assert_forbidden(copy_file(s, &fx.r("solo.txt"), &r, true), "copy onto");
        assert_forbidden(delete_file(s, &r, true), "delete");
        assert_forbidden(delete_file(s, &r, false), "recycle");
    }
    assert_eq!(
        std::fs::read_to_string(fx.outside.join("elsewhere.txt")).expect("link"),
        "linked content"
    );
    assert_eq!(
        list_files(&fx.scope, &fx.r("."), "*", false, 100).expect("list"),
        ["solo.txt"]
    );
    assert!(fx.leftovers().is_empty());
    // Once the other names are gone the file is an ordinary file again.
    std::fs::remove_file(fx.ws.join("twin.txt")).expect("rm");
    std::fs::remove_file(fx.outside.join("elsewhere.txt")).expect("rm");
    assert_eq!(rd(&fx, &fx.r("orig.txt")).expect("read"), "linked content");
}

#[test]
fn alternate_data_streams() {
    let fx = Fx::new("ads");
    fx.put("a.txt", "main");
    // A real stream exists on disk; the API can neither name nor reach it.
    std::fs::write(fx.ws.join("a.txt:hidden"), "stream data").expect("create ADS");
    for p in [
        "a.txt:hidden",
        "a.txt:hidden:$DATA",
        "a.txt::$DATA",
        "a.txt:",
    ] {
        assert_forbidden(fx.scope.resolve(p), p);
    }
    assert_eq!(rd(&fx, &fx.r("a.txt")).expect("main stream"), "main");
    assert_eq!(
        list_files(&fx.scope, &fx.r("."), "*", false, 10).expect("list"),
        ["a.txt"]
    );
}

fn short_name(long: &Path) -> Option<String> {
    use windows::Win32::Storage::FileSystem::GetShortPathNameW;
    use windows::core::PCWSTR;
    let wide: Vec<u16> = long
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut buf = vec![0u16; 1024];
    // SAFETY: NUL-terminated input and a buffer slice carrying its length.
    let n = unsafe { GetShortPathNameW(PCWSTR(wide.as_ptr()), Some(&mut buf)) } as usize;
    if n == 0 || n >= buf.len() {
        return None;
    }
    let short = String::from_utf16_lossy(&buf[..n]);
    (!short.eq_ignore_ascii_case(&long.to_string_lossy())).then_some(short)
}

#[test]
fn short_name_aliases() {
    let fx = Fx::new("shortname");
    fx.put(
        "Long Directory Name/long file name here.txt",
        "by long name",
    );
    let long_dir = fx.ws.join("Long Directory Name");
    let Some(short_dir) = short_name(&long_dir) else {
        println!(
            "NOTE: SKIPPED 8.3 sub-cases: this volume does not generate short names for new entries"
        );
        return;
    };
    let alias = Path::new(&short_dir)
        .file_name()
        .expect("alias")
        .to_string_lossy()
        .into_owned();
    assert!(alias.contains('~'), "unexpected alias {alias}");
    // The alias really works for Windows itself...
    assert!(
        Path::new(&short_dir)
            .join("long file name here.txt")
            .exists()
    );
    // ...but not through the API, in a middle or the last component.
    assert_all_refuse(
        &fx,
        &format!("{alias}/long file name here.txt"),
        "8.3 middle component",
    );
    assert_all_refuse(&fx, &alias, "8.3 last component");
    assert_eq!(
        rd(&fx, &fx.r("Long Directory Name/long file name here.txt")).expect("long"),
        "by long name"
    );

    // Alias of a protected directory: lexically a different name, caught by handle.
    let fx2 = Fx::new("shortstate");
    let prot = fx2.ws.join("Runtime State Directory");
    std::fs::create_dir(&prot).expect("mkdir");
    std::fs::write(prot.join("keys.bin"), "KEYS").expect("write");
    let mut scope = fx2.scope.clone();
    scope.protected.push(prot.clone());
    let alias = short_name(&prot).expect("alias of protected dir");
    let alias = Path::new(&alias)
        .file_name()
        .expect("alias")
        .to_string_lossy()
        .into_owned();
    let r = scope
        .resolve(&format!("{alias}/keys.bin"))
        .expect("lexically unremarkable");
    assert_forbidden(
        read(&scope, &r, Encoding::Utf8, ReadNewline::Keep, MAX),
        "read state via 8.3",
    );
    assert_forbidden(stat(&scope, &r), "stat state via 8.3");
    assert_forbidden(file_exists(&scope, &r), "exists state via 8.3");
    assert_forbidden(delete_file(&scope, &r, true), "delete state via 8.3");
    assert_forbidden(
        write(&scope, &r, "x", Encoding::Utf8, WriteNewline::Keep, true),
        "write state via 8.3",
    );
    let rdir = scope.resolve(&alias).expect("lexically unremarkable");
    assert_forbidden(
        list_files(&scope, &rdir, "*", true, 10),
        "list state via 8.3",
    );
    assert_forbidden(delete_dir(&scope, &rdir, true, true), "rmdir state via 8.3");
    assert_eq!(
        std::fs::read_to_string(prot.join("keys.bin")).expect("keys"),
        "KEYS"
    );
    println!("8.3 sub-cases RAN (alias {alias})");
}

#[test]
fn protected_directory_inside_workspace_and_extra() {
    let fx = Fx::new("protected");
    fx.put("ok.txt", "ok");
    fx.put(".carat/visible.txt", "visible");
    // Lexically refused in every spelling.
    for p in [
        ".carat/state",
        ".carat/state/approvals.db",
        ".Carat/State/new.txt",
        "x/../.carat/state",
    ] {
        assert_forbidden(fx.scope.resolve(p), p);
    }
    // A broad extra path that contains the state directory changes nothing.
    let mut broad = fx.scope.clone();
    broad.extra.push(carat_winfs::ExtraPath {
        path: fx.base.clone(),
        read: true,
        write: true,
        delete: true,
    });
    assert_forbidden(
        broad.resolve(&fx.state.join("approvals.db").to_string_lossy()),
        "broad extra, state",
    );
    assert_forbidden(
        broad.resolve(&fx.base.join("rt-state").to_string_lossy()),
        "broad extra, rt-state",
    );
    assert!(
        broad
            .resolve(&fx.outside.join("secret.txt").to_string_lossy())
            .is_ok()
    );
    // A hand-made Resolved (bypassing resolve) is still refused by every operation.
    let forged = Resolved {
        absolute: fx.state.join("approvals.db"),
        display: ".carat/state/approvals.db".into(),
        root: carat_winfs::RootRef::Workspace,
    };
    let s = &fx.scope;
    assert_forbidden(rd(&fx, &forged), "forged read");
    assert_forbidden(wr(&fx, &forged, "x"), "forged write");
    assert_forbidden(
        append(s, &forged, "x", Encoding::Utf8, WriteNewline::Keep),
        "forged append",
    );
    assert_forbidden(file_exists(s, &forged), "forged exists");
    assert_forbidden(stat(s, &forged), "forged stat");
    assert_forbidden(delete_file(s, &forged, true), "forged delete");
    assert_forbidden(
        copy_file(s, &forged, &fx.r("stolen.txt"), true),
        "forged copy from",
    );
    assert_forbidden(
        copy_file(s, &fx.r("ok.txt"), &forged, true),
        "forged copy onto",
    );
    assert_forbidden(
        move_file(s, &fx.r("ok.txt"), &forged, true),
        "forged move onto",
    );
    let forged_dir = Resolved {
        absolute: fx.state.clone(),
        display: ".carat/state".into(),
        ..forged.clone()
    };
    assert_forbidden(list_files(s, &forged_dir, "*", true, 10), "forged list");
    assert_forbidden(list_dirs(s, &forged_dir, 10), "forged list dirs");
    assert_forbidden(delete_dir(s, &forged_dir, true, true), "forged rmdir");
    assert_forbidden(create_dir(s, &forged_dir, true), "forged mkdir");
    // Listings skip it; a parent that contains it cannot be deleted.
    assert_eq!(
        list_files(s, &fx.r("."), "*", true, 100).expect("list"),
        [".carat/visible.txt", "ok.txt"]
    );
    assert!(list_dirs(s, &fx.r(".carat"), 100).expect("dirs").is_empty());
    assert_forbidden(
        delete_dir(s, &fx.r(".carat"), true, true),
        "rmdir parent of state (permanent)",
    );
    assert_forbidden(
        delete_dir(s, &fx.r(".carat"), true, false),
        "rmdir parent of state (recycle)",
    );
    assert_eq!(
        std::fs::read_to_string(fx.state.join("approvals.db")).expect("state"),
        "STATE-SECRET"
    );
    assert!(!fx.ws.join("stolen.txt").exists());
}

#[test]
fn workspace_prefix_trap_and_outside_paths() {
    let fx = Fx::new("prefix");
    std::fs::write(fx.base.join("ws2").join("f.txt"), "other workspace").expect("write");
    assert_forbidden(
        fx.scope
            .resolve(&fx.base.join("ws2").join("f.txt").to_string_lossy()),
        "ws2",
    );
    assert_forbidden(fx.scope.resolve("../ws2/f.txt"), "relative ws2");
    // A forged Resolved pointing at ws2 / outside is refused before any I/O.
    for target in [
        fx.base.join("ws2").join("f.txt"),
        fx.outside.join("secret.txt"),
    ] {
        let forged = Resolved {
            absolute: target,
            display: "f.txt".into(),
            root: carat_winfs::RootRef::Workspace,
        };
        assert_forbidden(rd(&fx, &forged), "forged outside read");
        assert_forbidden(file_exists(&fx.scope, &forged), "forged outside exists");
        assert_forbidden(
            delete_file(&fx.scope, &forged, true),
            "forged outside delete",
        );
    }
    outside_untouched(&fx);
}

#[test]
fn existence_behind_a_link_is_not_disclosed() {
    let fx = Fx::new("disclose");
    junction(&fx.ws.join("j"), &fx.outside);
    let present = file_exists(&fx.scope, &fx.r("j/secret.txt"));
    let absent = file_exists(&fx.scope, &fx.r("j/no-such-file.txt"));
    let a = assert_forbidden(present, "present");
    let b = assert_forbidden(absent, "absent");
    assert_eq!(a, b, "identical errors for existing and missing targets");
    let a = assert_forbidden(stat(&fx.scope, &fx.r("j/secret.txt")), "stat present");
    let b = assert_forbidden(stat(&fx.scope, &fx.r("j/no-such-file.txt")), "stat absent");
    assert_eq!(a, b);
    // Plain missing things inside the scope are ordinary answers.
    assert!(!file_exists(&fx.scope, &fx.r("nope.txt")).expect("exists"));
    assert!(!dir_exists(&fx.scope, &fx.r("nope/deeper")).expect("exists"));
    assert_err(
        stat(&fx.scope, &fx.r("nope.txt")),
        "FileNotFoundError",
        "E_FILE_NOT_FOUND",
        "stat missing",
    );
}

/// One thread keeps swapping `ws\swap` between a real directory and a junction
/// to the outside directory; the others hammer the API. The outside secret
/// must never be returned and nothing may ever be written outside.
#[test]
fn toctou_swap_never_leaks_or_writes_outside() {
    let fx = Arc::new(Fx::new("toctou"));
    std::fs::write(fx.outside.join("data.txt"), "SECRET").expect("secret");
    fx.put("swap/data.txt", "PUBLIC");
    junction(&fx.ws.join("parked-link"), &fx.outside);
    let stop = Arc::new(AtomicBool::new(false));
    let swaps = Arc::new(AtomicU64::new(0));

    let swapper = {
        let (fx, stop, swaps) = (fx.clone(), stop.clone(), swaps.clone());
        std::thread::spawn(move || {
            let (swap, real, link) = (
                fx.ws.join("swap"),
                fx.ws.join("parked-real"),
                fx.ws.join("parked-link"),
            );
            let mut link_active = false;
            // Puts `from` at `swap`. A worker may have re-created `swap` as an empty real
            // directory in the gap (DIR.CREATE makes parents): remove that and retry.
            let place = |from: &std::path::Path| {
                let deadline = Instant::now() + Duration::from_secs(30);
                while std::fs::rename(from, &swap).is_err() {
                    assert!(
                        Instant::now() < deadline,
                        "swapper could not restore the fixture"
                    );
                    let _ = std::fs::remove_dir_all(&swap); // never follows links
                    std::thread::yield_now();
                }
            };
            while !stop.load(Ordering::Relaxed) {
                if !link_active {
                    if std::fs::rename(&swap, &real).is_ok() {
                        place(&link);
                        link_active = true;
                        swaps.fetch_add(1, Ordering::Relaxed);
                    }
                } else if std::fs::rename(&swap, &link).is_ok() {
                    place(&real);
                    link_active = false;
                    swaps.fetch_add(1, Ordering::Relaxed);
                }
                std::thread::yield_now();
            }
            if link_active && std::fs::rename(&swap, &link).is_ok() {
                place(&real);
            }
        })
    };

    let (ok, refused, other) = (
        Arc::new(AtomicU64::new(0)),
        Arc::new(AtomicU64::new(0)),
        Arc::new(AtomicU64::new(0)),
    );
    let workers: Vec<_> = (0..3)
        .map(|id| {
            let (fx, stop) = (fx.clone(), stop.clone());
            let (ok, refused, other) = (ok.clone(), refused.clone(), other.clone());
            std::thread::spawn(move || {
                let data = fx.r("swap/data.txt");
                let dir = fx.r("swap");
                let new_file = fx.r(&format!("swap/written-{id}.txt"));
                let copy_dst = fx.r(&format!("copy-{id}.txt"));
                let s = &fx.scope;
                let tally = |e: &carat_winfs::ApiError| {
                    if e.code == "E_PATH_FORBIDDEN" {
                        refused.fetch_add(1, Ordering::Relaxed);
                    } else {
                        assert!(
                            matches!(
                                e.kind,
                                "FileNotFoundError" | "FileError" | "FileExistsError"
                            ),
                            "unexpected {e}"
                        );
                        other.fetch_add(1, Ordering::Relaxed);
                    }
                };
                while !stop.load(Ordering::Relaxed) {
                    match read(s, &data, Encoding::Utf8, ReadNewline::Keep, MAX) {
                        Ok(text) => {
                            assert_eq!(text, "PUBLIC", "LEAK: read returned outside content");
                            ok.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(e) => tally(&e),
                    }
                    match list_files(s, &dir, "*", true, 1000) {
                        Ok(names) => assert!(
                            names.iter().all(|n| n.starts_with("swap/")),
                            "listing escaped: {names:?}"
                        ),
                        Err(e) => tally(&e),
                    }
                    if let Err(e) = write(
                        s,
                        &new_file,
                        "written by api",
                        Encoding::Utf8,
                        WriteNewline::Keep,
                        true,
                    ) {
                        tally(&e);
                    }
                    if let Err(e) = append(s, &new_file, "+", Encoding::Utf8, WriteNewline::Keep) {
                        tally(&e);
                    }
                    match copy_file(s, &data, &copy_dst, true) {
                        Ok(()) => {
                            let copied =
                                std::fs::read_to_string(fx.ws.join(format!("copy-{id}.txt")))
                                    .expect("copy");
                            assert_eq!(copied, "PUBLIC", "LEAK: copy carried outside content");
                        }
                        Err(e) => tally(&e),
                    }
                    if let Err(e) = delete_file(s, &new_file, true) {
                        tally(&e);
                    }
                }
            })
        })
        .collect();

    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(4) {
        std::thread::sleep(Duration::from_millis(50));
    }
    stop.store(true, Ordering::Relaxed);
    for w in workers {
        w.join().expect("worker panicked (leak assertion)");
    }
    swapper.join().expect("swapper");

    // Nothing was created, changed or removed outside.
    let mut names: Vec<_> = std::fs::read_dir(&fx.outside)
        .expect("outside")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["data.txt", "secret.txt"],
        "outside directory was modified"
    );
    assert_eq!(
        std::fs::read_to_string(fx.outside.join("data.txt")).expect("secret"),
        "SECRET"
    );
    let (ok, refused, other, swaps) = (
        ok.load(Ordering::Relaxed),
        refused.load(Ordering::Relaxed),
        other.load(Ordering::Relaxed),
        swaps.load(Ordering::Relaxed),
    );
    println!("TOCTOU: swaps={swaps} reads_ok={ok} refused={refused} other_errors={other}");
    assert!(swaps > 10, "the swapper barely ran ({swaps} swaps)");
    assert!(
        ok > 0 && refused > 0,
        "both states must have been observed (ok={ok}, refused={refused})"
    );
}
