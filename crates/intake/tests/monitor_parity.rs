//! Integration parity tests for Slice 2a: monitor loop, `ci.history` + flags preservation,
//! real once-per-cycle placement metrics, fail-closed degradation, and atomic `0600` primary writes.

use std::collections::BTreeMap;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use coord_domain::{FetchedClosedPr, FetchedOpenPr};
use coord_intake::{
    CommitInclusion, FleetObserverConfig, GitHubClient, WatchConfig, WatchMode, ci_health,
    observe_fleet, run_watch_cycle_with_client,
};
use serde_json::{Value, json};
use tempfile::tempdir;
use tokio::sync::{Mutex, MutexGuard};

static ENV_LOCK: Mutex<()> = Mutex::const_new(());

struct EnvScope {
    _lock: MutexGuard<'static, ()>,
    saved: Vec<(String, Option<String>)>,
}

impl EnvScope {
    async fn acquire() -> Self {
        Self {
            _lock: ENV_LOCK.lock().await,
            saved: Vec::new(),
        }
    }

    fn set(&mut self, key: &str, value: &str) {
        if !self.saved.iter().any(|(k, _)| k == key) {
            self.saved.push((key.to_owned(), std::env::var(key).ok()));
        }
        // SAFETY: `ENV_LOCK` serializes all environment mutations within this test binary.
        unsafe { std::env::set_var(key, value) };
    }

    fn remove(&mut self, key: &str) {
        if !self.saved.iter().any(|(k, _)| k == key) {
            self.saved.push((key.to_owned(), std::env::var(key).ok()));
        }
        // SAFETY: `ENV_LOCK` serializes all environment mutations within this test binary.
        unsafe { std::env::remove_var(key) };
    }

    fn prepend_path(&mut self, dir: &Path) {
        let current = std::env::var("PATH").unwrap_or_default();
        let next = format!("{}:{current}", dir.display());
        self.set("PATH", &next);
    }
}

impl Drop for EnvScope {
    fn drop(&mut self) {
        for (key, prev) in self.saved.iter().rev() {
            match prev {
                Some(val) => {
                    // SAFETY: `ENV_LOCK` is held until `self._lock` drops after this loop.
                    unsafe { std::env::set_var(key, val) };
                }
                None => {
                    // SAFETY: `ENV_LOCK` is held until `self._lock` drops after this loop.
                    unsafe { std::env::remove_var(key) };
                }
            }
        }
    }
}

struct EmptyGitHub;

impl GitHubClient for EmptyGitHub {
    fn list_open_prs(&self, _repo: &str, _limit: usize) -> Result<Vec<FetchedOpenPr>, String> {
        Ok(Vec::new())
    }

    fn view_pr(&self, _repo: &str, number: i64) -> Result<FetchedClosedPr, String> {
        Err(format!("unexpected view_pr({number})"))
    }

    fn compare_commit_included(
        &self,
        _repo: &str,
        _merged_sha: &str,
        _deploy_sha: &str,
    ) -> Result<CommitInclusion, String> {
        Ok(CommitInclusion::NotIncluded)
    }
}

fn write_executable(path: &Path, script: &str) {
    fs::write(path, script).expect("write script");
    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).expect("chmod 0700");
}

fn install_fake_ssh(bin_dir: &Path, body: &str) -> PathBuf {
    let ssh_path = bin_dir.join("ssh");
    let script = format!(
        "#!/bin/sh\nset -eu\nHOST=\"\"\nwhile [ $# -gt 0 ]; do\n  case \"$1\" in\n    -T) shift ;;\n    -o) shift 2 ;;\n    *) HOST=\"$1\"; break ;;\n  esac\ndone\n{body}\n"
    );
    write_executable(&ssh_path, &script);
    ssh_path
}

