//! Functional behaviour: read/write/append, encodings, listings, move/copy,
//! stat, directories, permanent deletion.

mod common;

use std::os::windows::fs::OpenOptionsExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use carat_winfs::{
    Encoding, ReadNewline, WriteNewline, append, copy_file, create_dir, decode, delete_dir,
    delete_file, dir_exists, encode, file_exists, list_dirs, list_files, move_file, read, stat,
    write,
};
use common::{Fx, assert_err, assert_forbidden, junction};

const MAX: u64 = 64 << 20;

fn rd(fx: &Fx, p: &str) -> carat_winfs::ApiResult<String> {
    read(&fx.scope, &fx.r(p), Encoding::Utf8, ReadNewline::Keep, MAX)
}

fn wr(fx: &Fx, p: &str, s: &str, overwrite: bool) -> carat_winfs::ApiResult<()> {
    write(
        &fx.scope,
        &fx.r(p),
        s,
        Encoding::Utf8,
        WriteNewline::Keep,
        overwrite,
    )
}

#[test]
fn write_read_basics_and_errors() {
    let fx = Fx::new("rw");
    wr(&fx, "a.txt", "hello", true).expect("write new");
    assert_eq!(fx.get("a.txt"), "hello");
    wr(&fx, "a.txt", "replaced", true).expect("overwrite");
    assert_eq!(rd(&fx, "a.txt").expect("read"), "replaced");
    assert_err(
        wr(&fx, "a.txt", "no", false),
        "FileExistsError",
        "E_FILE_EXISTS",
        "overwrite=false",
    );
    assert_eq!(fx.get("a.txt"), "replaced");
    wr(&fx, "new.txt", "fresh", false).expect("overwrite=false on a new file");
    assert_err(
        wr(&fx, "missing-dir/a.txt", "x", true),
        "FileNotFoundError",
        "E_FILE_NOT_FOUND",
        "parent missing",
    );
    assert_err(
        wr(&fx, "a.txt/child.txt", "x", true),
        "FileNotFoundError",
        "E_FILE_NOT_FOUND",
        "parent is a file",
    );
    std::fs::create_dir(fx.ws.join("d")).expect("mkdir");
    assert_err(
        wr(&fx, "d", "x", true),
        "FileError",
        "E_IO",
        "target is a directory",
    );
    assert_err(
        wr(&fx, "d", "x", false),
        "FileExistsError",
        "E_FILE_EXISTS",
        "directory, overwrite=false",
    );
    assert_err(
        wr(&fx, ".", "x", true),
        "FileError",
        "E_IO",
        "workspace root",
    );
    assert_err(
        rd(&fx, "nope.txt"),
        "FileNotFoundError",
        "E_FILE_NOT_FOUND",
        "read missing",
    );
    assert_err(
        rd(&fx, "d"),
        "FileNotFoundError",
        "E_FILE_NOT_FOUND",
        "read directory",
    );
    assert_err(
        rd(&fx, "nodir/nope.txt"),
        "FileNotFoundError",
        "E_FILE_NOT_FOUND",
        "read missing chain",
    );
    // Absolute path inside the workspace and inside the extra path.
    let abs = fx.ws.join("a.txt").to_string_lossy().into_owned();
    assert_eq!(rd(&fx, &abs).expect("abs read"), "replaced");
    let ex = fx.extra.join("e.txt").to_string_lossy().into_owned();
    wr(&fx, &ex, "extra", true).expect("extra write");
    assert_eq!(rd(&fx, &ex).expect("extra read"), "extra");
    // Case-insensitive name, on-disk casing preserved.
    assert_eq!(rd(&fx, "A.TXT").expect("case-insensitive"), "replaced");
    // Read limit.
    fx.put("big.bin", &"x".repeat(1000));
    let big = fx.r("big.bin");
    assert_err(
        read(&fx.scope, &big, Encoding::Utf8, ReadNewline::Keep, 999),
        "FileError",
        "E_FILE_TOO_LARGE",
        "limit",
    );
    assert_eq!(
        read(&fx.scope, &big, Encoding::Utf8, ReadNewline::Keep, 1000)
            .expect("at limit")
            .len(),
        1000
    );
    // Empty file and long paths (> MAX_PATH).
    wr(&fx, "empty.txt", "", true).expect("empty");
    assert_eq!(rd(&fx, "empty.txt").expect("empty"), "");
    let deep = format!(
        "{}/{}/{}/file.txt",
        "d".repeat(100),
        "e".repeat(100),
        "f".repeat(100)
    );
    create_dir(
        &fx.scope,
        &fx.r(deep.rsplit_once('/').expect("parent").0),
        true,
    )
    .expect("deep dirs");
    wr(&fx, &deep, "deep", true).expect("deep write");
    assert_eq!(rd(&fx, &deep).expect("deep read"), "deep");
    assert!(
        fx.leftovers().is_empty(),
        "temp files left: {:?}",
        fx.leftovers()
    );
}

