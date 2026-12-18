//! Repo-wide single-source-of-truth architectural ratchets (C6).
//!
//! Scans `src/`, `crates/domain/src/`, `crates/intake/src/`, `mockup/src/`,
//! `assets/staff/template.html`, and `hooks/` to prevent eliminated second-path
//! logic, duplicated constants, implicit TSV fallbacks, or legacy dual-reads
//! from ever returning.

use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn collect_files(dir: &Path, exts: &[&str], out: &mut Vec<PathBuf>) {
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

/// Strip inline `#[cfg(test)]` modules so source ratchets inspect production
/// Rust code without flagging test fixtures or regression tests.
fn strip_rust_cfg_test(src: &str) -> &str {
    src.find("#[cfg(test)]").map_or(src, |idx| &src[..idx])
}

fn rel_str(path: &Path) -> String {
    path.strip_prefix(repo_root())
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

#[test]
fn ratchet_single_host_allowlist_and_zero_raw_sql_in_host_crate() {
    let root = repo_root();
    let mut rs_files = Vec::new();
    collect_files(&root.join("src"), &["rs"], &mut rs_files);
    assert!(
        !rs_files.is_empty(),
        "ratchet walker must scan src/ Rust files"
    );

    for path in rs_files {
        let rel = rel_str(&path);
        let raw = fs::read_to_string(&path).expect("read src file");
        let prod = strip_rust_cfg_test(&raw);

        assert!(
            !prod.contains("sqlx::"),
            "raw SQLite/sqlx usage is forbidden in host crate `{rel}`; put queries in `crates/intake/src/`"
        );

        if rel != "src/host_allowlist.rs" {
            assert!(
                !prod.contains("fn build_allowed_hosts(")
                    && !prod.contains("fn build_remote_allowed_hosts(")
                    && !prod.contains("fn is_allowed_host("),
                "duplicate host allowlist helper in `{rel}`; use `crate::host_allowlist`"
            );
        }

        if rel == "src/owner/artifacts.rs" {
            assert!(
                !prod.contains("fn scan_owner_questions"),
                "legacy `scan_owner_questions` must not be re-added to `{rel}`"
            );
        } else {
            assert!(
                !prod.contains("scan_owner_questions"),
                "legacy `scan_owner_questions` is banned (`{rel}`)"
            );
        }
    }
}

#[test]
fn ratchet_canonical_domain_constants_and_single_project_default() {
    let root = repo_root();
    let mut rs_files = Vec::new();
    collect_files(&root.join("src"), &["rs"], &mut rs_files);
    collect_files(&root.join("crates/domain/src"), &["rs"], &mut rs_files);
    collect_files(&root.join("crates/intake/src"), &["rs"], &mut rs_files);
    assert!(
        rs_files.len() > 20,
        "ratchet walker must cover src/, crates/domain/src/, and crates/intake/src/"
    );

    for path in rs_files {
        let rel = rel_str(&path);
        let raw = fs::read_to_string(&path).expect("read rust file");
        let prod = strip_rust_cfg_test(&raw);

        if rel != "crates/domain/src/constants.rs" {
            for forbidden in [
                "const EXPLAINER_BLOCK_TYPES",
                "const MAX_UNSTRUCTURED_BODY_CHARS",
                "const TERMINAL_TASK_STATES",
                "const FAILED_CI_CONCLUSIONS",
                "const BRIEFING_SLOTS",
            ] {
                assert!(
                    !prod.contains(forbidden),
                    "duplicate domain constant `{forbidden}` in `{rel}`; import from `coord_domain`"
                );
            }
        }

        if rel != "crates/intake/src/execution/legacy_import.rs" {
            assert!(
                !prod.contains("\"royalsilkholidays/rsh-erp\"")
                    && !prod.contains("'royalsilkholidays/rsh-erp'"),
                "hardcoded default project literal in `{rel}`; call `resolve_project(...)` instead"
            );
        }
    }
}

#[test]
fn ratchet_no_implicit_tsv_fallbacks_or_remote_pr_owner_rewrites() {
    let root = repo_root();

    let host_observer =
        fs::read_to_string(root.join("crates/intake/src/execution/host_observer.rs"))
            .expect("read host_observer.rs");
    let host_observer_prod = strip_rust_cfg_test(&host_observer);
    assert!(
        !host_observer_prod.contains("pr-owners.tsv"),
        "host_observer.rs must not read or rewrite playbooks via remote `pr-owners.tsv`; SQLite `pr_owners` is canonical"
    );

    let worker_roster =
        fs::read_to_string(root.join("crates/intake/src/execution/worker_roster.rs"))
            .expect("read worker_roster.rs");
    let worker_roster_prod = strip_rust_cfg_test(&worker_roster);
    assert!(
        !worker_roster_prod.contains("coord/pr-owners.tsv")
            && !worker_roster_prod.contains("coord/waiting.tsv"),
        "worker_roster.rs must not silently fall back to `$HOME/coord/*.tsv`; SQLite `pr_owners` and `ledger_entries` are canonical"
    );
}

#[test]
fn ratchet_staff_and_frontend_single_truth_boundaries() {
    let root = repo_root();

    let staff_server =
        fs::read_to_string(root.join("src/staff_server.rs")).expect("read staff_server.rs");
    let staff_server_prod = strip_rust_cfg_test(&staff_server);
    assert!(
        !staff_server_prod.contains("CachedStaffSnapshot")
            && !staff_server_prod.contains("CACHE_TTL"),
        "src/staff_server.rs must serve HTTP and SSE from the single SseHub watch cache (no separate 5s TTL cache)"
    );

    let staff_template = fs::read_to_string(root.join("assets/staff/template.html"))
        .expect("read assets/staff/template.html");
    assert!(
        !staff_template.contains("function computeStageCounts"),
        "assets/staff/template.html must render server `data.summary` directly instead of recounting `items[]`"
    );

    let overview = fs::read_to_string(root.join("mockup/src/components/Overview.tsx"))
        .expect("read Overview.tsx");
    assert!(
        !overview.contains("briefing.history") && !overview.contains("briefing?.history"),
        "Overview.tsx must read live `/api/briefings` instead of legacy `briefing.history`"
    );

    let mut ts_files = Vec::new();
    collect_files(&root.join("mockup/src"), &["ts", "tsx"], &mut ts_files);
    assert!(
        !ts_files.is_empty(),
        "ratchet walker must scan mockup/src/ TypeScript files"
    );
    for path in ts_files {
        let rel = rel_str(&path);
        let src = fs::read_to_string(&path).expect("read ts file");
        assert!(
            !src.contains("function buildTaskLookup"),
            "client-side worker topic lookup `{rel}` is banned; use server-resolved `worker_roster`"
        );
    }
}

#[test]
fn ratchet_hooks_align_with_domain_ci_and_owner_attention_rules() {
    let root = repo_root();

    let ci_guard =
        fs::read_to_string(root.join("hooks/coord-ci-guard.sh")).expect("read coord-ci-guard.sh");
    assert!(
        ci_guard.contains("action_required"),
        "hooks/coord-ci-guard.sh must treat `action_required` as a failed CI conclusion (matching coord_domain::FAILED_CI_CONCLUSIONS)"
    );

    let reground =
        fs::read_to_string(root.join("hooks/coord-reground.sh")).expect("read coord-reground.sh");
    assert!(
        reground.contains("kind != 'later'")
            && reground.contains("ref NOT LIKE 'P%'")
            && reground.contains("'active'"),
        "hooks/coord-reground.sh must exclude parked/later OQs and normalize `active` tasks alongside `building`"
    );
}
