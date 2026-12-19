//! Lexical stage: `FsScope::resolve`, `validate_extra_path`, `canonical_dir`.

mod common;

use std::path::PathBuf;

use carat_winfs::{FsScope, RootRef, canonical_dir, validate_extra_path};
use common::{Fx, assert_err, assert_forbidden};

#[test]
fn lexical_rejections() {
    let fx = Fx::new("lexrej");
    let outside = fx.outside.join("secret.txt");
    let ws2 = fx.base.join("ws2").join("f.txt");
    let state_abs = fx.state.join("approvals.db");
    let owned = [
        outside.to_string_lossy().into_owned(),
        ws2.to_string_lossy().into_owned(),
        state_abs.to_string_lossy().into_owned(),
        fx.state.to_string_lossy().to_uppercase(),
        fx.base
            .join("rt-state")
            .join("x")
            .to_string_lossy()
            .into_owned(),
        fx.base.to_string_lossy().into_owned(), // parent of the workspace
    ];
    let mut cases: Vec<&str> = vec![
        "",
        "a\0b",
        "a\nb",
        "a\tb",
        "a\u{7f}b",
        r"\\?\C:\x",
        r"\\.\C:\x",
        r"\\.\PhysicalDrive0",
        r"\??\C:\x",
        r"\\server\share\f.txt",
        "//server/share/f.txt",
        "//?/C:/x",
        "a.txt:stream",
        "a.txt::$DATA",
        "sub:x/a.txt",
        "C:foo",
        "C:",
        "CON",
        "con",
        "con.txt",
        "sub/NUL",
        "sub/nul.tar.gz",
        "NUL /x",
        "PRN",
        "AUX",
        "aux.c",
        "COM1",
        "com9.log",
        "COM0",
        "LPT1",
        "lpt0.txt",
        "COM\u{b9}",
        "LPT\u{b2}.txt",
        "com\u{b3}",
        "CONIN$",
        "conout$",
        "dir./f",
        "dir /f",
        "f.",
        "f ",
        "...",
        "a/.../b",
        "a<b",
        "a>b",
        "a\"b",
        "a|b",
        "a?b",
        "a*b",
        "..",
        "../x",
        "a/../../x",
        "../ws/a.txt",
        r"\foo",
        "/foo",
        r"Q:\somewhere\else",
        ".carat/state",
        ".carat/state/approvals.db",
        ".CARAT/STATE/x",
        "sub/../.carat/state/x",
        r".carat\.\state\x",
    ];
    cases.extend(owned.iter().map(String::as_str));
    for c in cases {
        let e = assert_forbidden(fx.scope.resolve(c), &format!("resolve({c:?})"));
        assert!(
            !e.message.contains("exist"),
            "message must not talk about existence: {}",
            e.message
        );
    }
}

#[test]
fn lexical_accepts_and_display() {
    let fx = Fx::new("lexok");
    let ws = fx.ws.to_string_lossy().into_owned();
    for (input, display) in [
        ("a.txt", "a.txt"),
        (r"sub\b.txt", "sub/b.txt"),
        ("./sub//b.txt", "sub/b.txt"),
        ("sub/../a.txt", "a.txt"),
        (".", "."),
        ("sub/..", "."),
        ("COM10", "COM10"),
        ("console.txt", "console.txt"),
        ("nul1", "nul1"),
        ("a..b", "a..b"),
        (".hidden", ".hidden"),
        ("日本語/メモ.txt", "日本語/メモ.txt"),
        (".carat/statement.txt", ".carat/statement.txt"),
    ] {
        let r = fx.r(input);
        assert_eq!(r.display, display, "display of {input:?}");
        assert_eq!(r.root, RootRef::Workspace);
        assert!(
            r.absolute
                .to_string_lossy()
                .to_lowercase()
                .starts_with(&ws.to_lowercase())
        );
    }
    // Absolute inside the workspace, odd casing and forward slashes.
    let odd = format!("{}/Sub/x.TXT", ws.to_uppercase().replace('\\', "/"));
    let r = fx.r(&odd);
    assert_eq!(r.display, "Sub/x.TXT");
    assert_eq!(r.root, RootRef::Workspace);
    // The workspace root itself, absolute.
    assert_eq!(fx.r(&ws).display, ".");
    // Extra path: absolute display with backslashes.
    let ex = fx.extra.join("d").join("e.txt");
    let r = fx.r(&ex.to_string_lossy().replace('\\', "/"));
    assert_eq!(r.root, RootRef::Extra(0));
    assert_eq!(r.display, ex.to_string_lossy());
    assert_eq!(r.absolute, ex);
}

