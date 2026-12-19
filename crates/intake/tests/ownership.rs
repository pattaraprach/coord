//! Check the `SQLx` entry points against the table owner and the writer for each use case.
use sqlparser::ast::{Statement, visit_relations};
use sqlparser::dialect::SQLiteDialect;
use sqlparser::parser::Parser;
use sqlx::{Connection, SqliteConnection};
use std::{fs, ops::ControlFlow, path::Path};
use syn::{
    Expr, ExprCall, Lit,
    visit::{self, Visit},
};

const OWNERS: &[(&str, &str)] = &[
    ("project_binding", "project"),
    ("independent_work", "work"),
    ("dispatch_control", "execution"),
    ("dispatch_hosts", "execution"),
    ("dispatch_queue", "execution"),
    ("dispatch_attempts", "execution"),
    ("dispatch_actions", "execution"),
    ("coordinator_terms", "execution"),
    ("coordinator_notes", "execution"),
    ("coordinator_checkpoint", "execution"),
    ("coordinator_handoffs", "execution"),
    ("coordinator_profiles", "execution"),
    ("tracker_view", "execution"),
    ("tracker_sync_state", "execution"),
    ("tracker_tasks", "execution"),
    ("tracker_prs", "execution"),
    ("status_clocks", "execution"),
    ("check_digest", "execution"),
    ("check_receipt", "execution"),
    ("check_followup", "execution"),
    ("topic_reports", "execution"),
    ("briefings", "execution"),
    ("release_history", "execution"),
    ("answer_batches", "execution"),
    ("answer_items", "execution"),
    ("answer_events", "execution"),
    ("answer_review_outcomes", "execution"),
    ("answer_source_decisions", "execution"),
    ("answer_source_reopened", "execution"),
    ("answer_notices", "execution"),
    ("owner_work_links", "execution"),
    ("owner_questions", "execution"),
    ("pending_launches", "execution"),
    ("tracker_task_notes", "execution"),
    ("stack_slots", "execution"),
    ("playbook_runs", "execution"),
    ("launch_retry_specs", "execution"),
    ("staff_copy", "execution"),
    ("owner_summaries", "execution"),
    ("ci_budget_readings", "execution"),
    ("ci_journey_entries", "execution"),
    ("studies", "execution"),
    ("study_findings", "execution"),
    ("ledger_entries", "execution"),
    ("ledger_relay_state", "execution"),
    ("pr_watches", "execution"),
    ("pr_owners", "execution"),
    ("train_queue", "execution"),
    ("owner_holds", "execution"),
    ("suggestions", "requests"),
    ("due_snapshot", "work"),
    ("feed_checkpoints", "messaging"),
    ("waivers", "decisions"),
    ("cancellations", "requests"),
    ("artifacts", "evidence"),
    ("accepted_results", "evidence"),
    ("work_items", "work"),
    ("prerequisites", "work"),
    ("pr_observations", "evidence"),
    ("approvals", "decisions"),
    ("sources", "messaging"),
    ("receipts", "messaging"),
    ("source_conflicts", "messaging"),
    ("intake_state", "requests"),
    ("changes", "requests"),
    ("requests", "requests"),
    ("deliverables", "requests"),
    ("revisions", "requests"),
    ("dispositions", "requests"),
    ("resolution_conflicts", "requests"),
];

const LEGACY_EXTERNAL_TABLES: &[&str] = &[
    "tasks",
    "prs",
    "notes",
    "receipt",
    "items",
    "batches",
    "answers",
    "events",
    "review_outcomes",
    "source_decisions",
    "source_reopened",
];

