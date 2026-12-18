use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::process::Output;

use coord_domain::{
    DEFAULT_OPEN_PR_LIMIT, DraftStatus, FetchedClosedPr, FetchedOpenPr, LaunchAgentSpec,
    format_unix_iso_utc, missing_open_prs, reconcile_workboard_sync, render_launchd_plist,
    select_rollup_required_check, validate_github_repo,
};
use futures_util::stream::{self, StreamExt as _, TryStreamExt as _};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::process::Command as AsyncCommand;

use crate::{
    Reply, db,
    error::{AppError, CommandReply},
};

use super::{
    digest_store::{self, ProductionHead},
    tracker::{self, SyncInput, SyncOutcome},
    workboard_sync::{self, DeployMarkInput, PrSyncRow, TaskSyncRow, WorkboardSyncBatch},
};

const MAX_CONCURRENT_GH_CALLS: usize = 6;

const OPEN_PR_FIELDS: &str = "number,title,state,isDraft,mergeStateStatus,headRefName,headRefOid,baseRefName,updatedAt,statusCheckRollup";

const CLOSED_PR_FIELDS: &str = "state,title,mergeCommit,mergedAt,headRefName,baseRefName,updatedAt";

/// Branch the deployed app is built from. Hotfixes can land here without a release PR.
const PRODUCTION_BRANCH: &str = "production";

/// GitHub answers these when a ref or file does not exist.
const GH_NOT_FOUND_MARKERS: [&str; 2] = ["HTTP 404", "HTTP 422"];

/// Whether a merged PR's commit is included in a deployed release commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CommitInclusion {
    /// Merge commit is an ancestor of (or identical to) the deployed SHA.
    Included,
    /// Merge commit is not yet included in the deployed SHA.
    NotIncluded,
}

/// Transport boundary for fetching GitHub pull requests and commit-compare results.
pub trait GitHubClient: Send + Sync {
    /// List open pull requests up to `limit` items.
    ///
    /// # Errors
    ///
    /// Returns an error string when the transport fails or returns invalid data.
    fn list_open_prs(&self, repo: &str, limit: usize) -> Result<Vec<FetchedOpenPr>, String>;

    /// Fetch details for one pull request that is no longer open.
    ///
    /// # Errors
    ///
    /// Returns an error string when the transport fails or returns invalid data.
    fn view_pr(&self, repo: &str, number: i64) -> Result<FetchedClosedPr, String>;

    /// Check whether `merged_sha` is already included in `deploy_sha`.
    ///
    /// # Errors
    ///
    /// Returns an error string when the transport fails or returns invalid data.
    fn compare_commit_included(
        &self,
        repo: &str,
        merged_sha: &str,
        deploy_sha: &str,
    ) -> Result<CommitInclusion, String>;

    /// Fetch the raw `GET repos/{repo}/commits/{git_ref}` JSON.
    ///
    /// Returns `Ok(None)` when the ref does not exist. The default reports no ref, so a
    /// client that does not implement it never records a production head.
    ///
    /// # Errors
    ///
    /// Returns an error string when the transport fails.
    fn branch_commit_json(&self, repo: &str, git_ref: &str) -> Result<Option<String>, String> {
        let _ = (repo, git_ref);
        Ok(None)
    }

    /// Fetch the raw text of `path` at `git_ref`.
    ///
    /// Returns `Ok(None)` when the file or ref does not exist; the default reports none.
    ///
    /// # Errors
    ///
    /// Returns an error string when the transport fails.
    fn file_at_ref(&self, repo: &str, path: &str, git_ref: &str) -> Result<Option<String>, String> {
        let _ = (repo, path, git_ref);
        Ok(None)
    }

