use super::*;

/// Test-only ZIP writer (stored entries) with full control over what is written.
pub(crate) struct RawEntry {
    pub name: Vec<u8>,
    pub local_name: Option<Vec<u8>>,
    pub data: Vec<u8>,
    pub deflate: bool,
    pub external: u32,
    pub host: u8,
    pub declared_size: Option<u32>,
    pub flags: u16,
}

pub(crate) fn entry(name: &str, data: &[u8]) -> RawEntry {
    RawEntry { name: name.as_bytes().to_vec(), local_name: None, data: data.to_vec(), deflate: false, external: 0, host: 0, declared_size: None, flags: if name.is_ascii() { 0 } else { 0x0800 } }
}

pub(crate) fn build_zip(entries: &[RawEntry]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for e in entries {
        let body = if e.deflate { miniz_oxide::deflate::compress_to_vec(&e.data, 9) } else { e.data.clone() };
        let method: u16 = if e.deflate { 8 } else { 0 };
        let usize_ = e.declared_size.unwrap_or(e.data.len() as u32);
        let crc = crc32(&e.data);
        let offset = out.len() as u32;
        let local_name = e.local_name.clone().unwrap_or_else(|| e.name.clone());
        out.extend(0x0403_4b50u32.to_le_bytes());
        out.extend(20u16.to_le_bytes());
        out.extend(e.flags.to_le_bytes());
        out.extend(method.to_le_bytes());
        out.extend([0u8; 4]);
        out.extend(crc.to_le_bytes());
        out.extend((body.len() as u32).to_le_bytes());
        out.extend(usize_.to_le_bytes());
        out.extend((local_name.len() as u16).to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend(&local_name);
        out.extend(&body);
        central.extend(0x0201_4b50u32.to_le_bytes());
        central.extend([20u8, e.host]);
        central.extend(20u16.to_le_bytes());
        central.extend(e.flags.to_le_bytes());
        central.extend(method.to_le_bytes());
        central.extend([0u8; 4]);
        central.extend(crc.to_le_bytes());
        central.extend((body.len() as u32).to_le_bytes());
        central.extend(usize_.to_le_bytes());
        central.extend((e.name.len() as u16).to_le_bytes());
        central.extend([0u8; 8]);
        central.extend(e.external.to_le_bytes());
        central.extend(offset.to_le_bytes());
        central.extend(&e.name);
    }
    let cd_offset = out.len() as u32;
    out.extend(&central);
    out.extend(0x0605_4b50u32.to_le_bytes());
    out.extend([0u8; 4]);
    out.extend((entries.len() as u16).to_le_bytes());
    out.extend((entries.len() as u16).to_le_bytes());
    out.extend((central.len() as u32).to_le_bytes());
    out.extend(cd_offset.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

const SKILL_TOML: &str = "id = \"t.s\"\nversion = \"0.1.0\"\nkind = \"carat\"\n";

fn info_for(files: &[PackageFile]) -> Vec<u8> {
    let manifest = parse_toml(&files.iter().find(|f| f.path == SKILL_MANIFEST_FILE).unwrap().data, "skill.toml").unwrap();
    format!("{{\"format\":1,\"package_sha256\":\"{}\",\"signature\":null}}", content_sha256(files, &manifest)).into_bytes()
}

fn good_files() -> Vec<PackageFile> {
    vec![PackageFile { path: "skill.toml".into(), data: SKILL_TOML.into() }, PackageFile { path: "src/skill.carat".into(), data: b"def run(p: dict) -> dict:\n    return {}\n".to_vec() }]
}

fn good_zip_with(extra: Vec<RawEntry>) -> Vec<u8> {
    let files = good_files();
    let mut entries: Vec<RawEntry> = files.iter().map(|f| entry(&f.path, &f.data)).collect();
    entries.push(entry(PACKAGE_INFO_FILE, &info_for(&files)));
    entries.extend(extra);
    build_zip(&entries)
}

fn code(bytes: &[u8]) -> &'static str {
    verify_zip_bytes(bytes, &Limits::default()).map(|_| "OK").unwrap_or_else(|e| e.code)
}

#[test]
fn well_formed_zip_is_accepted_and_hash_matches_the_directory_form() {
    let zip = good_zip_with(Vec::new());
    let pkg = verify_zip_bytes(&zip, &Limits::default()).unwrap();
    assert_eq!(pkg.kind, Kind::Skill);
    assert_eq!(pkg.files.len(), 3);
    assert!(pkg.hash_declared);
    let dir = assemble(good_files(), Source::Directory).unwrap();
    assert_eq!(dir.content_sha256, pkg.content_sha256);
    // Deflated entries give the same content hash.
    let mut entries: Vec<RawEntry> = good_files().iter().map(|f| RawEntry { deflate: true, ..entry(&f.path, &f.data) }).collect();
    entries.push(entry(PACKAGE_INFO_FILE, &info_for(&good_files())));
    assert_eq!(verify_zip_bytes(&build_zip(&entries), &Limits::default()).unwrap().content_sha256, pkg.content_sha256);
}

#[test]
fn hostile_names_are_refused() {
    for (name, expected) in [
        ("../evil.txt", "E_PKG_PATH"),
        ("a/../../evil.txt", "E_PKG_PATH"),
        ("/abs.txt", "E_PKG_PATH"),
        ("C:/abs.txt", "E_PKG_PATH"),
        ("a\\b.txt", "E_PKG_PATH"),
        ("a//b.txt", "E_PKG_PATH"),
        ("./a.txt", "E_PKG_PATH"),
        ("file.txt:stream", "E_PKG_ADS"),
        ("NUL", "E_PKG_RESERVED_NAME"),
        ("dir/con.txt", "E_PKG_RESERVED_NAME"),
        ("COM1.log", "E_PKG_RESERVED_NAME"),
        ("lpt\u{b9}", "E_PKG_RESERVED_NAME"),
        ("trailing.", "E_PKG_NAME"),
        ("trailing ", "E_PKG_NAME"),
        ("a?b", "E_PKG_NAME"),
        ("bell\u{7}", "E_PKG_NAME"),
        ("rtl\u{202e}txt.exe", "E_PKG_NAME"),
        ("PROGRA~1", "E_PKG_NAME"),
    ] {
        assert_eq!(code(&good_zip_with(vec![entry(name, b"x")])), expected, "{name:?}");
    }
    // Names that only look unusual are fine.
    for name in ["日本語.txt", "a b.txt", ".hidden", "console.txt", "com10.txt", "a.b.c"] {
        let mut files = good_files();
        files.push(PackageFile { path: name.into(), data: b"x".to_vec() });
        let mut entries: Vec<RawEntry> = files.iter().map(|f| entry(&f.path, &f.data)).collect();
        entries.push(entry(PACKAGE_INFO_FILE, &info_for(&files)));
        assert_eq!(code(&build_zip(&entries)), "OK", "{name:?}");
    }
}

#[test]
fn links_duplicates_and_case_collisions_are_refused() {
    let symlink = RawEntry { external: 0o120777 << 16, host: 3, ..entry("link", b"../../target") };
    assert_eq!(code(&good_zip_with(vec![symlink])), "E_PKG_LINK");
    let fifo = RawEntry { external: 0o010644 << 16, host: 3, ..entry("pipe", b"") };
    assert_eq!(code(&good_zip_with(vec![fifo])), "E_PKG_LINK");
    let reparse = RawEntry { external: 0x400, ..entry("junction", b"") };
    assert_eq!(code(&good_zip_with(vec![reparse])), "E_PKG_LINK");
    assert_eq!(code(&good_zip_with(vec![entry("Readme.txt", b"a"), entry("README.TXT", b"b")])), "E_PKG_CASE_COLLISION");
    assert_eq!(code(&good_zip_with(vec![entry("x.txt", b"a"), entry("x.txt", b"b")])), "E_PKG_DUPLICATE");
    assert_eq!(code(&good_zip_with(vec![entry("Lib/a.txt", b"a"), entry("lib/b.txt", b"b")])), "E_PKG_CASE_COLLISION");
    assert_eq!(code(&good_zip_with(vec![entry("x", b"a"), entry("x/y.txt", b"b")])), "E_PKG_DUPLICATE");
    assert_eq!(code(&good_zip_with(vec![entry("SKILL.TOML", b"id = 1")])), "E_PKG_CASE_COLLISION");
}

#[test]
fn size_and_ratio_limits_are_enforced_before_and_during_decompression() {
    let big = vec![0u8; 3 << 20];
    let bomb = RawEntry { deflate: true, ..entry("zeros.bin", &big) };
    assert_eq!(code(&good_zip_with(vec![bomb])), "E_PKG_RATIO");
    let limits = Limits { max_file_bytes: 1000, ..Limits::default() };
    let e = verify_zip_bytes(&good_zip_with(vec![entry("big.bin", &[7u8; 1001])]), &limits).unwrap_err();
    assert_eq!(e.code, "E_PKG_SIZE");
    let limits = Limits { max_total_bytes: 1500, ..Limits::default() };
    let e = verify_zip_bytes(&good_zip_with(vec![entry("a.bin", &[7u8; 800]), entry("b.bin", &[7u8; 800])]), &limits).unwrap_err();
    assert_eq!(e.code, "E_PKG_SIZE");
    let limits = Limits { max_entries: 3, ..Limits::default() };
    assert_eq!(verify_zip_bytes(&good_zip_with(vec![entry("a", b"")]), &limits).unwrap_err().code, "E_PKG_SIZE");
    // An entry that declares a small size but inflates to more is stopped at the declared size.
    let liar = RawEntry { deflate: true, declared_size: Some(10), ..entry("liar.bin", &[1u8; 5000]) };
    assert_eq!(code(&good_zip_with(vec![liar])), "E_PKG_SIZE");
    let short = RawEntry { deflate: true, declared_size: Some(6000), ..entry("short.bin", &[1u8; 5000]) };
    assert_eq!(code(&good_zip_with(vec![short])), "E_PKG_SIZE");
}

#[test]
fn structural_tricks_are_refused() {
    let smuggle = RawEntry { local_name: Some(b"harmless.txt".to_vec()), ..entry("payload.txt", b"x") };
    assert_eq!(code(&good_zip_with(vec![smuggle])), "E_PKG_FORMAT");
    let mut trailing = good_zip_with(Vec::new());
    trailing.extend(b"extra");
    assert_eq!(code(&trailing), "E_PKG_FORMAT");
    let mut prepended = b"MZ stub".to_vec();
    prepended.extend(good_zip_with(Vec::new()));
    assert_eq!(code(&prepended), "E_PKG_FORMAT");
    let encrypted = RawEntry { flags: 1, ..entry("secret", b"x") };
    assert_eq!(code(&good_zip_with(vec![encrypted])), "E_PKG_ENCRYPTED");
    let non_utf8 = RawEntry { name: vec![0x93, 0xfa, 0x96, 0x7b], ..entry("x", b"x") };
    assert_eq!(code(&good_zip_with(vec![non_utf8])), "E_PKG_NAME");
    assert_eq!(code(b"not a zip at all, but long enough to look"), "E_PKG_FORMAT");
    // CRC damage.
    let mut damaged = good_zip_with(vec![entry("data.bin", b"abcdefgh")]);
    let at = damaged.windows(8).position(|w| w == b"abcdefgh").unwrap();
    damaged[at] ^= 1;
    assert_eq!(code(&damaged), "E_PKG_CRC");
    // Two central entries pointing at the same local data.
    let mut overlap = build_zip(&[entry("skill.toml", SKILL_TOML.as_bytes()), entry("a.txt", b"x")]);
    let second = overlap.windows(4).rposition(|w| w == 0x0201_4b50u32.to_le_bytes()).unwrap();
    let first_offset = 0u32.to_le_bytes();
    overlap[second + 42..second + 46].copy_from_slice(&first_offset);
    assert_eq!(code(&overlap), "E_PKG_FORMAT", "the local header at that offset names another file");
}

#[test]
fn hash_must_be_declared_in_a_zip_and_must_match() {
    let files = good_files();
    let entries: Vec<RawEntry> = files.iter().map(|f| entry(&f.path, &f.data)).collect();
    assert_eq!(code(&build_zip(&entries)), "E_PKG_HASH_MISSING");
    // A changed file after the hash was declared.
    let mut entries: Vec<RawEntry> = files.iter().map(|f| entry(&f.path, &f.data)).collect();
    entries.push(entry(PACKAGE_INFO_FILE, &info_for(&files)));
    entries[1].data = b"def run(p: dict) -> dict:\n    return {\"x\": 1}\n".to_vec();
    assert_eq!(code(&build_zip(&entries)), "E_PKG_HASH_MISMATCH");
    // An added file is a mismatch too.
    assert_eq!(code(&good_zip_with(vec![entry("added.txt", b"x")])), "E_PKG_HASH_MISMATCH");
    // The hash may be declared inside skill.toml; the two manifest fields are not part of the hash.
    let base = assemble(good_files(), Source::Directory).unwrap();
    let with_hash = format!("{SKILL_TOML}package_sha256 = \"{}\"\n", base.content_sha256);
    let zip = build_zip(&[entry("skill.toml", with_hash.as_bytes()), entry("src/skill.carat", &good_files()[1].data)]);
    assert_eq!(verify_zip_bytes(&zip, &Limits::default()).unwrap().content_sha256, base.content_sha256);
    // A manifest change is a content change.
    let changed = format!("{}package_sha256 = \"{}\"\n", SKILL_TOML.replace("0.1.0", "0.2.0"), base.content_sha256);
    let zip = build_zip(&[entry("skill.toml", changed.as_bytes()), entry("src/skill.carat", &good_files()[1].data)]);
    assert_eq!(code(&zip), "E_PKG_HASH_MISMATCH");
    assert_eq!(code(&build_zip(&[entry("readme.txt", b"x")])), "E_PKG_MANIFEST");
}

#[test]
fn signature_policy() {
    use ed25519_dalek::Signer;
    let key = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
    let other = ed25519_dalek::SigningKey::from_bytes(&[9u8; 32]);
    let files = good_files();
    let base = assemble(files.clone(), Source::Directory).unwrap();
    let signed_with = |k: &ed25519_dalek::SigningKey, signer: &str, hash: &str| {
        let sig = hex(&k.sign(signed_message(hash).as_bytes()).to_bytes());
        let info = format!("{{\"format\":1,\"package_sha256\":\"{}\",\"signature\":{{\"algorithm\":\"ed25519\",\"signer\":\"{signer}\",\"value\":\"{sig}\"}}}}", base.content_sha256);
        let mut all = files.clone();
        all.push(PackageFile { path: PACKAGE_INFO_FILE.into(), data: info.into_bytes() });
        assemble(all, Source::Directory).unwrap()
    };
    let mut policy = SignaturePolicy::default();
    assert_eq!(check_signature(&base, &policy).unwrap(), SignatureStatus::Unsigned);
    policy.require_signature = true;
    assert_eq!(check_signature(&base, &policy).unwrap_err().code, "E_PKG_SIGNATURE_REQUIRED");
    let good = signed_with(&key, "Test Signer", &base.content_sha256);
    assert_eq!(check_signature(&good, &policy).unwrap_err().code, "E_PKG_SIGNER_UNTRUSTED");
    policy.trusted_signers.insert("Test Signer".into(), key.verifying_key().to_bytes());
    assert_eq!(check_signature(&good, &policy).unwrap(), SignatureStatus::Verified { signer: "Test Signer".into() });
    // Signed by another key under the trusted name, and a signature over another hash.
    assert_eq!(check_signature(&signed_with(&other, "Test Signer", &base.content_sha256), &policy).unwrap_err().code, "E_PKG_SIGNATURE_INVALID");
    assert_eq!(check_signature(&signed_with(&key, "Test Signer", &"0".repeat(64)), &policy).unwrap_err().code, "E_PKG_SIGNATURE_INVALID");
    // A present but unverifiable signature is refused even when none is required.
    policy.require_signature = false;
    assert_eq!(check_signature(&signed_with(&other, "Someone", &base.content_sha256), &policy).unwrap_err().code, "E_PKG_SIGNER_UNTRUSTED");
}

#[test]
fn directory_form_applies_the_same_rules() {
    let dir = std::env::temp_dir().join(format!("carat-pkg-test-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("skill.toml"), SKILL_TOML).unwrap();
    std::fs::write(dir.join("src").join("skill.carat"), &good_files()[1].data).unwrap();
    let pkg = verify_dir(&dir, &Limits::default()).unwrap();
    assert_eq!(pkg.content_sha256, assemble(good_files(), Source::Directory).unwrap().content_sha256);
    assert!(!pkg.hash_declared);
    std::fs::write(dir.join("a~1.txt"), b"x").unwrap();
    assert_eq!(verify_dir(&dir, &Limits::default()).unwrap_err().code, "E_PKG_NAME");
    std::fs::remove_file(dir.join("a~1.txt")).unwrap();
    let limits = Limits { max_file_bytes: 10, ..Limits::default() };
    assert_eq!(verify_dir(&dir, &limits).unwrap_err().code, "E_PKG_SIZE");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn canonical_json_sorts_keys() {
    let v: Json = serde_json::from_str(r#"{"b":1,"a":{"d":[1,{"z":null,"y":"é"}],"c":true}}"#).unwrap();
    assert_eq!(canonical_json(&v), r#"{"a":{"c":true,"d":[1,{"y":"é","z":null}]},"b":1}"#);
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
}