fn probe_lines(mem_kb: u64, disk_mib: u64, ci_json: Option<&str>) -> String {
    let mut lines = vec![
        "cpu 100 0 100 800 0 0 0 0".to_owned(),
        "cpu 110 0 110 880 0 0 0 0".to_owned(),
        format!("MemAvailable: {mem_kb} kB"),
        r#"[["11111111-0000-0000-0000-000000000000","WPAR1","running","codex"]]"#.to_owned(),
        format!("[{disk_mib}, 0]"),
        "[]".to_owned(),
    ];
    if let Some(ci) = ci_json {
        lines.push(ci.to_owned());
    }
    lines.join("\\n")
}

fn worker_by_host<'a>(doc: &'a Value, host: &str) -> &'a Value {
    doc["observers"]["workers"]
        .as_array()
        .expect("workers array")
        .iter()
        .find(|w| w["host"] == host)
        .expect("worker host entry")
}

fn seed_prior_ci_monitor(path: &Path, now_secs: i64) {
    let prior_history: Vec<Value> = (1..=31)
        .map(|i| {
            json!({
                "at": now_secs - i * 60,
                "host": "pat-dev-ts",
                "flags": ["Heavy test overlap"]
            })
        })
        .collect();
    fs::write(
        path,
        json!({
            "at": now_secs - 60,
            "ci": {
                "at": now_secs - 60,
                "hosts": {
                    "pat-dev-ts": {"at": now_secs - 60, "state": "clear", "flags": []},
                    "pat-dev2-ts": {
                        "at": now_secs - 60,
                        "state": "clear",
                        "flags": [],
                        "baseline": {"epoch": "292b1b345fa47d8f", "kills": 3}
                    },
                    "pat-dev3-ts": {
                        "at": now_secs - 60,
                        "state": "defer-heavy",
                        "flags": ["Low available memory"]
                    }
                },
                "history": prior_history
            }
        })
        .to_string(),
    )
    .expect("write prior monitor");
}

fn three_host_config(placement_cmd: Option<String>) -> FleetObserverConfig {
    FleetObserverConfig {
        observe_hosts: vec![
            "pat-dev-ts".to_owned(),
            "pat-dev2-ts".to_owned(),
            "pat-dev3-ts".to_owned(),
        ],
        jumps: BTreeMap::from([("pat-dev2-ts".to_owned(), "pat-dev-ts".to_owned())]),
        ci_hosts: BTreeMap::from([
            ("pat-dev-ts".to_owned(), Some("ci.slice".to_owned())),
            ("pat-dev2-ts".to_owned(), None),
            ("pat-dev3-ts".to_owned(), None),
        ]),
        disk_min_gib: BTreeMap::from([
            ("pat-dev-ts".to_owned(), 40),
            ("pat-dev2-ts".to_owned(), 40),
            ("pat-dev3-ts".to_owned(), 40),
        ]),
        placement_routes: BTreeMap::from([
            ("pat-dev-ts".to_owned(), "pat-dev".to_owned()),
            ("pat-dev2-ts".to_owned(), "pat-dev2".to_owned()),
        ]),
        placement_cmd,
        placement_timeout_secs: Some(5),
    }
}