    /// Async variant of [`Self::branch_commit_json`], defaulting to the synchronous method.
    fn branch_commit_json_async<'a>(
        &'a self,
        repo: &'a str,
        git_ref: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Option<String>, String>> + Send + 'a>> {
        Box::pin(async move { self.branch_commit_json(repo, git_ref) })
    }

    /// Async variant of [`Self::file_at_ref`], defaulting to the synchronous method.
    fn file_at_ref_async<'a>(
        &'a self,
        repo: &'a str,
        path: &'a str,
        git_ref: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Option<String>, String>> + Send + 'a>> {
        Box::pin(async move { self.file_at_ref(repo, path, git_ref) })
    }

    /// Async variant of [`Self::list_open_prs`], defaulting to the synchronous method.
    fn list_open_prs_async<'a>(
        &'a self,
        repo: &'a str,
        limit: usize,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<FetchedOpenPr>, String>> + Send + 'a>> {
        Box::pin(async move { self.list_open_prs(repo, limit) })
    }

    /// Async variant of [`Self::view_pr`], defaulting to the synchronous method.
    fn view_pr_async<'a>(
        &'a self,
        repo: &'a str,
        number: i64,
    ) -> Pin<Box<dyn Future<Output = Result<FetchedClosedPr, String>> + Send + 'a>> {
        Box::pin(async move { self.view_pr(repo, number) })
    }

    /// Async variant of [`Self::compare_commit_included`], defaulting to the synchronous method.
    fn compare_commit_included_async<'a>(
        &'a self,
        repo: &'a str,
        merged_sha: &'a str,
        deploy_sha: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<CommitInclusion, String>> + Send + 'a>> {
        Box::pin(async move { self.compare_commit_included(repo, merged_sha, deploy_sha) })
    }
}

/// Production [`GitHubClient`] backed by the locally authenticated `gh` CLI.
#[derive(Debug, Default, Clone, Copy)]
pub struct GhCliClient;

#[derive(Deserialize)]
struct GhOpenPrJson {
    number: i64,
    #[serde(default)]
    title: String,
    #[serde(default, rename = "isDraft")]
    is_draft: bool,
    #[serde(default, rename = "mergeStateStatus")]
    merge_state_status: String,
    #[serde(default, rename = "headRefName")]
    head_ref_name: String,
    #[serde(default, rename = "headRefOid")]
    head_ref_oid: String,
    #[serde(default, rename = "baseRefName")]
    base_ref_name: String,
    #[serde(default, rename = "updatedAt")]
    updated_at: String,
    #[serde(default, rename = "statusCheckRollup")]
    status_check_rollup: Option<Vec<GhCheckRollupItem>>,
}

#[derive(Deserialize)]
struct GhCheckRollupItem {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Deserialize)]
struct GhClosedPrJson {
    state: String,
    #[serde(default)]
    title: String,
    #[serde(default, rename = "mergeCommit")]
    merge_commit: Option<GhMergeCommit>,
    #[serde(default, rename = "mergedAt")]
    merged_at: Option<String>,
    #[serde(default, rename = "headRefName")]
    head_ref_name: String,
    #[serde(default, rename = "baseRefName")]
    base_ref_name: String,
    #[serde(default, rename = "updatedAt")]
    updated_at: String,
}

#[derive(Deserialize)]
struct GhMergeCommit {
    #[serde(default)]
    oid: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LaunchAgentRequest {
    label: String,
    coord_bin: String,
    db_path: String,
    repo: String,
    interval_secs: u64,
    #[serde(default)]
    monitor_json_path: Option<String>,
    #[serde(default)]
    waiting_tsv_path: Option<String>,
    working_directory: String,
    stdout_log_path: String,
    stderr_log_path: String,
    #[serde(default)]
    environment: BTreeMap<String, String>,
}

impl GhCliClient {
    fn decode_gh_output(args: &[&str], output: Output) -> Result<String, String> {
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let compact: String = stderr
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(200)
                .collect();
            return Err(format!("gh {} failed: {compact}", args.join(" ")));
        }
        String::from_utf8(output.stdout).map_err(|err| format!("gh stdout invalid utf-8: {err}"))
    }

    fn run_gh(args: &[&str]) -> Result<String, String> {
        let output = std::process::Command::new("gh")
            .args(args)
            .output()
            .map_err(|err| format!("failed to invoke gh: {err}"))?;
        Self::decode_gh_output(args, output)
    }

    async fn run_gh_async(args: &[&str]) -> Result<String, String> {
        let output = AsyncCommand::new("gh")
            .kill_on_drop(true)
            .args(args)
            .output()
            .await
            .map_err(|err| format!("failed to invoke gh: {err}"))?;
        Self::decode_gh_output(args, output)
    }

