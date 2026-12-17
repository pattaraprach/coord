//! Read-only DB-to-DB migration bridge from legacy `~/.rsh-coord/*.db` `SQLite` files
//! into the single `coord.sqlite` database. Never reads Markdown or TSV prose files.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use coord_domain::{extract_work_ids_from_text, parse_iso_utc_millis};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Reply, db,
    error::{AppError, CommandReply},
};

use super::{
    answer_store::{self, LegacyAnswersImport},
    digest_store::{self, LegacyBriefingsImport},
    owner_work_store::{
        self, OwnerQuestionInput, OwnerWorkImportBatch, OwnerWorkLinkInput, TaskNoteInput,
    },
    workboard_sync::{self, PrSyncRow, TaskSyncRow, WorkboardSyncBatch},
};

/// Default repository project key when migrating legacy `~/.rsh-coord/*.db` files.
pub const DEFAULT_PROJECT: &str = "royalsilkholidays/rsh-erp";

/// Explicit paths for the three legacy `SQLite` databases being consolidated into `coord.sqlite`.
#[derive(Debug, Clone)]
pub struct LegacyDbPaths {
    /// Target project identifier stored in `tracker_tasks` / `tracker_prs`.
    pub project: String,
    /// Path to legacy `work.db`.
    pub work_db: PathBuf,
    /// Path to legacy `followup.db`.
    pub followup_db: PathBuf,
    /// Path to legacy `owner-questions.db`.
    pub owner_questions_db: PathBuf,
}

impl LegacyDbPaths {
    /// Resolve default legacy `SQLite` database paths under `$HOME/.rsh-coord/`.
    pub fn from_home(project: Option<&str>) -> Option<Self> {
        let home = std::env::var("HOME").ok()?;
        let base = PathBuf::from(home).join(".rsh-coord");
        Some(Self {
            project: project.unwrap_or(DEFAULT_PROJECT).to_owned(),
            work_db: base.join("work.db"),
            followup_db: base.join("followup.db"),
            owner_questions_db: base.join("owner-questions.db"),
        })
    }
}

#[derive(Debug, Default)]
pub(super) struct LiveFleetAgents {
    pub(super) labels: BTreeSet<String>,
    pub(super) id_prefixes: BTreeSet<String>,
    pub(super) worker_hosts: BTreeMap<String, String>,
}

/// Public entry point to import legacy `work.db`, `followup.db`, and `owner-questions.db`
/// into `coord.sqlite` in one fast O(1)-statement transaction.
pub async fn migrate_legacy_dbs(db_path: &str, project: Option<&str>, now_secs: i64) -> Reply {
    run_migrate_legacy(db_path, project, now_secs).await.into()
}

async fn run_migrate_legacy(
    db_path: &str,
    project: Option<&str>,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let paths = LegacyDbPaths::from_home(project)
        .ok_or_else(|| AppError::Invalid("HOME environment variable not set".into()))?;
    let summary = import_legacy_from_paths(db_path, &paths, now_secs).await?;
    CommandReply::ok(&summary)
}

