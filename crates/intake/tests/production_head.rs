//! The production branch head (version, sha, date, message) recorded by GitHub sync, and the
//! `work show`, `work ls all` and `work set --pr` tracker commands.

use coord_domain::{FetchedClosedPr, FetchedOpenPr};
use coord_intake::{
    CommitInclusion, GitHubClient, mark_github_deployed_with_client,
    sync_github_workboard_with_client, work_cli,
};
use serde_json::{Value, json};
use tempfile::tempdir;

const REPO: &str = "royalsilkholidays/rsh-erp";
const NOW: i64 = 1_797_480_000;
const HOTFIX_SHA: &str = "e1922a9b0c4d5e6f708192a3b4c5d6e7f8091a2b";

/// What the fake GitHub serves for the `production` branch.
enum Production {
    /// `commits/production` JSON and `package.json` text at that commit.
    Branch {
        commit: String,
        package_json: Option<String>,
    },
    Missing,
    Broken,
}

struct FakeGitHub {
    open: Vec<FetchedOpenPr>,
    production: Production,
}

impl FakeGitHub {
    fn with(production: Production) -> Self {
        Self {
            open: Vec::new(),
            production,
        }
    }
}

fn hotfix_commit(message: &str) -> String {
    // Trimmed shape of `gh api repos/{repo}/commits/production`.
    json!({
        "sha": HOTFIX_SHA,
        "commit": {
            "author": { "name": "Owner", "date": "2026-12-17T08:40:00Z" },
            "committer": { "name": "Owner", "date": "2026-12-17T08:41:12Z" },
            "message": message
        },
        "parents": [{ "sha": "aaaaaaa" }]
    })
    .to_string()
}