    fn parse_open_prs(stdout: &str) -> Result<Vec<FetchedOpenPr>, String> {
        let parsed: Vec<GhOpenPrJson> = serde_json::from_str(stdout)
            .map_err(|err| format!("invalid gh pr list json: {err}"))?;
        Ok(parsed
            .into_iter()
            .map(|pr| {
                let raw_rollup = pr.status_check_rollup.unwrap_or_default();
                let pairs: Vec<(&str, &str)> = raw_rollup
                    .iter()
                    .filter_map(|item| {
                        let name = item.name.as_deref()?;
                        let state = item
                            .conclusion
                            .as_deref()
                            .filter(|v| !v.is_empty())
                            .or(item.status.as_deref())
                            .unwrap_or("");
                        Some((name, state))
                    })
                    .collect();
                let checks = select_rollup_required_check(&pairs);
                FetchedOpenPr {
                    number: pr.number,
                    title: pr.title,
                    draft: DraftStatus::from(pr.is_draft),
                    merge_state: pr.merge_state_status,
                    checks,
                    branch: pr.head_ref_name,
                    base: pr.base_ref_name,
                    head_sha: pr.head_ref_oid,
                    updated_at: pr.updated_at,
                }
            })
            .collect())
    }

    fn parse_closed_pr(number: i64, stdout: &str) -> Result<FetchedClosedPr, String> {
        let parsed: GhClosedPrJson = serde_json::from_str(stdout)
            .map_err(|err| format!("invalid gh pr view {number} json: {err}"))?;
        Ok(FetchedClosedPr {
            number,
            state: parsed.state.to_ascii_lowercase(),
            title: parsed.title,
            merged_sha: parsed.merge_commit.map_or_else(String::new, |c| c.oid),
            merged_at: parsed.merged_at.unwrap_or_default(),
            branch: parsed.head_ref_name,
            base: parsed.base_ref_name,
            updated_at: parsed.updated_at,
        })
    }

    fn commit_args(repo: &str, git_ref: &str) -> Vec<String> {
        vec!["api".to_owned(), format!("repos/{repo}/commits/{git_ref}")]
    }

    fn file_args(repo: &str, path: &str, git_ref: &str) -> Vec<String> {
        vec![
            "api".to_owned(),
            "-H".to_owned(),
            "Accept: application/vnd.github.raw+json".to_owned(),
            format!("repos/{repo}/contents/{path}?ref={git_ref}"),
        ]
    }

    /// Map a missing ref or file to `None`, keeping every other failure an error.
    fn found(result: Result<String, String>) -> Result<Option<String>, String> {
        match result {
            Ok(body) => Ok(Some(body)),
            Err(err) if GH_NOT_FOUND_MARKERS.iter().any(|m| err.contains(m)) => Ok(None),
            Err(err) => Err(err),
        }
    }

    fn parse_compare_inclusion(stdout: &str) -> CommitInclusion {
        match stdout.trim() {
            "ahead" | "identical" => CommitInclusion::Included,
            _ => CommitInclusion::NotIncluded,
        }
    }
}

impl GitHubClient for GhCliClient {
    fn branch_commit_json(&self, repo: &str, git_ref: &str) -> Result<Option<String>, String> {
        let args = Self::commit_args(repo, git_ref);
        Self::found(Self::run_gh(
            &args.iter().map(String::as_str).collect::<Vec<_>>(),
        ))
    }

    fn file_at_ref(&self, repo: &str, path: &str, git_ref: &str) -> Result<Option<String>, String> {
        let args = Self::file_args(repo, path, git_ref);
        Self::found(Self::run_gh(
            &args.iter().map(String::as_str).collect::<Vec<_>>(),
        ))
    }