pub(super) async fn import_legacy_from_paths(
    db_path: &str,
    paths: &LegacyDbPaths,
    now_secs: i64,
) -> Result<Value, AppError> {
    let now_ms = now_secs
        .checked_mul(1_000)
        .ok_or_else(|| AppError::Invalid("clock overflow".into()))?;
    let (tasks, prs, notes) = read_legacy_work_db(&paths.work_db)?;
    let links = read_legacy_followup_db(&paths.followup_db, now_secs)?;
    let questions = read_legacy_owner_questions_db(&paths.owner_questions_db, now_secs)?;
    let sidecar_answers = read_legacy_answers_db(Path::new(&format!("{db_path}.answers.sqlite")))?;
    let sidecar_briefings =
        read_legacy_briefings_db(Path::new(&format!("{db_path}.briefings.sqlite")))?;

    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let write_res = async {
        let sync_res = if !tasks.is_empty() || !prs.is_empty() {
            let batch = WorkboardSyncBatch {
                project: paths.project.clone(),
                attempt_at: now_ms,
                completed_at: now_ms,
                open_pr_limit: 500,
                prs,
                tasks,
            };
            Some(workboard_sync::sync_workboard(&mut conn, batch).await?)
        } else {
            None
        };
        let meta_res = owner_work_store::import_owner_work_snapshot(
            &mut conn,
            OwnerWorkImportBatch {
                project: paths.project.clone(),
                links,
                questions,
                notes,
            },
        )
        .await?;
        let answers_res = match &sidecar_answers {
            Some(import) => Some(answer_store::import_legacy_answers(&mut conn, import).await?),
            None => None,
        };
        let briefings_res = match &sidecar_briefings {
            Some(import) => Some(digest_store::import_legacy_briefings(&mut conn, import).await?),
            None => None,
        };
        Ok::<Value, AppError>(json!({
            "project": paths.project,
            "workboard": sync_res,
            "owner_work": meta_res,
            "answers": answers_res,
            "briefings": briefings_res
        }))
    }
    .await;

    match write_res {
        Ok(summary) => {
            db::commit(&mut conn).await?;
            Ok(summary)
        }
        Err(err) => {
            db::rollback(&mut conn).await?;
            Err(err)
        }
    }
}

pub(super) fn load_live_fleet_agents(monitor_json_path: Option<&str>) -> LiveFleetAgents {
    let Some(path) = monitor_json_path else {
        return LiveFleetAgents::default();
    };
    let Ok(raw) = fs::read_to_string(path) else {
        return LiveFleetAgents::default();
    };
    parse_live_fleet_agents(&raw)
}

pub(super) fn parse_live_fleet_agents(raw: &str) -> LiveFleetAgents {
    let mut out = LiveFleetAgents::default();
    let Ok(parsed) = serde_json::from_str::<Value>(raw) else {
        return out;
    };
    let Some(workers) = parsed
        .get("observers")
        .and_then(|o| o.get("workers"))
        .and_then(Value::as_array)
    else {
        return out;
    };
    for host_entry in workers {
        let host = host_entry.get("host").and_then(Value::as_str).unwrap_or("");
        let Some(agents) = host_entry.get("agents").and_then(Value::as_array) else {
            continue;
        };
        for agent in agents {
            let status = agent.get("status").and_then(Value::as_str).unwrap_or("");
            if status == "closed" || status.is_empty() {
                continue;
            }
            let is_running = status == "running" || status == "initializing";
            if let Some(label) = agent.get("label").and_then(Value::as_str)
                && !label.trim().is_empty()
            {
                let trimmed = label.trim().to_owned();
                if is_running {
                    out.worker_hosts.insert(trimmed.clone(), host.to_owned());
                }
                out.labels.insert(trimmed);
            }
            if let Some(id) = agent.get("id").and_then(Value::as_str)
                && id.len() >= 8
            {
                out.id_prefixes.insert(id[..8].to_owned());
            }
        }
    }
    out
}

#[derive(Deserialize)]
struct LegacyWorkTask {
    id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    lane: Option<String>,
    #[serde(default)]
    who: Option<String>,
    #[serde(default)]
    next: Option<String>,
    #[serde(default)]
    waits: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    eta: Option<String>,
    #[serde(default)]
    created: Option<String>,
    #[serde(default)]
    touched: Option<String>,
}

#[derive(Deserialize)]
struct LegacyWorkPr {
    n: i64,
    #[serde(default)]
    task: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    draft: Option<i64>,
    #[serde(default)]
    merge: Option<String>,
    #[serde(default)]
    checks: Option<String>,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    base: Option<String>,
    #[serde(default)]
    pushed: Option<String>,
    #[serde(default)]
    merged_sha: Option<String>,
    #[serde(default)]
    merged_at: Option<String>,
    #[serde(default)]
    live: Option<String>,
}