impl GitHubClient for FakeGitHub {
    fn list_open_prs(&self, _repo: &str, _limit: usize) -> Result<Vec<FetchedOpenPr>, String> {
        Ok(self.open.clone())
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

    fn branch_commit_json(&self, repo: &str, git_ref: &str) -> Result<Option<String>, String> {
        if (repo, git_ref) != (REPO, "production") {
            return Err(format!("unexpected commit read {repo}@{git_ref}"));
        }
        match &self.production {
            Production::Branch { commit, .. } => Ok(Some(commit.clone())),
            Production::Missing => Ok(None),
            Production::Broken => Err("gh api failed: HTTP 502".to_owned()),
        }
    }

    fn file_at_ref(&self, repo: &str, path: &str, git_ref: &str) -> Result<Option<String>, String> {
        if (repo, path, git_ref) != (REPO, "package.json", HOTFIX_SHA) {
            return Err(format!(
                "package.json must be read at the head commit, got {repo}/{path}@{git_ref}"
            ));
        }
        match &self.production {
            Production::Branch { package_json, .. } => Ok(package_json.clone()),
            Production::Missing | Production::Broken => Ok(None),
        }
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

#[tokio::test]
async fn direct_push_hotfix_on_production_is_recorded_from_package_json() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().expect("utf8");

    let (_, before) = work(db, &["production", REPO]).await;
    assert_eq!(
        before["production"],
        Value::Null,
        "nothing recorded before a sync"
    );

    let github = FakeGitHub::with(Production::Branch {
        commit: hotfix_commit("Release 0.26.2: fix rate lookup\n\nHotfix pushed directly."),
        package_json: Some(r#"{"name":"rsh-erp","version":"0.26.2","private":true}"#.to_owned()),
    });
    let summary = sync_github_workboard_with_client(db, REPO, 50, NOW, &github)
        .await
        .expect("sync");
    let expected = json!({
        "version": "0.26.2",
        "sha": HOTFIX_SHA,
        "at": "2026-12-17T08:41:12Z",
        "message": "Release 0.26.2: fix rate lookup"
    });
    assert_eq!(summary["production"], expected, "{summary}");

    let (ok, stored) = work(db, &["production", REPO]).await;
    assert!(ok, "{stored}");
    assert_eq!(stored["production"], expected);

    // A later hotfix replaces the record instead of adding a second one.
    let next = FakeGitHub::with(Production::Branch {
        commit: hotfix_commit("Release 0.26.3"),
        package_json: Some(r#"{"version":"0.26.3"}"#.to_owned()),
    });
    sync_github_workboard_with_client(db, REPO, 50, NOW + 60, &next)
        .await
        .expect("second sync");
    let (_, replaced) = work(db, &["production", REPO]).await;
    assert_eq!(replaced["production"]["version"], "0.26.3");
    let (_, other_repo) = work(db, &["production", "royalsilkholidays/other"]).await;
    assert_eq!(
        other_repo["production"],
        Value::Null,
        "records are per project"
    );
}

#[tokio::test]
async fn version_falls_back_to_commit_message_when_package_json_has_none() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().expect("utf8");
    for package_json in [None, Some(r#"{"name":"rsh-erp"}"#.to_owned())] {
        let github = FakeGitHub::with(Production::Branch {
            commit: hotfix_commit("Release v0.26.1: hotfix"),
            package_json,
        });
        let summary = sync_github_workboard_with_client(db, REPO, 50, NOW, &github)
            .await
            .expect("sync");
        assert_eq!(summary["production"]["version"], "0.26.1", "{summary}");
    }
}

#[tokio::test]
async fn missing_or_failing_production_branch_never_fails_sync() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().expect("utf8");

    let missing = sync_github_workboard_with_client(
        db,
        REPO,
        50,
        NOW,
        &FakeGitHub::with(Production::Missing),
    )
    .await
    .expect("sync without a production branch");
    assert!(missing.get("production").is_none(), "{missing}");
    assert!(missing.get("production_error").is_none(), "{missing}");

    let broken =
        sync_github_workboard_with_client(db, REPO, 50, NOW, &FakeGitHub::with(Production::Broken))
            .await
            .expect("sync survives a production fetch failure");
    assert!(
        broken["production_error"]
            .as_str()
            .is_some_and(|e| e.contains("HTTP 502")),
        "{broken}"
    );
    let (_, stored) = work(db, &["production", REPO]).await;
    assert_eq!(stored["production"], Value::Null);
}

#[tokio::test]
async fn deploy_marking_also_records_the_production_head() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().expect("utf8");
    // Create the schema first; deploy marking reads existing merged PRs.
    let _ = work(db, &["ls"]).await;
    let github = FakeGitHub::with(Production::Branch {
        commit: hotfix_commit("Release 0.26.2"),
        package_json: Some(r#"{"version":"0.26.2"}"#.to_owned()),
    });
    let summary = mark_github_deployed_with_client(db, REPO, HOTFIX_SHA, NOW, &github)
        .await
        .expect("deployed");
    assert_eq!(summary["production"]["version"], "0.26.2", "{summary}");
    let (_, stored) = work(db, &["production", REPO]).await;
    assert_eq!(stored["production"]["sha"], HOTFIX_SHA);
}

fn open_pr(number: i64, title: &str) -> FetchedOpenPr {
    FetchedOpenPr {
        number,
        title: title.to_owned(),
        draft: coord_domain::DraftStatus::Ready,
        merge_state: "CLEAN".to_owned(),
        checks: "success".to_owned(),
        branch: "fix/rate-lookup".to_owned(),
        base: "main".to_owned(),
        head_sha: format!("{number:040x}"),
        updated_at: "2026-12-17T03:00:00Z".to_owned(),
    }
}

#[tokio::test]
async fn work_set_pr_reparents_an_auto_created_task_and_show_lists_it() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().expect("utf8");

    let (ok, _) = work(db, &["new", "W1", "fix: rate lookup", "--state", "doing"]).await;
    assert!(ok);
    let mut github = FakeGitHub::with(Production::Missing);
    github.open = vec![open_pr(812, "fix: rate lookup")];
    sync_github_workboard_with_client(db, REPO, 50, NOW, &github)
        .await
        .expect("sync");
    let (_, all) = work(db, &["ls", "all"]).await;
    let duplicate = all["tasks"]
        .as_array()
        .expect("tasks")
        .iter()
        .find(|t| t["id"] != "W1")
        .expect("sync auto-created a task for #812")["id"]
        .as_str()
        .expect("id")
        .to_owned();

    let (ok, moved) = work(db, &["set", "W1", "--pr", "#812"]).await;
    assert!(ok, "{moved}");
    assert_eq!(
        moved["prs"],
        json!([{ "n": 812, "previous_task": duplicate }])
    );
    let (_, again) = work(db, &["set", "W1", "--pr", "812"]).await;
    assert_eq!(again["prs"], json!([{ "n": 812, "previous_task": null }]));

    // The next sync keeps the PR on the task it was moved to.
    sync_github_workboard_with_client(db, REPO, 50, NOW + 60, &github)
        .await
        .expect("resync");
    let (ok, note) = work(db, &["note", "W1", "owner", "approved"]).await;
    assert!(ok, "{note}");
    let (ok, shown) = work(db, &["show", "W1"]).await;
    assert!(ok, "{shown}");
    assert_eq!(shown["id"], "W1");
    assert_eq!(shown["state"], "doing");
    assert_eq!(shown["prs"][0]["n"], 812);
    assert_eq!(shown["notes"][0]["text"], "owner approved");
    assert!(shown["followups"].is_array());

    let (ok, missing_pr) = work(db, &["set", "W1", "--pr", "999"]).await;
    assert!(!ok, "an untracked PR is refused: {missing_pr}");
    let (ok, bad_pr) = work(db, &["set", "W1", "--pr", "abc"]).await;
    assert!(!ok, "{bad_pr}");
    let (ok, missing_task) = work(db, &["show", "W404"]).await;
    assert!(!ok, "{missing_task}");
    let (ok, no_id) = work(db, &["show"]).await;
    assert!(!ok, "{no_id}");
}

#[tokio::test]
async fn work_ls_all_matches_dash_dash_all() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().expect("utf8");
    work(db, &["new", "W1", "Open task", "--state", "doing"]).await;
    work(db, &["new", "W2", "Done task", "--state", "done"]).await;

    let (_, open) = work(db, &["ls"]).await;
    let (_, positional) = work(db, &["ls", "all"]).await;
    let (_, flag) = work(db, &["ls", "--all"]).await;
    assert_eq!(open["count"], 1);
    assert_eq!(positional["count"], 2);
    assert_eq!(positional, flag);
}
