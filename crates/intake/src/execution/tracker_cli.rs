//! Native Rust CLI commands replacing legacy `work.py`, `oq.py`, and `followup.py`
//! directly against the single `coord.sqlite` database.

use coord_domain::{format_unix_iso_utc, validate_owner_approval_paths};
use serde_json::{Value, json};
use sqlx::Row as _;

use crate::{
    Reply, db,
    error::{AppError, CommandReply},
};

use super::{
    digest_store, github_transport,
    legacy_import::DEFAULT_PROJECT,
    owner_work_store::{self, OqListFilter, OwnerQuestionInput, OwnerWorkLinkInput},
    workboard_sync::{self, TaskListFilter, TaskPatch, TaskSyncRow},
};

/// Native Rust replacement for `work.py` (`new`, `set`, `note`, `ls`, `sync`, `deployed`),
/// plus `show` (one task with its PRs and notes) and `production` (the recorded production
/// branch head).
pub async fn work_cli(db_path: &str, args: &[String], now_secs: i64) -> Reply {
    run_work_cli(db_path, args, now_secs).await.into()
}

/// Native Rust replacement for `oq.py` (`add`, `answer`, `close`, `ls`) with fixed
/// CODEOWNERS approval-gate validation (allowing `.github/workflows/` + `scripts/ci/`).
pub async fn oq_cli(db_path: &str, args: &[String], now_secs: i64) -> Reply {
    run_oq_cli(db_path, args, now_secs).await.into()
}

/// Native Rust replacement for `followup.py` (`link`, `ls`).
pub async fn followup_cli(db_path: &str, args: &[String], now_secs: i64) -> Reply {
    run_followup_cli(db_path, args, now_secs).await.into()
}

async fn run_work_cli(
    db_path: &str,
    args: &[String],
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let Some(cmd) = args.first().map(String::as_str) else {
        return CommandReply::ok(&json!({
            "commands": [
                "work new ID TITLE [--lane L] [--who W] [--state S] [--waits W] [--next N]",
                "work set ID [--state S] [--who W] [--waits W] [--next N] [--lane L] [--eta E] [--title T] [--pr N]...",
                "work note ID TEXT...",
                "work show ID",
                "work ls [all | --all | --state S]",
                "work sync [REPO]",
                "work deployed SHA [REPO]",
                "work production [REPO]"
            ]
        }));
    };
    let rest = &args[1..];
    match cmd {
        "new" => work_new(db_path, rest, now_secs).await,
        "set" => work_set(db_path, rest, now_secs).await,
        "note" => work_note(db_path, rest, now_secs).await,
        "ls" => work_ls(db_path, rest).await,
        "show" => work_show(db_path, rest).await,
        "production" => {
            let project = rest.first().map_or(DEFAULT_PROJECT, String::as_str);
            let mut conn = db::open_reader(db_path).await?;
            let head = digest_store::load_production_head(&mut conn, project).await?;
            CommandReply::ok(&json!({ "project": project, "production": head }))
        }
        "sync" => {
            let repo = rest.first().map_or(DEFAULT_PROJECT, String::as_str);
            let reply = github_transport::gh_sync(db_path, repo, now_secs).await;
            let val = serde_json::from_str(&reply.0.json)?;
            if reply.succeeded() {
                CommandReply::ok(&val)
            } else {
                CommandReply::rejected(&val)
            }
        }
        "deployed" => {
            let Some(sha) = rest.first() else {
                return Err(AppError::Invalid("Use work deployed SHA [REPO]".into()));
            };
            let repo = rest.get(1).map_or(DEFAULT_PROJECT, String::as_str);
            let reply = github_transport::gh_deployed(db_path, repo, sha, now_secs).await;
            let val = serde_json::from_str(&reply.0.json)?;
            if reply.succeeded() {
                CommandReply::ok(&val)
            } else {
                CommandReply::rejected(&val)
            }
        }
        other => Err(AppError::Invalid(format!(
            "unknown work subcommand: {other}"
        ))),
    }
}