    fn branch_commit_json_async<'a>(
        &'a self,
        repo: &'a str,
        git_ref: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Option<String>, String>> + Send + 'a>> {
        Box::pin(async move {
            let args = Self::commit_args(repo, git_ref);
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            Self::found(Self::run_gh_async(&refs).await)
        })
    }

    fn file_at_ref_async<'a>(
        &'a self,
        repo: &'a str,
        path: &'a str,
        git_ref: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Option<String>, String>> + Send + 'a>> {
        Box::pin(async move {
            let args = Self::file_args(repo, path, git_ref);
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            Self::found(Self::run_gh_async(&refs).await)
        })
    }

    fn list_open_prs(&self, repo: &str, limit: usize) -> Result<Vec<FetchedOpenPr>, String> {
        let limit_str = limit.to_string();
        let stdout = Self::run_gh(&[
            "pr",
            "list",
            "-R",
            repo,
            "-L",
            &limit_str,
            "--json",
            OPEN_PR_FIELDS,
        ])?;
        Self::parse_open_prs(&stdout)
    }

    fn view_pr(&self, repo: &str, number: i64) -> Result<FetchedClosedPr, String> {
        let num_str = number.to_string();
        let stdout = Self::run_gh(&[
            "pr",
            "view",
            &num_str,
            "-R",
            repo,
            "--json",
            CLOSED_PR_FIELDS,
        ])?;
        Self::parse_closed_pr(number, &stdout)
    }

    fn compare_commit_included(
        &self,
        repo: &str,
        merged_sha: &str,
        deploy_sha: &str,
    ) -> Result<CommitInclusion, String> {
        let endpoint = format!("repos/{repo}/compare/{merged_sha}...{deploy_sha}");
        let stdout = Self::run_gh(&["api", &endpoint, "-q", ".status"])?;
        Ok(Self::parse_compare_inclusion(&stdout))
    }

    fn list_open_prs_async<'a>(
        &'a self,
        repo: &'a str,
        limit: usize,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<FetchedOpenPr>, String>> + Send + 'a>> {
        Box::pin(async move {
            let limit_str = limit.to_string();
            let stdout = Self::run_gh_async(&[
                "pr",
                "list",
                "-R",
                repo,
                "-L",
                &limit_str,
                "--json",
                OPEN_PR_FIELDS,
            ])
            .await?;
            Self::parse_open_prs(&stdout)
        })
    }

    fn view_pr_async<'a>(
        &'a self,
        repo: &'a str,
        number: i64,
    ) -> Pin<Box<dyn Future<Output = Result<FetchedClosedPr, String>> + Send + 'a>> {
        Box::pin(async move {
            let num_str = number.to_string();
            let stdout = Self::run_gh_async(&[
                "pr",
                "view",
                &num_str,
                "-R",
                repo,
                "--json",
                CLOSED_PR_FIELDS,
            ])
            .await?;
            Self::parse_closed_pr(number, &stdout)
        })
    }

    fn compare_commit_included_async<'a>(
        &'a self,
        repo: &'a str,
        merged_sha: &'a str,
        deploy_sha: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<CommitInclusion, String>> + Send + 'a>> {
        Box::pin(async move {
            let endpoint = format!("repos/{repo}/compare/{merged_sha}...{deploy_sha}");
            let stdout = Self::run_gh_async(&["api", &endpoint, "-q", ".status"]).await?;
            Ok(Self::parse_compare_inclusion(&stdout))
        })
    }
}

/// Run one native GitHub PR sync into `coord.sqlite` using the local `gh` CLI.
pub async fn gh_sync(path: &str, repo: &str, now_secs: i64) -> Reply {
    let client = GhCliClient;
    match sync_github_workboard_inner(path, repo, DEFAULT_OPEN_PR_LIMIT, now_secs, &client).await {
        Ok(value) => CommandReply::ok(&value).into(),
        Err(err) => Err(err).into(),
    }
}

/// Mark merged PRs live in `coord.sqlite` by running concurrent `gh api compare` calls outside `SQLite`.
pub async fn gh_deployed(path: &str, repo: &str, sha: &str, now_secs: i64) -> Reply {
    let client = GhCliClient;
    match mark_github_deployed_inner(path, repo, sha, now_secs, &client).await {
        Ok(value) => CommandReply::ok(&value).into(),
        Err(err) => Err(err).into(),
    }
}

/// Validate a `LaunchAgent` JSON spec and render a macOS `launchd` XML plist.
pub fn launchd_plist(input: &str) -> Reply {
    render_plist_reply(input).into()
}

fn render_plist_reply(input: &str) -> Result<CommandReply, AppError> {
    let req: LaunchAgentRequest = serde_json::from_str(input)?;
    let spec = LaunchAgentSpec {
        label: req.label,
        coord_bin: req.coord_bin,
        db_path: req.db_path,
        repo: req.repo,
        interval_secs: req.interval_secs,
        monitor_json_path: req.monitor_json_path,
        waiting_tsv_path: req.waiting_tsv_path,
        working_directory: req.working_directory,
        stdout_log_path: req.stdout_log_path,
        stderr_log_path: req.stderr_log_path,
        environment: req.environment,
    };
    let plist_xml =
        render_launchd_plist(&spec).map_err(|err| AppError::Invalid(err.to_string()))?;
    CommandReply::ok(&json!({
        "label": spec.label,
        "plist_xml": plist_xml
    }))
}

