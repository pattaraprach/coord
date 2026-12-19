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

/// Strip comments, docstrings, and string/char literals from Rust source, preserving newlines.
pub(crate) fn strip_rust_comments_and_literals(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;

    while i < bytes.len() {
        if let Some(next) = skip_non_code_token(bytes, i) {
            for &b in &bytes[i..next] {
                if b == b'\n' {
                    out.push('\n');
                }
            }
            out.push(' ');
            i = next;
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
    let Some(rest) = compact.strip_prefix("cfg(") else {
        return false;
    };
    let Some(body) = rest.strip_suffix(')') else {
        return false;
    };
    cfg_predicate_implies_test(body)
}

fn cfg_predicate_implies_test(pred: &str) -> bool {
    if pred == "test" {
        return true;
    }
    let Some(rest) = pred.strip_prefix("all(") else {
        return false;
    };
    let Some(inner) = rest.strip_suffix(')') else {
        return false;
    };
    split_top_level_commas(inner)
        .into_iter()
        .any(cfg_predicate_implies_test)
}

fn split_top_level_commas(src: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth: usize = 0;
    let mut start = 0;
    for (idx, ch) in src.char_indices() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&src[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    if start <= src.len() {
        parts.push(&src[start..]);
    }
    parts
}

fn read_ident(bytes: &[u8], i: usize) -> Option<(&str, usize)> {
    let first = *bytes.get(i)?;
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return None;
    }
    let mut end = i + 1;
    while end < bytes.len() && is_ident_continue(bytes[end]) {
        end += 1;
    }
    let word = std::str::from_utf8(&bytes[i..end]).ok()?;
    Some((word, end))
}

fn starts_with_item_keyword(bytes: &[u8], mut i: usize) -> bool {
    loop {
        i = skip_ws_and_comments(bytes, i);
        let Some((word, next)) = read_ident(bytes, i) else {
            return false;
        };
        match word {
            "pub" => {
                let after = skip_ws_and_comments(bytes, next);
                if bytes.get(after) == Some(&b'(')
                    && let Some(end) = skip_balanced_delim(bytes, after, b'(', b')')
                {
                    i = end;
                    continue;
                }
                i = next;
            }
            "default" | "async" | "unsafe" => i = next,
            "extern" => {
                let after = skip_ws_and_comments(bytes, next);
                if bytes.get(after) == Some(&b'"') {
                    i = skip_quoted(bytes, after);
                } else {
                    i = next;
                }
            }
            "fn" | "mod" | "impl" | "trait" | "struct" | "enum" | "union" | "type" | "static"
            | "const" | "use" | "macro_rules" => return true,
            _ => return false,
        }
    }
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
    if starts_with_item_keyword(bytes, i) {
        skip_item_construct(bytes, i)
    } else {
        skip_member_or_stmt(bytes, i)
    }
}

fn skip_item_construct(bytes: &[u8], mut i: usize) -> usize {
    let mut paren_depth: usize = 0;
    let mut bracket_depth: usize = 0;
    while i < bytes.len() {
        if let Some(next) = skip_non_code_token(bytes, i) {
            i = next;
            continue;
        }
        match bytes[i] {
            b'(' => paren_depth += 1,
            b')' if paren_depth > 0 => paren_depth -= 1,
            b'[' => bracket_depth += 1,
            b']' if bracket_depth > 0 => bracket_depth -= 1,
            b';' if paren_depth == 0 && bracket_depth == 0 => return i + 1,
            b'{' if paren_depth == 0 && bracket_depth == 0 => {
                let end = skip_balanced_delim(bytes, i, b'{', b'}')
                    .expect("unbalanced `{` in #[cfg(test)] item");
                let after_ws = skip_ws_and_comments(bytes, end);
                if bytes.get(after_ws) == Some(&b';') {
                    return after_ws + 1;
                }
                return end;
            }
            b'}' | b')' | b']' if paren_depth == 0 && bracket_depth == 0 => {
                panic!("unexpected closing delimiter while stripping #[cfg(test)] item");
            }
            _ => {}
        }
        i += 1;
    }
    panic!("unterminated #[cfg(test)] item reached EOF");
}

#[derive(Clone, Copy)]
enum MemberKind {
    LetStmt,
    FieldType,
    OtherMemberOrArm,
}

fn classify_member_kind(bytes: &[u8], i: usize) -> MemberKind {
    let start = skip_ws_and_comments(bytes, i);
    let Some((first_word, after_first)) = read_ident(bytes, start) else {
        return MemberKind::OtherMemberOrArm;
    };
    if first_word == "let" {
        return MemberKind::LetStmt;
    }
    let mut cursor = start;
    let mut saw_pub = false;
    if first_word == "pub" {
        saw_pub = true;
        let after_pub = skip_ws_and_comments(bytes, after_first);
        cursor = if bytes.get(after_pub) == Some(&b'(')
            && let Some(end) = skip_balanced_delim(bytes, after_pub, b'(', b')')
        {
            skip_ws_and_comments(bytes, end)
        } else {
            after_pub
        };
    }
    if let Some((_, after_name)) = read_ident(bytes, cursor) {
        let after_ws = skip_ws_and_comments(bytes, after_name);
        if bytes.get(after_ws) == Some(&b':') && bytes.get(after_ws + 1) != Some(&b':') {
            return MemberKind::FieldType;
        }
    }
    if saw_pub {
        MemberKind::FieldType
    } else {
        MemberKind::OtherMemberOrArm
    }
}

fn skip_member_or_stmt(bytes: &[u8], i: usize) -> usize {
    match classify_member_kind(bytes, i) {
        MemberKind::LetStmt => skip_let_stmt(bytes, i),
        MemberKind::FieldType => skip_field_type(bytes, i),
        MemberKind::OtherMemberOrArm => skip_other_member_or_arm(bytes, i),
    }
}

fn skip_let_stmt(bytes: &[u8], mut i: usize) -> usize {
    let mut paren_depth: usize = 0;
    let mut bracket_depth: usize = 0;
    let mut brace_depth: usize = 0;
    while i < bytes.len() {
        if let Some(next) = skip_non_code_token(bytes, i) {
            i = next;
            continue;
        }
        match bytes[i] {
            b'(' => paren_depth += 1,
            b')' if paren_depth > 0 => paren_depth -= 1,
            b'[' => bracket_depth += 1,
            b']' if bracket_depth > 0 => bracket_depth -= 1,
            b'{' => brace_depth += 1,
            b'}' if brace_depth > 0 => brace_depth -= 1,
            b';' if paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 => return i + 1,
            b'}' | b')' | b']' if paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 => {
                panic!("unexpected closing delimiter while stripping #[cfg(test)] let statement");
            }
            _ => {}
        }
        i += 1;
    }
    panic!("unterminated #[cfg(test)] let statement reached EOF");
}

fn skip_field_type(bytes: &[u8], mut i: usize) -> usize {
    let mut paren_depth: usize = 0;
    let mut bracket_depth: usize = 0;
    let mut angle_depth: usize = 0;
    while i < bytes.len() {
        if let Some(next) = skip_non_code_token(bytes, i) {
            i = next;
            continue;
        }
        if matches!(bytes[i], b'-' | b'=') && bytes.get(i + 1) == Some(&b'>') {
            i += 2;
            continue;
        }
        match bytes[i] {
            b'(' => paren_depth += 1,
            b')' if paren_depth > 0 => paren_depth -= 1,
            b'[' => bracket_depth += 1,
            b']' if bracket_depth > 0 => bracket_depth -= 1,
            b'<' if paren_depth == 0 && bracket_depth == 0 => angle_depth += 1,
            b'>' if paren_depth == 0 && bracket_depth == 0 => {
                angle_depth = angle_depth.saturating_sub(1);
            }
            b',' | b';' if paren_depth == 0 && bracket_depth == 0 && angle_depth == 0 => {
                return i + 1;
            }
            b'}' | b')' | b']' if paren_depth == 0 && bracket_depth == 0 => {
                assert!(
                    angle_depth == 0,
                    "unbalanced `<` before closing delimiter while stripping #[cfg(test)] field"
                );
                return i;
            }
            _ => {}
        }
        i += 1;
    }
    panic!("unterminated #[cfg(test)] field reached EOF");
}

fn skip_other_member_or_arm(bytes: &[u8], mut i: usize) -> usize {
    let mut paren_depth: usize = 0;
    let mut bracket_depth: usize = 0;
    while i < bytes.len() {
        if let Some(next) = skip_non_code_token(bytes, i) {
            i = next;
            continue;
        }
        match bytes[i] {
            b'(' => paren_depth += 1,
            b')' if paren_depth > 0 => paren_depth -= 1,
            b'[' => bracket_depth += 1,
            b']' if bracket_depth > 0 => bracket_depth -= 1,
            b',' | b';' if paren_depth == 0 && bracket_depth == 0 => return i + 1,
            b'}' | b')' | b']' if paren_depth == 0 && bracket_depth == 0 => return i,
            b'{' if paren_depth == 0 && bracket_depth == 0 => {
                let end = skip_balanced_delim(bytes, i, b'{', b'}')
                    .expect("unbalanced `{` in #[cfg(test)] member");
                let after_ws = skip_ws_and_comments(bytes, end);
                if matches!(bytes.get(after_ws), Some(b',' | b';')) {
                    return after_ws + 1;
                }
                return end;
            }
            _ => {}
        }
        i += 1;
    }
    panic!("unterminated #[cfg(test)] member or arm reached EOF");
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