#[test]
fn no_workspace_and_no_filesystem_access() {
    let none = FsScope::default();
    for p in ["a.txt", r"C:\Windows\win.ini", "..", ""] {
        assert_err(none.resolve(p), "PermissionError", "E_NO_WORKSPACE", p);
    }
    // resolve() is lexical: a workspace that does not exist still resolves.
    let ghost = FsScope {
        workspace: Some(PathBuf::from(r"C:\carat-no-such-dir-9f1c\ws")),
        extra: vec![],
        protected: vec![],
    };
    let r = ghost.resolve("a/b.txt").expect("lexical resolve");
    assert_eq!(
        r.absolute,
        PathBuf::from(r"C:\carat-no-such-dir-9f1c\ws\a\b.txt")
    );
    // Relative paths never use the process CWD.
    let cwd = std::env::current_dir().expect("cwd");
    assert!(!r.absolute.starts_with(&cwd));
}

#[test]
fn extra_path_validation() {
    let fx = Fx::new("extra");
    let ok =
        validate_extra_path(&fx.extra.to_string_lossy(), &fx.scope.protected).expect("extra ok");
    assert_eq!(ok, fx.extra);
    let profile = std::env::var("USERPROFILE").expect("USERPROFILE");
    let sysroot = std::env::var("SystemRoot").expect("SystemRoot");
    let users = PathBuf::from(&profile)
        .parent()
        .expect("profile parent")
        .to_string_lossy()
        .into_owned();
    let state = fx.state.to_string_lossy().into_owned();
    let state_child = fx.state.join("x").to_string_lossy().into_owned();
    for bad in [
        r"C:\",
        "C:",
        "D:/",
        profile.as_str(),
        users.as_str(),
        sysroot.as_str(),
        &format!(r"{sysroot}\System32"),
        r"C:\Program Files",
        r"C:\Program Files (x86)\Foo",
        r"C:\ProgramData\Foo",
        r"E:\Windows\Temp",
        r"\\server\share\dir",
        r"\\?\C:\data",
        "relative/dir",
        r"C:\data\NUL",
        r"C:\data\x:y",
        state.as_str(),
        state_child.as_str(),
    ] {
        assert_forbidden(validate_extra_path(bad, &fx.scope.protected), bad);
    }
    // Below the profile is fine (Documents-style locations).
    assert!(validate_extra_path(&format!(r"{profile}\Documents\carat"), &[]).is_ok());
}

#[test]
fn canonical_dir_long_names_and_links() {
    let fx = Fx::new("canon");
    let long = fx.ws.join("Long Directory Name For Canonical");
    std::fs::create_dir(&long).expect("mkdir");
    assert_eq!(canonical_dir(&long).expect("canonical"), long);
    // Different casing canonicalises to the on-disk spelling.
    let upper = PathBuf::from(long.to_string_lossy().to_uppercase());
    assert_eq!(canonical_dir(&upper).expect("canonical upper"), long);
    // A junction on the way is refused.
    let j = fx.ws.join("j");
    common::junction(&j, &fx.outside);
    assert_forbidden(canonical_dir(&j), "junction itself");
    let inner = fx.outside.join("inner");
    std::fs::create_dir(&inner).expect("mkdir");
    assert_forbidden(canonical_dir(&j.join("inner")), "through junction");
    // Files, missing paths and non-absolute input.
    fx.put("f.txt", "x");
    assert_err(
        canonical_dir(&fx.ws.join("f.txt")),
        "FileNotFoundError",
        "E_FILE_NOT_FOUND",
        "file",
    );
    assert_err(
        canonical_dir(&fx.ws.join("nope")),
        "FileNotFoundError",
        "E_FILE_NOT_FOUND",
        "missing",
    );
    assert_forbidden(canonical_dir(std::path::Path::new("relative")), "relative");
    assert_forbidden(
        canonical_dir(std::path::Path::new(r"\\localhost\C$\Windows")),
        "unc",
    );
}