#[tokio::test]
async fn observe_fleet_preserves_ci_history_caps_at_32_and_retains_stale_flags() {
    let dir = tempdir().expect("tempdir");
    let bin_dir = dir.path().join("bin");
    fs::create_dir(&bin_dir).expect("mkdir bin");
    let now_secs = 1_797_484_600_i64;

    let low_mem_ci = r#"{"total":32000,"unreadable":0,"tests":[["Rsh.Erp.Api.Tests",1,8500,1]]}"#;
    let oom_ci = r#"{"total":32000,"unreadable":0,"tests":[],"slice":{"epoch":"292b1b345fa47d8f","limit":20000,"anon":1000,"kills":5}}"#;
    let ssh_body = format!(
        "case \"$HOST\" in\n  pat-dev-ts) printf '{}\\n' ;;\n  pat-dev2-ts) printf '{}\\n' ;;\n  pat-dev3-ts) exit 255 ;;\n  *) exit 1 ;;\nesac",
        probe_lines(2_000 * 1024, 80_000, Some(low_mem_ci)),
        probe_lines(24_000 * 1024, 80_000, Some(oom_ci))
    );
    install_fake_ssh(&bin_dir, &ssh_body);

    let prior_path = dir.path().join("coord.sqlite.monitor.json");
    seed_prior_ci_monitor(&prior_path, now_secs);
    let mut config = three_host_config(None);
    config.jumps.clear();
    config.placement_routes.clear();
    config.ci_hosts = BTreeMap::from([
        ("pat-dev-ts".to_owned(), None),
        ("pat-dev2-ts".to_owned(), Some("ci.slice".to_owned())),
        ("pat-dev3-ts".to_owned(), None),
    ]);

    let (first, second) = {
        let mut env = EnvScope::acquire().await;
        env.prepend_path(&bin_dir);
        let r1 = observe_fleet(config.clone(), prior_path.to_str(), now_secs).await;
        assert!(r1.succeeded(), "{}", r1.json());
        fs::write(&prior_path, r1.json()).expect("persist cycle 1");
        let r2 = observe_fleet(config, prior_path.to_str(), now_secs + 60).await;
        assert!(r2.succeeded(), "{}", r2.json());
        (
            serde_json::from_str::<Value>(r1.json()).expect("cycle 1 json"),
            serde_json::from_str::<Value>(r2.json()).expect("cycle 2 json"),
        )
    };

    let history = first["ci"]["history"].as_array().expect("history array");
    assert_eq!(history.len(), 32);
    assert_eq!(history[0]["at"], now_secs);
    let dev3_flags = first["ci"]["hosts"]["pat-dev3-ts"]["flags"]
        .as_array()
        .expect("dev3 flags");
    assert!(dev3_flags.contains(&json!("CI readings unavailable")));
    assert!(dev3_flags.contains(&json!("Low available memory")));

    let second_history = second["ci"]["history"].as_array().expect("cycle 2 history");
    assert_eq!(second_history.len(), 32);
    assert!(
        !second_history
            .iter()
            .any(|e| e["at"] == now_secs + 60 && e["host"] == "pat-dev-ts")
    );

    let health_reply = ci_health(&first.to_string(), now_secs + 10);
    assert!(health_reply.succeeded());
    let health_doc: Value = serde_json::from_str(health_reply.json()).expect("ci_health json");
    assert_eq!(health_doc["liveness"], "live");
}