fn permitted_execution(file: &str, table: &str, stmt: &Statement) -> bool {
    match stmt {
        _ if table == "dispatch_control" => {
            matches!(stmt, Statement::Update(_)) && file == "execution/dispatch/control.rs"
        }
        _ if table == "dispatch_hosts" => {
            matches!(stmt, Statement::Insert(_) | Statement::Update(_))
                && file == "execution/dispatch/capacity.rs"
        }
        _ if table == "dispatch_queue" => {
            matches!(stmt, Statement::Insert(_)) && file == "execution/dispatch/admission.rs"
        }
        _ if table == "dispatch_actions" => {
            matches!(stmt, Statement::Insert(_)) && file == "execution/dispatch/mod.rs"
        }
        _ if table == "dispatch_attempts" => match stmt {
            Statement::Insert(_) => file == "execution/dispatch/admission.rs",
            Statement::Update(_) => file == "execution/dispatch/attempts.rs",
            _ => false,
        },
        Statement::Insert(_) | Statement::Update(_) if table == "tracker_view" => {
            file == "execution/tracker.rs"
        }
        Statement::Insert(_) | Statement::Update(_) if table == "tracker_sync_state" => {
            matches!(file, "execution/tracker.rs" | "execution/workboard_sync.rs")
        }
        Statement::Insert(_) | Statement::Update(_)
            if matches!(table, "tracker_tasks" | "tracker_prs") =>
        {
            file == "execution/workboard_sync.rs"
        }
        Statement::Insert(_) | Statement::Update(_)
            if matches!(
                table,
                "status_clocks"
                    | "check_digest"
                    | "check_receipt"
                    | "check_followup"
                    | "topic_reports"
                    | "briefings"
                    | "release_history"
            ) =>
        {
            file == "execution/digest_store.rs"
        }
        Statement::Delete(_)
            if matches!(
                table,
                "check_receipt" | "check_followup" | "briefings" | "release_history"
            ) =>
        {
            file == "execution/digest_store.rs"
        }
        Statement::Insert(_) | Statement::Update(_) | Statement::Delete(_)
            if permitted_execution_crud(file, table) =>
        {
            true
        }
        Statement::Insert(_) => {
            matches!(table, "coordinator_terms" | "coordinator_notes")
                && file == "execution/handoffs.rs"
        }
        Statement::Update(_) => table == "coordinator_terms" && file == "execution/handoffs.rs",
        _ => false,
    }
}

fn permitted_execution_crud(file: &str, table: &str) -> bool {
    match table {
        "answer_batches"
        | "answer_items"
        | "answer_events"
        | "answer_review_outcomes"
        | "answer_source_decisions"
        | "answer_source_reopened"
        | "answer_notices" => file == "execution/answer_store.rs",
        "owner_work_links" | "pending_launches" | "tracker_task_notes" => {
            file == "execution/owner_work_store.rs"
        }
        "owner_questions" => {
            matches!(
                file,
                "execution/owner_work_store.rs" | "execution/oq_rich.rs"
            )
        }
        "stack_slots" | "playbook_runs" | "launch_retry_specs" => {
            file == "execution/workflow_store.rs"
        }
        "ledger_entries" | "pr_owners" | "train_queue" | "owner_holds" => {
            file == "execution/ledger_bus.rs"
        }
        "ledger_relay_state" => file == "execution/ledger_relay.rs",
        "pr_watches" => file == "execution/pr_watch.rs",
        "staff_copy" => file == "execution/staff_status_store.rs",
        "owner_summaries" => file == "execution/owner_summary.rs",
        "ci_budget_readings" | "ci_journey_entries" => file == "execution/ci_journey.rs",
        "studies" | "study_findings" => file == "execution/studies.rs",
        "coordinator_checkpoint" | "coordinator_handoffs" | "coordinator_profiles" => {
            file == "execution/handoff_store.rs"
        }
        _ => false,
    }
}

fn permitted(file: &str, table: &str, stmt: &Statement) -> bool {
    if file == "execution/legacy_import.rs"
        && matches!(stmt, Statement::Query(_))
        && LEGACY_EXTERNAL_TABLES.contains(&table)
    {
        return true;
    }
    let Some((_, owner)) = OWNERS.iter().find(|(name, _)| *name == table) else {
        return false;
    };
    if file.split('/').next() != Some(*owner) {
        return false;
    }
    match stmt {
        Statement::Query(_) => true,
        _ if table == "project_binding" => {
            matches!(stmt, Statement::Insert(_)) && file == "project/mod.rs"
        }
        _ if *owner == "execution" => permitted_execution(file, table, stmt),
        _ if table == "suggestions" => {
            matches!(stmt, Statement::Insert(_)) && file == "requests/suggestions.rs"
        }
        Statement::Insert(_) | Statement::Update(_) if table == "feed_checkpoints" => {
            file == "messaging/checkpoints.rs"
        }
        Statement::Insert(_) | Statement::Update(_) if table == "due_snapshot" => {
            file == "work/checks.rs"
        }
        _ if table == "cancellations" => {
            matches!(stmt, Statement::Insert(_)) && file == "requests/review.rs"
        }
        Statement::Update(_) if *owner == "evidence" => false,
        Statement::Insert(_) if matches!(table, "artifacts" | "accepted_results") => {
            file == "evidence/results.rs"
        }
        Statement::Insert(_) | Statement::Update(_) if table == "waivers" => {
            file == "decisions/waivers.rs"
        }
        Statement::Insert(_) if *owner == "work" => file == "work/items.rs",
        Statement::Update(_) if *owner == "work" => {
            file == "work/readiness.rs" && table == "work_items"
        }
        Statement::Insert(_) if *owner == "evidence" => file == "evidence/mod.rs",
        Statement::Insert(_) | Statement::Update(_) if *owner == "decisions" => {
            file == "decisions/mod.rs"
        }
        Statement::Insert(_) if table == "intake_state" => file == "requests/capture.rs",
        Statement::Insert(_) if table == "resolution_conflicts" => file == "requests/resolve.rs",
        Statement::Insert(_) | Statement::Update(_) if *owner == "messaging" => {
            file == "messaging/capture.rs"
        }
        Statement::Insert(_) | Statement::Update(_) => file == "requests/resolve/apply.rs",
        _ => false,
    }
}

