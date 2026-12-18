//! GitHub sync links a PR to the task its title or branch names instead of minting a
//! duplicate, folds an existing auto-duplicate back into that task, and marks merged PRs
//! that the production head message names as live.

use std::sync::Mutex;

use coord_domain::{DraftStatus, FetchedClosedPr, FetchedOpenPr};
use coord_intake::{CommitInclusion, GitHubClient, sync_github_workboard_with_client, work_cli};
use serde_json::{Value, json};
use tempfile::tempdir;

const REPO: &str = "royalsilkholidays/rsh-erp";
const NOW: i64 = 1_797_480_000;
const HEAD_SHA: &str = "0e21818d0c4d5e6f708192a3b4c5d6e7f8091a2b";
const MERGE_SHA: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678";

/// Fake GitHub: a mutable open PR list, merged PRs for `view_pr`, and an optional production head.
struct FakeGitHub {
    open: Mutex<Vec<FetchedOpenPr>>,
    merged: Vec<i64>,
    head_message: Option<String>,
}

impl FakeGitHub {
    fn new(open: Vec<FetchedOpenPr>) -> Self {
        Self {
            open: Mutex::new(open),
            merged: Vec::new(),
            head_message: None,
        }
    }

    fn set_open(&self, open: Vec<FetchedOpenPr>) {
        *self.open.lock().expect("open lock") = open;
    }
}

impl GitHubClient for FakeGitHub {
    fn list_open_prs(&self, _repo: &str, _limit: usize) -> Result<Vec<FetchedOpenPr>, String> {
        Ok(self.open.lock().expect("open lock").clone())
    }

    fn view_pr(&self, _repo: &str, number: i64) -> Result<FetchedClosedPr, String> {
        if !self.merged.contains(&number) {
            return Err(format!("unexpected view_pr({number})"));
        }
        Ok(FetchedClosedPr {
            number,
            state: "merged".to_owned(),
            title: format!("PR {number}"),
            merged_sha: MERGE_SHA.to_owned(),
            merged_at: "2026-12-17T05:00:00Z".to_owned(),
            branch: format!("fix/pr-{number}"),
            base: "main".to_owned(),
            updated_at: "2026-12-17T05:00:00Z".to_owned(),
        })
    }

    fn compare_commit_included(
        &self,
        _repo: &str,
        _merged_sha: &str,
        _deploy_sha: &str,
    ) -> Result<CommitInclusion, String> {
        Ok(CommitInclusion::NotIncluded)
    }

    fn branch_commit_json(&self, _repo: &str, _git_ref: &str) -> Result<Option<String>, String> {
        Ok(self.head_message.as_ref().map(|message| {
            json!({
                "sha": HEAD_SHA,
                "commit": {
                    "committer": { "date": "2026-12-17T08:41:12Z" },
                    "message": message
                }
            })
            .to_string()
        }))
    }
}

fn open_pr(number: i64, title: &str, branch: &str) -> FetchedOpenPr {
    FetchedOpenPr {
        number,
        title: title.to_owned(),
        draft: DraftStatus::Ready,
        merge_state: "CLEAN".to_owned(),
        checks: "success".to_owned(),
        branch: branch.to_owned(),
        base: "main".to_owned(),
        head_sha: format!("{number:040x}"),
        updated_at: "2026-12-17T03:00:00Z".to_owned(),
    }
}

async fn work(db: &str, args: &[&str]) -> (bool, Value) {
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    let reply = work_cli(db, &args, NOW).await;
    (
        reply.succeeded(),
        serde_json::from_str(reply.json()).expect("work json"),
    )
}

async fn task_ids(db: &str) -> Vec<String> {
    let (_, all) = work(db, &["ls", "all"]).await;
    let mut ids: Vec<String> = all["tasks"]
        .as_array()
        .expect("tasks")
        .iter()
        .map(|t| t["id"].as_str().expect("id").to_owned())
        .collect();
    ids.sort();
    ids
}

async fn shown(db: &str, id: &str) -> Value {
    let (ok, task) = work(db, &["show", id]).await;
    assert!(ok, "{task}");
    task
}

fn pr_numbers(task: &Value) -> Vec<i64> {
    task["prs"]
        .as_array()
        .expect("prs")
        .iter()
        .map(|pr| pr["n"].as_i64().expect("n"))
        .collect()
}

