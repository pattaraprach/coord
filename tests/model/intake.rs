//! Tear drives overlapping deliveries against a fresh file through the actual CLI.
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Stdio};
use tear_host::{
    Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, parallel_round, serve_tests,
};
use tempfile::TempDir;

struct Intake;

fn issue(problem: impl std::fmt::Display) -> Failure {
    Failure::assert("cli", problem.to_string())
}

fn run(dir: &Path, position: Option<u8>) -> Result<Value, Failure> {
    let exe = std::env::current_exe().map_err(issue)?;
    let binary = exe
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| issue("expected target/debug/examples"))?
        .join("coord");
    let mut child = Command::new(binary)
        .arg(dir.join("trial.db"))
        .arg(if position.is_some() {
            "capture"
        } else {
            "inbox"
        })
        .env_remove("COORD_CRASH")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(issue)?;
    if let Some(n) = position {
        let msg = json!({"source":"inbox","position":n,"id":format!("m{n}"),"text":"Same wording"});
        serde_json::to_writer(
            child.stdin.take().ok_or_else(|| issue("missing stdin"))?,
            &msg,
        )
        .map_err(issue)?;
    }
    let output = child.wait_with_output().map_err(issue)?;
    if !output.status.success() {
        return Err(issue(format!(
            "{} {}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        )));
    }
    serde_json::from_slice(&output.stdout).map_err(issue)
}

impl Host for Intake {
    type App = TempDir;
    type Action = u8;
    type Reply = Value;
    type Snap = ();

    fn open(&self, _: &HostCtx) -> Result<TempDir, Failure> {
        tempfile::tempdir().map_err(issue)
    }

    fn act(&self, db: &mut TempDir, n: u8, _: &HostCtx) -> Result<Value, Failure> {
        run(db.path(), Some(n))
    }

    fn round(&self, db: &mut TempDir, ns: Vec<u8>, _: &HostCtx) -> Result<Vec<Value>, Failure> {
        parallel_round(db, ns, |dir, n| run(dir.path(), Some(n)))
    }
}

impl Test for Intake {
    type State = BTreeSet<u8>;
    type Action = u8;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "capture".into(),
            description: Some("Duplicate and reordered source events".into()),
            max_steps: Some(8),
            bug: None,
            services: None,
            hosts: vec!["coord".into()],
            concurrency: Some(2),
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("coord", Intake)
    }
    fn state(&self) -> Self::State {
        BTreeSet::new()
    }

    fn choices(&self, _: &World<'_, Self::State>) -> Vec<Choice<u8>> {
        (1..=4).map(Choice::exact).collect()
    }

    fn act(&self, w: &mut World<'_, Self::State>, n: u8) -> Result<(), Failure> {
        w.state.insert(n);
        w.send("coord", n);
        Ok(())
    }

    fn check(&self, w: &World<'_, Self::State>) -> Result<(), Failure> {
        if w.state.is_empty() {
            return Ok(());
        }
        let view = run(w.app::<TempDir>("coord").path(), None)?;
        let receipts = view["receipts"]
            .as_array()
            .ok_or_else(|| issue("missing receipts"))?;
        let mut actual = receipts
            .iter()
            .map(|r| r["position"].as_u64())
            .collect::<Vec<_>>();
        actual.sort_unstable();
        let expected = w
            .state
            .iter()
            .map(|&n| Some(u64::from(n)))
            .collect::<Vec<_>>();
        if actual != expected {
            return Err(Failure::assert(
                "one-receipt-per-event",
                format!("{actual:?} expected {expected:?}"),
            ));
        }
        let cursor = (1..=4).take_while(|n| w.state.contains(n)).count();
        let observed = &view["sources"][0]["contiguous_position"];
        if observed != &json!(cursor) {
            return Err(Failure::assert(
                "contiguous-cursor",
                format!("{observed} expected {cursor}"),
            ));
        }
        Ok(())
    }
}

fn main() -> std::io::Result<()> {
    serve_tests(vec![Box::new(Intake)])
}