fn check_sql(file: &str, sql: &str) -> Result<(), String> {
    let statements =
        Parser::parse_sql(&SQLiteDialect {}, sql).map_err(|e| format!("{file} {e} in {sql}"))?;
    for statement in &statements {
        let violation = visit_relations(statement, |relation| {
            let name = relation.to_string().to_lowercase();
            if name == "json_each" {
                return ControlFlow::Continue(());
            }
            if permitted(file, &name, statement) {
                ControlFlow::Continue(())
            } else {
                ControlFlow::Break(format!("{file} has no authority for {name} in {sql}"))
            }
        });
        if let ControlFlow::Break(error) = violation {
            return Err(error);
        }
    }
    Ok(())
}

struct Queries<'a>(&'a str);
impl<'ast> Visit<'ast> for Queries<'_> {
    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        if let Expr::Path(path) = call.func.as_ref()
            && let Some(method) = path.path.segments.last()
            && matches!(
                method.ident.to_string().as_str(),
                "query" | "query_as" | "query_scalar" | "raw_sql"
            )
        {
            let Some(Expr::Lit(literal)) = call.args.first() else {
                panic!("{} requires static SQL", self.0);
            };
            let Lit::Str(sql) = &literal.lit else {
                panic!("{} needs a query literal", self.0);
            };
            check_sql(self.0, &sql.value()).unwrap_or_else(|e| panic!("{e}"));
        }
        visit::visit_expr_call(self, call);
    }
}

fn inspect(dir: &Path, root: &Path) {
    for entry in fs::read_dir(dir).expect("walk intake sources") {
        let file = entry.expect("read entry").path();
        if file.is_dir() {
            inspect(&file, root);
        } else if file.extension().is_some_and(|ext| ext == "rs") {
            let syntax = syn::parse_file(&fs::read_to_string(&file).expect("read Rust source"))
                .expect("parse Rust source");
            let relative = file
                .strip_prefix(root)
                .expect("inspected file is under src")
                .to_string_lossy();
            if relative == "requests.rs" {
                assert!(
                    interface_only(&syntax),
                    "keep decisions in the owning feature, not requests.rs"
                );
            }
            Queries(&relative).visit_file(&syntax);
        }
    }
}

#[test]
fn queries_stay_with_their_owner() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    inspect(&root, &root);
}