#[derive(Deserialize)]
struct LegacyWorkNote {
    task: String,
    #[serde(default)]
    at: Option<String>,
    #[serde(default)]
    text: Option<String>,
}

#[derive(Deserialize)]
struct LegacyFollowupReceipt {
    id: String,
    #[serde(default)]
    evidence: Option<String>,
    #[serde(default)]
    at: Option<String>,
}

#[derive(Deserialize)]
struct LegacyOqItem {
    #[serde(rename = "ref")]
    item_ref: String,
    #[serde(default)]
    prs: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    created: Option<String>,
    #[serde(default)]
    updated: Option<String>,
}

type LegacyWorkData = (Vec<TaskSyncRow>, Vec<PrSyncRow>, Vec<TaskNoteInput>);

fn read_legacy_work_db(path: &Path) -> Result<LegacyWorkData, AppError> {
    if !path.exists() {
        return Ok((Vec::new(), Vec::new(), Vec::new()));
    }
    let raw_tasks: Vec<LegacyWorkTask> = query_sqlite_json(
        path,
        "SELECT id, title, lane, who, next, waits, state, eta, created, touched FROM tasks",
    )?;
    let tasks = raw_tasks
        .into_iter()
        .filter(|row| !row.id.trim().is_empty())
        .map(|row| TaskSyncRow {
            id: row.id,
            title: row.title.unwrap_or_default(),
            lane: row.lane.unwrap_or_default(),
            who: row.who.unwrap_or_default(),
            next: row.next.unwrap_or_default(),
            waits: row.waits.unwrap_or_default(),
            state: row.state.unwrap_or_else(|| "waiting".to_owned()),
            eta: row.eta.unwrap_or_default(),
            created: row.created.unwrap_or_default(),
            touched: row.touched.unwrap_or_default(),
        })
        .collect();

    let raw_prs: Vec<LegacyWorkPr> = query_sqlite_json(
        path,
        "SELECT n, task, title, state, draft, merge, checks, branch, base, pushed, merged_sha, merged_at, live FROM prs",
    )?;
    let prs = raw_prs
        .into_iter()
        .filter(|row| row.n > 0)
        .map(|row| PrSyncRow {
            n: row.n,
            task: row.task.unwrap_or_default(),
            title: row.title.unwrap_or_default(),
            state: row.state.unwrap_or_else(|| "open".to_owned()),
            draft: row.draft.unwrap_or(0) != 0,
            merge_state: row.merge.unwrap_or_default(),
            checks: row.checks.unwrap_or_default(),
            branch: row.branch.unwrap_or_default(),
            base: row.base.unwrap_or_default(),
            pushed: row.pushed.unwrap_or_default(),
            head_sha: String::new(),
            merged_sha: row.merged_sha.unwrap_or_default(),
            merged_at: row.merged_at.unwrap_or_default(),
            live: row.live.unwrap_or_default(),
        })
        .collect();

    let raw_notes: Vec<LegacyWorkNote> =
        query_sqlite_json(path, "SELECT task, at, text FROM notes")?;
    let notes = raw_notes
        .into_iter()
        .filter_map(|row| {
            let at = row.at.unwrap_or_default();
            if row.task.trim().is_empty() || at.trim().is_empty() {
                return None;
            }
            Some(TaskNoteInput {
                task_id: row.task,
                at,
                text: row.text.unwrap_or_default(),
            })
        })
        .collect();

    Ok((tasks, prs, notes))
}

fn read_legacy_followup_db(
    path: &Path,
    fallback_secs: i64,
) -> Result<Vec<OwnerWorkLinkInput>, AppError> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let rows: Vec<LegacyFollowupReceipt> = query_sqlite_json(
        path,
        "SELECT id, evidence, at FROM receipt WHERE stage = 'linked'",
    )?;
    let mut links = Vec::new();
    for row in rows {
        let evidence = row.evidence.unwrap_or_default();
        let linked_at = row
            .at
            .as_deref()
            .and_then(parse_iso_utc_millis)
            .map_or(fallback_secs, |ms| ms / 1_000);
        let summary: String = evidence.chars().take(240).collect();
        for work_id in extract_work_ids_from_text(&evidence) {
            links.push(OwnerWorkLinkInput {
                task_id: work_id,
                source_ref: format!("followup/{}", row.id),
                summary: summary.clone(),
                linked_at,
            });
        }
    }
    Ok(links)
}