/// Sync GitHub PRs into `coord.sqlite` using a supplied [`GitHubClient`], keeping all network I/O
/// outside `SQLite` transactions and recording failures without advancing `last_success_at`.
///
/// # Errors
///
/// Returns an error message when repository validation, `gh` transport, truncation checks, or `SQLite` I/O fail.
pub async fn sync_github_workboard_with_client<C: GitHubClient>(
    path: &str,
    raw_repo: &str,
    open_pr_limit: usize,
    now_secs: i64,
    client: &C,
) -> Result<Value, String> {
    sync_github_workboard_inner(path, raw_repo, open_pr_limit, now_secs, client)
        .await
        .map_err(|err| err.message())
}

pub(super) async fn sync_github_workboard_inner<C: GitHubClient>(
    path: &str,
    raw_repo: &str,
    open_pr_limit: usize,
    now_secs: i64,
    client: &C,
) -> Result<Value, AppError> {
    let repo = validate_github_repo(raw_repo).map_err(|err| AppError::Invalid(err.to_string()))?;
    if now_secs < 1 {
        return Err(AppError::Invalid("now_secs must be positive".into()));
    }
    let attempt_at_ms = now_secs
        .checked_mul(1_000)
        .ok_or_else(|| AppError::Invalid("timestamp overflow".into()))?;
    let now_iso = format_unix_iso_utc(now_secs);

    let (existing_tasks, existing_prs) = {
        let mut conn = db::open_writer(path).await?;
        workboard_sync::load_workboard_snapshots(&mut conn, &repo).await?
    };

    let (open_prs, closed_prs) =
        match fetch_github_delta(&repo, open_pr_limit, &existing_prs, client).await {
            Ok(fetched) => fetched,
            Err(reason) => {
                record_sync_failure_tx(path, &repo, attempt_at_ms, &reason).await?;
                return Err(AppError::Invalid(reason));
            }
        };

    let reconciled = match reconcile_workboard_sync(
        &existing_tasks,
        &existing_prs,
        &open_prs,
        &closed_prs,
        open_pr_limit,
        &now_iso,
    ) {
        Ok(batch) => batch,
        Err(err) => {
            let msg = err.to_string();
            record_sync_failure_tx(path, &repo, attempt_at_ms, &msg).await?;
            return Err(AppError::Invalid(msg));
        }
    };

    let new_tasks_created = reconciled.new_tasks_created;
    let tasks_promoted_merged = reconciled.tasks_promoted_merged;
    let tasks_marked_closed_pr = reconciled.tasks_marked_closed_pr;
    let duplicate_tasks_retired = reconciled.duplicate_tasks_retired;
    let batch = build_sync_batch(repo.clone(), attempt_at_ms, open_pr_limit, reconciled)?;

    let mut conn = db::open_writer(path).await?;
    db::begin_immediate(&mut conn).await?;
    let mut summary = match workboard_sync::sync_workboard(&mut conn, batch).await {
        Ok(summary) => {
            db::commit(&mut conn).await?;
            summary
        }
        Err(err) => {
            db::rollback(&mut conn).await?;
            return Err(err);
        }
    };
    drop(conn);
    summary["closed_prs_checked"] = json!(closed_prs.len());
    summary["new_tasks_created"] = json!(new_tasks_created);
    summary["tasks_promoted_merged"] = json!(tasks_promoted_merged);
    summary["tasks_marked_closed_pr"] = json!(tasks_marked_closed_pr);
    summary["duplicate_tasks_retired"] = json!(duplicate_tasks_retired);
    attach_production_head(path, &repo, client, &mut summary).await;
    Ok(summary)
}

#[derive(Deserialize)]
struct GhCommitJson {
    sha: String,
    commit: GhCommitDetail,
}

#[derive(Deserialize)]
struct GhCommitDetail {
    #[serde(default)]
    message: String,
    #[serde(default)]
    committer: Option<GhCommitActor>,
    #[serde(default)]
    author: Option<GhCommitActor>,
}

#[derive(Deserialize)]
struct GhCommitActor {
    #[serde(default)]
    date: String,
}