#[tokio::test]
async fn new_prs_naming_existing_tasks_attach_to_them() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().expect("utf8");
    for (id, title) in [
        ("W1526", "Buttons follow the density"),
        ("W1540", "Price search again"),
        ("W1567", "Whole language names on the rep card"),
    ] {
        let (ok, created) = work(db, &["new", id, title, "--state", "doing"]).await;
        assert!(ok, "{created}");
    }

    let github = FakeGitHub::new(vec![
        open_pr(
            3021,
            "Buttons: one height per place (W1526)",
            "main-density",
        ),
        open_pr(3022, "Price search", "feat/w1540-price-again"),
        open_pr(3026, "Language names (W1567, resume of #2560)", "fix/names"),
        open_pr(3030, "Unlinked new work", "main-new"),
    ]);
    let summary = sync_github_workboard_with_client(db, REPO, 50, NOW, &github)
        .await
        .expect("sync");

    assert_eq!(summary["new_tasks_created"], 1, "{summary}");
    assert_eq!(summary["duplicate_tasks_retired"], 0, "{summary}");
    assert_eq!(pr_numbers(&shown(db, "W1526").await), vec![3021]);
    assert_eq!(pr_numbers(&shown(db, "W1540").await), vec![3022]);
    assert_eq!(pr_numbers(&shown(db, "W1567").await), vec![3026]);
    assert_eq!(pr_numbers(&shown(db, "W1568").await), vec![3030]);
    assert_eq!(task_ids(db).await, ["W1526", "W1540", "W1567", "W1568"]);
}

#[tokio::test]
async fn an_existing_auto_duplicate_is_folded_into_the_named_task() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().expect("utf8");
    let (ok, created) = work(
        db,
        &["new", "W1567", "Whole language names", "--state", "doing"],
    )
    .await;
    assert!(ok, "{created}");
    let (ok, created) = work(
        db,
        &["new", "W1600", "Owner's own task", "--state", "doing"],
    )
    .await;
    assert!(ok, "{created}");

    // Before the fix: the PR title named no task, so sync minted W1601 for it.
    let github = FakeGitHub::new(vec![open_pr(3026, "Language names", "fix/names")]);
    sync_github_workboard_with_client(db, REPO, 50, NOW, &github)
        .await
        .expect("first sync");
    assert_eq!(pr_numbers(&shown(db, "W1601").await), vec![3026]);

    // The PR is retitled to name its real task; the next sync folds W1601 back into W1567.
    github.set_open(vec![open_pr(
        3026,
        "Language names (W1567, resume of #2560)",
        "fix/names",
    )]);
    let summary = sync_github_workboard_with_client(db, REPO, 50, NOW + 60, &github)
        .await
        .expect("second sync");
    assert_eq!(summary["duplicate_tasks_retired"], 1, "{summary}");
    assert_eq!(summary["new_tasks_created"], 0, "{summary}");

    assert_eq!(pr_numbers(&shown(db, "W1567").await), vec![3026]);
    let retired = shown(db, "W1601").await;
    assert_eq!(retired["state"], "dropped", "{retired}");
    assert_eq!(retired["next"], "duplicate of W1567: PR #3026 moved there");
    assert_eq!(pr_numbers(&retired).len(), 0);
    let owner_task = shown(db, "W1600").await;
    assert_eq!(
        owner_task["state"], "doing",
        "an unrelated task is untouched"
    );
    assert_eq!(owner_task["title"], "Owner's own task");

    // Re-running is stable.
    let summary = sync_github_workboard_with_client(db, REPO, 50, NOW + 120, &github)
        .await
        .expect("third sync");
    assert_eq!(summary["duplicate_tasks_retired"], 0, "{summary}");
    assert_eq!(pr_numbers(&shown(db, "W1567").await), vec![3026]);
}

#[tokio::test]
async fn production_head_message_marks_the_named_merged_pr_live() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().expect("utf8");

    let mut github = FakeGitHub::new(vec![open_pr(3024, "Airport rep card border", "fix/rep")]);
    github.merged = vec![3024];
    sync_github_workboard_with_client(db, REPO, 50, NOW, &github)
        .await
        .expect("first sync");
    let task_id = shown(db, "W1").await["id"].as_str().expect("id").to_owned();

    // The PR merges; the release lands as a direct commit on production naming it and one
    // PR the tracker never saw.
    github.set_open(Vec::new());
    github.head_message = Some(
        "Release 0.26.3: assigned airport rep card shows one border (#3024) (#9999)\n\nbody"
            .to_owned(),
    );
    let summary = sync_github_workboard_with_client(db, REPO, 50, NOW + 60, &github)
        .await
        .expect("second sync");

    assert_eq!(summary["production"]["sha"], HEAD_SHA, "{summary}");
    assert_eq!(
        summary["production_prs_marked_live"],
        json!([3024]),
        "{summary}"
    );
    assert!(
        summary.get("production_pr_mark_error").is_none(),
        "{summary}"
    );
    let task = shown(db, &task_id).await;
    assert_eq!(task["prs"][0]["live"], &HEAD_SHA[..8], "{task}");
    assert_eq!(task["state"], "live", "{task}");

    // Already live: a later sync does not report it again.
    let summary = sync_github_workboard_with_client(db, REPO, 50, NOW + 120, &github)
        .await
        .expect("third sync");
    assert!(
        summary.get("production_prs_marked_live").is_none(),
        "{summary}"
    );
}