#[test]
fn atomic_write_failure_keeps_old_content_and_no_temp() {
    let fx = Fx::new("atomicfail");
    fx.put("target.txt", "OLD CONTENT");
    // Injected failure 1: another handle holds the target without delete sharing.
    let holder = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1) // FILE_SHARE_READ only
        .open(fx.ws.join("target.txt"))
        .expect("holder");
    let e = assert_err(
        wr(&fx, "target.txt", "NEW CONTENT", true),
        "FileError",
        "E_IO",
        "replace blocked",
    );
    println!("injected failure (target held open): {e}");
    assert!(e.message.contains("Win32 error"), "{}", e.message);
    assert!(
        !e.message.contains(&*fx.base.to_string_lossy()),
        "no absolute path in message: {}",
        e.message
    );
    assert_eq!(fx.get("target.txt"), "OLD CONTENT");
    assert!(
        fx.leftovers().is_empty(),
        "temp files left: {:?}",
        fx.leftovers()
    );
    // Same for copy and move onto the held target.
    fx.put("src.txt", "SRC");
    assert_err(
        copy_file(&fx.scope, &fx.r("src.txt"), &fx.r("target.txt"), true),
        "FileError",
        "E_IO",
        "copy blocked",
    );
    assert_err(
        move_file(&fx.scope, &fx.r("src.txt"), &fx.r("target.txt"), true),
        "FileError",
        "E_IO",
        "move blocked",
    );
    assert_eq!(fx.get("target.txt"), "OLD CONTENT");
    assert_eq!(fx.get("src.txt"), "SRC");
    assert!(fx.leftovers().is_empty());
    drop(holder);
    // Injected failure 2: read-only target.
    let mut perms = std::fs::metadata(fx.ws.join("target.txt"))
        .expect("meta")
        .permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(fx.ws.join("target.txt"), perms.clone()).expect("readonly");
    let e = assert_err(
        wr(&fx, "target.txt", "NEW CONTENT", true),
        "FileError",
        "E_IO",
        "read-only target",
    );
    println!("injected failure (read-only target): {e}");
    assert_eq!(fx.get("target.txt"), "OLD CONTENT");
    assert!(fx.leftovers().is_empty());
    assert!(stat(&fx.scope, &fx.r("target.txt")).expect("stat").readonly);
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    std::fs::set_permissions(fx.ws.join("target.txt"), perms).expect("writable");
    // Injected failure 3: content that cannot be encoded fails before any file is touched.
    assert_err(
        write(
            &fx.scope,
            &fx.r("target.txt"),
            "emoji \u{1F600}",
            Encoding::Cp932,
            WriteNewline::Keep,
            true,
        ),
        "ValueError",
        "E_ENCODE",
        "unencodable",
    );
    assert_eq!(fx.get("target.txt"), "OLD CONTENT");
    // And afterwards the write goes through.
    wr(&fx, "target.txt", "NEW CONTENT", true).expect("write after release");
    assert_eq!(fx.get("target.txt"), "NEW CONTENT");
    assert!(fx.leftovers().is_empty());
}