#[test]
fn reject_foreign_reads_and_alternate_writers() {
    for (file, sql) in [
        (
            "execution/resume.rs",
            "UPDATE coordinator_terms SET activated=42",
        ),
        (
            "execution/handoffs.rs",
            "UPDATE coordinator_notes SET body='x'",
        ),
        (
            "execution/handoffs.rs",
            "UPDATE tracker_view SET observed=42",
        ),
        (
            "execution/handoffs.rs",
            "UPDATE tracker_sync_state SET last_status='ok'",
        ),
        (
            "execution/handoffs.rs",
            "INSERT INTO tracker_prs(project, n, state) VALUES('p', 1, 'open')",
        ),
        (
            "execution/tracker.rs",
            "DELETE FROM check_followup WHERE id='W1'",
        ),
        ("work/items.rs", "SELECT * FROM tracker_sync_state"),
        ("work/items.rs", "SELECT * FROM tracker_tasks"),
        ("requests/view.rs", "SELECT * FROM check_digest"),
        ("requests/view.rs", "SELECT * FROM topic_reports"),
        ("work/items.rs", "SELECT * FROM coordinator_terms"),
        ("work/items.rs", "SELECT * FROM project_binding"),
        (
            "requests/resolve/apply.rs",
            "INSERT INTO suggestions(topic) VALUES(1)",
        ),
        ("work/items.rs", "SELECT * FROM suggestions"),
        (
            "messaging/capture.rs",
            "UPDATE feed_checkpoints SET through=99",
        ),
        ("work/items.rs", "UPDATE due_snapshot SET checked_at=1"),
        (
            "requests/capture/page.rs",
            "INSERT INTO intake_state(receipt_id) VALUES(2)",
        ),
        ("requests/review.rs", "SELECT * FROM artifacts"),
        (
            "requests/resolve/apply.rs",
            "UPDATE cancellations SET reason='changed'",
        ),
        (
            "evidence/results.rs",
            "UPDATE artifacts SET environment='changed'",
        ),
        ("work/items.rs", "UPDATE waivers SET withdrawn=1"),
        (
            "requests/resolve/apply.rs",
            "INSERT INTO cancellations(request) VALUES(1)",
        ),
        ("work/mod.rs", "SELECT * FROM approvals"),
        ("work/items.rs", "SELECT * FROM deliverables"),
        ("work/readiness.rs", "SELECT * FROM pr_observations"),
        ("work/items.rs", "UPDATE work_items SET released=1"),
        ("requests/view.rs", "SELECT * FROM work_items"),
        (
            "requests/view.rs",
            "SELECT * FROM requests JOIN receipts ON receipts.id=requests.id",
        ),
        (
            "requests/resolve.rs",
            "INSERT INTO intake_state(receipt_id) VALUES (1)",
        ),
        (
            "messaging/history.rs",
            "UPDATE sources SET contiguous_position=4",
        ),
        ("requests/view.rs", "UPDATE requests SET current_revision=2"),
        (
            "execution/tracker.rs",
            "INSERT INTO staff_copy(project, task_id, source_hash, staff_title, staff_update, updated_at) VALUES('p', 'W1', '', 't', 'u', 1)",
        ),
        ("work/items.rs", "SELECT * FROM staff_copy"),
        (
            "execution/tracker.rs",
            "INSERT INTO owner_summaries(edition_id, project, date, slot, body, published_at) VALUES('2026-04-17-0600', 'p', '2026-04-17', '06:00', '{}', 1)",
        ),
        (
            "execution/digest_store.rs",
            "UPDATE owner_summaries SET read_at=1 WHERE edition_id='2026-04-17-0600'",
        ),
        ("work/items.rs", "SELECT * FROM owner_summaries"),
    ] {
        assert!(
            check_sql(file, sql).unwrap_err().contains("no authority"),
            "expected ownership failure for {sql}"
        );
    }
}

#[tokio::test]
async fn every_migrated_table_has_exactly_one_owner() {
    let mut conn = SqliteConnection::connect("sqlite::memory:").await.unwrap();
    sqlx::migrate!("./migrations").run(&mut conn).await.unwrap();
    let actual:Vec<String>=sqlx::query_scalar("SELECT name FROM sqlite_schema WHERE type='table' AND name NOT GLOB 'sqlite_*' AND name!='_sqlx_migrations' ORDER BY name")
        .fetch_all(&mut conn).await.unwrap();
    let mut owned = OWNERS.iter().map(|(table, _)| *table).collect::<Vec<_>>();
    owned.sort_unstable();
    assert_eq!(actual, owned);
}

fn interface_only(file: &syn::File) -> bool {
    file.items.iter().all(|i| {
        matches!(i,syn::Item::Mod(m) if m.content.is_none()) || matches!(i, syn::Item::Use(_))
    })
}

#[test]
fn reject_policy_at_the_requests_entry_point() {
    let invalid = syn::parse_file("mod capture; fn resolve() {}").unwrap();
    assert!(!interface_only(&invalid));
}

