//! Tempdir negative-control harness proving Layer 1 `clippy.toml` and
//! `crates/domain/clippy.toml` bans actually trigger under
//! `cargo clippy -- -D warnings`.
//!
//! `compile_fail` doctests run `rustc` (not `clippy`), so Clippy `disallowed-*`
//! rules require executing `cargo clippy` directly against synthetic fixtures.
//! Tiny local stub crates (`sqlx`, `jiff`, `plist`) keep the harness completely
//! offline, deterministic, and fast.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;

const STUB_JIFF_SRC: &str = r"pub struct Timestamp;
impl Timestamp {
    pub fn now() -> Self { Self }
}
pub struct Zoned;
impl Zoned {
    pub fn now() -> Self { Self }
}
";

const STUB_PLIST_SRC: &str = r"pub struct Value;
impl Value {
    pub fn from_file(_path: &str) -> Result<Self, ()> { Ok(Self) }
}
pub fn from_file(_path: &str) -> Result<Value, ()> { Ok(Value) }
pub fn to_file_xml(_path: &str, _value: &Value) -> Result<(), ()> { Ok(()) }
pub fn to_file_binary(_path: &str, _value: &Value) -> Result<(), ()> { Ok(()) }
";

const STUB_SQLX_SRC: &str = r"pub struct QueryBuilder;
impl QueryBuilder {
    pub fn new(_sql: &str) -> Self { Self }
    pub fn with_arguments(_sql: &str, _args: ()) -> Self { Self }
}
pub fn query_as_with(_sql: &str, _args: ()) {}
pub fn query_scalar_with(_sql: &str, _args: ()) {}

#[macro_export]
macro_rules! query {
    ($sql:expr) => { { let _ = $sql; 0usize } };
}
#[macro_export]
macro_rules! query_as {
    ($sql:expr) => { { let _ = $sql; 0usize } };
}
#[macro_export]
macro_rules! query_scalar {
    ($sql:expr) => { { let _ = $sql; 0usize } };
}
";

const DOMAIN_VIOLATIONS_SRC: &str = r#"pub fn violations() {
    let _ = std::fs::read("a");
    let _ = std::fs::read_to_string("a");
    let _ = std::fs::write("a", b"x");
    let _ = std::fs::OpenOptions::new();
    let _ = std::fs::File::open("a");
    let _ = std::fs::File::create("a");
    let _ = std::env::var("HOME");
    let _ = std::env::var_os("HOME");
    let _ = std::process::Command::new("echo");
    std::thread::sleep(std::time::Duration::from_millis(1));
    let _ = std::time::SystemTime::now();
    let _ = jiff::Timestamp::now();
    let _ = jiff::Zoned::now();
    let _ = plist::from_file("a");
    let _ = plist::Value::from_file("a");
    let _ = plist::to_file_xml("a", &plist::Value);
    let _ = plist::to_file_binary("a", &plist::Value);
}
"#;

const WORKSPACE_VIOLATIONS_SRC: &str = r#"pub fn violations() {
    let _: sqlx::QueryBuilder = sqlx::QueryBuilder::new("SELECT 1");
    let _ = sqlx::QueryBuilder::with_arguments("SELECT 1", ());
    sqlx::query_as_with("SELECT 1", ());
    sqlx::query_scalar_with("SELECT 1", ());
    let _ = sqlx::query!("SELECT 1");
    let _ = sqlx::query_as!("SELECT 1");
    let _ = sqlx::query_scalar!("SELECT 1");
}
"#;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture parent dir");
    }
    fs::write(path, content).expect("write fixture file");
}

fn write_stub_crate(root: &Path, dir_name: &str, pkg_name: &str, lib_src: &str) {
    let dir = root.join(dir_name);
    write_file(
        &dir.join("Cargo.toml"),
        &format!("[package]\nname = \"{pkg_name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"),
    );
    write_file(&dir.join("src/lib.rs"), lib_src);
}

fn run_clippy(project_dir: &Path, target_dir: &Path) -> std::process::Output {
    Command::new(env!("CARGO"))
        .args(["clippy", "--offline", "--quiet", "--", "-D", "warnings"])
        .current_dir(project_dir)
        .env("CARGO_TARGET_DIR", target_dir)
        .output()
        .expect("invoke cargo clippy on synthetic fixture")
}

