//! Tear drives overlapping deliveries, handoffs and claims through the CLI.
mod grant;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Stdio};
use tear_host::{
    Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, parallel_round, serve_tests,
};
use tempfile::TempDir;

#[derive(Clone, Copy)]
enum Trial {
    Capture,
    Attach,
    Grant,
}

fn issue(problem: impl std::fmt::Display) -> Failure {
    Failure::assert("cli", problem.to_string())
}

fn run(trial: Trial, dir: &Path, position: Option<u8>) -> Result<Value, Failure> {
    match (trial, position) {
        (Trial::Capture, Some(n)) => invoke(
            dir,
            &["capture"],
            Some(
                &json!({"source":"inbox","position":n,"id":format!("m{n}"),"text":"Same wording"}),
            ),
        ),
        (Trial::Capture, None) => invoke(dir, &["inbox"], None),
        (Trial::Attach, Some(n)) => invoke(
            dir,
            &["admin"],
            Some(&json!({"kind":"attach","session":format!("session-{n}")})),
        ),
        (Trial::Attach, None) => invoke(dir, &["rotation"], None),
        (Trial::Grant, Some(n)) => grant::claim(dir, n),
        (Trial::Grant, None) => grant::status(dir),
    }
}

fn invoke(dir: &Path, args: &[&str], input: Option<&Value>) -> Result<Value, Failure> {
    let exe = std::env::current_exe().map_err(issue)?;
    let binary = exe
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| issue("expected target/debug/examples"))?
        .join("coord");
    let mut child = Command::new(binary)
        .arg(dir.join("trial.db"))
        .args(args)
        .env_remove("COORD_CRASH")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(issue)?;
    if let Some(msg) = input {
        serde_json::to_writer(
            child.stdin.take().ok_or_else(|| issue("missing stdin"))?,
            msg,
        )
        .map_err(issue)?;
    }
    let output = child.wait_with_output().map_err(issue)?;
    if !output.status.success() {
        if args == ["admin"]
            && output.status.code() == Some(1)
            && let Ok(reply) = serde_json::from_slice::<Value>(&output.stdout)
            && reply["error"] == "denied"
        {
            return Ok(reply);
        }
        return Err(issue(format!(
            "{} {}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        )));
    }
    serde_json::from_slice(&output.stdout).map_err(issue)
}

impl Host for Trial {
    type App = TempDir;
    type Action = u8;
    type Reply = Value;
    type Snap = ();

    fn open(&self, _: &HostCtx) -> Result<TempDir, Failure> {
        let dir = tempfile::tempdir().map_err(issue)?;
        if matches!(self, Self::Grant) {
            grant::prepare(dir.path())?;
        }
        Ok(dir)
    }

    fn act(&self, db: &mut TempDir, n: u8, _: &HostCtx) -> Result<Value, Failure> {
        run(*self, db.path(), Some(n))
    }

    fn round(&self, db: &mut TempDir, ns: Vec<u8>, _: &HostCtx) -> Result<Vec<Value>, Failure> {
        parallel_round(db, ns, |dir, n| run(*self, dir.path(), Some(n)))
    }
}

#[derive(Default, serde::Serialize)]
struct Model {
    seen: BTreeSet<u8>,
    winner: Option<u8>,
    fresh_grants: usize,
}

impl Test for Trial {
    type State = Model;
    type Action = u8;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: match self {
                Self::Capture => "capture",
                Self::Attach => "handoff",
                Self::Grant => "grant",
            }
            .into(),
            description: Some(
                match self {
                    Self::Capture => "Duplicate and reordered source events",
                    Self::Attach => "Overlapping and repeated candidate connections",
                    Self::Grant => "One slot shared by competing workers and replayed claims",
                }
                .into(),
            ),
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
        Hosts::new().host("coord", *self)
    }
    fn state(&self) -> Self::State {
        Model::default()
    }

    fn choices(&self, _: &World<'_, Self::State>) -> Vec<Choice<u8>> {
        (1..=4).map(Choice::exact).collect()
    }

    fn act(&self, w: &mut World<'_, Self::State>, n: u8) -> Result<(), Failure> {
        w.state.seen.insert(n);
        w.send("coord", n);
        if matches!(self, Self::Grant) {
            let competitor = w
                .state
                .winner
                .filter(|winner| *winner != n)
                .unwrap_or(n % 4 + 1);
            w.send("coord", competitor);
        }
        Ok(())
    }

    fn reply(
        &self,
        w: &mut World<'_, Self::State>,
        sent: &tear_host::Sent,
        reply: Value,
    ) -> Result<(), Failure> {
        if matches!(self, Self::Grant) {
            w.state.fresh_grants +=
                grant::check_reply(&mut w.state.winner, sent.decode()?, &reply)?;
        }
        Ok(())
    }

    fn check(&self, w: &World<'_, Self::State>) -> Result<(), Failure> {
        if w.state.seen.is_empty() {
            return Ok(());
        }
        let view = run(*self, w.app::<TempDir>("coord").path(), None)?;
        if matches!(self, Self::Grant) {
            if w.state.fresh_grants != 1 {
                return Err(Failure::assert(
                    "exactly-one-original-grant",
                    format!("{} originals", w.state.fresh_grants),
                ));
            }
            return grant::check_status(w.state.winner, &view);
        }
        if matches!(self, Self::Attach) {
            if view["latest"] != json!(w.state.seen.len())
                || view["candidate"]["generation"] != json!(w.state.seen.len())
                || !view["active"].is_null()
            {
                return Err(Failure::assert(
                    "one-generation-per-new-session",
                    format!("{view} for {:?}", w.state.seen),
                ));
            }
            return Ok(());
        }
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
            .seen
            .iter()
            .map(|&n| Some(u64::from(n)))
            .collect::<Vec<_>>();
        if actual != expected {
            return Err(Failure::assert(
                "one-receipt-per-event",
                format!("{actual:?} expected {expected:?}"),
            ));
        }
        let cursor = (1..=4).take_while(|n| w.state.seen.contains(n)).count();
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
    serve_tests(vec![
        Box::new(Trial::Capture),
        Box::new(Trial::Attach),
        Box::new(Trial::Grant),
    ])
}