async fn work_new(db_path: &str, rest: &[String], now_secs: i64) -> Result<CommandReply, AppError> {
    if rest.len() < 2 {
        return Err(AppError::Invalid(
            "Use work new ID TITLE [--lane L] [--who W] [--state S] [--waits W] [--next N]".into(),
        ));
    }
    let id = rest[0].clone();
    let title = rest[1].clone();
    let mut project = DEFAULT_PROJECT.to_owned();
    let mut lane = String::new();
    let mut who = String::new();
    let mut state = "planned".to_owned();
    let mut waits = String::new();
    let mut next = String::new();
    let mut eta = String::new();
    let mut i = 2_usize;
    while i < rest.len() {
        match rest[i].as_str() {
            "--project" => project = take_opt(rest, &mut i, "--project")?,
            "--lane" => lane = take_opt(rest, &mut i, "--lane")?,
            "--who" => who = take_opt(rest, &mut i, "--who")?,
            "--state" => state = take_opt(rest, &mut i, "--state")?,
            "--waits" => waits = take_opt(rest, &mut i, "--waits")?,
            "--next" => next = take_opt(rest, &mut i, "--next")?,
            "--eta" => eta = take_opt(rest, &mut i, "--eta")?,
            other => {
                return Err(AppError::Invalid(format!(
                    "unknown work new option: {other}"
                )));
            }
        }
        i += 1;
    }
    let ts = format_unix_iso_utc(now_secs);
    let row = TaskSyncRow {
        id,
        title,
        lane,
        who,
        next,
        waits,
        state,
        eta,
        created: ts.clone(),
        touched: ts,
    };
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res = workboard_sync::create_single_task(&mut conn, &project, &row).await;
    finish_tx(&mut conn, res).await
}

async fn work_set(db_path: &str, rest: &[String], now_secs: i64) -> Result<CommandReply, AppError> {
    let Some(task_id) = rest.first() else {
        return Err(AppError::Invalid(
            "Use work set ID [--state S] [--who W] [--waits W] [--next N] [--lane L] [--eta E] [--title T] [--pr N]..."
                .into(),
        ));
    };
    let mut project = DEFAULT_PROJECT.to_owned();
    let mut patch = TaskPatch::default();
    let mut prs: Vec<i64> = Vec::new();
    let mut i = 1_usize;
    while i < rest.len() {
        match rest[i].as_str() {
            "--project" => project = take_opt(rest, &mut i, "--project")?,
            "--title" => patch.title = Some(take_opt(rest, &mut i, "--title")?),
            "--lane" => patch.lane = Some(take_opt(rest, &mut i, "--lane")?),
            "--who" => patch.who = Some(take_opt(rest, &mut i, "--who")?),
            "--next" => patch.next = Some(take_opt(rest, &mut i, "--next")?),
            "--waits" => patch.waits = Some(take_opt(rest, &mut i, "--waits")?),
            "--state" => patch.state = Some(take_opt(rest, &mut i, "--state")?),
            "--eta" => patch.eta = Some(take_opt(rest, &mut i, "--eta")?),
            "--pr" => prs.push(parse_pr_number(&take_opt(rest, &mut i, "--pr")?)?),
            other => {
                return Err(AppError::Invalid(format!(
                    "unknown work set option: {other}"
                )));
            }
        }
        i += 1;
    }
    let ts = format_unix_iso_utc(now_secs);
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res = async {
        let mut summary =
            workboard_sync::patch_single_task(&mut conn, &project, task_id, &patch, &ts).await?;
        if !prs.is_empty() {
            let mut attached = Vec::with_capacity(prs.len());
            for n in &prs {
                attached.push(attach_pr(&mut conn, &project, task_id.trim(), *n).await?);
            }
            summary["prs"] = Value::Array(attached);
        }
        Ok(summary)
    }
    .await;
    finish_tx(&mut conn, res).await
}

fn parse_pr_number(raw: &str) -> Result<i64, AppError> {
    raw.trim()
        .trim_start_matches('#')
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| AppError::Invalid(format!("invalid PR number: {raw}")))
}

async fn attach_pr(
    conn: &mut sqlx::SqliteConnection,
    project: &str,
    task_id: &str,
    n: i64,
) -> Result<Value, AppError> {
    let Some(previous) = workboard_sync::reassign_pr(conn, project, n, task_id).await? else {
        return Err(AppError::Invalid(format!(
            "PR #{n} is not tracked yet; run work sync first"
        )));
    };
    let previous_task =
        (!previous.is_empty() && previous != task_id).then_some(Value::String(previous));
    Ok(json!({ "n": n, "previous_task": previous_task }))
}