/// Read the production branch head and record it; never fails the surrounding sync.
///
/// The outcome lands in `summary.production` (the stored head) or `summary.production_error`.
async fn attach_production_head<C: GitHubClient>(
    path: &str,
    repo: &str,
    client: &C,
    summary: &mut Value,
) {
    let head = match fetch_production_head(repo, client).await {
        Ok(Some(head)) => head,
        Ok(None) => return,
        Err(err) => {
            summary["production_error"] = json!(err);
            return;
        }
    };
    match store_production_head(path, repo, &head).await {
        Ok(()) => summary["production"] = json!(head),
        Err(err) => {
            summary["production_error"] = json!(err.message());
            return;
        }
    }
    match mark_prs_named_by_head(path, repo, &head).await {
        Ok(marked) if !marked.is_empty() => summary["production_prs_marked_live"] = json!(marked),
        Ok(_) => {}
        Err(err) => summary["production_pr_mark_error"] = json!(err.message()),
    }
}

/// Mark merged PRs that the production head message names (`... (#3024)`) live at that head.
///
/// A direct hotfix or release commit on the production branch has no deploy record, so the PRs
/// it names would otherwise stay merged-but-not-live. Only tracked merged PRs with no `live`
/// value are touched; untracked numbers are skipped. Returns the PR numbers marked.
async fn mark_prs_named_by_head(
    path: &str,
    repo: &str,
    head: &ProductionHead,
) -> Result<Vec<i64>, AppError> {
    let named = pr_numbers_in(&head.message);
    if named.is_empty() {
        return Ok(Vec::new());
    }
    let mut conn = db::open_writer(path).await?;
    db::begin_immediate(&mut conn).await?;
    match mark_named_merged_prs(&mut conn, repo, head, &named).await {
        Ok(marked) => {
            db::commit(&mut conn).await?;
            Ok(marked)
        }
        Err(err) => {
            db::rollback(&mut conn).await?;
            Err(err)
        }
    }
}

async fn mark_named_merged_prs(
    conn: &mut sqlx::SqliteConnection,
    repo: &str,
    head: &ProductionHead,
    named: &[i64],
) -> Result<Vec<i64>, AppError> {
    let mut pr_numbers: Vec<i64> = workboard_sync::load_unpromoted_merged_prs(conn, repo)
        .await?
        .into_iter()
        .map(|(n, _)| n)
        .filter(|n| named.contains(n))
        .collect();
    pr_numbers.sort_unstable();
    if pr_numbers.is_empty() {
        return Ok(pr_numbers);
    }
    let input = DeployMarkInput {
        project: repo.to_owned(),
        sha: head.sha.chars().take(8).collect(),
        pr_numbers: pr_numbers.clone(),
        at_iso: head.at.clone(),
    };
    workboard_sync::mark_deployed(conn, input).await?;
    Ok(pr_numbers)
}

/// PR numbers written as `#NNNN` in a commit message, deduplicated in order of appearance.
fn pr_numbers_in(message: &str) -> Vec<i64> {
    let mut numbers: Vec<i64> = Vec::new();
    let mut rest = message;
    while let Some(idx) = rest.find('#') {
        let before = rest[..idx].chars().next_back();
        let after = &rest[idx + 1..];
        let digits_len = after.bytes().take_while(u8::is_ascii_digit).count();
        let (digits, tail) = after.split_at(digits_len);
        let bounded_before = before.is_none_or(|ch| !ch.is_alphanumeric());
        let bounded_after = tail.chars().next().is_none_or(|ch| !ch.is_alphanumeric());
        if bounded_before
            && bounded_after
            && let Ok(n) = digits.parse::<i64>()
            && n > 0
            && !numbers.contains(&n)
        {
            numbers.push(n);
        }
        rest = after;
    }
    numbers
}

