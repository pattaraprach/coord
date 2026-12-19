//! Repo-wide single-source-of-truth architectural ratchets (C6).
//!
//! Scans `src/`, `crates/domain/src/`, `crates/intake/src/`, `mockup/src/`,
//! `assets/staff/template.html`, and `hooks/` to prevent eliminated second-path
//! logic, duplicated constants, implicit TSV fallbacks, or legacy dual-reads
//! from ever returning.

mod common;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use common::{collect_files, strip_rust_cfg_test, strip_rust_comments_and_literals};
use coord_domain::{
    BRIEFING_SLOTS, EXPLAINER_BLOCK_TYPES, EXPLAINER_MAX_BLOCKS, EXPLAINER_MAX_BYTES,
    EXPLAINER_MAX_DEPTH, EXPLAINER_MAX_NODES, EXPLAINER_SCHEMA_VERSION, FAILED_CI_CONCLUSIONS,
    REQUIRED_CI_COMPLETED_CONCLUSIONS, STUDY_NARRATIVE_MAX_CHARS, STUDY_RECOMMENDATION_MAX_CHARS,
    STUDY_SUMMARY_MAX_CHARS, STUDY_VISUAL_BLOCK_TYPES, STUDY_VISUAL_MAX_BLOCKS,
    STUDY_VISUAL_MAX_BYTES, STUDY_VISUAL_MAX_DEPTH, STUDY_VISUAL_MAX_NODES,
    STUDY_VISUAL_MIN_BLOCKS, STUDY_VISUAL_SCHEMA_VERSION, StudyDomain, StudyFindingSeverity,
    StudyFindingStatus, StudyKind, StudyStatus, TERMINAL_TASK_STATES,
};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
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
                "const BANGKOK_OFFSET_MS",
                "const BRIEFING_HOURS",
                "fn is_failed_ci(",
                "fn is_ended_state(",
            ] {
                assert!(
                    !prod.contains(forbidden),
                    "duplicate domain constant or classifier `{forbidden}` in `{rel}`; import from `coord_domain`"
                );
            }
        }

        if !matches!(
            rel.as_str(),
            "crates/domain/src/constants.rs" | "crates/domain/src/github_sync.rs"
        ) {
            for literal in ["\"startup_failure\"", "\"action_required\""] {
                assert!(
                    !prod.contains(literal),
                    "duplicate CI failure conclusion literal {literal} in `{rel}`; call `coord_domain::is_ci_failed`"
                );
            }
        }

        if rel.starts_with("crates/intake/src/") {
            for forbidden in ["fn is_valid_file_id(", "fn json_container_depth("] {
                assert!(
                    !prod.contains(forbidden),
                    "duplicated visual validator `{forbidden}` in `{rel}`; use `coord_domain` visual_validation helpers"
                );
            }
        }

        if rel != "crates/intake/src/paseo/routing.rs" {
            assert!(
                !prod.contains("UUID_NAMESPACE_OID"),
                "duplicate `UUID_NAMESPACE_OID` in `{rel}`; call `coord_intake::paseo::routing::deterministic_message_id`"
            );
            assert!(
                !prod.contains("trait DigestTransport")
                    && !prod.contains("struct PaseoDigestTransport")
                    && !prod.contains("REMOTE_PASEO_SEND_CMD"),
                "legacy duplicate routing/transport construct in `{rel}`; use `paseo::routing`"
            );
        }

        if rel != "crates/intake/src/execution/legacy_import.rs" {
            assert!(
                !prod.contains("\"royalsilkholidays/rsh-erp\"")
                    && !prod.contains("'royalsilkholidays/rsh-erp'"),
                "hardcoded default project literal in `{rel}`; call `resolve_project(...)` instead"
            );
            assert!(
                !prod.contains("fn resolve_project("),
                "duplicate `fn resolve_project` definition in `{rel}`; call `coord_intake::resolve_project`"
            );
            assert!(
                !prod.contains("DEFAULT_PROJECT"),
                "direct `DEFAULT_PROJECT` usage in `{rel}` bypasses env precedence; call `resolve_project(...)`"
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
    let failed_jobs_line = ci_guard
        .lines()
        .find(|line| line.contains("failed_jobs="))
        .expect("hooks/coord-ci-guard.sh must define failed_jobs=");
    let hook_failed_ci = extract_jq_equality_values(failed_jobs_line, "conclusion");
    let rust_failed_ci: BTreeSet<String> = FAILED_CI_CONCLUSIONS
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    assert_eq!(
        hook_failed_ci, rust_failed_ci,
        "hooks/coord-ci-guard.sh failed CI conclusions must match coord_domain::FAILED_CI_CONCLUSIONS exactly"
    );

    let reground =
        fs::read_to_string(root.join("hooks/coord-reground.sh")).expect("read coord-reground.sh");
    assert!(
        reground.contains("kind != 'later'")
            && reground.contains("ref NOT LIKE 'P%'")
            && reground.contains("'active'"),
        "hooks/coord-reground.sh must exclude parked/later OQs and normalize `active` tasks alongside `building`"
    );
    let hook_slots = extract_python_tuple_strings_vec(&reground, "DEFAULT_BRIEFING_SLOTS");
    let rust_slots: Vec<String> = BRIEFING_SLOTS.iter().map(|s| s.label.to_owned()).collect();
    assert_eq!(
        hook_slots, rust_slots,
        "hooks/coord-reground.sh DEFAULT_BRIEFING_SLOTS must match coord_domain::BRIEFING_SLOTS in order"
    );
}

#[test]
fn ratchet_rust_ts_domain_constants_parity() {
    let root = repo_root();
    let domain_ts = fs::read_to_string(root.join("mockup/src/lib/domain-constants.ts"))
        .expect("read domain-constants.ts");
    let summary_ts =
        fs::read_to_string(root.join("mockup/src/lib/summary.ts")).expect("read summary.ts");

    let rust_terminal: BTreeSet<String> = TERMINAL_TASK_STATES
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let ts_terminal = extract_ts_string_array(&domain_ts, "TERMINAL_TASK_STATES");
    assert_eq!(
        ts_terminal, rust_terminal,
        "mockup/src/lib/domain-constants.ts TERMINAL_TASK_STATES drifted from coord_domain"
    );

    let rust_failed_ci: BTreeSet<String> = FAILED_CI_CONCLUSIONS
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let ts_failed_ci = extract_ts_string_array(&domain_ts, "FAILED_CI_CONCLUSIONS");
    assert_eq!(
        ts_failed_ci, rust_failed_ci,
        "mockup/src/lib/domain-constants.ts FAILED_CI_CONCLUSIONS drifted from coord_domain"
    );

    let rust_slots: Vec<String> = BRIEFING_SLOTS.iter().map(|s| s.label.to_owned()).collect();
    let ts_slots = extract_ts_string_array_vec(&summary_ts, "BRIEFING_SLOTS");
    assert_eq!(
        ts_slots, rust_slots,
        "mockup/src/lib/summary.ts BRIEFING_SLOTS drifted from coord_domain (order or entries)"
    );

    for failed in FAILED_CI_CONCLUSIONS {
        assert!(
            REQUIRED_CI_COMPLETED_CONCLUSIONS.contains(failed),
            "REQUIRED_CI_COMPLETED_CONCLUSIONS must include every FAILED_CI_CONCLUSIONS value ({failed})"
        );
    }
    let github_sync = fs::read_to_string(root.join("crates/domain/src/github_sync.rs"))
        .expect("read github_sync.rs");
    let github_sync_code = strip_rust_comments_and_literals(&strip_rust_cfg_test(&github_sync));
    assert!(
        github_sync_code.contains("is_ci_failed("),
        "crates/domain/src/github_sync.rs must delegate CI failure checks to coord_domain::is_ci_failed"
    );
}

#[test]
fn ratchet_rust_ts_explainer_parity() {
    let root = repo_root();
    let explainer_ts = fs::read_to_string(root.join("mockup/src/questions/explainer.ts"))
        .expect("read explainer.ts");

    assert_eq!(
        extract_ts_const_str(&explainer_ts, "EXPLAINER_SCHEMA_VERSION"),
        EXPLAINER_SCHEMA_VERSION,
        "explainer.ts EXPLAINER_SCHEMA_VERSION drifted from coord_domain"
    );
    assert_eq!(
        extract_ts_const_usize(&explainer_ts, "MAX_EXPLAINER_BYTES"),
        EXPLAINER_MAX_BYTES
    );
    assert_eq!(
        extract_ts_const_usize(&explainer_ts, "MAX_EXPLAINER_BLOCKS"),
        EXPLAINER_MAX_BLOCKS
    );
    assert_eq!(
        extract_ts_const_usize(&explainer_ts, "MAX_EXPLAINER_NODES"),
        EXPLAINER_MAX_NODES
    );
    assert_eq!(
        extract_ts_const_usize(&explainer_ts, "MAX_EXPLAINER_RAW_DEPTH"),
        EXPLAINER_MAX_DEPTH
    );
    let rust_explainer_blocks: BTreeSet<String> = EXPLAINER_BLOCK_TYPES
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let ts_explainer_blocks = extract_ts_object_keys(&explainer_ts, "const BLOCK_SCHEMAS");
    assert_eq!(
        ts_explainer_blocks, rust_explainer_blocks,
        "explainer.ts BLOCK_SCHEMAS drifted from coord_domain::EXPLAINER_BLOCK_TYPES"
    );
}

#[test]
fn ratchet_rust_ts_study_visual_constants_parity() {
    let root = repo_root();
    let studies_ts =
        fs::read_to_string(root.join("mockup/src/lib/studies.ts")).expect("read studies.ts");

    assert_eq!(
        extract_ts_const_str(&studies_ts, "STUDY_VISUAL_SCHEMA"),
        STUDY_VISUAL_SCHEMA_VERSION
    );
    for (ts_name, rust_val) in [
        ("STUDY_VISUAL_MAX_BYTES", STUDY_VISUAL_MAX_BYTES),
        ("STUDY_VISUAL_MIN_BLOCKS", STUDY_VISUAL_MIN_BLOCKS),
        ("STUDY_VISUAL_MAX_BLOCKS", STUDY_VISUAL_MAX_BLOCKS),
        ("STUDY_VISUAL_MAX_DEPTH", STUDY_VISUAL_MAX_DEPTH),
        ("STUDY_VISUAL_MAX_NODES", STUDY_VISUAL_MAX_NODES),
        ("STUDY_SUMMARY_MAX_CHARS", STUDY_SUMMARY_MAX_CHARS),
        (
            "STUDY_RECOMMENDATION_MAX_CHARS",
            STUDY_RECOMMENDATION_MAX_CHARS,
        ),
        ("STUDY_NARRATIVE_MAX_CHARS", STUDY_NARRATIVE_MAX_CHARS),
    ] {
        assert_eq!(
            extract_ts_const_usize(&studies_ts, ts_name),
            rust_val,
            "studies.ts {ts_name} drifted from coord_domain"
        );
    }

    let rust_study_blocks: BTreeSet<String> = STUDY_VISUAL_BLOCK_TYPES
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    assert_eq!(
        extract_ts_string_array(&studies_ts, "STUDY_VISUAL_BLOCK_TYPES"),
        rust_study_blocks
    );
}

#[test]
fn ratchet_rust_ts_study_enums_parity() {
    let root = repo_root();
    let studies_ts =
        fs::read_to_string(root.join("mockup/src/lib/studies.ts")).expect("read studies.ts");

    let rust_study_kinds: BTreeSet<String> = StudyKind::ALL
        .iter()
        .map(|k| k.as_str().to_owned())
        .collect();
    assert_eq!(
        extract_ts_string_array(&studies_ts, "STUDY_KINDS"),
        rust_study_kinds
    );

    let rust_study_domains: BTreeSet<String> = StudyDomain::ALL
        .iter()
        .map(|d| d.as_str().to_owned())
        .collect();
    assert_eq!(
        extract_ts_string_array(&studies_ts, "STUDY_DOMAINS"),
        rust_study_domains
    );

    let rust_study_statuses: BTreeSet<String> = StudyStatus::ALL
        .iter()
        .map(|s| s.as_str().to_owned())
        .collect();
    assert_eq!(
        extract_ts_string_array(&studies_ts, "STUDY_STATUSES"),
        rust_study_statuses
    );

    let rust_severities: BTreeSet<String> = StudyFindingSeverity::ALL
        .iter()
        .map(|s| s.as_str().to_owned())
        .collect();
    assert_eq!(
        extract_ts_string_array(&studies_ts, "FINDING_SEVERITIES"),
        rust_severities
    );

    let rust_finding_statuses: BTreeSet<String> = StudyFindingStatus::ALL
        .iter()
        .map(|s| s.as_str().to_owned())
        .collect();
    assert_eq!(
        extract_ts_string_array(&studies_ts, "FINDING_STATUSES"),
        rust_finding_statuses
    );
}

fn extract_ts_const_str(src: &str, name: &str) -> String {
    let needle = format!("export const {name} = \"");
    let start = src
        .find(&needle)
        .unwrap_or_else(|| panic!("missing `{needle}` in TS source"))
        + needle.len();
    let rest = &src[start..];
    let end = rest
        .find('"')
        .unwrap_or_else(|| panic!("unterminated string `{name}` in TS source"));
    rest[..end].to_owned()
}

fn extract_ts_const_usize(src: &str, name: &str) -> usize {
    let needle = format!("export const {name} = ");
    let start = src
        .find(&needle)
        .unwrap_or_else(|| panic!("missing `{needle}` in TS source"))
        + needle.len();
    let line = src[start..]
        .lines()
        .next()
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim();
    let mut product: usize = 1;
    for factor in line.split('*') {
        let parsed: usize = factor
            .trim()
            .replace('_', "")
            .parse()
            .unwrap_or_else(|e| panic!("cannot parse TS constant `{name}` (`{line}`): {e}"));
        product = product.checked_mul(parsed).expect("constant overflow");
    }
    product
}

fn extract_ts_object_keys(src: &str, prefix: &str) -> BTreeSet<String> {
    let start = src
        .find(prefix)
        .unwrap_or_else(|| panic!("missing `{prefix}` in TS source"));
    let after_brace = src[start..]
        .find('{')
        .unwrap_or_else(|| panic!("missing opening brace for `{prefix}`"))
        + start
        + 1;
    let body = &src[after_brace..];
    let end = body
        .find('}')
        .unwrap_or_else(|| panic!("missing closing brace for `{prefix}`"));
    body[..end]
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            let (key, _) = trimmed.split_once(':')?;
            let key = key.trim().trim_matches('"');
            (!key.is_empty()).then(|| key.to_owned())
        })
        .collect()
}

