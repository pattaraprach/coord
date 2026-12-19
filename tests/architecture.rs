//! Rust workspace constraints and project skill configuration.
mod common;

use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn allowed(package: &str, dependency: &str) -> bool {
    match package {
        "coord" => matches!(
            dependency,
            "coord-domain"
                | "coord-intake"
                | "tokio"
                | "tokio-stream"
                | "etcetera"
                | "hex"
                | "sha2"
                | "utoipa"
                | "uuid"
                | "rmcp"
                | "serde"
                | "serde_json"
                | "axum"
                | "clap"
                | "tower-http"
        ),
        "coord-intake" => matches!(
            dependency,
            "coord-domain"
                | "serde"
                | "serde_json"
                | "sqlx"
                | "sha2"
                | "tokio"
                | "tokio-tungstenite"
                | "futures-util"
                | "hex"
                | "thiserror"
                | "utoipa"
                | "uuid"
        ),
        "coord-domain" => matches!(
            dependency,
            "jiff"
                | "plist"
                | "regex"
                | "serde"
                | "serde_json"
                | "subtle"
                | "thiserror"
                | "utoipa"
                | "uuid"
        ),
        _ => false,
    }
}

#[test]
fn enforce_production_dependencies() {
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--locked", "--no-deps"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let graph: Value = serde_json::from_slice(&output.stdout).unwrap();
    for package in graph["packages"].as_array().unwrap() {
        let name = package["name"].as_str().unwrap();
        for dependency in package["dependencies"].as_array().unwrap() {
            if dependency["kind"] == "dev" {
                continue;
            }
            let dep = dependency["name"].as_str().unwrap();
            assert!(allowed(name, dep), "forbidden dependency {name} -> {dep}");
        }
    }
}

#[test]
fn reject_direct_storage_and_reverse_dependencies() {
    for (caller, dep) in [
        ("coord", "sqlx"),
        ("coord-domain", "coord-intake"),
        ("coord-domain", "sqlx"),
        ("coord-domain", "tokio"),
        ("coord-domain", "axum"),
        ("coord-domain", "clap"),
        ("coord-domain", "rmcp"),
        ("coord-intake", "coord"),
        ("coord-intake", "rmcp"),
        ("coord-intake", "axum"),
        ("coord-intake", "clap"),
    ] {
        assert!(!allowed(caller, dep));
    }
}

#[test]
fn opencode_loads_both_rust_guides() {
    let config: Value = serde_json::from_slice(&fs::read("opencode.json").unwrap()).unwrap();
    for skill in ["rust-best-practices", "rust-review"] {
        let file = format!(".agents/skills/{skill}/SKILL.md");
        assert!(
            config["instructions"]
                .as_array()
                .unwrap()
                .contains(&Value::String(file.clone()))
        );
        assert!(Path::new(&file).metadata().unwrap().len() > 0);
    }
}

const FORBIDDEN_DOMAIN_PREFIXES: &[&str] = &[
    "std::fs",
    "std::process",
    "std::env",
    "std::net",
    "std::time::SystemTime",
    "std::time::Instant",
    "std::io::stdin",
    "std::io::stdout",
    "std::io::stderr",
    "std::path::Path::exists",
    "std::path::Path::metadata",
    "std::path::Path::read_dir",
    "std::path::Path::is_file",
    "std::path::Path::is_dir",
    "std::path::Path::try_exists",
    "std::path::Path::canonicalize",
    "std::path::Path::symlink_metadata",
    "std::path::Path::read_link",
    "plist::from_file",
    "plist::Value::from_file",
    "jiff::Timestamp::now",
    "jiff::Zoned::now",
    "Timestamp::now",
    "Zoned::now",
    "SystemTime::now",
    "Instant::now",
];

const FORBIDDEN_DOMAIN_GLOB_NAMESPACES: &[&str] = &[
    "std::fs",
    "std::io",
    "std::env",
    "std::process",
    "std::net",
    "std::time",
    "plist",
    "jiff",
];

const FORBIDDEN_DOMAIN_MACROS: &[&str] = &["println", "eprintln", "print", "eprint", "dbg"];
const FORBIDDEN_DOMAIN_METHODS: &[&str] = &[
    "exists",
    "metadata",
    "read_dir",
    "is_file",
    "is_dir",
    "try_exists",
    "canonicalize",
    "symlink_metadata",
    "read_link",
];