#[test]
fn only_admission_creates_attempts_and_only_the_attempt_owner_moves_them() {
    assert!(
        check_sql(
            "execution/handoffs.rs",
            "INSERT INTO dispatch_attempts(id) VALUES(?)"
        )
        .is_err()
    );
    assert!(
        check_sql(
            "execution/dispatch/admission.rs",
            "UPDATE dispatch_attempts SET state='absent'"
        )
        .is_err()
    );
    assert!(
        check_sql(
            "execution/dispatch/capacity.rs",
            "UPDATE dispatch_queue SET cpu=1"
        )
        .is_err()
    );
    assert!(
        check_sql(
            "execution/dispatch/attempts.rs",
            "INSERT INTO independent_work(item) VALUES(?)"
        )
        .is_err()
    );
    assert!(
        check_sql(
            "execution/tracker.rs",
            "INSERT INTO answer_batches(id) VALUES(?)"
        )
        .is_err()
    );
    assert!(check_sql("requests/mod.rs", "SELECT * FROM answer_items").is_err());
    assert!(check_sql("execution/legacy_import.rs", "DELETE FROM tasks").is_err());
    assert!(
        check_sql(
            "execution/legacy_import.rs",
            "INSERT INTO tracker_tasks(project, id) VALUES('p', 'W1')"
        )
        .is_err()
    );
    assert!(check_sql("execution/tracker.rs", "SELECT * FROM tasks").is_err());
}

#[test]
fn only_the_ledger_bus_writes_ledger_tables() {
    for (file, sql) in [
        (
            "execution/workflow_store.rs",
            "INSERT INTO ledger_entries(ts, ts_epoch, from_agent, to_agent, route, status, text) VALUES('t', 1, 'a', 'b', 'a->b', 'ACK', '')",
        ),
        (
            "execution/workflow_store.rs",
            "UPDATE pr_owners SET owner='x' WHERE pr=1",
        ),
        ("execution/tracker.rs", "DELETE FROM train_queue WHERE pr=1"),
        (
            "execution/owner_work_store.rs",
            "INSERT INTO owner_holds(pr, created_at) VALUES(1, 1)",
        ),
        ("work/items.rs", "SELECT * FROM ledger_entries"),
        (
            "execution/ledger_bus.rs",
            "UPDATE stack_slots SET status='held'",
        ),
    ] {
        assert!(
            check_sql(file, sql).unwrap_err().contains("no authority"),
            "expected ownership failure for {sql}"
        );
    }
}

#[test]
fn reject_foreign_access_to_consolidated_sidecar_tables() {
    for (file, sql) in [
        (
            "execution/tracker.rs",
            "INSERT INTO answer_notices(batch, token, at, state) VALUES('b', 't', 1, 'sending')",
        ),
        (
            "execution/digest_store.rs",
            "UPDATE answer_notices SET state='sent' WHERE batch='b'",
        ),
        ("work/items.rs", "SELECT * FROM answer_notices"),
        (
            "execution/answer_store.rs",
            "INSERT INTO briefings(slot, snapshot, summary, saved_at) VALUES('s', '{}', '{}', 1)",
        ),
        ("work/items.rs", "SELECT * FROM briefings"),
        (
            "execution/answer_store.rs",
            "INSERT INTO release_history(pr, at, body) VALUES(1, 1, '{}')",
        ),
        ("work/items.rs", "SELECT * FROM release_history"),
    ] {
        assert!(
            check_sql(file, sql).unwrap_err().contains("no authority"),
            "expected ownership failure for {sql}"
        );
    }
}

#[test]
fn only_ci_journey_writes_ci_journey_tables() {
    for (file, sql) in [
        (
            "execution/tracker.rs",
            "INSERT INTO ci_budget_readings(project, ended_at, runner_min, merged_prs, cancel_pct, backend_queue_p90, recorded_at) VALUES('p', '2026-12-15T00:30:00Z', 100, 5, 1.0, 5.0, 1)",
        ),
        (
            "execution/digest_store.rs",
            "UPDATE ci_journey_entries SET title='x' WHERE id=1",
        ),
        ("work/items.rs", "SELECT * FROM ci_budget_readings"),
        ("work/items.rs", "SELECT * FROM ci_journey_entries"),
    ] {
        assert!(
            check_sql(file, sql).unwrap_err().contains("no authority"),
            "expected ownership failure for {sql}"
        );
    }
}

#[test]
fn only_studies_writes_studies_tables() {
    for (file, sql) in [
        (
            "execution/tracker.rs",
            "INSERT INTO studies(id, project, kind, domain, status, title, created_at, updated_at) VALUES('AUD-001', 'p', 'audit', 'ci', 'queued', 't', 1, 1)",
        ),
        (
            "execution/digest_store.rs",
            "UPDATE studies SET status='accepted' WHERE id='AUD-001'",
        ),
        (
            "execution/oq_rich.rs",
            "INSERT INTO study_findings(study_id, code, severity, title, updated_at) VALUES('AUD-001', 'C1', 'critical', 't', 1)",
        ),
        (
            "execution/tracker.rs",
            "DELETE FROM study_findings WHERE study_id='AUD-001'",
        ),
        ("work/items.rs", "SELECT * FROM studies"),
        ("requests/view.rs", "SELECT * FROM study_findings"),
    ] {
        assert!(
            check_sql(file, sql).unwrap_err().contains("no authority"),
            "expected ownership failure for {sql}"
        );
    }
}

