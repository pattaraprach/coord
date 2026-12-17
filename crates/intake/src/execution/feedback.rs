use std::collections::BTreeSet;
use std::fs;

use coord_domain::{LaunchQueueState, is_valid_work_id};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    Reply, db,
    error::{AppError, CommandReply},
};

use super::{
    answer_store::{self, ReportAnswerInput},
    checks_cli,
    digest_store::{self, TopicReportInput},
    dispatch,
    legacy_import::{self, DEFAULT_PROJECT, LegacyDbPaths},
    owner_work_store::{self, OwnerWorkLinkInput, QueueLaunchInput},
    workflow_cli,
};

/// Whether dropped-work evaluation refreshes legacy `~/.rsh-coord/*.db` snapshots first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LegacySyncMode {
    /// Import legacy `SQLite` DBs if present before evaluating `coord.sqlite`.
    RefreshIfPresent,
    /// Evaluate strictly what is already stored in `coord.sqlite`.
    CoordSqliteOnly,
}

/// Evaluate DB-strict dropped owner work and overdue pending launches on `db_path`.
pub async fn dropped_work_check(
    db_path: &str,
    project: Option<&str>,
    monitor_json_path: Option<&str>,
    sync_mode: LegacySyncMode,
    now_secs: i64,
) -> Reply {
    run_dropped_work_check(db_path, project, monitor_json_path, sync_mode, now_secs)
        .await
        .into()
}

/// Native Rust equivalent of `coord-feedback` for `admit`, `ci`, `list`, `show`,
/// `ack`, `progress`, `proof`, `verified`, `seen`, and `queue`.
pub async fn feedback(
    db_path: &str,
    args: &[String],
    monitor_json_path: Option<&str>,
    now_secs: i64,
) -> Reply {
    run_feedback(db_path, args, monitor_json_path, now_secs)
        .await
        .into()
}

async fn run_feedback(
    db_path: &str,
    args: &[String],
    monitor_json_path: Option<&str>,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let Some(cmd) = args.first().map(String::as_str) else {
        return CommandReply::ok(&json!({
            "commands": [
                "admit [HOST]",
                "ci [HOST]",
                "fleet",
                "checks [--all | --stalled | ID]",
                "dropped-work [--project REPO] [--no-sync]",
                "queue-launch WORKER TASK_ID [--brief PATH] [--title TITLE] [--class CLASS] [--account ACCT] [--thinking LEVEL] [--host HOST] [--started] [--queued-at SECS] [--deadline SECS]",
                "retry-launches [--dry-run]",
                "start-launch WORKER [HOST]",
                "cancel-launch WORKER",
                "link-owner TASK_ID SOURCE_REF [SUMMARY...]",
                "migrate-legacy [PROJECT]",
                "send NAME TEXT [--dry-run] [--force]",
                "stack-want HOST WORKER [TASK_ID] [--bug]",
                "stack-free HOST WORKER",
                "stack-ls [HOST]",
                "stack-seed [WAITING_TSV]",
                "enqueue-check PR HEAD40 --verdict ok|missing --ci STATUS --threads N --ui ok|missing --owner ok|missing [--held]",
                "playbooks",
                "triage-ledger [WAITING_TSV]",
                "pass-brief",
                "list",
                "show BATCH [REF]",
                "ack BATCH REF|all [NOTE]",
                "progress BATCH REF TEXT",
                "proof BATCH REF TEXT",
                "verified BATCH REF TEXT",
                "seen [VERSION|latest]",
                "queue"
            ]
        }));
    };
    let rest = &args[1..];
    let now_ms = now_secs
        .checked_mul(1_000)
        .ok_or_else(|| AppError::Invalid("clock overflow".into()))?;

    match cmd {
        "admit" => feedback_admit(rest, monitor_json_path, now_secs),
        "ci" => feedback_ci(rest, monitor_json_path, now_secs),
        "fleet" => feedback_fleet(monitor_json_path, now_secs),
        "checks" => feedback_checks(db_path, rest, monitor_json_path, now_secs).await,
        "dropped-work" => feedback_dropped_work(db_path, rest, monitor_json_path, now_secs).await,
        "queue-launch" => feedback_queue_launch(db_path, rest, now_secs).await,
        "retry-launches" => workflow_cli::feedback_retry_launches(db_path, rest, now_secs).await,
        "start-launch" => {
            feedback_update_launch(db_path, rest, LaunchQueueState::Started, now_secs).await
        }
        "cancel-launch" => {
            feedback_update_launch(db_path, rest, LaunchQueueState::Cancelled, now_secs).await
        }
        "link-owner" => feedback_link_owner(db_path, rest, now_secs).await,
        "migrate-legacy" => feedback_migrate_legacy(db_path, rest, now_secs).await,
        "send" => workflow_cli::feedback_send(rest, monitor_json_path, now_secs).await,
        "stack-want" => workflow_cli::feedback_stack_want(db_path, rest, now_secs).await,
        "stack-free" => workflow_cli::feedback_stack_free(db_path, rest, now_secs).await,
        "stack-ls" => workflow_cli::feedback_stack_ls(db_path, rest).await,
        "stack-seed" => workflow_cli::feedback_stack_seed(db_path, rest, now_secs).await,
        "enqueue-check" => workflow_cli::feedback_enqueue_check(rest),
        "playbooks" => workflow_cli::feedback_playbooks(db_path, monitor_json_path).await,
        "triage-ledger" => workflow_cli::feedback_triage_ledger(rest),
        "pass-brief" => {
            workflow_cli::feedback_pass_brief(db_path, monitor_json_path, now_secs).await
        }
        "list" => feedback_list(db_path, now_ms).await,
        "show" => feedback_show(db_path, rest, now_ms).await,
        "ack" | "progress" | "proof" | "verified" => {
            feedback_report(db_path, cmd, rest, now_ms).await
        }
        "reported" => feedback_reported_work(db_path, rest, now_ms).await,
        "seen" => feedback_seen(db_path, rest, now_ms).await,
        "queue" => feedback_queue(db_path, now_secs).await,
        other => Err(AppError::Invalid(format!(
            "unsupported feedback command: {other}"
        ))),
    }
}