async fn work_show(db_path: &str, rest: &[String]) -> Result<CommandReply, AppError> {
    let mut project = DEFAULT_PROJECT.to_owned();
    let mut task_id: Option<&str> = None;
    let mut i = 0_usize;
    while i < rest.len() {
        match rest[i].as_str() {
            "--project" => project = take_opt(rest, &mut i, "--project")?,
            id if task_id.is_none() && !id.starts_with("--") => task_id = Some(id.trim()),
            other => {
                return Err(AppError::Invalid(format!(
                    "unknown work show option: {other}"
                )));
            }
        }
        i += 1;
    }
    let Some(task_id) = task_id.filter(|id| !id.is_empty()) else {
        return Err(AppError::Invalid("Use work show ID".into()));
    };
    let mut conn = db::open_reader(db_path).await?;
    let board = workboard_sync::load_workboard(&mut conn, &project).await?;
    let Some(mut task) = board["tasks"]
        .as_array()
        .and_then(|tasks| tasks.iter().find(|t| t["id"] == task_id))
        .cloned()
    else {
        return Err(AppError::Invalid(format!("task not found: {task_id}")));
    };
    let notes: Vec<Value> = sqlx::query(
        "SELECT at, text FROM tracker_task_notes \
         WHERE project = ? AND task_id = ? ORDER BY at ASC",
    )
    .bind(&project)
    .bind(task_id)
    .fetch_all(&mut conn)
    .await?
    .into_iter()
    .map(|row| json!({ "at": row.get::<String, _>("at"), "text": row.get::<String, _>("text") }))
    .collect();
    let followups = owner_work_store::list_owner_work_links(&mut conn, Some(task_id)).await?;
    task["project"] = json!(project);
    task["notes"] = Value::Array(notes);
    task["followups"] = followups["links"].clone();
    CommandReply::ok(&task)
}

async fn work_note(
    db_path: &str,
    rest: &[String],
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let [task_id, words @ ..] = rest else {
        return Err(AppError::Invalid("Use work note ID TEXT...".into()));
    };
    if words.is_empty() {
        return Err(AppError::Invalid("Use work note ID TEXT...".into()));
    }
    let text = words.join(" ");
    let ts = format_unix_iso_utc(now_secs);
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res = async {
        let saved =
            owner_work_store::append_task_note(&mut conn, DEFAULT_PROJECT, task_id, &ts, &text)
                .await?;
        let _ = workboard_sync::touch_task(&mut conn, DEFAULT_PROJECT, task_id, &ts).await?;
        Ok::<_, AppError>(saved)
    }
    .await;
    finish_tx(&mut conn, res).await
}

async fn work_ls(db_path: &str, rest: &[String]) -> Result<CommandReply, AppError> {
    let mut project = DEFAULT_PROJECT.to_owned();
    let mut all = false;
    let mut state: Option<String> = None;
    let mut i = 0_usize;
    while i < rest.len() {
        match rest[i].as_str() {
            "--all" | "all" => all = true,
            "--project" => project = take_opt(rest, &mut i, "--project")?,
            "--state" => state = Some(take_opt(rest, &mut i, "--state")?),
            other => {
                return Err(AppError::Invalid(format!(
                    "unknown work ls option: {other}"
                )));
            }
        }
        i += 1;
    }
    let filter = match (all, state.as_deref()) {
        (_, Some(s)) => TaskListFilter::State(s),
        (true, None) => TaskListFilter::All,
        (false, None) => TaskListFilter::Open,
    };
    let mut conn = db::open_reader(db_path).await?;
    let val = workboard_sync::list_tasks(&mut conn, &project, filter).await?;
    CommandReply::ok(&val)
}

async fn run_oq_cli(
    db_path: &str,
    args: &[String],
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let Some(cmd) = args.first().map(String::as_str) else {
        return CommandReply::ok(&json!({
            "commands": [
                "oq add REF TITLE [--task W####] [--prs N,...] [--rec R --why TEXT] [--owned-path PATH...]",
                "oq answer REF",
                "oq close REF",
                "oq ls [--all]"
            ]
        }));
    };
    let rest = &args[1..];
    match cmd {
        "add" => oq_add(db_path, rest, now_secs).await,
        "answer" => oq_set_status(db_path, rest, "answered", now_secs).await,
        "close" => oq_set_status(db_path, rest, "closed", now_secs).await,
        "ls" => {
            let filter = if rest.first().map(String::as_str) == Some("--all") {
                OqListFilter::All
            } else {
                OqListFilter::OpenOnly
            };
            let mut conn = db::open_reader(db_path).await?;
            let val = owner_work_store::list_owner_questions(&mut conn, filter).await?;
            CommandReply::ok(&val)
        }
        other => Err(AppError::Invalid(format!("unknown oq subcommand: {other}"))),
    }
}