fn path_matches_forbidden(path: &str) -> Option<&'static str> {
    let trimmed = path.trim_start_matches("::");
    if trimmed.starts_with("plist::to_file_") || trimmed.starts_with("plist::Value::to_file_") {
        return Some("plist::to_file_*");
    }
    if let Some(ns) = trimmed.strip_suffix("::*")
        && FORBIDDEN_DOMAIN_GLOB_NAMESPACES
            .iter()
            .any(|&banned| ns == banned || ns.starts_with(&format!("{banned}::")))
    {
        return Some("glob import of forbidden namespace");
    }
    FORBIDDEN_DOMAIN_PREFIXES
        .iter()
        .copied()
        .find(|&banned| trimmed == banned || trimmed.starts_with(&format!("{banned}::")))
}

fn join_rust_path(prefix: &str, seg: &str) -> String {
    let seg = seg.trim().trim_start_matches("::");
    if prefix.is_empty() {
        seg.to_owned()
    } else if seg.is_empty() {
        prefix.to_owned()
    } else {
        format!("{prefix}::{seg}")
    }
}

fn split_top_level_braces(tree: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth: usize = 0;
    let mut start = 0;
    for (idx, ch) in tree.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&tree[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    if start <= tree.len() {
        parts.push(&tree[start..]);
    }
    parts
}

fn expand_use_tree(
    prefix: &str,
    tree: &str,
    paths: &mut Vec<String>,
    aliases: &mut BTreeMap<String, String>,
) {
    let trimmed = tree.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Some(open) = trimmed.find('{')
        && let Some(close) = trimmed.rfind('}')
        && close > open
    {
        let head = trimmed[..open]
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect::<String>();
        let next_prefix = join_rust_path(prefix, head.trim_end_matches("::"));
        for part in split_top_level_braces(&trimmed[open + 1..close]) {
            expand_use_tree(&next_prefix, part, paths, aliases);
        }
        return;
    }
    let (raw_path, alias) = match trimmed.split_once(" as ") {
        Some((p, a)) => (p, Some(a.trim())),
        None => (trimmed, None),
    };
    let compact: String = raw_path
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let full = if compact == "self" {
        prefix.to_owned()
    } else {
        join_rust_path(prefix, &compact)
    };
    if full.is_empty() {
        return;
    }
    if let Some(alias_name) = alias {
        if alias_name != "_" {
            aliases.insert(alias_name.to_owned(), full.clone());
        }
    } else if !full.ends_with("::*")
        && let Some(last) = full.rsplit("::").next()
    {
        aliases.insert(last.to_owned(), full.clone());
    }
    paths.push(full);
}

fn is_rust_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn extract_use_statements(code: &str) -> (Vec<String>, BTreeMap<String, String>) {
    let bytes = code.as_bytes();
    let mut paths = Vec::new();
    let mut aliases = BTreeMap::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"use")
            && (i == 0 || !is_rust_ident_char(bytes[i - 1]))
            && bytes.get(i + 3).is_some_and(u8::is_ascii_whitespace)
        {
            let start = i + 3;
            if let Some(rel_semi) = code[start..].find(';') {
                let stmt = &code[start..start + rel_semi];
                expand_use_tree("", stmt, &mut paths, &mut aliases);
                i = start + rel_semi + 1;
                continue;
            }
        }
        i += 1;
    }
    (paths, aliases)
}

fn find_domain_purity_violations(raw: &str) -> Vec<String> {
    let prod = common::strip_rust_cfg_test(raw);
    let code = common::strip_rust_comments_and_literals(&prod);
    let (use_paths, aliases) = extract_use_statements(&code);
    let mut violations = Vec::new();

    for path in &use_paths {
        if let Some(banned) = path_matches_forbidden(path) {
            violations.push(format!("forbidden import `{path}` (matches `{banned}`)"));
        }
    }

    let bytes = code.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'.' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let start = j;
            while j < bytes.len() && is_rust_ident_char(bytes[j]) {
                j += 1;
            }
            let method = &code[start..j];
            let mut k = j;
            while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            if bytes.get(k) == Some(&b'(') && FORBIDDEN_DOMAIN_METHODS.contains(&method) {
                violations.push(format!("forbidden path I/O method `.{method}()`"));
            }
            i = j.max(i + 1);
            continue;
        }
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            let mut segments = Vec::new();
            let mut j = i;
            loop {
                let seg_start = j;
                while j < bytes.len() && is_rust_ident_char(bytes[j]) {
                    j += 1;
                }
                segments.push(&code[seg_start..j]);
                let mut k = j;
                while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                if bytes.get(k) == Some(&b':') && bytes.get(k + 1) == Some(&b':') {
                    k += 2;
                    while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                        k += 1;
                    }
                    if k < bytes.len() && (bytes[k].is_ascii_alphabetic() || bytes[k] == b'_') {
                        j = k;
                        continue;
                    }
                }
                break;
            }
            let mut after = j;
            while after < bytes.len() && bytes[after].is_ascii_whitespace() {
                after += 1;
            }
            if bytes.get(after) == Some(&b'!')
                && let Some(&last) = segments.last()
                && FORBIDDEN_DOMAIN_MACROS.contains(&last)
            {
                violations.push(format!("forbidden stdout/stderr macro `{last}!`"));
            }
            let joined = segments.join("::");
            if let Some(banned) = path_matches_forbidden(&joined) {
                violations.push(format!("forbidden path `{joined}` (matches `{banned}`)"));
            } else if let Some(&head) = segments.first()
                && let Some(resolved_head) = aliases.get(head)
            {
                let resolved = if segments.len() == 1 {
                    resolved_head.clone()
                } else {
                    format!("{resolved_head}::{}", segments[1..].join("::"))
                };
                if let Some(banned) = path_matches_forbidden(&resolved) {
                    violations.push(format!(
                        "forbidden aliased path `{joined}` -> `{resolved}` (matches `{banned}`)"
                    ));
                }
            }
            i = j.max(start + 1);
            continue;
        }
        i += 1;
    }
    violations
}