fn extract_ts_string_array_vec(src: &str, name: &str) -> Vec<String> {
    let needle = format!("export const {name} = [");
    let start = src
        .find(&needle)
        .unwrap_or_else(|| panic!("missing `{needle}` in TS source"))
        + needle.len();
    let rest = &src[start..];
    let end = rest
        .find(']')
        .unwrap_or_else(|| panic!("unterminated array `{name}` in TS source"));
    extract_double_quoted_strings(&rest[..end])
}

fn extract_ts_string_array(src: &str, name: &str) -> BTreeSet<String> {
    extract_ts_string_array_vec(src, name).into_iter().collect()
}

fn extract_jq_equality_values(src: &str, field: &str) -> BTreeSet<String> {
    let needle = format!(".{field} == \"");
    let mut out = BTreeSet::new();
    let mut rest = src;
    while let Some(idx) = rest.find(&needle) {
        let after = &rest[idx + needle.len()..];
        if let Some(end) = after.find('"') {
            out.insert(after[..end].to_owned());
            rest = &after[end + 1..];
        } else {
            break;
        }
    }
    out
}

fn extract_python_tuple_strings_vec(src: &str, name: &str) -> Vec<String> {
    let needle = format!("{name} = (");
    let start = src
        .find(&needle)
        .unwrap_or_else(|| panic!("missing `{needle}` in Python source"))
        + needle.len();
    let rest = &src[start..];
    let end = rest
        .find(')')
        .unwrap_or_else(|| panic!("unterminated tuple `{name}` in Python source"));
    extract_double_quoted_strings(&rest[..end])
}