fn read_legacy_owner_questions_db(
    path: &Path,
    fallback_secs: i64,
) -> Result<Vec<OwnerQuestionInput>, AppError> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let rows: Vec<LegacyOqItem> = query_sqlite_json(
        path,
        "SELECT ref, prs, title, status, created, updated FROM items",
    )?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let status = row.status.unwrap_or_else(|| "open".to_owned());
        if !matches!(status.as_str(), "open" | "answered" | "closed") {
            continue;
        }
        let title = row.title.unwrap_or_default();
        let prs = row.prs.unwrap_or_default();
        let task_id = extract_work_ids_from_text(&title)
            .into_iter()
            .next()
            .unwrap_or_default();
        let created_at = row
            .created
            .as_deref()
            .and_then(parse_iso_utc_millis)
            .map_or(fallback_secs, |ms| ms / 1_000);
        let updated_at = row
            .updated
            .as_deref()
            .and_then(parse_iso_utc_millis)
            .map_or(created_at, |ms| ms / 1_000);
        out.push(OwnerQuestionInput {
            item_ref: row.item_ref,
            task_id,
            prs,
            title,
            status,
            created_at,
            updated_at,
        });
    }
    Ok(out)
}

fn read_legacy_answers_db(path: &Path) -> Result<Option<LegacyAnswersImport>, AppError> {
    if !path.exists() {
        return Ok(None);
    }
    Ok(Some(LegacyAnswersImport {
        batches: query_sqlite_json(
            path,
            "SELECT id, digest, target, state, created FROM batches",
        )?,
        answers: query_sqlite_json(
            path,
            "SELECT batch, ref, revision, question, choice, note, stage, at FROM answers",
        )?,
        events: query_sqlite_json(path, "SELECT id, batch, ref, stage, at, detail FROM events")?,
        review_outcomes: query_sqlite_json(
            path,
            "SELECT batch, ref, revision, evidence FROM review_outcomes",
        )?,
        source_decisions: query_sqlite_json(path, "SELECT ref, observed FROM source_decisions")?,
        source_reopened: query_sqlite_json(path, "SELECT ref, observed FROM source_reopened")?,
    }))
}

fn read_legacy_briefings_db(path: &Path) -> Result<Option<LegacyBriefingsImport>, AppError> {
    if !path.exists() {
        return Ok(None);
    }
    Ok(Some(LegacyBriefingsImport {
        status_clocks: query_sqlite_json(path, "SELECT observed, body FROM status_clocks")?,
        check_digest: query_sqlite_json(
            path,
            "SELECT version, target, observed, body, seen, attempted, delivery FROM check_digest",
        )?,
        check_receipt: query_sqlite_json(path, "SELECT target, body FROM check_receipt")?,
        check_followup: query_sqlite_json(
            path,
            "SELECT id, original, acknowledged, first_seen FROM check_followup",
        )?,
        topic_reports: query_sqlite_json(
            path,
            "SELECT digest, source, topic, revision, actor, reference, summary, at FROM topic_reports",
        )?,
    }))
}

fn query_sqlite_json<T: for<'de> Deserialize<'de>>(
    path: &Path,
    sql: &str,
) -> Result<Vec<T>, AppError> {
    let output = Command::new("sqlite3")
        .arg("-readonly")
        .arg("-json")
        .arg(path)
        .arg(sql)
        .output()
        .map_err(|err| AppError::Invalid(format!("failed to invoke sqlite3: {err}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(AppError::Invalid(format!(
            "sqlite3 read failed for {}: {}",
            path.display(),
            stderr.trim()
        )));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    Ok(serde_json::from_str(trimmed)?)
}