async fn fetch_production_head<C: GitHubClient>(
    repo: &str,
    client: &C,
) -> Result<Option<ProductionHead>, String> {
    let Some(raw_commit) = client
        .branch_commit_json_async(repo, PRODUCTION_BRANCH)
        .await?
    else {
        return Ok(None);
    };
    let commit: GhCommitJson = serde_json::from_str(&raw_commit)
        .map_err(|err| format!("invalid {PRODUCTION_BRANCH} commit json: {err}"))?;
    let message = commit
        .commit
        .message
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_owned();
    let at = [commit.commit.committer, commit.commit.author]
        .into_iter()
        .flatten()
        .map(|actor| actor.date)
        .find(|date| !date.is_empty())
        .unwrap_or_default();
    let package_version = client
        .file_at_ref_async(repo, "package.json", &commit.sha)
        .await?
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|doc| {
            doc.get("version")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .filter(|v| is_semver(v));
    let version = package_version.or_else(|| semver_in(&message));
    Ok(Some(ProductionHead {
        version,
        sha: commit.sha.to_ascii_lowercase(),
        at,
        message,
    }))
}

fn is_semver(raw: &str) -> bool {
    let core = raw.split(['-', '+']).next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// First `MAJOR.MINOR.PATCH` token in `text`, with an optional leading `v` dropped.
fn semver_in(text: &str) -> Option<String> {
    text.split(|c: char| c.is_whitespace() || matches!(c, ':' | ',' | '(' | ')' | '[' | ']'))
        .map(|word| word.trim_start_matches(['v', 'V']).trim_end_matches('.'))
        .find(|word| is_semver(word))
        .map(str::to_owned)
}

/// Replace the recorded production head for `project` in one transaction.
async fn store_production_head(
    path: &str,
    project: &str,
    head: &ProductionHead,
) -> Result<(), AppError> {
    let at = coord_domain::parse_iso_utc_millis(&head.at)
        .map_or(0, |ms| ms.div_euclid(1_000))
        .max(0);
    let mut conn = db::open_writer(path).await?;
    db::begin_immediate(&mut conn).await?;
    match digest_store::record_production_head(&mut conn, project, at, head).await {
        Ok(()) => db::commit(&mut conn).await,
        Err(err) => {
            db::rollback(&mut conn).await?;
            Err(err)
        }
    }
}

async fn fetch_github_delta<C: GitHubClient>(
    repo: &str,
    open_pr_limit: usize,
    existing_prs: &[coord_domain::StoredPrSnapshot],
    client: &C,
) -> Result<(Vec<FetchedOpenPr>, Vec<FetchedClosedPr>), String> {
    let open_prs = client.list_open_prs_async(repo, open_pr_limit).await?;
    if open_prs.len() >= open_pr_limit {
        return Err(format!(
            "gh pr list reached limit {open_pr_limit}; refusing partial sync"
        ));
    }
    let missing = missing_open_prs(existing_prs, &open_prs);
    let mut closed_prs: Vec<FetchedClosedPr> = stream::iter(missing)
        .map(|pr_num| client.view_pr_async(repo, pr_num))
        .buffer_unordered(MAX_CONCURRENT_GH_CALLS)
        .try_collect()
        .await?;
    closed_prs.sort_by_key(|pr| pr.number);
    Ok((open_prs, closed_prs))
}

fn build_sync_batch(
    project: String,
    attempt_at_ms: i64,
    open_pr_limit: usize,
    reconciled: coord_domain::ReconciledSyncBatch,
) -> Result<WorkboardSyncBatch, AppError> {
    let limit_i64 = i64::try_from(open_pr_limit)
        .map_err(|_| AppError::Invalid("open_pr_limit exceeds i64".into()))?;
    Ok(WorkboardSyncBatch {
        project,
        attempt_at: attempt_at_ms,
        completed_at: attempt_at_ms,
        open_pr_limit: limit_i64,
        prs: reconciled
            .prs
            .into_iter()
            .map(|pr| PrSyncRow {
                n: pr.n,
                task: pr.task,
                title: pr.title,
                state: pr.state,
                draft: pr.draft.is_draft(),
                merge_state: pr.merge_state,
                checks: pr.checks,
                branch: pr.branch,
                base: pr.base,
                pushed: pr.pushed,
                head_sha: pr.head_sha,
                merged_sha: pr.merged_sha,
                merged_at: pr.merged_at,
                live: pr.live,
            })
            .collect(),
        tasks: reconciled
            .tasks
            .into_iter()
            .map(|task| TaskSyncRow {
                id: task.id,
                title: task.title,
                lane: task.lane,
                who: task.who,
                next: task.next,
                waits: task.waits,
                state: task.state,
                eta: task.eta,
                created: task.created,
                touched: task.touched,
            })
            .collect(),
    })
}

/// Compare unpromoted merged PRs against `sha` concurrently outside `SQLite`, then mark deployed
/// PRs and promote fully deployed merged tasks in one 2-statement transaction.
///
/// # Errors
///
/// Returns an error message when repository/SHA validation, `gh` comparison, or `SQLite` writes fail.
pub async fn mark_github_deployed_with_client<C: GitHubClient>(
    path: &str,
    raw_repo: &str,
    raw_sha: &str,
    now_secs: i64,
    client: &C,
) -> Result<Value, String> {
    mark_github_deployed_inner(path, raw_repo, raw_sha, now_secs, client)
        .await
        .map_err(|err| err.message())
}

async fn mark_github_deployed_inner<C: GitHubClient>(
    path: &str,
    raw_repo: &str,
    raw_sha: &str,
    now_secs: i64,
    client: &C,
) -> Result<Value, AppError> {
    let repo = validate_github_repo(raw_repo).map_err(|err| AppError::Invalid(err.to_string()))?;
    let sha = raw_sha.trim();
    if !(7..=64).contains(&sha.len()) || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(AppError::Invalid("invalid deploy commit sha".into()));
    }
    if now_secs < 1 {
        return Err(AppError::Invalid("now_secs must be positive".into()));
    }

    let candidates = {
        let mut conn = db::open_writer(path).await?;
        workboard_sync::load_unpromoted_merged_prs(&mut conn, &repo).await?
    };

    let repo_ref = repo.as_str();
    // Owned items keep the per-candidate future free of a higher-ranked borrow, so callers
    // such as the MCP host can require `Send`.
    let matched: Vec<Option<i64>> = stream::iter(candidates.iter().cloned())
        .map(|(pr_num, msha)| async move {
            let included = client
                .compare_commit_included_async(repo_ref, &msha, sha)
                .await?;
            Ok::<_, String>(match included {
                CommitInclusion::Included => Some(pr_num),
                CommitInclusion::NotIncluded => None,
            })
        })
        .buffer_unordered(MAX_CONCURRENT_GH_CALLS)
        .try_collect()
        .await
        .map_err(AppError::Invalid)?;

    let mut live_prs: Vec<i64> = matched.into_iter().flatten().collect();
    live_prs.sort_unstable();
    if live_prs.is_empty() {
        let mut summary = json!({
            "project": repo,
            "sha": sha.to_ascii_lowercase(),
            "checked_candidates": candidates.len(),
            "prs_updated": 0,
            "tasks_marked_live": 0
        });
        attach_production_head(path, &repo, client, &mut summary).await;
        return Ok(summary);
    }

    let short_sha: String = sha.to_ascii_lowercase().chars().take(8).collect();
    let input = DeployMarkInput {
        project: repo.clone(),
        sha: short_sha,
        pr_numbers: live_prs,
        at_iso: format_unix_iso_utc(now_secs),
    };

    let mut conn = db::open_writer(path).await?;
    db::begin_immediate(&mut conn).await?;
    let outcome = workboard_sync::mark_deployed(&mut conn, input).await;
    let mut summary = match outcome {
        Ok(summary) => {
            db::commit(&mut conn).await?;
            summary
        }
        Err(err) => {
            db::rollback(&mut conn).await?;
            return Err(err);
        }
    };
    drop(conn);
    summary["checked_candidates"] = json!(candidates.len());
    attach_production_head(path, &repo, client, &mut summary).await;
    Ok(summary)
}

async fn record_sync_failure_tx(
    path: &str,
    project: &str,
    attempt_at_ms: i64,
    error: &str,
) -> Result<(), AppError> {
    let mut conn = db::open_writer(path).await?;
    db::begin_immediate(&mut conn).await?;
    let res = tracker::record_sync(
        &mut conn,
        SyncInput {
            project: project.to_owned(),
            outcome: SyncOutcome::Failed,
            attempt_at: attempt_at_ms,
            completed_at: Some(attempt_at_ms),
            open_pr_count: None,
            error: Some(error.to_owned()),
        },
    )
    .await;
    match res {
        Ok(_) => {
            db::commit(&mut conn).await?;
            Ok(())
        }
        Err(err) => {
            db::rollback(&mut conn).await?;
            Err(err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::pr_numbers_in;

    #[test]
    fn reads_pr_numbers_from_release_and_hotfix_messages() {
        assert_eq!(
            pr_numbers_in(
                "Release 0.26.3: assigned airport rep card shows one border and whole language names (#3024)"
            ),
            vec![3024]
        );
        assert_eq!(
            pr_numbers_in("Hotfix (#3001, #3002) and #3001 again"),
            vec![3001, 3002]
        );
        assert_eq!(pr_numbers_in("Release 0.26.4 a#12 #12b # #0").len(), 0);
    }
}