fn read_ci_assessment(monitor_json_path: Option<&str>, now_secs: i64) -> Result<Value, AppError> {
    let path = monitor_json_path
        .ok_or_else(|| AppError::Invalid("monitor snapshot path required".into()))?;
    let raw = fs::read_to_string(path)?;
    let reply = checks_cli::ci_health(&raw, now_secs);
    if !reply.succeeded() {
        return Err(AppError::Invalid(reply.json().to_owned()));
    }
    Ok(serde_json::from_str(reply.json())?)
}

fn feedback_admit(
    rest: &[String],
    monitor_json_path: Option<&str>,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let health = read_ci_assessment(monitor_json_path, now_secs)?;
    match rest {
        [] => {
            if let Some(unified) = health.get("unified_admissible") {
                CommandReply::ok(unified)
            } else {
                CommandReply::ok(&health["admissible_hosts"])
            }
        }
        [flag] if flag == "--ci-only" => admit_ci_only_list(&health),
        [flag, host] if flag == "--ci-only" => admit_ci_only_host(&health, host),
        [host] => admit_single_host(&health, host),
        _ => Err(AppError::Invalid(
            "Use admit [--ci-only [HOST] | HOST]".into(),
        )),
    }
}

fn admit_ci_only_list(health: &Value) -> Result<CommandReply, AppError> {
    if let Some(unified_map) = health.get("unified_hosts").and_then(Value::as_object) {
        let ci_clear: Vec<String> = unified_map
            .iter()
            .filter(|(_, entry)| {
                let ssh_host = entry.get("host").and_then(Value::as_str);
                ssh_host.is_some_and(|h| {
                    health["hosts"]
                        .get(h)
                        .and_then(|r| r.get("state"))
                        .and_then(Value::as_str)
                        == Some("clear")
                })
            })
            .map(|(alias, _)| alias.clone())
            .collect();
        return CommandReply::ok(&json!(ci_clear));
    }
    CommandReply::ok(&health["admissible_hosts"])
}

fn admit_ci_only_host(health: &Value, host: &str) -> Result<CommandReply, AppError> {
    let resolved = health
        .get("unified_hosts")
        .and_then(|map| map.get(host))
        .and_then(|row| row.get("host"))
        .and_then(Value::as_str)
        .unwrap_or(host);
    let entry = health["hosts"].get(resolved);
    let allowed = entry
        .and_then(|row| row.get("state"))
        .and_then(Value::as_str)
        == Some("clear");
    if allowed {
        CommandReply::ok(&json!({
            "allowed": true,
            "host": host,
            "liveness": health["liveness"]
        }))
    } else {
        let reason = entry
            .and_then(|row| row.get("block_signal"))
            .and_then(Value::as_str)
            .unwrap_or("CI readings unavailable");
        CommandReply::rejected(&json!({
            "allowed": false,
            "host": host,
            "liveness": health["liveness"],
            "reason": reason
        }))
    }
}