fn extract_double_quoted_strings(slice: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = slice;
    while let Some(start) = rest.find('"') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('"') else {
            break;
        };
        out.push(after[..end].to_owned());
        rest = &after[end + 1..];
    }
    out
}

#[test]
fn strip_rust_cfg_test_keeps_production_code_after_cfg_test_helpers() {
    let synthetic = r##"
fn before() {}

#[cfg(test)]
fn helper_with_braces() -> &'static str {
    let fake_brace = "}";
    let raw = r#"still inside } test helper"#;
    let ch = '}';
    /* nested /* } */ comment */
    if !fake_brace.is_empty() && !raw.is_empty() && ch == '}' {
        return "sqlx::query(\"SELECT 1\")";
    }
    ""
}

#[cfg(test)]
use std::collections::HashMap;

fn prod_after_helper() {
    let _ = sqlx::query("SELECT * FROM leaked_in_prod");
}

#[cfg(test)]
mod tests {
    fn ignored() {
        let _ = sqlx::query("SELECT * FROM test_only");
    }
}
"##;

    let stripped = strip_rust_cfg_test(synthetic);
    assert!(
        stripped.contains("fn before()"),
        "production code before #[cfg(test)] must remain visible"
    );
    assert!(
        stripped.contains("fn prod_after_helper()") && stripped.contains("sqlx::query("),
        "production code after #[cfg(test)] helper must remain visible so banned patterns are caught: {stripped}"
    );
    assert!(
        !stripped.contains("helper_with_braces")
            && !stripped.contains("SELECT 1")
            && !stripped.contains("HashMap")
            && !stripped.contains("test_only"),
        "#[cfg(test)] items must be stripped: {stripped}"
    );
}

