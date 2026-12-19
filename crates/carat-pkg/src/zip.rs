//! Minimal, strict ZIP reader: single volume, no ZIP64, no encryption, methods
//! stored (0) and deflate (8). Everything is validated from the central directory
//! and the local headers before any data is decompressed, and nothing is written.

use crate::name::{check_collisions, check_entry_name};
use crate::{Limits, PackageFile, PkgError, PkgResult};

const EOCD_SIG: u32 = 0x0605_4b50;
const CENTRAL_SIG: u32 = 0x0201_4b50;
const LOCAL_SIG: u32 = 0x0403_4b50;
const ZIP64_LOCATOR_SIG: u32 = 0x0706_4b50;

fn format(message: impl Into<String>) -> PkgError {
    PkgError::new("E_PKG_FORMAT", message)
}

fn u16_at(b: &[u8], at: usize) -> PkgResult<u16> {
    b.get(at..at + 2).map(|s| u16::from_le_bytes([s[0], s[1]])).ok_or_else(|| format("truncated archive"))
}

fn u32_at(b: &[u8], at: usize) -> PkgResult<u32> {
    b.get(at..at + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]])).ok_or_else(|| format("truncated archive"))
}

/// CRC-32 (IEEE 802.3), as stored in ZIP headers.
pub fn crc32(data: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0u32; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut k = 0;
            while k < 8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
                k += 1;
            }
            table[i] = c;
            i += 1;
        }
        table
    };
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = TABLE[((crc ^ u32::from(b)) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

struct Entry {
    name: String,
    is_dir: bool,
    method: u16,
    crc: u32,
    compressed: u64,
    uncompressed: u64,
    local_offset: usize,
    data_start: usize,
}

/// Verify the archive and return its regular files, sorted by path.
pub fn read_zip(bytes: &[u8], limits: &Limits) -> PkgResult<Vec<PackageFile>> {
    if bytes.len() as u64 > limits.max_archive_bytes {
        return Err(PkgError::new("E_PKG_SIZE", format!("the archive is {} bytes; the limit is {}", bytes.len(), limits.max_archive_bytes)));
    }
    if bytes.len() < 22 {
        return Err(format("not a ZIP archive"));
    }
    // End-of-central-directory record: the last one whose comment ends exactly at the
    // end of the file. Trailing data after the archive is refused.
    let lowest = bytes.len().saturating_sub(22 + 0xFFFF);
    let mut eocd = None;
    let mut at = bytes.len() - 22;
    loop {
        if u32_at(bytes, at)? == EOCD_SIG && at + 22 + usize::from(u16_at(bytes, at + 20)?) == bytes.len() {
            eocd = Some(at);
            break;
        }
        if at == lowest {
            break;
        }
        at -= 1;
    }
    let eocd = eocd.ok_or_else(|| format("no end-of-central-directory record at the end of the file"))?;
    let (disk, cd_disk) = (u16_at(bytes, eocd + 4)?, u16_at(bytes, eocd + 6)?);
    let (entries_here, entries_total) = (u16_at(bytes, eocd + 8)?, u16_at(bytes, eocd + 10)?);
    let (cd_size, cd_offset) = (u32_at(bytes, eocd + 12)?, u32_at(bytes, eocd + 16)?);
    if disk != 0 || cd_disk != 0 || entries_here != entries_total {
        return Err(format("multi-volume archives are not supported"));
    }
    if entries_total == 0xFFFF || cd_size == 0xFFFF_FFFF || cd_offset == 0xFFFF_FFFF || (eocd >= 20 && u32_at(bytes, eocd - 20)? == ZIP64_LOCATOR_SIG) {
        return Err(format("ZIP64 archives are not supported"));
    }
    let (cd_size, cd_offset, count) = (cd_size as usize, cd_offset as usize, usize::from(entries_total));
    if cd_offset.checked_add(cd_size) != Some(eocd) {
        return Err(format("the central directory does not end where the end record starts (prepended or inserted data)"));
    }
    if count > limits.max_entries {
        return Err(PkgError::new("E_PKG_SIZE", format!("{count} entries; the limit is {}", limits.max_entries)));
    }

    // Pass 1: every central header and its local header. No data is touched.
    let mut entries: Vec<Entry> = Vec::with_capacity(count);
    let mut names: Vec<(String, bool)> = Vec::with_capacity(count);
    let mut pos = cd_offset;
    let (mut total_uncompressed, mut total_compressed) = (0u64, 0u64);
    for index in 0..count {
        if pos + 46 > eocd || u32_at(bytes, pos)? != CENTRAL_SIG {
            return Err(format(format!("central directory entry {index} is malformed")));
        }
        let made_by_host = u16_at(bytes, pos + 4)? >> 8;
        let flags = u16_at(bytes, pos + 8)?;
        let method = u16_at(bytes, pos + 10)?;
        let crc = u32_at(bytes, pos + 16)?;
        let compressed = u32_at(bytes, pos + 20)?;
        let uncompressed = u32_at(bytes, pos + 24)?;
        let name_len = usize::from(u16_at(bytes, pos + 28)?);
        let extra_len = usize::from(u16_at(bytes, pos + 30)?);
        let comment_len = usize::from(u16_at(bytes, pos + 32)?);
        let disk_start = u16_at(bytes, pos + 34)?;
        let external = u32_at(bytes, pos + 38)?;
        let local_offset = u32_at(bytes, pos + 42)?;
        let next = pos + 46 + name_len + extra_len + comment_len;
        if next > eocd {
            return Err(format(format!("central directory entry {index} runs past the directory")));
        }
        let raw_name = &bytes[pos + 46..pos + 46 + name_len];
        pos = next;

        if compressed == 0xFFFF_FFFF || uncompressed == 0xFFFF_FFFF || local_offset == 0xFFFF_FFFF || disk_start != 0 {
            return Err(format("ZIP64 or multi-volume entry"));
        }
        if flags & 0x0001 != 0 || flags & 0x0040 != 0 || flags & 0x2000 != 0 {
            return Err(PkgError::new("E_PKG_ENCRYPTED", "encrypted entries are not supported"));
        }
        let name = std::str::from_utf8(raw_name).map_err(|_| PkgError::new("E_PKG_NAME", format!("entry {index}: the name is not valid UTF-8")))?;
        if flags & 0x0800 == 0 && !name.is_ascii() {
            return Err(PkgError::new("E_PKG_NAME", format!("entry {name:?}: a non-ASCII name without the UTF-8 flag has no defined encoding")));
        }
        // Links and other special files, as recorded by Unix and by Windows tools.
        let unix_type = (external >> 16) & 0o170000;
        if !matches!(unix_type, 0 | 0o100000 | 0o040000) {
            let what = if unix_type == 0o120000 { "a symbolic link" } else { "a special file (device, pipe or socket)" };
            return Err(PkgError::new("E_PKG_LINK", format!("entry {name:?} is {what}")));
        }
        if external & 0x400 != 0 && made_by_host != 3 {
            return Err(PkgError::new("E_PKG_LINK", format!("entry {name:?} is a reparse point")));
        }
        let is_dir = name.ends_with('/');
        let clean = if is_dir { &name[..name.len() - 1] } else { name };
        check_entry_name(clean, limits)?;
        if unix_type == 0o040000 && !is_dir {
            return Err(format(format!("entry {name:?} is marked as a directory but is named like a file")));
        }
        if is_dir && (uncompressed != 0 || compressed > 2) {
            return Err(format(format!("directory entry {name:?} carries data")));
        }
        if method != 0 && method != 8 {
            return Err(PkgError::new("E_PKG_METHOD", format!("entry {name:?} uses unsupported compression method {method}")));
        }
        if method == 0 && compressed != uncompressed {
            return Err(format(format!("stored entry {name:?} has different compressed and uncompressed sizes")));
        }
        let (compressed, uncompressed) = (u64::from(compressed), u64::from(uncompressed));
        if uncompressed > limits.max_file_bytes {
            return Err(PkgError::new("E_PKG_SIZE", format!("entry {name:?} is {uncompressed} bytes uncompressed; the per-file limit is {}", limits.max_file_bytes)));
        }
        total_uncompressed += uncompressed;
        total_compressed += compressed;
        if total_uncompressed > limits.max_total_bytes {
            return Err(PkgError::new("E_PKG_SIZE", format!("the archive expands to more than {} bytes", limits.max_total_bytes)));
        }
        if uncompressed > limits.ratio_floor_bytes && uncompressed > compressed.saturating_mul(limits.max_ratio_entry) {
            return Err(PkgError::new("E_PKG_RATIO", format!("entry {name:?} expands {uncompressed} bytes from {compressed}: compression ratio above {}", limits.max_ratio_entry)));
        }

        // Local header: must exist before the central directory and carry the same name.
        let local = local_offset as usize;
        if local + 30 > cd_offset || u32_at(bytes, local)? != LOCAL_SIG {
            return Err(format(format!("entry {name:?} has no valid local header")));
        }
        let local_flags = u16_at(bytes, local + 6)?;
        let local_method = u16_at(bytes, local + 8)?;
        let local_name_len = usize::from(u16_at(bytes, local + 26)?);
        let local_extra_len = usize::from(u16_at(bytes, local + 28)?);
        let data_start = local + 30 + local_name_len + local_extra_len;
        if data_start > cd_offset || bytes[local + 30..local + 30 + local_name_len] != *raw_name {
            return Err(format(format!("entry {name:?}: the local header names a different file than the central directory")));
        }
        if local_method != method || (local_flags & 0x0001) != 0 {
            return Err(format(format!("entry {name:?}: local and central headers disagree")));
        }
        if data_start as u64 + compressed > cd_offset as u64 {
            return Err(format(format!("entry {name:?}: data runs into the central directory")));
        }
        names.push((clean.to_string(), is_dir));
        entries.push(Entry { name: clean.to_string(), is_dir, method, crc, compressed, uncompressed, local_offset: local, data_start });
    }
    if pos != eocd {
        return Err(format("the central directory has unused bytes"));
    }
    if total_uncompressed > limits.ratio_floor_bytes && total_uncompressed > total_compressed.saturating_mul(limits.max_ratio_total) {
        return Err(PkgError::new("E_PKG_RATIO", format!("the archive expands {total_uncompressed} bytes from {total_compressed}: compression ratio above {}", limits.max_ratio_total)));
    }
    check_collisions(&names)?;
    // No two entries may share bytes (overlapping-entry bombs reuse one compressed block).
    let mut ranges: Vec<(usize, usize, &str)> = entries.iter().map(|e| (e.local_offset, e.data_start + e.compressed as usize, e.name.as_str())).collect();
    ranges.sort();
    for pair in ranges.windows(2) {
        if pair[1].0 < pair[0].1 {
            return Err(PkgError::new("E_PKG_OVERLAP", format!("entries {:?} and {:?} overlap in the archive", pair[0].2, pair[1].2)));
        }
    }

    // Pass 2: decompress, bounded by the declared size, and check the CRC.
    let mut files = Vec::new();
    for e in entries.iter().filter(|e| !e.is_dir) {
        let raw = &bytes[e.data_start..e.data_start + e.compressed as usize];
        let data = if e.method == 0 {
            raw.to_vec()
        } else {
            miniz_oxide::inflate::decompress_to_vec_with_limit(raw, e.uncompressed as usize).map_err(|err| match err.status {
                miniz_oxide::inflate::TINFLStatus::HasMoreOutput => PkgError::new("E_PKG_SIZE", format!("entry {:?} expands beyond its declared size of {} bytes", e.name, e.uncompressed)),
                _ => format(format!("entry {:?}: damaged compressed data", e.name)),
            })?
        };
        if data.len() as u64 != e.uncompressed {
            return Err(PkgError::new("E_PKG_SIZE", format!("entry {:?} is {} bytes, not the declared {}", e.name, data.len(), e.uncompressed)));
        }
        if crc32(&data) != e.crc {
            return Err(PkgError::new("E_PKG_CRC", format!("entry {:?}: CRC mismatch", e.name)));
        }
        files.push(PackageFile { path: e.name.clone(), data });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}