#[test]
fn ratchet_domain_is_io_and_clock_free() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let domain_src = root.join("crates/domain/src");
    let mut rs_files = Vec::new();
    common::collect_files(&domain_src, &["rs"], &mut rs_files);
    assert!(
        !rs_files.is_empty(),
        "ratchet walker must scan crates/domain/src/ Rust files"
    );

    for path in rs_files {
        let rel = path
            .strip_prefix(&root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let raw = fs::read_to_string(&path).expect("read domain source");
        let violations = find_domain_purity_violations(&raw);
        assert!(
            violations.is_empty(),
            "crates/domain must stay pure (no stdlib I/O, stdout/stderr, or wall-clock reads); violations in `{rel}`: {violations:?}"
        );
    }
}

#[test]
fn domain_purity_scanner_catches_grouped_aliased_imports_and_ignores_docs_and_literals() {
    for (label, bad_src) in [
        (
            "grouped and aliased import",
            "use std::{fs, time::SystemTime as Clock};\nfn f() { let _ = Clock::now(); }",
        ),
        (
            "nested grouped import",
            "use std::{collections::BTreeMap, env::{self, var}};\nfn f() { let _ = var(\"X\"); }",
        ),
        ("stdin call", "fn f() { let _ = std::io::stdin(); }"),
        (
            "path exists call",
            "fn f(p: &std::path::Path) -> bool { p.exists() }",
        ),
        ("println macro", "fn f() { println!(\"leaked\"); }"),
        (
            "eprintln and dbg macros",
            "fn f(x: i32) { eprintln!(\"{x}\"); let _ = dbg!(x); }",
        ),
        (
            "print and eprint macros",
            "fn f() { print!(\"a\"); eprint!(\"b\"); }",
        ),
        (
            "path filesystem methods",
            "fn f(p: &std::path::Path) -> bool { p.is_file() || p.is_dir() || p.try_exists().unwrap_or(false) || p.canonicalize().is_ok() || p.symlink_metadata().is_ok() || p.read_link().is_ok() }",
        ),
        (
            "plist file I/O",
            "fn f() { let _ = plist::from_file::<_, ()>(\"a\"); let _ = plist::Value::from_file(\"b\"); let _ = plist::to_file_xml(\"c\", &()); }",
        ),
        (
            "jiff Zoned::now wall clock",
            "fn f() { let _ = jiff::Zoned::now(); }",
        ),
        (
            "glob import of std::io",
            "use std::io::*;\nfn f() { let _ = stdin(); }",
        ),
        (
            "glob import of std::time",
            "use std::time::*;\nfn f() { let _ = SystemTime::UNIX_EPOCH; }",
        ),
        (
            "prod after cfg(test) struct field",
            "struct S { #[cfg(test)] probe: bool, live: bool }\nfn f() { let _ = std::fs::read(\"x\"); }",
        ),
    ] {
        let violations = find_domain_purity_violations(bad_src);
        assert!(
            !violations.is_empty(),
            "expected purity scanner to reject `{label}`:\n{bad_src}"
        );
    }

    let clean_src = r##"
//! Pure domain module. Never calls `std::fs::read`, `std::time::SystemTime::now()`, or `println!`.
/// Docstring mentioning std::env::var("HOME") and std::net::TcpStream and p.exists().
pub fn describe_rule() -> &'static str {
    let _msg = "std::fs::read_to_string and std::process::Command and dbg!(x)";
    let _raw = r#"use std::{fs, time::SystemTime as Clock};"#;
    /* block comment: std::io::stdin() println!("hi") */
    "pure"
}
"##;
    let violations = find_domain_purity_violations(clean_src);
    assert!(
        violations.is_empty(),
        "doc comments and string literals must not trigger purity violations: {violations:?}"
    );
}