#[tokio::test]
async fn observe_fleet_runs_placement_once_per_cycle_and_joins_real_metrics() {
    let dir = tempdir().expect("tempdir");
    let bin_dir = dir.path().join("bin");
    fs::create_dir(&bin_dir).expect("mkdir bin");
    let now_secs = 1_797_485_000_i64;

    let clear_slice_ci = r#"{"total":64000,"unreadable":0,"tests":[],"slice":{"epoch":"292b1b345fa47d8f","limit":20000,"anon":500,"kills":0}}"#;
    let clear_plain_ci = r#"{"total":64000,"unreadable":0,"tests":[]}"#;
    let ssh_body = format!(
        "case \"$HOST\" in\n  pat-dev-ts) printf '{}\\n' ;;\n  pat-dev2-ts) printf '{}\\n' ;;\n  pat-dev3-ts) printf '{}\\n' ;;\n  *) exit 1 ;;\nesac",
        probe_lines(48_000 * 1024, 90_000, Some(clear_slice_ci)),
        probe_lines(48_000 * 1024, 90_000, Some(clear_plain_ci)),
        probe_lines(48_000 * 1024, 90_000, Some(clear_plain_ci))
    );
    install_fake_ssh(&bin_dir, &ssh_body);

    let calls_log = dir.path().join("placement.calls");
    let launcher = dir.path().join("launch-worker");
    let cap_json = json!({
        "pat-dev": {"active": 1, "cap": 4, "heavy": 0, "slots": 4, "cores": 24, "swap_pct": 5, "reasons": []},
        "pat-dev2": {"active": 5, "cap": 4, "heavy": 4, "slots": 4, "cores": 24, "swap_pct": 65, "reasons": ["worker cap", "heavy slots busy"]}
    });
    write_executable(
        &launcher,
        &format!(
            "#!/bin/sh\nset -eu\ntest \"$1\" = --capacity-json\necho call >> '{}'\nprintf '%s\\n' '{}'\n",
            calls_log.display(),
            cap_json
        ),
    );

    let config = three_host_config(Some(launcher.to_string_lossy().into_owned()));
    let reply = {
        let mut env = EnvScope::acquire().await;
        env.prepend_path(&bin_dir);
        observe_fleet(config, None, now_secs).await
    };
    assert!(reply.succeeded(), "{}", reply.json());
    let call_lines = fs::read_to_string(&calls_log).expect("read calls log");
    assert_eq!(call_lines.lines().count(), 1, "once per cycle");

    let doc: Value = serde_json::from_str(reply.json()).expect("valid json");
    assert!(doc.get("placementFailed").is_none());

    let dev1 = &worker_by_host(&doc, "pat-dev-ts")["placement"];
    assert_eq!(dev1["name"], "pat-dev");
    assert_eq!(dev1["active"], 1);
    assert_eq!(dev1["cap"], 4);
    assert_eq!(dev1["heavy"], 0);
    assert_eq!(dev1["slots"], 4);
    assert_eq!(dev1["cores"], 24);
    assert_eq!(dev1["swap_pct"], 5);
    assert_eq!(dev1["group"], "ci.slice");
    assert_eq!(dev1["reasons"], json!([]));

    let dev2 = &worker_by_host(&doc, "pat-dev2-ts")["placement"];
    assert_eq!(dev2["jump"], "pat-dev-ts");
    assert_eq!(dev2["swap_pct"], 65);
    let dev2_reasons = dev2["reasons"].as_array().expect("dev2 reasons");
    assert!(dev2_reasons.contains(&json!("worker cap")));
    assert!(dev2_reasons.contains(&json!("heavy slots busy")));
    assert!(dev2_reasons.contains(&json!("swap busy (65%)")));

    let dev3 = &worker_by_host(&doc, "pat-dev3-ts")["placement"];
    assert_eq!(dev3["name"], "pat-dev3");
    assert!(
        dev3["reasons"]
            .as_array()
            .expect("dev3 reasons")
            .contains(&json!("capacity unknown"))
    );

    let health_reply = ci_health(reply.json(), now_secs + 5);
    assert!(health_reply.succeeded());
    let health_doc: Value = serde_json::from_str(health_reply.json()).expect("ci_health");
    assert_eq!(health_doc["unified_admissible"], json!(["pat-dev"]));
    assert!(
        health_doc["checks"]
            .as_array()
            .expect("checks")
            .iter()
            .any(|c| c["id"] == "host-overcap/pat-dev2")
    );
}

#[tokio::test]
async fn observe_fleet_fails_closed_with_placement_failed_on_timeout_or_error() {
    let dir = tempdir().expect("tempdir");
    let bin_dir = dir.path().join("bin");
    fs::create_dir(&bin_dir).expect("mkdir bin");
    let now_secs = 1_797_485_200_i64;

    let clear_ci = r#"{"total":64000,"unreadable":0,"tests":[]}"#;
    let ssh_body = format!(
        "printf '{}\\n'",
        probe_lines(48_000 * 1024, 90_000, Some(clear_ci))
    );
    install_fake_ssh(&bin_dir, &ssh_body);

    let slow_launcher = dir.path().join("slow-launcher");
    write_executable(&slow_launcher, "#!/bin/sh\nsleep 5\n");

    let base_config = FleetObserverConfig {
        observe_hosts: vec!["pat-dev-ts".to_owned()],
        jumps: BTreeMap::new(),
        ci_hosts: BTreeMap::from([("pat-dev-ts".to_owned(), None)]),
        disk_min_gib: BTreeMap::from([("pat-dev-ts".to_owned(), 40)]),
        placement_routes: BTreeMap::from([("pat-dev-ts".to_owned(), "pat-dev".to_owned())]),
        placement_cmd: Some(slow_launcher.to_string_lossy().into_owned()),
        placement_timeout_secs: Some(1),
    };

    let (timed_out, missing) = {
        let mut env = EnvScope::acquire().await;
        env.prepend_path(&bin_dir);
        let r1 = observe_fleet(base_config.clone(), None, now_secs).await;
        let mut bad_cfg = base_config;
        bad_cfg.placement_cmd = Some(
            dir.path()
                .join("missing-launcher")
                .to_string_lossy()
                .into_owned(),
        );
        let r2 = observe_fleet(bad_cfg, None, now_secs).await;
        (r1, r2)
    };

    for reply in [timed_out, missing] {
        assert!(reply.succeeded(), "{}", reply.json());
        let doc: Value = serde_json::from_str(reply.json()).expect("valid json");
        assert_eq!(doc["placementFailed"], true);
        let reasons = worker_by_host(&doc, "pat-dev-ts")["placement"]["reasons"]
            .as_array()
            .expect("reasons");
        assert!(reasons.contains(&json!("capacity unknown")));
    }
}

