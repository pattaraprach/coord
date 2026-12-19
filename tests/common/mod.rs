//! Shared source-scanning helpers for workspace architectural ratchets.

use std::fs;
use std::path::{Path, PathBuf};

/// Recursively collect files with matching extensions in deterministic sorted order.
pub(crate) fn collect_files(dir: &Path, exts: &[&str], out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut sorted: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    sorted.sort();
    for path in sorted {
        if path.is_dir() {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if matches!(name, "node_modules" | "dist" | "dist-board" | "target") {
                continue;
            }
            collect_files(&path, exts, out);
        } else if let Some(ext) = path.extension().and_then(|e| e.to_str())
            && exts.contains(&ext)
        {
            out.push(path);
        }
    }
}

/// Strip `#[cfg(test)]`-gated items/modules while preserving all subsequent production code.
///
/// Uses a Rust-lexer-aware balanced-brace scanner so strings, raw strings, char literals,
/// lifetimes, line comments, and nested block comments never confuse brace matching.
pub(crate) fn strip_rust_cfg_test(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;

    while i < bytes.len() {
        if let Some(next) = skip_non_code_token(bytes, i) {
            out.push_str(&src[i..next]);
            i = next;
            continue;
        }
        if bytes[i] == b'#'
            && bytes.get(i + 1) == Some(&b'[')
            && let Some(attr_end) = skip_balanced_delim(bytes, i + 1, b'[', b']')
        {
            let inner = &src[i + 2..attr_end - 1];
            if is_cfg_test_attr(inner) {
                i = skip_annotated_item(bytes, attr_end);
                out.push('\n');
                continue;
            }
            out.push_str(&src[i..attr_end]);
            i = attr_end;
            continue;
        }
        let ch = src[i..].chars().next().expect("valid UTF-8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_cfg_test_attr(inner: &str) -> bool {
    let compact: String = inner.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    compact == "cfg(test)"
}

fn skip_annotated_item(bytes: &[u8], mut i: usize) -> usize {
    loop {
        i = skip_ws_and_comments(bytes, i);
        if bytes.get(i) == Some(&b'#')
            && bytes.get(i + 1) == Some(&b'[')
            && let Some(attr_end) = skip_balanced_delim(bytes, i + 1, b'[', b']')
        {
            i = attr_end;
            continue;
        }
        break;
    }

    let mut paren_depth: usize = 0;
    let mut bracket_depth: usize = 0;
    while i < bytes.len() {
        if let Some(next) = skip_non_code_token(bytes, i) {
            i = next;
            continue;
        }
        match bytes[i] {
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b';' if paren_depth == 0 && bracket_depth == 0 => return i + 1,
            b'{' if paren_depth == 0 && bracket_depth == 0 => {
                let end = skip_balanced_delim(bytes, i, b'{', b'}').unwrap_or(bytes.len());
                let after_ws = skip_ws_and_comments(bytes, end);
                if bytes.get(after_ws) == Some(&b';') {
                    return after_ws + 1;
                }
                return end;
            }
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

fn skip_ws_and_comments(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
        } else if let Some(next) = skip_comment(bytes, i) {
            i = next;
        } else {
            break;
        }
    }
    i
}

fn skip_balanced_delim(bytes: &[u8], start: usize, open: u8, close: u8) -> Option<usize> {
    if bytes.get(start) != Some(&open) {
        return None;
    }
    let mut depth: usize = 1;
    let mut i = start + 1;
    while i < bytes.len() {
        if let Some(next) = skip_non_code_token(bytes, i) {
            i = next;
            continue;
        }
        if bytes[i] == open {
            depth += 1;
        } else if bytes[i] == close {
            depth -= 1;
            if depth == 0 {
                return Some(i + 1);
            }
        }
        i += 1;
    }
    None
}

fn skip_non_code_token(bytes: &[u8], i: usize) -> Option<usize> {
    if let Some(next) = skip_comment(bytes, i) {
        return Some(next);
    }
    if let Some(next) = try_skip_raw_string(bytes, i) {
        return Some(next);
    }
    if bytes[i] == b'"' {
        return Some(skip_quoted(bytes, i));
    }
    if bytes[i] == b'\'' {
        return try_skip_char_literal(bytes, i);
    }
    None
}

fn skip_comment(bytes: &[u8], i: usize) -> Option<usize> {
    if bytes.get(i) == Some(&b'/') && bytes.get(i + 1) == Some(&b'/') {
        let mut j = i + 2;
        while j < bytes.len() && bytes[j] != b'\n' {
            j += 1;
        }
        return Some(j);
    }
    if bytes.get(i) == Some(&b'/') && bytes.get(i + 1) == Some(&b'*') {
        let mut depth: usize = 1;
        let mut j = i + 2;
        while j < bytes.len() && depth > 0 {
            if bytes[j] == b'/' && bytes.get(j + 1) == Some(&b'*') {
                depth += 1;
                j += 2;
            } else if bytes[j] == b'*' && bytes.get(j + 1) == Some(&b'/') {
                depth -= 1;
                j += 2;
            } else {
                j += 1;
            }
        }
        return Some(j);
    }
    None
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn try_skip_raw_string(bytes: &[u8], i: usize) -> Option<usize> {
    if i > 0 && is_ident_continue(bytes[i - 1]) {
        return None;
    }
    let r_pos = match bytes[i] {
        b'r' => i,
        b'b' | b'c' if bytes.get(i + 1) == Some(&b'r') => i + 1,
        _ => return None,
    };
    let mut j = r_pos + 1;
    let mut hashes: usize = 0;
    while bytes.get(j) == Some(&b'#') {
        hashes += 1;
        j += 1;
    }
    if bytes.get(j) != Some(&b'"') {
        return None;
    }
    j += 1;
    while j < bytes.len() {
        if bytes[j] == b'"' {
            let mut k = 0;
            while k < hashes && bytes.get(j + 1 + k) == Some(&b'#') {
                k += 1;
            }
            if k == hashes {
                return Some(j + 1 + hashes);
            }
        }
        j += 1;
    }
    Some(bytes.len())
}

fn skip_quoted(bytes: &[u8], start: usize) -> usize {
    let mut j = start + 1;
    while j < bytes.len() {
        if bytes[j] == b'\\' {
            j = (j + 2).min(bytes.len());
            continue;
        }
        if bytes[j] == b'"' {
            return j + 1;
        }
        j += 1;
    }
    bytes.len()
}

fn try_skip_char_literal(bytes: &[u8], start: usize) -> Option<usize> {
    let next = *bytes.get(start + 1)?;
    if next == b'\\' {
        let mut j = start + 2;
        if j < bytes.len() {
            j += 1;
        }
        while j < bytes.len() && bytes[j] != b'\'' && bytes[j] != b'\n' {
            j += 1;
        }
        return (bytes.get(j) == Some(&b'\'')).then_some(j + 1);
    }
    let rest = std::str::from_utf8(&bytes[start + 1..]).ok()?;
    let ch = rest.chars().next()?;
    let close = start + 1 + ch.len_utf8();
    (ch != '\n' && bytes.get(close) == Some(&b'\'')).then_some(close + 1)
}
