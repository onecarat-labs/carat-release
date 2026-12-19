//! Making program-supplied strings inert before they are put on screen.

/// Characters that are dropped entirely: bidirectional controls, line/paragraph
/// separators, zero-width space, BOM. (ZWJ / ZWNJ are kept: scripts need them.)
fn is_dropped(c: char) -> bool {
    matches!(
        c,
        '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{061C}' | '\u{FEFF}'
    )
}

fn truncate(mut out: String, max_chars: usize) -> String {
    if out.chars().count() > max_chars {
        let keep = max_chars.saturating_sub(1);
        let end = out.char_indices().nth(keep).map(|(i, _)| i).unwrap_or(out.len());
        out.truncate(end);
        out.push('…');
    }
    out
}

/// One inert line: every control character (including CR/LF/TAB/NUL) and line
/// separator becomes a space, bidi controls are removed, and anything beyond
/// `max_chars` characters is cut and visibly marked with "…".
pub(crate) fn inert_line(s: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max_chars * 4));
    for c in s.chars() {
        if is_dropped(c) {
            continue;
        }
        if c.is_control() || c == '\u{2028}' || c == '\u{2029}' {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    truncate(out.trim().to_string(), max_chars)
}

/// Multi-line program text for `UI.*` dialogs: line breaks are kept (as CR LF),
/// every other control character becomes a space.
pub(crate) fn inert_multiline(s: &str, max_chars: usize) -> String {
    let s = truncate(s.replace("\r\n", "\n").replace('\r', "\n"), max_chars);
    let mut out = String::with_capacity(s.len() + 16);
    for c in s.chars() {
        if is_dropped(c) {
            continue;
        }
        match c {
            '\n' | '\u{2028}' | '\u{2029}' => out.push_str("\r\n"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// NUL-terminated UTF-16.
pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_replaces_controls_and_truncates() {
        assert_eq!(inert_line("a\r\nb\tc\0d", 100), "a  b c d");
        let long = "あ".repeat(5000);
        let cut = inert_line(&long, 300);
        assert_eq!(cut.chars().count(), 300);
        assert!(cut.ends_with('…'));
        assert_eq!(inert_line("abc", 3), "abc");
        assert_eq!(inert_line("abcd", 3), "ab…");
    }

    #[test]
    fn line_drops_bidi_overrides() {
        assert_eq!(inert_line("safe\u{202E}gpj.exe", 100), "safegpj.exe");
        assert_eq!(inert_line("a\u{2028}b", 100), "a b");
    }

    #[test]
    fn multiline_keeps_breaks_only() {
        assert_eq!(inert_multiline("a\nb\r\nc\rd\te\u{7}", 100), "a\r\nb\r\nc\r\nd e ");
        assert!(inert_multiline(&"x".repeat(10), 5).ends_with('…'));
    }
}