fn admit_single_host(health: &Value, host: &str) -> Result<CommandReply, AppError> {
    if let Some(unified_map) = health.get("unified_hosts").and_then(Value::as_object)
        && let Some((alias, entry)) = unified_map.iter().find(|(alias, row)| {
            alias.as_str() == host || row.get("host").and_then(Value::as_str) == Some(host)
        })
    {
        let blockers: Vec<String> = entry
            .get("blockers")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if blockers.is_empty() {
            return CommandReply::ok(&json!({
                "allowed": true,
                "host": alias,
                "liveness": health["liveness"]
            }));
        }
        return CommandReply::rejected(&json!({
            "allowed": false,
            "host": alias,
            "liveness": health["liveness"],
            "blockers": blockers,
            "reason": blockers.join(", ")
        }));
    }

    let entry = health["hosts"].get(host);
    let allowed = entry
        .and_then(|row| row.get("state"))
        .and_then(Value::as_str)
        == Some("clear");
    if allowed {
        CommandReply::ok(&json!({
            "allowed": true,
            "host": host,
            "liveness": health["liveness"]
        }))
    } else {
        let reason = entry
            .and_then(|row| row.get("block_signal"))
            .and_then(Value::as_str)
            .unwrap_or("Host unknown or not configured");
        CommandReply::rejected(&json!({
            "allowed": false,
            "host": host,
            "liveness": health["liveness"],
            "reason": reason
        }))
    }
}

fn feedback_ci(
    rest: &[String],
    monitor_json_path: Option<&str>,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let mut health = read_ci_assessment(monitor_json_path, now_secs)?;
    match rest {
        [] => CommandReply::ok(&health),
        [host] => {
            let resolved = resolve_ssh_host(&health, host);
            let Some(mut row) = health["hosts"].get(resolved).cloned() else {
                return Err(AppError::NotFound(format!("CI host not found: {host}")));
            };
            if let Some(unified_entry) = health
                .get("unified_hosts")
                .and_then(|map| map.get(host))
                .cloned()
                && let Some(obj) = row.as_object_mut()
            {
                obj.insert("alias".to_owned(), json!(host));
                obj.insert("ssh_host".to_owned(), json!(resolved));
                obj.insert("eligible".to_owned(), unified_entry["eligible"].clone());
                obj.insert("blockers".to_owned(), unified_entry["blockers"].clone());
            }
            health["hosts"] = json!({ host: row });
            if let Some(map) = health.as_object_mut() {
                map.remove("unified_admissible");
                map.remove("unified_hosts");
            }
            CommandReply::ok(&health)
        }
        _ => Err(AppError::Invalid("Use ci [HOST]".into())),
    }
}

fn resolve_ssh_host<'a>(health: &'a Value, host: &'a str) -> &'a str {
    if health["hosts"].get(host).is_some() {
        return host;
    }
    health
        .get("unified_hosts")
        .and_then(|map| map.get(host))
        .and_then(|row| row.get("host"))
        .and_then(Value::as_str)
        .unwrap_or(host)
}

async fn feedback_list(db_path: &str, now_ms: i64) -> Result<CommandReply, AppError> {
    let mut conn = db::open_writer(db_path).await?;
    let view = answer_store::list_answers(&mut conn, None, now_ms).await?;
    CommandReply::ok(&view)
}

async fn feedback_show(
    db_path: &str,
    rest: &[String],
    now_ms: i64,
) -> Result<CommandReply, AppError> {
    let Some(batch) = rest.first() else {
        return Err(AppError::Invalid("Supply a batch ID".into()));
    };
    let item_filter = rest.get(1).map(String::as_str);
    let mut conn = db::open_writer(db_path).await?;
    let view = answer_store::list_answers(&mut conn, Some(batch), now_ms).await?;
    let filtered: Vec<Value> = view["answers"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|row| {
            item_filter.is_none_or(|wanted| row.get("ref").and_then(Value::as_str) == Some(wanted))
        })
        .collect();
    if filtered.is_empty() {
        return Err(AppError::NotFound("Unknown decision".into()));
    }
    CommandReply::ok(&json!({ "batch": batch, "answers": filtered }))
}