#[test]
fn strip_rust_cfg_test_handles_struct_fields_enum_variants_and_cfg_all_test() {
    let synthetic = r#"
struct WithField {
    #[cfg(test)]
    probe: std::collections::BTreeMap<String, bool>,
    live: bool,
}
fn prod_after_struct_field() {
    let _ = std::fs::read("caught");
}

struct WithTrailingField {
    live: bool,
    #[cfg(test)]
    last_probe: bool
}
fn prod_after_trailing_field() {
    let _ = sqlx::query("SELECT 2");
}

enum MixedEnum {
    Alpha,
    #[cfg(test)]
    TestTuple(u32),
    #[cfg(test)]
    TestStruct { x: i32 },
    Beta,
}
fn prod_after_enum_variants() {
    let _ = sqlx::query("SELECT 3");
}

#[cfg(all(test, unix))]
fn unix_test_helper() {
    let _ = sqlx::query("SELECT 99");
}
fn prod_after_cfg_all_test() {
    let _ = sqlx::query("SELECT 4");
}

#[cfg(not(test))]
fn prod_only_fn() {}

#[cfg(any(test, feature = "extra"))]
fn dual_fn() {}

fn comparison_let_counterexample(a: u8, b: u8) -> bool {
    #[cfg(test)]
    let small = a < b;
    let _ = std::fs::read("from_let_counterexample");
    a > b
}

fn guarded_match_arm_counterexample(x: u8, a: u8, b: u8) -> u8 {
    match x {
        #[cfg(test)]
        0 if a < b => 1,
        _ if a > b => {
            let _ = std::fs::read("from_match_arm_counterexample");
            2
        }
        _ => 3,
    }
}
"#;

    let stripped = strip_rust_cfg_test(synthetic);
    for must_keep in [
        "live: bool",
        "fn prod_after_struct_field()",
        "std::fs::read(\"caught\")",
        "fn prod_after_trailing_field()",
        "SELECT 2",
        "Beta,",
        "fn prod_after_enum_variants()",
        "SELECT 3",
        "fn prod_after_cfg_all_test()",
        "SELECT 4",
        "fn prod_only_fn()",
        "fn dual_fn()",
        "std::fs::read(\"from_let_counterexample\")",
        "std::fs::read(\"from_match_arm_counterexample\")",
    ] {
        assert!(
            stripped.contains(must_keep),
            "expected `{must_keep}` to remain visible after stripping #[cfg(test)]:\n{stripped}"
        );
    }
    for must_strip in [
        "probe:",
        "last_probe",
        "TestTuple",
        "TestStruct",
        "unix_test_helper",
        "SELECT 99",
        "let small = a < b;",
        "0 if a < b => 1,",
    ] {
        assert!(
            !stripped.contains(must_strip),
            "expected `{must_strip}` to be stripped:\n{stripped}"
        );
    }
}