async fn oq_add(db_path: &str, rest: &[String], now_secs: i64) -> Result<CommandReply, AppError> {
    if rest.len() < 2 {
        return Err(AppError::Invalid(
            "Use oq add REF TITLE [--task W####] [--prs N,...] [--rec R --why TEXT] [--owned-path PATH...]"
                .into(),
        ));
    }
    let item_ref = rest[0].clone();
    let title = rest[1].clone();
    let mut task_id = String::new();
    let mut prs = String::new();
    let mut rec: Option<String> = None;
    let mut why: Option<String> = None;
    let mut owned_paths = Vec::new();
    let mut i = 2_usize;
    while i < rest.len() {
        match rest[i].as_str() {
            "--task" => task_id = take_opt(rest, &mut i, "--task")?,
            "--prs" | "--pr" => prs = take_opt(rest, &mut i, "--prs")?,
            "--rec" => rec = Some(take_opt(rest, &mut i, "--rec")?),
            "--why" => why = Some(take_opt(rest, &mut i, "--why")?),
            "--owned-path" => owned_paths.push(take_opt(rest, &mut i, "--owned-path")?),
            other => return Err(AppError::Invalid(format!("unknown oq add option: {other}"))),
        }
        i += 1;
    }
    if rec.is_some() && why.as_deref().is_none_or(|w| w.trim().is_empty()) {
        return Err(AppError::Invalid(
            "--rec needs --why: state in one sentence why you recommend it".into(),
        ));
    }
    if !owned_paths.is_empty() {
        let first_pr = prs
            .split([',', ' ', '#'])
            .find_map(|tok| tok.trim().parse::<u64>().ok())
            .unwrap_or(0);
        validate_owner_approval_paths(first_pr, &owned_paths).map_err(AppError::Invalid)?;
    }
    let input = OwnerQuestionInput {
        item_ref,
        task_id,
        prs,
        title,
        status: "open".to_owned(),
        created_at: now_secs,
        updated_at: now_secs,
    };
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res = owner_work_store::upsert_owner_question(&mut conn, &input).await;
    finish_tx(&mut conn, res).await
}

async fn oq_set_status(
    db_path: &str,
    rest: &[String],
    status: &str,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let Some(item_ref) = rest.first() else {
        return Err(AppError::Invalid("Supply oq item REF".into()));
    };
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res =
        owner_work_store::update_owner_question_status(&mut conn, item_ref, status, now_secs).await;
    finish_tx(&mut conn, res).await
}

async fn run_followup_cli(
    db_path: &str,
    args: &[String],
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let Some(cmd) = args.first().map(String::as_str) else {
        return CommandReply::ok(&json!({
            "commands": [
                "followup link TASK_ID SOURCE_REF [SUMMARY...]",
                "followup ls [TASK_ID]"
            ]
        }));
    };
    let rest = &args[1..];
    match cmd {
        "link" => {
            let [task_id, source_ref, tail @ ..] = rest else {
                return Err(AppError::Invalid(
                    "Use followup link TASK_ID SOURCE_REF [SUMMARY...]".into(),
                ));
            };
            let mut conn = db::open_writer(db_path).await?;
            db::begin_immediate(&mut conn).await?;
            let res = owner_work_store::link_owner_work(
                &mut conn,
                OwnerWorkLinkInput {
                    task_id: task_id.clone(),
                    source_ref: source_ref.clone(),
                    summary: tail.join(" "),
                    linked_at: now_secs,
                },
            )
            .await;
            finish_tx(&mut conn, res).await
        }
        "ls" => {
            let mut conn = db::open_reader(db_path).await?;
            let val = owner_work_store::list_owner_work_links(
                &mut conn,
                rest.first().map(String::as_str),
            )
            .await?;
            CommandReply::ok(&val)
        }
        other => Err(AppError::Invalid(format!(
            "unknown followup subcommand: {other}"
        ))),
    }
}

fn take_opt(args: &[String], idx: &mut usize, name: &str) -> Result<String, AppError> {
    *idx += 1;
    args.get(*idx)
        .cloned()
        .ok_or_else(|| AppError::Invalid(format!("missing value for {name}")))
}

async fn finish_tx(
    conn: &mut sqlx::SqliteConnection,
    res: Result<serde_json::Value, AppError>,
) -> Result<CommandReply, AppError> {
    match res {
        Ok(val) => {
            db::commit(conn).await?;
            CommandReply::ok(&val)
        }
        Err(err) => {
            db::rollback(conn).await?;
            Err(err)
        }
    }
}