async fn feedback_report(
    db_path: &str,
    stage: &str,
    rest: &[String],
    now_ms: i64,
) -> Result<CommandReply, AppError> {
    let [batch, item_ref, note @ ..] = rest else {
        return Err(AppError::Invalid(format!("Use {stage} BATCH REF [TEXT]")));
    };
    let text = note.join(" ");
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res = answer_store::report_answer(
        &mut conn,
        ReportAnswerInput {
            batch: batch.clone(),
            item_ref: item_ref.clone(),
            stage: stage.to_owned(),
            text,
            now_ms,
        },
    )
    .await;
    match res {
        Ok(value) => {
            db::commit(&mut conn).await?;
            CommandReply::ok(&value)
        }
        Err(err) => {
            db::rollback(&mut conn).await?;
            Err(err)
        }
    }
}

async fn feedback_reported_work(
    db_path: &str,
    rest: &[String],
    now_ms: i64,
) -> Result<CommandReply, AppError> {
    let (message_id, work_id, summary) = match rest {
        [msg, work, tail @ ..] if !tail.is_empty() && is_valid_work_id(work) => {
            (msg.as_str(), work.as_str(), tail.join(" "))
        }
        [msg, topic, rev, work, tail @ ..]
            if !tail.is_empty()
                && (topic == "none" || topic == "-")
                && (rev == "0" || rev == "-")
                && is_valid_work_id(work) =>
        {
            (msg.as_str(), work.as_str(), tail.join(" "))
        }
        _ => {
            return Err(AppError::Invalid(
                "Use reported message/ID WORK_ID \"result summary\" (or message/ID none 0 WORK_ID \"summary\")"
                    .into(),
            ));
        }
    };
    let Some(digits) = message_id.strip_prefix("message/") else {
        return Err(AppError::Invalid("Expected message/<id> reference".into()));
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(AppError::Invalid("Invalid message/<id> reference".into()));
    }
    let summary = summary.trim();
    if summary.is_empty() || summary.len() > 500 {
        return Err(AppError::Invalid("Supply a non-empty short summary".into()));
    }
    let digest = hex::encode(Sha256::digest(message_id.as_bytes()));
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res = digest_store::record_topic_report(
        &mut conn,
        TopicReportInput {
            digest: digest.clone(),
            source: "work-link".to_owned(),
            topic: message_id.to_owned(),
            revision: 1,
            actor: "coordinator".to_owned(),
            reference: work_id.to_owned(),
            summary: summary.to_owned(),
            at: now_ms,
            linked: false,
        },
    )
    .await;
    match res {
        Ok(mut value) => {
            db::commit(&mut conn).await?;
            value["message"] = json!(message_id);
            value["work_id"] = json!(work_id);
            CommandReply::ok(&value)
        }
        Err(err) => {
            db::rollback(&mut conn).await?;
            Err(err)
        }
    }
}

async fn feedback_seen(
    db_path: &str,
    rest: &[String],
    now_ms: i64,
) -> Result<CommandReply, AppError> {
    let version = match rest {
        [] => "latest",
        [v] => v.as_str(),
        _ => {
            return Err(AppError::Invalid(
                "Supply the version from coord-feedback checks (or latest)".into(),
            ));
        }
    };
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res = digest_store::mark_seen(&mut conn, version, now_ms).await;
    match res {
        Ok(value) => {
            db::commit(&mut conn).await?;
            CommandReply::ok(&value)
        }
        Err(err) => {
            db::rollback(&mut conn).await?;
            Err(err)
        }
    }
}