#[test]
fn concurrent_readers_never_see_a_partial_file() {
    let fx = Arc::new(Fx::new("atomicrace"));
    let a = "A".repeat(300_000);
    let b = "B".repeat(450_000);
    fx.put("race.txt", &a);
    let stop = Arc::new(AtomicBool::new(false));
    let (seen, errors) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
    let readers: Vec<_> = (0..3)
        .map(|i| {
            let (fx, stop, seen, errors) = (fx.clone(), stop.clone(), seen.clone(), errors.clone());
            let (a, b) = (a.clone(), b.clone());
            std::thread::spawn(move || {
                let r = fx.r("race.txt");
                while !stop.load(Ordering::Relaxed) {
                    // Two readers through the API, one through plain std.
                    let got = if i < 2 {
                        read(&fx.scope, &r, Encoding::Utf8, ReadNewline::Keep, MAX)
                            .map_err(|e| e.to_string())
                    } else {
                        std::fs::read_to_string(fx.ws.join("race.txt")).map_err(|e| e.to_string())
                    };
                    match got {
                        Ok(text) => {
                            assert!(
                                text == a || text == b,
                                "PARTIAL FILE observed: {} bytes",
                                text.len()
                            );
                            seen.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(e) => {
                            if errors.fetch_add(1, Ordering::Relaxed) % 40 == 0 {
                                println!("reader {i} transient error: {e}");
                            }
                        }
                    }
                }
            })
        })
        .collect();
    let mut failed_writes = 0;
    for i in 0..300 {
        if wr(&fx, "race.txt", if i % 2 == 0 { &b } else { &a }, true).is_err() {
            failed_writes += 1;
        }
    }
    stop.store(true, Ordering::Relaxed);
    for r in readers {
        r.join().expect("reader saw a partial file");
    }
    let (seen, errors) = (seen.load(Ordering::Relaxed), errors.load(Ordering::Relaxed));
    println!(
        "atomic race: 300 writes ({failed_writes} failed), complete reads={seen}, reader errors={errors}"
    );
    assert!(seen > 100, "readers barely ran ({seen})");
    assert_eq!(
        failed_writes, 0,
        "writes must succeed while readers share the file"
    );
    let end = fx.get("race.txt");
    assert!(end == a || end == b);
    assert!(
        fx.leftovers().is_empty(),
        "temp files left: {:?}",
        fx.leftovers()
    );
}

#[test]
fn encodings_round_trip_and_errors() {
    let fx = Fx::new("enc");
    let text = "日本語テキスト ｶﾅ ABC ①㈱";
    for enc in [Encoding::Utf8, Encoding::Utf8Sig, Encoding::Cp932] {
        let r = fx.r("t.txt");
        write(&fx.scope, &r, text, enc, WriteNewline::Keep, true).expect("write");
        assert_eq!(
            read(&fx.scope, &r, enc, ReadNewline::Keep, MAX).expect("read"),
            text,
            "{enc:?}"
        );
        assert_eq!(
            decode(&encode(text, enc).expect("encode"), enc).expect("decode"),
            text
        );
    }
    // Exact bytes.
    assert_eq!(encode("あ", Encoding::Cp932).expect("cp932"), [0x82, 0xA0]);
    assert_eq!(encode("ｱ", Encoding::Cp932).expect("cp932 kana"), [0xB1]);
    assert_eq!(
        encode("a", Encoding::Utf8Sig).expect("sig"),
        [0xEF, 0xBB, 0xBF, b'a']
    );
    assert_eq!(
        encode("", Encoding::Cp932).expect("empty"),
        Vec::<u8>::new()
    );
    assert_eq!(decode(&[], Encoding::Cp932).expect("empty"), "");
    // BOM handling: utf-8 keeps it, utf-8-sig strips exactly one, and accepts none.
    let r = fx.r("bom.txt");
    write(
        &fx.scope,
        &r,
        "x",
        Encoding::Utf8Sig,
        WriteNewline::Keep,
        true,
    )
    .expect("write sig");
    assert_eq!(
        std::fs::read(fx.ws.join("bom.txt")).expect("bytes"),
        [0xEF, 0xBB, 0xBF, b'x']
    );
    assert_eq!(
        read(&fx.scope, &r, Encoding::Utf8, ReadNewline::Keep, MAX).expect("utf8"),
        "\u{feff}x"
    );
    assert_eq!(
        read(&fx.scope, &r, Encoding::Utf8Sig, ReadNewline::Keep, MAX).expect("sig"),
        "x"
    );
    assert_eq!(
        decode(b"\xEF\xBB\xBF\xEF\xBB\xBFx", Encoding::Utf8Sig).expect("two boms"),
        "\u{feff}x"
    );
    assert_eq!(
        decode(b"plain", Encoding::Utf8Sig).expect("no bom"),
        "plain"
    );
    // Decode errors.
    std::fs::write(fx.ws.join("bad.txt"), [b'a', 0xFF, 0xFE, b'b']).expect("bad");
    let bad = fx.r("bad.txt");
    for enc in [Encoding::Utf8, Encoding::Utf8Sig] {
        assert_err(
            read(&fx.scope, &bad, enc, ReadNewline::Keep, MAX),
            "ValueError",
            "E_DECODE",
            "invalid utf-8",
        );
    }
    assert_err(
        decode(&[0x82], Encoding::Cp932),
        "ValueError",
        "E_DECODE",
        "truncated cp932 lead byte",
    );
    assert_err(
        decode(&[0x41, 0xFD, 0x41], Encoding::Cp932),
        "ValueError",
        "E_DECODE",
        "invalid cp932 byte",
    );
    // Encode errors: no best-fit, no '?' substitution.
    for s in ["emoji \u{1F600}", "한국어", "e\u{301}"] {
        assert_err(encode(s, Encoding::Cp932), "ValueError", "E_ENCODE", s);
    }
}

#[test]
fn newline_modes() {
    let fx = Fx::new("newline");
    let r = fx.r("n.txt");
    let src = "a\nb\r\nc\rd\n";
    let bytes = |fx: &Fx| std::fs::read(fx.ws.join("n.txt")).expect("bytes");
    write(&fx.scope, &r, src, Encoding::Utf8, WriteNewline::Lf, true).expect("lf");
    assert_eq!(bytes(&fx), src.as_bytes());
    write(&fx.scope, &r, src, Encoding::Utf8, WriteNewline::Keep, true).expect("keep");
    assert_eq!(bytes(&fx), src.as_bytes());
    write(&fx.scope, &r, src, Encoding::Utf8, WriteNewline::Crlf, true).expect("crlf");
    assert_eq!(bytes(&fx), b"a\r\nb\r\nc\rd\r\n");
    assert_eq!(
        read(&fx.scope, &r, Encoding::Utf8, ReadNewline::Keep, MAX).expect("keep"),
        "a\r\nb\r\nc\rd\r\n"
    );
    assert_eq!(
        read(&fx.scope, &r, Encoding::Utf8, ReadNewline::Normalize, MAX).expect("norm"),
        "a\nb\nc\nd\n"
    );
    std::fs::write(fx.ws.join("n.txt"), "x\r\r\ny\r").expect("raw");
    assert_eq!(
        read(&fx.scope, &r, Encoding::Utf8, ReadNewline::Normalize, MAX).expect("norm"),
        "x\n\ny\n"
    );
    append(&fx.scope, &r, "p\nq", Encoding::Utf8, WriteNewline::Crlf).expect("append crlf");
    assert_eq!(bytes(&fx), b"x\r\r\ny\rp\r\nq");
}

#[test]
fn append_semantics() {
    let fx = Fx::new("append");
    let s = &fx.scope;
    let r = fx.r("log.txt");
    append(s, &r, "one\n", Encoding::Utf8Sig, WriteNewline::Keep).expect("create with BOM");
    append(s, &r, "two\n", Encoding::Utf8Sig, WriteNewline::Keep).expect("append, no second BOM");
    assert_eq!(
        std::fs::read(fx.ws.join("log.txt")).expect("bytes"),
        b"\xEF\xBB\xBFone\ntwo\n"
    );
    // Existing empty file: nothing is "created", so no BOM.
    fx.put("empty.txt", "");
    append(
        s,
        &fx.r("empty.txt"),
        "x",
        Encoding::Utf8Sig,
        WriteNewline::Keep,
    )
    .expect("append to empty");
    assert_eq!(std::fs::read(fx.ws.join("empty.txt")).expect("bytes"), b"x");
    append(
        s,
        &fx.r("sjis.txt"),
        "あ",
        Encoding::Cp932,
        WriteNewline::Keep,
    )
    .expect("cp932 create");
    append(
        s,
        &fx.r("sjis.txt"),
        "い",
        Encoding::Cp932,
        WriteNewline::Keep,
    )
    .expect("cp932 append");
    assert_eq!(
        std::fs::read(fx.ws.join("sjis.txt")).expect("bytes"),
        [0x82, 0xA0, 0x82, 0xA2]
    );
    assert_err(
        append(
            s,
            &fx.r("nodir/x.txt"),
            "x",
            Encoding::Utf8,
            WriteNewline::Keep,
        ),
        "FileNotFoundError",
        "E_FILE_NOT_FOUND",
        "parent missing",
    );
    std::fs::create_dir(fx.ws.join("d")).expect("mkdir");
    assert_err(
        append(s, &fx.r("d"), "x", Encoding::Utf8, WriteNewline::Keep),
        "FileError",
        "E_IO",
        "directory",
    );
    assert_err(
        append(
            s,
            &fx.r("sjis.txt"),
            "\u{1F600}",
            Encoding::Cp932,
            WriteNewline::Keep,
        ),
        "ValueError",
        "E_ENCODE",
        "unencodable",
    );
    // Exclusive: a file somebody else holds open cannot be appended to.
    let holder = std::fs::File::open(fx.ws.join("log.txt")).expect("holder");
    let e = assert_err(
        append(s, &r, "three\n", Encoding::Utf8, WriteNewline::Keep),
        "FileError",
        "E_IO",
        "locked",
    );
    assert!(
        e.message.contains("Win32 error 32"),
        "sharing violation expected: {}",
        e.message
    );
    drop(holder);
    append(s, &r, "three\n", Encoding::Utf8, WriteNewline::Keep).expect("after release");
    assert_eq!(
        std::fs::read(fx.ws.join("log.txt")).expect("bytes"),
        b"\xEF\xBB\xBFone\ntwo\nthree\n"
    );
}

#[test]
fn exists_and_stat() {
    let fx = Fx::new("stat");
    fx.put("f.txt", "12345");
    std::fs::create_dir(fx.ws.join("d")).expect("mkdir");
    let s = &fx.scope;
    assert!(file_exists(s, &fx.r("f.txt")).expect("file"));
    assert!(!file_exists(s, &fx.r("d")).expect("dir is not a file"));
    assert!(!file_exists(s, &fx.r("nope")).expect("missing"));
    assert!(dir_exists(s, &fx.r("d")).expect("dir"));
    assert!(dir_exists(s, &fx.r(".")).expect("root"));
    assert!(!dir_exists(s, &fx.r("f.txt")).expect("file is not a dir"));
    assert!(!dir_exists(s, &fx.r("f.txt/child")).expect("below a file"));
    let st = stat(s, &fx.r("f.txt")).expect("stat file");
    assert_eq!(
        (
            st.path.as_str(),
            st.is_file,
            st.is_dir,
            st.size,
            st.readonly
        ),
        ("f.txt", true, false, 5, false)
    );
    let iso = |t: &str| {
        let b = t.as_bytes();
        t.len() == 20
            && b[4] == b'-'
            && b[7] == b'-'
            && b[10] == b'T'
            && b[13] == b':'
            && b[16] == b':'
            && b[19] == b'Z'
    };
    assert!(iso(&st.modified_utc) && iso(&st.created_utc), "{st:?}");
    // Cross-check the timestamp against std.
    let modified = std::fs::metadata(fx.ws.join("f.txt"))
        .expect("meta")
        .modified()
        .expect("mtime");
    let secs = modified
        .duration_since(std::time::UNIX_EPOCH)
        .expect("epoch")
        .as_secs();
    let (days, rem) = (secs / 86_400, secs % 86_400);
    assert!(st.modified_utc.ends_with(&format!(
        "T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )));
    let year: u64 = st.modified_utc[..4].parse().expect("year");
    assert!(
        (1970 + days / 366..=1970 + days / 365).contains(&year),
        "{st:?}"
    );
    let sd = stat(s, &fx.r("d")).expect("stat dir");
    assert_eq!((sd.is_file, sd.is_dir, sd.size), (false, true, 0));
    assert_eq!(stat(s, &fx.r(".")).expect("stat root").path, ".");
}

#[test]
fn listing_order_pattern_recursion_limit() {
    let fx = Fx::new("list");
    for f in [
        "b.txt",
        "A.TXT",
        "c.md",
        "Z.txt",
        "sub/inner.txt",
        "sub/deep/x.TXT",
        "sub/deep/y.log",
        "[x].txt",
        "ä.txt",
    ] {
        fx.put(f, "x");
    }
    junction(&fx.ws.join("sub").join("jout"), &fx.outside);
    junction(&fx.ws.join("jdir"), &fx.outside);
    std::fs::write(fx.ws.join(".~carat-0123456789abcdef.tmp"), "foreign temp")
        .expect("temp lookalike");
    let s = &fx.scope;
    let root = fx.r(".");
    let ls = |pat: &str, rec: bool| list_files(s, &root, pat, rec, 10_000).expect("list");
    assert_eq!(
        ls("*", false),
        ["[x].txt", "A.TXT", "b.txt", "c.md", "Z.txt", "ä.txt"]
    );
    assert_eq!(
        ls("*.txt", false),
        ["[x].txt", "A.TXT", "b.txt", "Z.txt", "ä.txt"]
    );
    assert_eq!(ls("*.TXT", false), ls("*.txt", false));
    assert_eq!(ls("?.txt", false), ["A.TXT", "b.txt", "Z.txt", "ä.txt"]);
    assert_eq!(ls("[a-b].txt", false), ["A.TXT", "b.txt"]);
    assert_eq!(ls("[!a-b].txt", false), ["Z.txt", "ä.txt"]);
    assert_eq!(ls("[[]x].txt", false), ["[x].txt"]);
    assert_eq!(ls("c.md", false), ["c.md"]);
    assert!(ls("nomatch*", true).is_empty());
    // Recursive: no descent into junctions, state directory skipped, '/'-separated.
    assert_eq!(
        ls("*", true),
        [
            "[x].txt",
            "A.TXT",
            "b.txt",
            "c.md",
            "sub/deep/x.TXT",
            "sub/deep/y.log",
            "sub/inner.txt",
            "Z.txt",
            "ä.txt"
        ]
    );
    assert_eq!(
        ls("*.txt", true),
        [
            "[x].txt",
            "A.TXT",
            "b.txt",
            "sub/deep/x.TXT",
            "sub/inner.txt",
            "Z.txt",
            "ä.txt"
        ]
    );
    assert_eq!(
        list_files(s, &fx.r("sub"), "*", false, 100).expect("sub"),
        ["sub/inner.txt"]
    );
    // Directories: immediate children, junctions omitted.
    assert_eq!(list_dirs(s, &root, 100).expect("dirs"), [".carat", "sub"]);
    assert_eq!(list_dirs(s, &fx.r("sub"), 100).expect("dirs"), ["sub/deep"]);
    // Limits.
    assert_eq!(
        list_files(s, &root, "*", false, 6)
            .expect("exactly at limit")
            .len(),
        6
    );
    assert_err(
        list_files(s, &root, "*", false, 5),
        "FileError",
        "E_LIST_TOO_LARGE",
        "file limit",
    );
    assert_err(
        list_files(s, &root, "*", true, 8),
        "FileError",
        "E_LIST_TOO_LARGE",
        "recursive limit",
    );
    assert_err(
        list_dirs(s, &root, 1),
        "FileError",
        "E_LIST_TOO_LARGE",
        "dir limit",
    );
    // Bad patterns and bad targets.
    for pat in ["", "sub/*.txt", r"sub\*.txt"] {
        assert_err(
            list_files(s, &root, pat, true, 100),
            "ValueError",
            "E_ARG_VALUE",
            pat,
        );
    }
    assert_err(
        list_files(s, &fx.r("b.txt"), "*", false, 10),
        "FileNotFoundError",
        "E_FILE_NOT_FOUND",
        "file",
    );
    assert_err(
        list_files(s, &fx.r("nope"), "*", false, 10),
        "FileNotFoundError",
        "E_FILE_NOT_FOUND",
        "missing",
    );
    assert_err(
        list_dirs(s, &fx.r("nope"), 10),
        "FileNotFoundError",
        "E_FILE_NOT_FOUND",
        "missing",
    );
    // Extra path: absolute results with backslashes.
    std::fs::create_dir(fx.extra.join("k")).expect("mkdir");
    std::fs::write(fx.extra.join("k").join("e.txt"), "x").expect("write");
    let ex = fx.r(&fx.extra.to_string_lossy());
    assert_eq!(
        list_files(s, &ex, "*", true, 10).expect("extra"),
        [fx.extra
            .join("k")
            .join("e.txt")
            .to_string_lossy()
            .into_owned()]
    );
    assert_eq!(
        list_dirs(s, &ex, 10).expect("extra dirs"),
        [fx.extra.join("k").to_string_lossy().into_owned()]
    );
}

#[test]
fn move_and_copy_rules() {
    let fx = Fx::new("movecopy");
    let s = &fx.scope;
    fx.put("src.txt", "SRC");
    fx.put("dst.txt", "DST");
    std::fs::create_dir(fx.ws.join("d")).expect("mkdir");
    // COPY
    assert_err(
        copy_file(s, &fx.r("src.txt"), &fx.r("dst.txt"), false),
        "FileExistsError",
        "E_FILE_EXISTS",
        "copy",
    );
    assert_eq!(fx.get("dst.txt"), "DST");
    copy_file(s, &fx.r("src.txt"), &fx.r("dst.txt"), true).expect("copy overwrite");
    assert_eq!(
        (fx.get("dst.txt"), fx.get("src.txt")),
        ("SRC".into(), "SRC".into())
    );
    copy_file(s, &fx.r("src.txt"), &fx.r("d/copy.txt"), false).expect("copy new");
    assert_eq!(fx.get("d/copy.txt"), "SRC");
    let blob: Vec<u8> = (0..700_000u32).map(|i| (i * 31 % 251) as u8).collect();
    std::fs::write(fx.ws.join("blob.bin"), &blob).expect("blob");
    copy_file(s, &fx.r("blob.bin"), &fx.r("blob2.bin"), false).expect("copy binary");
    assert_eq!(std::fs::read(fx.ws.join("blob2.bin")).expect("blob2"), blob);
    assert_err(
        copy_file(s, &fx.r("nope.txt"), &fx.r("x.txt"), true),
        "FileNotFoundError",
        "E_FILE_NOT_FOUND",
        "src missing",
    );
    assert_err(
        copy_file(s, &fx.r("src.txt"), &fx.r("nodir/x.txt"), true),
        "FileNotFoundError",
        "E_FILE_NOT_FOUND",
        "dst parent missing",
    );
    assert_err(
        copy_file(s, &fx.r("d"), &fx.r("x.txt"), true),
        "FileError",
        "E_IO",
        "src is a directory",
    );
    assert_err(
        copy_file(s, &fx.r("src.txt"), &fx.r("d"), true),
        "FileError",
        "E_IO",
        "dst is a directory",
    );
    assert_err(
        copy_file(s, &fx.r("src.txt"), &fx.r("d"), false),
        "FileExistsError",
        "E_FILE_EXISTS",
        "dst dir, no overwrite",
    );
    // Into the approved extra path and back.
    let ex = fx.extra.join("from-ws.txt").to_string_lossy().into_owned();
    copy_file(s, &fx.r("src.txt"), &fx.r(&ex), false).expect("copy to extra");
    assert_eq!(
        std::fs::read_to_string(fx.extra.join("from-ws.txt")).expect("extra"),
        "SRC"
    );
    // MOVE
    fx.put("m1.txt", "M1");
    assert_err(
        move_file(s, &fx.r("m1.txt"), &fx.r("dst.txt"), false),
        "FileExistsError",
        "E_FILE_EXISTS",
        "move",
    );
    assert_eq!(
        (fx.get("m1.txt"), fx.get("dst.txt")),
        ("M1".into(), "SRC".into())
    );
    move_file(s, &fx.r("m1.txt"), &fx.r("dst.txt"), true).expect("move overwrite");
    assert_eq!(fx.get("dst.txt"), "M1");
    assert!(!fx.ws.join("m1.txt").exists());
    move_file(s, &fx.r("dst.txt"), &fx.r("d/moved.txt"), false).expect("move new");
    assert_eq!(fx.get("d/moved.txt"), "M1");
    assert!(!fx.ws.join("dst.txt").exists());
    assert_err(
        move_file(s, &fx.r("nope.txt"), &fx.r("x.txt"), true),
        "FileNotFoundError",
        "E_FILE_NOT_FOUND",
        "src missing",
    );
    assert_err(
        move_file(s, &fx.r("src.txt"), &fx.r("nodir/x.txt"), true),
        "FileNotFoundError",
        "E_FILE_NOT_FOUND",
        "dst parent missing",
    );
    assert_err(
        move_file(s, &fx.r("d"), &fx.r("d2"), true),
        "FileError",
        "E_IO",
        "src is a directory",
    );
    assert_err(
        move_file(s, &fx.r("src.txt"), &fx.r("d"), true),
        "FileError",
        "E_IO",
        "dst is a directory",
    );
    assert_eq!(fx.get("src.txt"), "SRC");
    assert!(fx.ws.join("d").is_dir() && !fx.ws.join("d2").exists());
    assert!(!fx.ws.join("x.txt").exists());
    assert!(
        fx.leftovers().is_empty(),
        "temp files left: {:?}",
        fx.leftovers()
    );
}

#[test]
fn cross_volume_move_opt_in() {
    // Needs a directory on a second volume: set CARAT_WINFS_TEST_SECOND_VOLUME_DIR
    // to an existing, canonical, disposable directory there.
    let Ok(dir) = std::env::var("CARAT_WINFS_TEST_SECOND_VOLUME_DIR") else {
        println!("NOTE: SKIPPED cross-volume move: CARAT_WINFS_TEST_SECOND_VOLUME_DIR is not set");
        return;
    };
    let fx = Fx::new("xvol");
    let other = carat_winfs::canonical_dir(std::path::Path::new(&dir)).expect("second volume dir");
    let mut scope = fx.scope.clone();
    scope.extra.push(carat_winfs::ExtraPath {
        path: other.clone(),
        read: true,
        write: true,
        delete: true,
    });
    fx.put("x.txt", "CROSS");
    let name = format!("carat-xvol-{}.txt", std::process::id());
    let dst = scope
        .resolve(&other.join(&name).to_string_lossy())
        .expect("resolve");
    move_file(&scope, &fx.r("x.txt"), &dst, false).expect("cross-volume move");
    assert_eq!(
        std::fs::read_to_string(other.join(&name)).expect("moved"),
        "CROSS"
    );
    assert!(!fx.ws.join("x.txt").exists());
    fx.put("y.txt", "SECOND");
    assert_err(
        move_file(&scope, &fx.r("y.txt"), &dst, false),
        "FileExistsError",
        "E_FILE_EXISTS",
        "xvol exists",
    );
    let r = move_file(&scope, &fx.r("y.txt"), &dst, true);
    println!("cross-volume move with overwrite=true: {r:?}");
    delete_file(&scope, &dst, true).expect("cleanup");
    println!("cross-volume move RAN against {}", other.display());
}

#[test]
fn directories_create_and_permanent_delete() {
    let fx = Fx::new("dirs");
    let s = &fx.scope;
    create_dir(s, &fx.r("a/b/c"), true).expect("create with parents");
    assert!(fx.ws.join("a").join("b").join("c").is_dir());
    create_dir(s, &fx.r("a/b/c"), true).expect("exist_ok");
    assert_err(
        create_dir(s, &fx.r("a/b/c"), false),
        "FileExistsError",
        "E_FILE_EXISTS",
        "exist_ok=false",
    );
    create_dir(s, &fx.r("a/b/new"), false).expect("exist_ok=false on new");
    create_dir(s, &fx.r("."), true).expect("root exist_ok");
    assert_err(
        create_dir(s, &fx.r("."), false),
        "FileExistsError",
        "E_FILE_EXISTS",
        "root exist_ok=false",
    );
    fx.put("a/file.txt", "f");
    assert_err(
        create_dir(s, &fx.r("a/file.txt"), true),
        "FileExistsError",
        "E_FILE_EXISTS",
        "file at path",
    );
    assert_err(
        create_dir(s, &fx.r("a/file.txt/below"), true),
        "FileExistsError",
        "E_FILE_EXISTS",
        "file on the way",
    );
    create_dir(
        s,
        &fx.r(&fx.extra.join("x").join("y").to_string_lossy()),
        true,
    )
    .expect("extra");
    assert!(fx.extra.join("x").join("y").is_dir());

    // Permanent file delete.
    assert_err(
        delete_file(s, &fx.r("a"), true),
        "FileError",
        "E_IO",
        "delete_file on a directory",
    );
    assert_err(
        delete_file(s, &fx.r("nope.txt"), true),
        "FileNotFoundError",
        "E_FILE_NOT_FOUND",
        "missing",
    );
    delete_file(s, &fx.r("a/file.txt"), true).expect("permanent delete");
    assert!(!fx.ws.join("a").join("file.txt").exists());

    // Directory delete rules.
    fx.put("a/b/c/deep.txt", "deep");
    assert_err(
        delete_dir(s, &fx.r("a"), false, true),
        "FileError",
        "E_DIR_NOT_EMPTY",
        "non-empty permanent",
    );
    assert_err(
        delete_dir(s, &fx.r("a"), false, false),
        "FileError",
        "E_DIR_NOT_EMPTY",
        "non-empty recycle",
    );
    assert_err(
        delete_dir(s, &fx.r("a/b/c/deep.txt"), true, true),
        "FileNotFoundError",
        "E_FILE_NOT_FOUND",
        "file",
    );
    assert_err(
        delete_dir(s, &fx.r("nope"), true, true),
        "FileNotFoundError",
        "E_FILE_NOT_FOUND",
        "missing",
    );
    delete_dir(s, &fx.r("a/b/new"), false, true).expect("empty dir, permanent");
    assert!(!fx.ws.join("a").join("b").join("new").exists());
    assert!(
        fx.ws
            .join("a")
            .join("b")
            .join("c")
            .join("deep.txt")
            .exists()
    );

    // Roots are never deletable.
    for (rec, perm) in [(true, true), (true, false), (false, true), (false, false)] {
        assert_forbidden(delete_dir(s, &fx.r("."), rec, perm), "workspace root");
        assert_forbidden(
            delete_dir(s, &fx.r(&fx.extra.to_string_lossy()), rec, perm),
            "extra root",
        );
    }
    assert!(fx.ws.is_dir() && fx.extra.is_dir());

    // Recursive permanent delete removes links as links and never follows them.
    std::fs::write(fx.outside.join("keep.txt"), "KEEP").expect("outside file");
    std::fs::create_dir(fx.outside.join("keepdir")).expect("outside dir");
    std::fs::write(fx.outside.join("keepdir").join("inner.txt"), "INNER").expect("outside inner");
    junction(&fx.ws.join("a").join("b").join("jout"), &fx.outside);
    let mut note = "junction";
    if std::os::windows::fs::symlink_file(
        fx.outside.join("keep.txt"),
        fx.ws.join("a").join("flink.txt"),
    )
    .is_ok()
    {
        std::os::windows::fs::symlink_dir(&fx.outside, fx.ws.join("a").join("dlink"))
            .expect("dir symlink");
        note = "junction + file symlink + dir symlink";
    }
    fx.put("a/ro.txt", "read-only");
    let mut perms = std::fs::metadata(fx.ws.join("a").join("ro.txt"))
        .expect("meta")
        .permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(fx.ws.join("a").join("ro.txt"), perms).expect("readonly");
    std::fs::hard_link(
        fx.outside.join("keep.txt"),
        fx.ws.join("a").join("hard.txt"),
    )
    .expect("hard link");
    delete_dir(s, &fx.r("a"), true, true).expect("recursive permanent delete");
    assert!(!fx.ws.join("a").exists());
    assert_eq!(
        std::fs::read_to_string(fx.outside.join("keep.txt")).expect("keep"),
        "KEEP"
    );
    assert_eq!(
        std::fs::read_to_string(fx.outside.join("keepdir").join("inner.txt")).expect("inner"),
        "INNER"
    );
    assert_eq!(
        std::fs::read_to_string(fx.outside.join("secret.txt")).expect("secret"),
        "SECRET"
    );
    println!("recursive permanent delete RAN with links inside: {note}");
}
