//! Text encodings and newline conversion.

use carat_winbase::{ApiError, ApiResult};
use windows::Win32::Globalization::{
    MB_ERR_INVALID_CHARS, MultiByteToWideChar, WC_NO_BEST_FIT_CHARS, WideCharToMultiByte,
};
use windows::core::{BOOL, PCSTR};

use crate::{Encoding, ReadNewline, WriteNewline};

const CP932: u32 = 932;
const BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];

fn decode_err(what: &str) -> ApiError {
    ApiError::value("E_DECODE", format!("content is not valid {what}"))
}

fn encode_err(what: &str) -> ApiError {
    ApiError::value("E_ENCODE", format!("content cannot be encoded as {what}"))
}

/// Decodes bytes. `Utf8` keeps a BOM (as U+FEFF), `Utf8Sig` strips one.
pub fn decode(bytes: &[u8], enc: Encoding) -> ApiResult<String> {
    match enc {
        Encoding::Utf8 => String::from_utf8(bytes.to_vec()).map_err(|_| decode_err("utf-8")),
        Encoding::Utf8Sig => {
            let body = bytes.strip_prefix(&BOM).unwrap_or(bytes);
            String::from_utf8(body.to_vec()).map_err(|_| decode_err("utf-8"))
        }
        Encoding::Cp932 => {
            if bytes.is_empty() {
                return Ok(String::new());
            }
            if bytes.len() > i32::MAX as usize {
                return Err(decode_err("cp932 (input too large)"));
            }
            // SAFETY: slices carry their own lengths; no pointers outlive the call.
            let n = unsafe { MultiByteToWideChar(CP932, MB_ERR_INVALID_CHARS, bytes, None) };
            if n <= 0 {
                return Err(decode_err("cp932"));
            }
            let mut wide = vec![0u16; n as usize];
            // SAFETY: `wide` has exactly the size the sizing call reported.
            let m =
                unsafe { MultiByteToWideChar(CP932, MB_ERR_INVALID_CHARS, bytes, Some(&mut wide)) };
            if m != n {
                return Err(decode_err("cp932"));
            }
            String::from_utf16(&wide).map_err(|_| decode_err("cp932"))
        }
    }
}

/// Encodes text. `Utf8Sig` prepends a BOM; `Cp932` fails on any character
/// without an exact Windows-31J mapping (no best-fit, no default character).
pub fn encode(text: &str, enc: Encoding) -> ApiResult<Vec<u8>> {
    match enc {
        Encoding::Utf8 => Ok(text.as_bytes().to_vec()),
        Encoding::Utf8Sig => {
            let mut v = Vec::with_capacity(text.len() + 3);
            v.extend_from_slice(&BOM);
            v.extend_from_slice(text.as_bytes());
            Ok(v)
        }
        Encoding::Cp932 => {
            if text.is_empty() {
                return Ok(Vec::new());
            }
            let wide: Vec<u16> = text.encode_utf16().collect();
            if wide.len() > (i32::MAX / 2) as usize {
                return Err(encode_err("cp932 (input too large)"));
            }
            let mut used = BOOL(0);
            // SAFETY: sizing call; `used` outlives the call.
            let n = unsafe {
                WideCharToMultiByte(
                    CP932,
                    WC_NO_BEST_FIT_CHARS,
                    &wide,
                    None,
                    PCSTR::null(),
                    Some(&mut used),
                )
            };
            if n <= 0 || used.as_bool() {
                return Err(encode_err("cp932"));
            }
            let mut out = vec![0u8; n as usize];
            let mut used2 = BOOL(0);
            // SAFETY: `out` has exactly the size the sizing call reported.
            let m = unsafe {
                WideCharToMultiByte(
                    CP932,
                    WC_NO_BEST_FIT_CHARS,
                    &wide,
                    Some(&mut out),
                    PCSTR::null(),
                    Some(&mut used2),
                )
            };
            if m != n || used2.as_bool() {
                return Err(encode_err("cp932"));
            }
            Ok(out)
        }
    }
}

pub(crate) fn read_newlines(text: String, nl: ReadNewline) -> String {
    match nl {
        ReadNewline::Keep => text,
        ReadNewline::Normalize => {
            if !text.contains('\r') {
                return text;
            }
            let mut out = String::with_capacity(text.len());
            let mut it = text.chars().peekable();
            while let Some(c) = it.next() {
                if c == '\r' {
                    if it.peek() == Some(&'\n') {
                        it.next();
                    }
                    out.push('\n');
                } else {
                    out.push(c);
                }
            }
            out
        }
    }
}

pub(crate) fn write_newlines(text: &str, nl: WriteNewline) -> std::borrow::Cow<'_, str> {
    match nl {
        WriteNewline::Lf | WriteNewline::Keep => std::borrow::Cow::Borrowed(text),
        WriteNewline::Crlf => {
            let mut out = String::with_capacity(text.len() + text.len() / 16);
            let mut prev = '\0';
            for c in text.chars() {
                if c == '\n' && prev != '\r' {
                    out.push('\r');
                }
                out.push(c);
                prev = c;
            }
            std::borrow::Cow::Owned(out)
        }
    }
}

/// Encoded body without a BOM (used when appending to an existing file).
pub(crate) fn encode_body(text: &str, enc: Encoding) -> ApiResult<Vec<u8>> {
    match enc {
        Encoding::Utf8Sig => encode(text, Encoding::Utf8),
        other => encode(text, other),
    }
}

pub(crate) const UTF8_BOM: [u8; 3] = BOM;