#[test]
fn domain_clippy_toml_rejects_io_and_wall_clock_apis() {
    let temp = TempDir::new().expect("create tempdir");
    let target_dir = temp.path().join("target");

    write_stub_crate(temp.path(), "stub_jiff", "jiff", STUB_JIFF_SRC);
    write_stub_crate(temp.path(), "stub_plist", "plist", STUB_PLIST_SRC);

    let probe = temp.path().join("probe");
    write_file(
        &probe.join("Cargo.toml"),
        r#"[package]
name = "domain_clippy_probe"
version = "0.1.0"
edition = "2024"

[dependencies]
jiff = { path = "../stub_jiff" }
plist = { path = "../stub_plist" }
"#,
    );
    fs::copy(
        repo_root().join("crates/domain/clippy.toml"),
        probe.join("clippy.toml"),
    )
    .expect("copy crates/domain/clippy.toml");

    write_file(
        &probe.join("src/lib.rs"),
        "pub fn add(a: i64, b: i64) -> i64 { a + b }\n",
    );
    let clean = run_clippy(&probe, &target_dir);
    assert!(
        clean.status.success(),
        "pure control crate must pass under crates/domain/clippy.toml:\n{}",
        String::from_utf8_lossy(&clean.stderr)
    );

    write_file(&probe.join("src/lib.rs"), DOMAIN_VIOLATIONS_SRC);
    let rejected = run_clippy(&probe, &target_dir);
    assert!(
        !rejected.status.success(),
        "crates/domain/clippy.toml must reject banned I/O & clock calls"
    );
    let stderr = String::from_utf8_lossy(&rejected.stderr);
    for lint in ["clippy::disallowed_methods", "clippy::disallowed_types"] {
        assert!(
            stderr.contains(lint),
            "expected `{lint}` in stderr:\n{stderr}"
        );
    }
    for expected_path in [
        "std::fs::read",
        "std::fs::read_to_string",
        "std::fs::write",
        "std::fs::OpenOptions::new",
        "std::env::var",
        "std::env::var_os",
        "std::process::Command::new",
        "std::thread::sleep",
        "std::time::SystemTime::now",
        "jiff::Timestamp::now",
        "jiff::Zoned::now",
        "plist::from_file",
        "plist::Value::from_file",
        "plist::to_file_xml",
        "plist::to_file_binary",
    ] {
        assert!(
            stderr.contains(expected_path),
            "expected disallowed diagnostic for `{expected_path}` in stderr:\n{stderr}"
        );
    }
}

#[test]
fn workspace_clippy_toml_rejects_dynamic_sql_and_sqlx_macros() {
    let temp = TempDir::new().expect("create tempdir");
    let target_dir = temp.path().join("target");

    write_stub_crate(temp.path(), "stub_sqlx", "sqlx", STUB_SQLX_SRC);

    let probe = temp.path().join("probe");
    write_file(
        &probe.join("Cargo.toml"),
        r#"[package]
name = "workspace_clippy_probe"
version = "0.1.0"
edition = "2024"

[dependencies]
sqlx = { path = "../stub_sqlx" }
"#,
    );
    fs::copy(repo_root().join("clippy.toml"), probe.join("clippy.toml"))
        .expect("copy workspace clippy.toml");

    write_file(&probe.join("src/lib.rs"), WORKSPACE_VIOLATIONS_SRC);
    let rejected = run_clippy(&probe, &target_dir);
    assert!(
        !rejected.status.success(),
        "workspace clippy.toml must reject dynamic sqlx builders and macros"
    );
    let stderr = String::from_utf8_lossy(&rejected.stderr);
    for lint in [
        "clippy::disallowed_methods",
        "clippy::disallowed_types",
        "clippy::disallowed_macros",
    ] {
        assert!(
            stderr.contains(lint),
            "expected `{lint}` in stderr:\n{stderr}"
        );
    }
    for expected_path in [
        "sqlx::QueryBuilder::new",
        "sqlx::QueryBuilder::with_arguments",
        "sqlx::query_as_with",
        "sqlx::query_scalar_with",
        "sqlx::QueryBuilder",
        "sqlx::query",
        "sqlx::query_as",
        "sqlx::query_scalar",
    ] {
        assert!(
            stderr.contains(expected_path),
            "expected disallowed diagnostic for `{expected_path}` in stderr:\n{stderr}"
        );
    }
}
