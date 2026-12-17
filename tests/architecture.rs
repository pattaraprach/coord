//! Rust workspace constraints and project skill configuration.
use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn allowed(package: &str, dependency: &str) -> bool {
    match package {
        "coord" => matches!(
            dependency,
            "coord-intake"
                | "tokio"
                | "tokio-stream"
                | "etcetera"
                | "hex"
                | "sha2"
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
                | "uuid"
        ),
        "coord-domain" => matches!(
            dependency,
            "jiff" | "plist" | "regex" | "serde" | "serde_json" | "subtle" | "thiserror" | "uuid"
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