#[test]
fn only_handoff_store_writes_handoff_tables() {
    for (file, sql) in [
        (
            "execution/handoffs.rs",
            "INSERT INTO coordinator_checkpoint(project, focus_now) VALUES('p', 'x')",
        ),
        (
            "execution/handoff_supervisor.rs",
            "UPDATE coordinator_handoffs SET phase='active' WHERE id=1",
        ),
        (
            "execution/handoff_supervisor.rs",
            "UPDATE coordinator_profiles SET cooldown_until=100 WHERE id='claude-m'",
        ),
        (
            "execution/handoff_supervisor.rs",
            "UPDATE coordinator_terms SET retired=1 WHERE generation < 2",
        ),
        (
            "execution/handoff_store.rs",
            "UPDATE coordinator_terms SET activated=10 WHERE generation=2",
        ),
        (
            "execution/boot_packet.rs",
            "UPDATE coordinator_checkpoint SET focus_now='x' WHERE project='p'",
        ),
        ("execution/boot_packet.rs", "SELECT id, text FROM receipts"),
        ("work/items.rs", "SELECT * FROM coordinator_checkpoint"),
        ("work/items.rs", "SELECT * FROM coordinator_handoffs"),
        ("requests/view.rs", "SELECT * FROM coordinator_profiles"),
    ] {
        assert!(
            check_sql(file, sql).unwrap_err().contains("no authority"),
            "expected ownership failure for {sql}"
        );
    }
}

#[test]
fn only_ledger_relay_writes_ledger_relay_state() {
    for (file, sql) in [
        (
            "execution/ledger_bus.rs",
            "INSERT INTO ledger_relay_state(project, last_ledger_id) VALUES('p', 1)",
        ),
        (
            "execution/digest_store.rs",
            "UPDATE ledger_relay_state SET last_ledger_id=10 WHERE project='p'",
        ),
        (
            "execution/monitor_loop.rs",
            "DELETE FROM ledger_relay_state WHERE project='p'",
        ),
        (
            "execution/tracker.rs",
            "UPDATE ledger_relay_state SET consecutive_fails=0 WHERE project='p'",
        ),
        (
            "execution/ledger_relay.rs",
            "INSERT INTO ledger_entries(ts, ts_epoch, from_agent, to_agent, route, status, text) VALUES('t', 1, 'a', 'b', 'a->b', 'ACK', '')",
        ),
        ("work/items.rs", "SELECT * FROM ledger_relay_state"),
        ("requests/view.rs", "SELECT * FROM ledger_relay_state"),
    ] {
        assert!(
            check_sql(file, sql).unwrap_err().contains("no authority"),
            "expected ownership failure for {sql}"
        );
    }
}

#[test]
fn only_pr_watch_writes_pr_watches() {
    for (file, sql) in [
        (
            "execution/monitor_loop.rs",
            "INSERT INTO pr_watches(project, pr, created_at, updated_at) VALUES('p', 1, 1, 1)",
        ),
        (
            "execution/ledger_bus.rs",
            "UPDATE pr_watches SET status='cancelled' WHERE id=1",
        ),
        (
            "execution/digest_store.rs",
            "DELETE FROM pr_watches WHERE id=1",
        ),
        (
            "execution/tracker.rs",
            "UPDATE pr_watches SET notified_at=1 WHERE id=1",
        ),
        (
            "execution/pr_watch.rs",
            "INSERT INTO train_queue(pr, position, state, added_at, updated_at) VALUES(1, 1, 'queued', 1, 1)",
        ),
        (
            "execution/pr_watch.rs",
            "UPDATE tracker_prs SET checks='success' WHERE n=1",
        ),
        ("work/items.rs", "SELECT * FROM pr_watches"),
        ("requests/view.rs", "SELECT * FROM pr_watches"),
    ] {
        assert!(
            check_sql(file, sql).unwrap_err().contains("no authority"),
            "expected ownership failure for {sql}"
        );
    }
}