async fn feedback_queue(db_path: &str, now_secs: i64) -> Result<CommandReply, AppError> {
    let reply = dispatch(db_path, now_secs, r#"{"kind":"status"}"#).await;
    let parsed: Value = serde_json::from_str(reply.json())?;
    if reply.succeeded() {
        CommandReply::ok(&parsed)
    } else {
        CommandReply::rejected(&parsed)
    }
}

async fn feedback_dropped_work(
    db_path: &str,
    rest: &[String],
    monitor_json_path: Option<&str>,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let mut project: Option<&str> = None;
    let mut sync_mode = LegacySyncMode::RefreshIfPresent;
    let mut i = 0_usize;
    while i < rest.len() {
        match rest[i].as_str() {
            "--no-sync" => sync_mode = LegacySyncMode::CoordSqliteOnly,
            "--project" => {
                i += 1;
                project = Some(
                    rest.get(i)
                        .map(String::as_str)
                        .ok_or_else(|| AppError::Invalid("missing value for --project".into()))?,
                );
            }
            other => {
                return Err(AppError::Invalid(format!(
                    "unknown dropped-work option: {other}"
                )));
            }
        }
        i += 1;
    }
    run_dropped_work_check(db_path, project, monitor_json_path, sync_mode, now_secs).await
}

async fn run_dropped_work_check(
    db_path: &str,
    project: Option<&str>,
    monitor_json_path: Option<&str>,
    sync_mode: LegacySyncMode,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let effective_project = project.unwrap_or(DEFAULT_PROJECT);
    if sync_mode == LegacySyncMode::RefreshIfPresent
        && let Some(paths) = LegacyDbPaths::from_home(Some(effective_project))
    {
        let _ = legacy_import::import_legacy_from_paths(db_path, &paths, now_secs).await?;
    }
    let live = legacy_import::load_live_fleet_agents(monitor_json_path);
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let eval = async {
        let auto_started =
            owner_work_store::mark_live_launches_started(&mut conn, &live.worker_hosts, now_secs)
                .await?;
        let report = owner_work_store::evaluate_dropped_owner_work(
            &mut conn,
            effective_project,
            &live.labels,
            &live.id_prefixes,
            now_secs,
        )
        .await?;
        Ok::<_, AppError>((auto_started, report))
    }
    .await;
    let (auto_started, report) = match eval {
        Ok(res) => {
            db::commit(&mut conn).await?;
            res
        }
        Err(err) => {
            db::rollback(&mut conn).await?;
            return Err(err);
        }
    };
    let findings: Vec<Value> = report
        .findings
        .iter()
        .map(|f| {
            json!({
                "id": f.id,
                "category": f.category,
                "severity": f.severity.as_str(),
                "reason": f.reason,
                "action": f.action
            })
        })
        .collect();
    CommandReply::ok(&json!({
        "source": "sqlite",
        "project": effective_project,
        "evaluated_owner_tasks": report.evaluated_owner_tasks,
        "queued_launches": report.queued_launches,
        "auto_started_launches": auto_started,
        "count": findings.len(),
        "findings": findings
    }))
}

struct ParsedQueueLaunch {
    input: QueueLaunchInput,
    title: Option<String>,
    class_name: String,
    account: String,
    thinking: String,
    preferred_host: String,
    mark_started: bool,
}

fn parse_queue_launch_args(rest: &[String], now_secs: i64) -> Result<ParsedQueueLaunch, AppError> {
    if rest.len() < 2 {
        return Err(AppError::Invalid(
            "Use queue-launch WORKER TASK_ID [--brief PATH] [--title TITLE] [--class CLASS] [--account ACCT] [--thinking LEVEL] [--host HOST] [--started] [--queued-at SECS] [--deadline SECS]"
                .into(),
        ));
    }
    let worker_label = rest[0].clone();
    let task_id = rest[1].clone();
    let mut brief_path = String::new();
    let mut queued_at = now_secs;
    let mut deadline_secs = None;
    let mut title: Option<String> = None;
    let mut class_name = "heavy".to_owned();
    let mut account = "codex-m".to_owned();
    let mut thinking = "high".to_owned();
    let mut preferred_host = String::new();
    let mut mark_started = false;
    let mut i = 2_usize;
    while i < rest.len() {
        match rest[i].as_str() {
            "--brief" => brief_path = next_flag_value(rest, &mut i, "--brief")?,
            "--title" => title = Some(next_flag_value(rest, &mut i, "--title")?),
            "--class" => class_name = next_flag_value(rest, &mut i, "--class")?,
            "--account" => account = next_flag_value(rest, &mut i, "--account")?,
            "--thinking" => thinking = next_flag_value(rest, &mut i, "--thinking")?,
            "--host" => preferred_host = next_flag_value(rest, &mut i, "--host")?,
            "--started" => mark_started = true,
            "--queued-at" => {
                let raw = next_flag_value(rest, &mut i, "--queued-at")?;
                queued_at = raw
                    .parse::<i64>()
                    .map_err(|_| AppError::Invalid("invalid --queued-at integer".into()))?;
            }
            "--deadline" => {
                let raw = next_flag_value(rest, &mut i, "--deadline")?;
                deadline_secs = Some(
                    raw.parse::<i64>()
                        .map_err(|_| AppError::Invalid("invalid --deadline integer".into()))?,
                );
            }
            other => {
                return Err(AppError::Invalid(format!(
                    "unknown queue-launch option: {other}"
                )));
            }
        }
        i += 1;
    }
    Ok(ParsedQueueLaunch {
        input: QueueLaunchInput {
            worker_label,
            task_id,
            brief_path,
            queued_at,
            deadline_secs,
        },
        title,
        class_name,
        account,
        thinking,
        preferred_host,
        mark_started,
    })
}

async fn feedback_queue_launch(
    db_path: &str,
    rest: &[String],
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let parsed = parse_queue_launch_args(rest, now_secs)?;
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let worker_for_retry = parsed.input.worker_label.clone();
    let has_retry_spec = parsed.title.is_some();
    let host_for_start = parsed.preferred_host.clone();
    let res = async {
        let mut value =
            owner_work_store::queue_pending_launch(&mut conn, parsed.input, now_secs).await?;
        workflow_cli::save_retry_spec_if_present(
            &mut conn,
            &worker_for_retry,
            parsed.title,
            parsed.class_name,
            parsed.account,
            parsed.thinking,
            parsed.preferred_host,
        )
        .await?;
        if parsed.mark_started {
            let started_val = owner_work_store::update_pending_launch_state(
                &mut conn,
                &worker_for_retry,
                LaunchQueueState::Started,
                &host_for_start,
                now_secs,
            )
            .await?;
            value["status"] = started_val["status"].clone();
            value["host"] = started_val["host"].clone();
        }
        value["retry_spec_saved"] = json!(has_retry_spec);
        Ok::<Value, AppError>(value)
    }
    .await;
    match res {
        Ok(value) => {
            db::commit(&mut conn).await?;
            CommandReply::ok(&value)
        }
        Err(err) => {
            db::rollback(&mut conn).await?;
            Err(err)
        }
    }
}

fn next_flag_value(rest: &[String], idx: &mut usize, flag: &str) -> Result<String, AppError> {
    *idx += 1;
    rest.get(*idx)
        .cloned()
        .ok_or_else(|| AppError::Invalid(format!("missing value for {flag}")))
}

async fn feedback_update_launch(
    db_path: &str,
    rest: &[String],
    next_state: LaunchQueueState,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let Some(worker_label) = rest.first() else {
        return Err(AppError::Invalid("Supply WORKER label".into()));
    };
    let host = rest.get(1).map_or("", String::as_str);
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res = owner_work_store::update_pending_launch_state(
        &mut conn,
        worker_label,
        next_state,
        host,
        now_secs,
    )
    .await;
    match res {
        Ok(value) => {
            db::commit(&mut conn).await?;
            CommandReply::ok(&value)
        }
        Err(err) => {
            db::rollback(&mut conn).await?;
            Err(err)
        }
    }
}

async fn feedback_link_owner(
    db_path: &str,
    rest: &[String],
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let [task_id, source_ref, tail @ ..] = rest else {
        return Err(AppError::Invalid(
            "Use link-owner TASK_ID SOURCE_REF [SUMMARY...]".into(),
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
    match res {
        Ok(value) => {
            db::commit(&mut conn).await?;
            CommandReply::ok(&value)
        }
        Err(err) => {
            db::rollback(&mut conn).await?;
            Err(err)
        }
    }
}

async fn feedback_migrate_legacy(
    db_path: &str,
    rest: &[String],
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let project = rest.first().map(String::as_str);
    let paths = LegacyDbPaths::from_home(project)
        .ok_or_else(|| AppError::Invalid("HOME environment variable not set".into()))?;
    let summary = legacy_import::import_legacy_from_paths(db_path, &paths, now_secs).await?;
    CommandReply::ok(&summary)
}

fn feedback_fleet(
    monitor_json_path: Option<&str>,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let path = monitor_json_path
        .ok_or_else(|| AppError::Invalid("monitor snapshot path required".into()))?;
    let raw = fs::read_to_string(path)?;
    let health = read_ci_assessment(Some(path), now_secs)?;
    let snapshot: Value = serde_json::from_str(&raw)?;
    let mut hosts = Vec::new();
    if let Some(workers) = snapshot
        .get("observers")
        .and_then(|o| o.get("workers"))
        .and_then(Value::as_array)
    {
        for worker in workers {
            let ssh_host = worker.get("host").and_then(Value::as_str).unwrap_or("");
            let alias = worker
                .get("placement")
                .and_then(|p| p.get("name"))
                .and_then(Value::as_str)
                .unwrap_or(ssh_host);
            let unified = health.get("unified_hosts").and_then(|m| m.get(alias));
            let ci_row = health["hosts"].get(ssh_host);
            let agents = worker
                .get("agents")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let running = worker
                .get("agents")
                .and_then(Value::as_array)
                .map_or(0, |list| {
                    list.iter()
                        .filter(|a| a.get("status").and_then(Value::as_str) == Some("running"))
                        .count()
                });
            hosts.push(json!({
                "alias": alias,
                "ssh_host": ssh_host,
                "status": worker.get("status").cloned().unwrap_or(Value::Null),
                "eligible": unified.and_then(|u| u.get("eligible")).cloned().unwrap_or(json!(false)),
                "blockers": unified.and_then(|u| u.get("blockers")).cloned().unwrap_or(json!([])),
                "ci_state": ci_row.and_then(|r| r.get("state")).cloned().unwrap_or(Value::Null),
                "block_signal": ci_row.and_then(|r| r.get("block_signal")).cloned().unwrap_or(Value::Null),
                "running_agents": running,
                "total_agents": agents,
                "health": worker.get("health").cloned().unwrap_or(Value::Null)
            }));
        }
    }
    CommandReply::ok(&json!({
        "liveness": health["liveness"],
        "stopped_since_utc": health["stopped_since_utc"],
        "admissible_hosts": health["admissible_hosts"],
        "hosts": hosts,
        "checks": health["checks"]
    }))
}

async fn feedback_checks(
    db_path: &str,
    rest: &[String],
    monitor_json_path: Option<&str>,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let filter = rest.first().map(String::as_str);
    let mut digest = {
        let mut conn = db::open_reader(db_path).await?;
        digest_store::read_checks_digest(&mut conn).await?
    };
    let mut items = digest
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    if !legacy_import::is_temp_db_path(db_path)
        && let Some(now_ms) = now_secs.checked_mul(1_000).filter(|&ms| ms > 0)
    {
        items.extend(legacy_import::read_fresh_legacy_briefing_items(db_path, now_ms).await);
    }

    if let Ok(dw) = run_dropped_work_check(
        db_path,
        None,
        monitor_json_path,
        LegacySyncMode::CoordSqliteOnly,
        now_secs,
    )
    .await
        && let Ok(parsed) = serde_json::from_str::<Value>(&dw.json)
        && let Some(findings) = parsed.get("findings").and_then(Value::as_array)
    {
        for f in findings {
            items.push(json!({
                "id": f["id"],
                "reason": f["reason"],
                "action": f["action"],
                "category": f["category"],
                "severity": f["severity"]
            }));
        }
    }
    if let Ok(health) = read_ci_assessment(monitor_json_path, now_secs)
        && let Some(checks) = health.get("checks").and_then(Value::as_array)
    {
        let stopped = health.get("liveness").and_then(Value::as_str) == Some("stopped");
        for check in checks {
            let id = check.get("id").and_then(Value::as_str).unwrap_or("");
            if stopped || id.starts_with("host-overcap/") {
                items.push(check.clone());
            }
        }
    }

    let items = dedup_check_items(items);

    let filtered: Vec<Value> = match filter {
        None | Some("--all") => items,
        Some("--stalled") => items.into_iter().filter(is_stalled_check_item).collect(),
        Some(wanted) => items
            .into_iter()
            .filter(|row| {
                row.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| check_id_matches(id, wanted))
            })
            .collect(),
    };
    digest["count"] = json!(filtered.len());
    digest["items"] = json!(filtered);
    CommandReply::ok(&digest)
}

fn is_stalled_check_item(row: &Value) -> bool {
    let reason = row.get("reason").and_then(Value::as_str).unwrap_or("");
    let id = row.get("id").and_then(Value::as_str).unwrap_or("");
    reason.contains("Still blocked")
        || reason.contains("Dropped owner work")
        || reason.contains("Owner work not picked")
        || reason.contains("Host overcap")
        || id.starts_with("dropped-owner-work/")
        || id.starts_with("owner-work-not-picked/")
        || id.starts_with("host-overcap/")
}

fn check_id_matches(id: &str, wanted: &str) -> bool {
    id == wanted
        || id.eq_ignore_ascii_case(wanted)
        || id.ends_with(&format!("/{wanted}"))
        || id
            .rsplit_once('/')
            .is_some_and(|(_, tail)| tail.eq_ignore_ascii_case(wanted))
}

fn dedup_check_items(items: Vec<Value>) -> Vec<Value> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let keep = item
            .get("id")
            .and_then(Value::as_str)
            .is_none_or(|id| seen.insert(id.to_owned()));
        if keep {
            out.push(item);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::digest_store::PublishDigestInput;
    use tempfile::tempdir;

    #[tokio::test]
    async fn feedback_checks_filters_exact_suffix_and_case_insensitive_ids_preserving_all_fields() {
        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("coord.sqlite");
        let db_str = db_path.to_str().expect("db str");
        let now_secs = 1_797_484_000_i64;
        let observed = now_secs * 1_000;

        let mut conn = db::open_writer(db_str).await.expect("open db");
        digest_store::publish_digest(
            &mut conn,
            PublishDigestInput {
                target: "main".to_owned(),
                observed,
                version: None,
                items: Some(vec![
                    json!({
                        "id": "message/2681",
                        "reason": "Check result",
                        "action": "Compare outcomes.",
                        "results": [{"digest": "abcd", "reference": "W1526 #3010"}],
                        "topics": ["bookings"],
                        "category": "message",
                        "severity": "high"
                    }),
                    json!({
                        "id": "W1526",
                        "reason": "PR ready",
                        "action": "Review PR #3010.",
                        "topics": ["ui"]
                    }),
                    json!({
                        "id": "ci/review",
                        "reason": "CI check",
                        "action": "Inspect CI."
                    }),
                    json!({
                        "id": "dropped-owner-work/W1293",
                        "reason": "Dropped owner work",
                        "action": "Assign worker.",
                        "category": "dropped-owner-work",
                        "severity": "high"
                    }),
                ]),
                tracked_ids: None,
                eligible_ids: vec![],
            },
        )
        .await
        .expect("publish digest");

        let msg_reply = feedback(
            db_str,
            &["checks".to_owned(), "message/2681".to_owned()],
            None,
            now_secs + 10,
        )
        .await;
        assert!(msg_reply.succeeded(), "{}", msg_reply.json());
        let msg_body: Value = serde_json::from_str(msg_reply.json()).expect("json");
        assert_eq!(msg_body["count"], 1);
        assert_eq!(msg_body["items"][0]["id"], "message/2681");
        assert_eq!(msg_body["items"][0]["topics"], json!(["bookings"]));
        assert_eq!(
            msg_body["items"][0]["results"][0]["reference"],
            "W1526 #3010"
        );
        assert_eq!(msg_body["items"][0]["category"], "message");
        assert_eq!(msg_body["items"][0]["severity"], "high");

        let case_reply = feedback(
            db_str,
            &["checks".to_owned(), "w1526".to_owned()],
            None,
            now_secs + 10,
        )
        .await;
        let case_body: Value = serde_json::from_str(case_reply.json()).expect("json");
        assert_eq!(case_body["count"], 1);
        assert_eq!(case_body["items"][0]["id"], "W1526");
        assert_eq!(case_body["items"][0]["topics"], json!(["ui"]));

        let suffix_reply = feedback(
            db_str,
            &["checks".to_owned(), "W1293".to_owned()],
            None,
            now_secs + 10,
        )
        .await;
        let suffix_body: Value = serde_json::from_str(suffix_reply.json()).expect("json");
        assert_eq!(suffix_body["count"], 1);
        assert_eq!(suffix_body["items"][0]["id"], "dropped-owner-work/W1293");
        assert_eq!(suffix_body["items"][0]["severity"], "high");

        let ci_reply = feedback(
            db_str,
            &["checks".to_owned(), "CI/REVIEW".to_owned()],
            None,
            now_secs + 10,
        )
        .await;
        let ci_body: Value = serde_json::from_str(ci_reply.json()).expect("json");
        assert_eq!(ci_body["count"], 1);
        assert_eq!(ci_body["items"][0]["id"], "ci/review");
    }
}
