//! `carat-dist`: puts a Carat distribution together. A development tool; it is not part
//! of a distribution (tools\dist-allowlist.json forbids it) and no Carat executable
//! starts it. It starts no executable itself and reads no Runtime state.
//!
//! ```text
//! carat-dist runtime-zip  --runtime <carat.exe> --version <version> --out <zip>
//!     The Runtime distribution `carat runtime update` accepts: carat-runtime.toml,
//!     carat.exe and carat-package.json (the declared content hash). Unsigned; a
//!     signature is added by whoever holds the signing key, not here.
//!     Prints the content hash.
//! carat-dist install-tree --bootstrap <carat-bootstrap.exe> --runtime-zip <zip> --out <dir>
//!     The files of a first installation in the new or empty directory <dir>:
//!     carat.exe (the bootstrap), runtime\selection.json and slot runtime\a.
//!     Prints the version and the content hash.
//! ```
//!
//! The version is given by the caller and must be the one the Runtime executable
//! reports; nothing here starts the executable to ask it. An update to a distribution
//! with a wrong version fails its start-up probe.

use std::path::Path;
use std::process::ExitCode;

use carat_pkg::{PACKAGE_INFO_FILE, PackageFile, RUNTIME_MANIFEST_FILE, Source};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.split_first() {
        Some((cmd, rest)) if cmd == "runtime-zip" => runtime_zip(rest),
        Some((cmd, rest)) if cmd == "install-tree" => install_tree(rest),
        _ => Err("usage: carat-dist runtime-zip --runtime <carat.exe> --version <version> --out <zip> | install-tree --bootstrap <exe> --runtime-zip <zip> --out <dir>".to_string()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("carat-dist: {e}");
            ExitCode::from(2)
        }
    }
}

/// The values of `--name value` options; every one of `names` is required and nothing
/// else is accepted.
fn options(args: &[String], names: &[&str]) -> Result<Vec<String>, String> {
    if args.len() != names.len() * 2 {
        return Err(format!("expected exactly the options {names:?}"));
    }
    names
        .iter()
        .map(|name| args.chunks(2).find(|pair| pair[0] == *name).map(|pair| pair[1].clone()).ok_or_else(|| format!("missing {name}")))
        .collect()
}

fn runtime_zip(args: &[String]) -> Result<(), String> {
    let o = options(args, &["--runtime", "--version", "--out"])?;
    let (runtime, version, out) = (&o[0], &o[1], Path::new(&o[2]));
    if version.is_empty() || !version.chars().all(|c| c.is_ascii_alphanumeric() || ".+-".contains(c)) {
        return Err("the version may hold only letters, digits and . + -".to_string());
    }
    if out.exists() {
        return Err(format!("{} exists already", out.display()));
    }
    let formats = carat_cli::dist::READS_STATE_FORMATS.iter().map(u64::to_string).collect::<Vec<_>>().join(", ");
    let manifest = format!(
        "format = 1\nkind = \"runtime\"\nplatform = \"windows-x64\"\nversion = \"{version}\"\nstate_format = {}\nreads_state_formats = [{formats}]\n",
        carat_cli::dist::STATE_FORMAT
    );
    let exe = std::fs::read(runtime).map_err(|e| format!("{runtime}: {e}"))?;
    let files = vec![PackageFile { path: RUNTIME_MANIFEST_FILE.to_string(), data: manifest.into_bytes() }, PackageFile { path: "carat.exe".to_string(), data: exe }];
    let hash = carat_pkg::assemble(files.clone(), Source::Directory).map_err(|e| e.to_string())?.content_sha256;
    let mut info = serde_json::to_vec_pretty(&serde_json::json!({"format": 1, "package_sha256": hash, "signature": null})).expect("serializable");
    info.push(b'\n');
    let mut entries = files;
    entries.push(PackageFile { path: PACKAGE_INFO_FILE.to_string(), data: info });
    std::fs::write(out, zip(&entries)?).map_err(|e| format!("{}: {e}", out.display()))?;
    // What was written, read back the way an update reads it.
    let read = carat_pkg::verify_zip_file(out, &carat_pkg::Limits::default()).map_err(|e| format!("the archive that was written does not verify: {e}"))?;
    if read.content_sha256 != hash || read.kind != carat_pkg::Kind::Runtime {
        return Err("the archive that was written is not the distribution that was meant".to_string());
    }
    println!("{hash}");
    Ok(())
}

fn install_tree(args: &[String]) -> Result<(), String> {
    let o = options(args, &["--bootstrap", "--runtime-zip", "--out"])?;
    let (version, hash) = carat_cli::dist::first_installation(Path::new(&o[2]), Path::new(&o[0]), Path::new(&o[1]))?;
    println!("{version} {hash}");
    Ok(())
}

/// A ZIP archive with the entries stored as they are (no compression).
fn zip(entries: &[PackageFile]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for e in entries {
        let size = u32::try_from(e.data.len()).map_err(|_| format!("{} is too large", e.path))?;
        let offset = u32::try_from(out.len()).map_err(|_| "the archive is too large".to_string())?;
        let crc = carat_pkg::crc32(&e.data);
        let name = e.path.as_bytes();
        let header = |sig: u32, central: bool| {
            let mut h = Vec::new();
            h.extend(sig.to_le_bytes());
            if central {
                h.extend(20u16.to_le_bytes()); // version made by
            }
            h.extend(20u16.to_le_bytes()); // version needed
            h.extend([0u8; 2]); // flags
            h.extend([0u8; 2]); // method: stored
            h.extend([0u8, 0, 0x21, 0]); // time 00:00, date 1980-01-01
            h.extend(crc.to_le_bytes());
            h.extend(size.to_le_bytes());
            h.extend(size.to_le_bytes());
            h.extend((name.len() as u16).to_le_bytes());
            h.extend([0u8; 2]); // extra length
            h
        };
        out.extend(header(0x0403_4b50, false));
        out.extend(name);
        out.extend(&e.data);
        central.extend(header(0x0201_4b50, true));
        central.extend([0u8; 2]); // comment length
        central.extend([0u8; 2]); // disk number
        central.extend([0u8; 2]); // internal attributes
        central.extend([0u8; 4]); // external attributes
        central.extend(offset.to_le_bytes());
        central.extend(name);
    }
    let start = u32::try_from(out.len()).map_err(|_| "the archive is too large".to_string())?;
    let count = entries.len() as u16;
    out.extend(&central);
    out.extend(0x0605_4b50u32.to_le_bytes());
    out.extend([0u8; 4]); // disk numbers
    out.extend(count.to_le_bytes());
    out.extend(count.to_le_bytes());
    out.extend((central.len() as u32).to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend([0u8; 2]); // comment length
    Ok(out)
}