#[tokio::test]
async fn watch_cycle_writes_primary_0600_monitor_json_and_preserves_shadow_mode() {
    let dir = tempdir().expect("tempdir");
    let bin_dir = dir.path().join("bin");
    fs::create_dir(&bin_dir).expect("mkdir bin");
    let db_path = dir.path().join("coord.sqlite");
    let primary_path = dir.path().join("coord.sqlite.monitor.json");
    let shadow_path = dir.path().join("coord.sqlite.rust-monitor.json");
    let explicit_path = dir.path().join("custom.monitor.json");
    let now_secs = 1_797_485_400_i64;

    let clear_ci = r#"{"total":64000,"unreadable":0,"tests":[]}"#;
    install_fake_ssh(
        &bin_dir,
        &format!(
            "printf '{}\\n'",
            probe_lines(48_000 * 1024, 90_000, Some(clear_ci))
        ),
    );
    let launcher = dir.path().join("launch-worker");
    write_executable(
        &launcher,
        "#!/bin/sh\nprintf '{\"pat-dev\":{\"active\":1,\"cap\":4,\"heavy\":0,\"slots\":4,\"cores\":24,\"swap_pct\":0,\"reasons\":[]}}\\n'\n",
    );

    let config = WatchConfig::new(
        db_path.to_string_lossy().into_owned(),
        "royalsilkholidays/rsh-erp".to_owned(),
        WatchMode::Once,
    );
    let (shadow_cycle, primary_cycle, explicit_cycle) = {
        let mut env = EnvScope::acquire().await;
        env.prepend_path(&bin_dir);
        env.set("COORD_OBSERVE_HOSTS", "pat-dev-ts");
        env.set("COORD_CI_HOSTS", r#"{"pat-dev-ts":null}"#);
        env.set("COORD_DISK_MIN_GIB", r#"{"pat-dev-ts":40}"#);
        env.set("COORD_PLACEMENT_ROUTES", r#"{"pat-dev-ts":"pat-dev"}"#);
        env.set("COORD_PLACEMENT", &launcher.to_string_lossy());
        env.set("COORD_RUST_MONITOR_OUT", &shadow_path.to_string_lossy());
        env.remove("COORD_RUST_MONITOR_WRITE_PRIMARY");

        let c1 = run_watch_cycle_with_client(&config, 1, now_secs, &EmptyGitHub)
            .await
            .expect("shadow cycle");
        assert!(shadow_path.exists());
        assert!(!primary_path.exists());

        env.set("COORD_RUST_MONITOR_WRITE_PRIMARY", "1");
        env.remove("COORD_RUST_MONITOR_OUT");
        let c2 = run_watch_cycle_with_client(&config, 2, now_secs + 60, &EmptyGitHub)
            .await
            .expect("primary cycle");

        env.remove("COORD_RUST_MONITOR_WRITE_PRIMARY");
        let mut explicit_cfg = config.clone();
        explicit_cfg.monitor_output_path = Some(explicit_path.to_string_lossy().into_owned());
        let c3 = run_watch_cycle_with_client(&explicit_cfg, 3, now_secs + 120, &EmptyGitHub)
            .await
            .expect("explicit cycle");
        (c1, c2, c3)
    };

    assert_eq!(shadow_cycle["rust_fleet"]["ok"], true);
    assert_eq!(primary_cycle["ci_health"]["liveness"], "live");
    assert_eq!(
        primary_cycle["ci_health"]["unified_admissible"],
        json!(["pat-dev"])
    );
    assert_eq!(explicit_cycle["ci_health"]["liveness"], "live");
    for path in [&shadow_path, &primary_path, &explicit_path] {
        assert!(path.exists());
        #[cfg(unix)]
        {
            let mode = fs::metadata(path).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "expected 0600 on {}", path.display());
        }
    }
    let tmp_leftovers: Vec<String> = fs::read_dir(dir.path())
        .expect("read_dir")
        .filter_map(Result::ok)
        .filter(|e| {
            e.path()
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("tmp"))
        })
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(tmp_leftovers.is_empty(), "leftover tmp: {tmp_leftovers:?}");
}

#[test]
fn monitor_stopped_action_uses_runtime_neutral_watch_service_wording() {
    let stopped_snapshot = json!({
        "at": 1_797_479_459_i64,
        "ci": {
            "at": 1_797_479_459_i64,
            "hosts": {
                "pat-dev-ts": {
                    "at": 1_797_479_459_i64,
                    "state": "clear",
                    "flags": []
                }
            },
            "history": []
        }
    })
    .to_string();

    let reply = ci_health(&stopped_snapshot, 1_797_479_459 + 600);
    assert!(reply.succeeded());
    let parsed: Value = serde_json::from_str(reply.json()).expect("valid json");
    let action = parsed["checks"][0]["action"].as_str().expect("action");
    assert!(action.contains("restart the coord watch service"));
    assert!(!action.contains("scripts/watch"));
}

#[tokio::test]
async fn observe_fleet_preserves_prior_at_for_carried_ci_flags_so_they_expire_after_180s() {
    let dir = tempdir().expect("tempdir");
    let bin_dir = dir.path().join("bin");
    fs::create_dir(&bin_dir).expect("mkdir bin");
    let origin_at = 1_797_486_000_i64;

    install_fake_ssh(&bin_dir, "exit 255");
    let prior_path = dir.path().join("coord.sqlite.monitor.json");
    fs::write(
        &prior_path,
        json!({
            "at": origin_at,
            "ci": {
                "at": origin_at,
                "hosts": {
                    "pat-dev3-ts": {
                        "at": origin_at,
                        "state": "defer-heavy",
                        "flags": ["Low available memory"]
                    }
                },
                "history": []
            }
        })
        .to_string(),
    )
    .expect("write prior monitor");

    let config = FleetObserverConfig {
        observe_hosts: vec!["pat-dev3-ts".to_owned()],
        jumps: BTreeMap::new(),
        ci_hosts: BTreeMap::from([("pat-dev3-ts".to_owned(), None)]),
        disk_min_gib: BTreeMap::new(),
        placement_routes: BTreeMap::new(),
        placement_cmd: None,
        placement_timeout_secs: None,
    };

    let (cycle1, cycle2, cycle3) = {
        let mut env = EnvScope::acquire().await;
        env.prepend_path(&bin_dir);
        let r1 = observe_fleet(config.clone(), prior_path.to_str(), origin_at + 60).await;
        assert!(r1.succeeded(), "{}", r1.json());
        fs::write(&prior_path, r1.json()).expect("persist cycle 1");

        let r2 = observe_fleet(config.clone(), prior_path.to_str(), origin_at + 120).await;
        assert!(r2.succeeded(), "{}", r2.json());
        fs::write(&prior_path, r2.json()).expect("persist cycle 2");

        let r3 = observe_fleet(config, prior_path.to_str(), origin_at + 181).await;
        assert!(r3.succeeded(), "{}", r3.json());
        (
            serde_json::from_str::<Value>(r1.json()).expect("c1"),
            serde_json::from_str::<Value>(r2.json()).expect("c2"),
            serde_json::from_str::<Value>(r3.json()).expect("c3"),
        )
    };

    assert_eq!(cycle1["ci"]["hosts"]["pat-dev3-ts"]["at"], origin_at);
    assert!(
        cycle1["ci"]["hosts"]["pat-dev3-ts"]["flags"]
            .as_array()
            .expect("c1 flags")
            .contains(&json!("Low available memory"))
    );
    assert_eq!(cycle2["ci"]["hosts"]["pat-dev3-ts"]["at"], origin_at);
    assert!(
        cycle2["ci"]["hosts"]["pat-dev3-ts"]["flags"]
            .as_array()
            .expect("c2 flags")
            .contains(&json!("Low available memory"))
    );
    assert_eq!(cycle3["ci"]["hosts"]["pat-dev3-ts"]["at"], origin_at + 181);
    assert_eq!(
        cycle3["ci"]["hosts"]["pat-dev3-ts"]["flags"],
        json!(["CI readings unavailable"])
    );
}

#[tokio::test]
async fn observe_fleet_caps_placement_stdout_stream_and_watch_reports_bad_observer_config() {
    let dir = tempdir().expect("tempdir");
    let bin_dir = dir.path().join("bin");
    fs::create_dir(&bin_dir).expect("mkdir bin");
    let now_secs = 1_797_486_500_i64;

    let clear_ci = r#"{"total":64000,"unreadable":0,"tests":[]}"#;
    install_fake_ssh(
        &bin_dir,
        &format!(
            "printf '{}\\n'",
            probe_lines(48_000 * 1024, 90_000, Some(clear_ci))
        ),
    );
    let noisy_launcher = dir.path().join("noisy-launcher");
    write_executable(
        &noisy_launcher,
        "#!/bin/sh\ndd if=/dev/zero bs=65536 count=16 2>/dev/null | tr '\\0' 'a'\n",
    );
    let config = FleetObserverConfig {
        observe_hosts: vec!["pat-dev-ts".to_owned()],
        jumps: BTreeMap::new(),
        ci_hosts: BTreeMap::from([("pat-dev-ts".to_owned(), None)]),
        disk_min_gib: BTreeMap::from([("pat-dev-ts".to_owned(), 40)]),
        placement_routes: BTreeMap::from([("pat-dev-ts".to_owned(), "pat-dev".to_owned())]),
        placement_cmd: Some(noisy_launcher.to_string_lossy().into_owned()),
        placement_timeout_secs: Some(5),
    };

    let db_path = dir.path().join("coord.sqlite");
    let watch_cfg = WatchConfig::new(
        db_path.to_string_lossy().into_owned(),
        "royalsilkholidays/rsh-erp".to_owned(),
        WatchMode::Once,
    );

    let (placement_doc, bad_env_cycle) = {
        let mut env = EnvScope::acquire().await;
        env.prepend_path(&bin_dir);
        let reply = observe_fleet(config, None, now_secs).await;
        assert!(reply.succeeded(), "{}", reply.json());
        let doc = serde_json::from_str::<Value>(reply.json()).expect("valid json");

        env.set("COORD_OBSERVE_HOSTS", "pat-dev-ts");
        env.set("COORD_OBSERVER_JUMPS", "{not-valid-json");
        let cycle = run_watch_cycle_with_client(&watch_cfg, 1, now_secs, &EmptyGitHub)
            .await
            .expect("watch cycle reports bad observer env");
        (doc, cycle)
    };

    assert_eq!(placement_doc["placementFailed"], true);
    assert_eq!(bad_env_cycle["rust_fleet"]["ok"], false);
    assert!(
        bad_env_cycle["rust_fleet"]["error"]
            .as_str()
            .expect("observer error")
            .contains("COORD_OBSERVER_JUMPS")
    );
}
