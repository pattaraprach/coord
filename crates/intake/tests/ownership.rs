//! Check the `SQLx` entry points against the table owner and the writer for each use case.
use sqlparser::ast::{Statement, visit_relations};
use sqlparser::dialect::SQLiteDialect;
use sqlparser::parser::Parser;
use sqlx::{Connection, SqliteConnection};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    ops::ControlFlow,
    path::Path,
};
use syn::{
    BinOp, Expr, ExprAssign, ExprCall, ExprClosure, ExprMacro, ExprMethodCall, ExprPath, Lit, Pat,
    Path as SynPath, Token, Type,
    parse::{Parse, ParseStream},
    punctuated::Punctuated,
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
    ("coordinators", "execution/coordinator_registry.rs"),
    ("ledger_relay_cursors", "execution/ledger_relay.rs"),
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

/// Shrink-only allowlist of legacy tables still living in the generic `"execution"` bucket in
/// [`OWNERS`]. Zero new tables may be added to `"execution"` — every new `SQLite` table must have
/// its own dedicated owner module. Removing a table from `"execution"` requires deleting it here.
const LEGACY_EXECUTION_BUCKET_TABLES: &[&str] = &[
    "answer_batches",
    "answer_events",
    "answer_items",
    "answer_notices",
    "answer_review_outcomes",
    "answer_source_decisions",
    "answer_source_reopened",
    "briefings",
    "check_digest",
    "check_followup",
    "check_receipt",
    "ci_budget_readings",
    "ci_journey_entries",
    "coordinator_checkpoint",
    "coordinator_handoffs",
    "coordinator_notes",
    "coordinator_profiles",
    "coordinator_terms",
    "dispatch_actions",
    "dispatch_attempts",
    "dispatch_control",
    "dispatch_hosts",
    "dispatch_queue",
    "launch_retry_specs",
    "ledger_entries",
    "ledger_relay_state",
    "owner_holds",
    "owner_questions",
    "owner_summaries",
    "owner_work_links",
    "pending_launches",
    "playbook_runs",
    "pr_owners",
    "pr_watches",
    "release_history",
    "stack_slots",
    "staff_copy",
    "status_clocks",
    "studies",
    "study_findings",
    "topic_reports",
    "tracker_prs",
    "tracker_sync_state",
    "tracker_task_notes",
    "tracker_tasks",
    "tracker_view",
    "train_queue",
];

/// Shrink-only baseline of `(execution_file, table)` pairs permitted to `SELECT` across
/// sub-owner boundaries under `crates/intake/src/execution/`.
///
/// Any NEW cross-owner `SELECT` fails the ownership suite immediately, and any entry that is no
/// longer present in source fails as stale so the baseline can only shrink over time.
const EXECUTION_CROSS_READ_BASELINE: &[(&str, &str)] = &[
    ("execution/answer_store.rs", "owner_questions"),
    ("execution/boot_packet.rs", "answer_items"),
    ("execution/boot_packet.rs", "owner_holds"),
    ("execution/boot_packet.rs", "owner_questions"),
    ("execution/boot_packet.rs", "owner_summaries"),
    ("execution/boot_packet.rs", "studies"),
    ("execution/boot_packet.rs", "study_findings"),
    ("execution/boot_packet.rs", "tracker_tasks"),
    ("execution/boot_packet.rs", "train_queue"),
    ("execution/ci_journey.rs", "ledger_entries"),
    ("execution/ledger_bus.rs", "tracker_prs"),
    ("execution/ledger_relay.rs", "ledger_entries"),
    ("execution/legacy_import.rs", "check_digest"),
    ("execution/legacy_import.rs", "check_followup"),
    ("execution/legacy_import.rs", "check_receipt"),
    ("execution/legacy_import.rs", "status_clocks"),
    ("execution/legacy_import.rs", "topic_reports"),
    ("execution/monitor_loop.rs", "tracker_prs"),
    ("execution/owner_work_store.rs", "playbook_runs"),
    ("execution/owner_work_store.rs", "tracker_prs"),
    ("execution/owner_work_store.rs", "tracker_tasks"),
    ("execution/pr_watch.rs", "tracker_prs"),
    ("execution/reference_index.rs", "owner_questions"),
    ("execution/reference_index.rs", "tracker_prs"),
    ("execution/reference_index.rs", "tracker_tasks"),
    ("execution/staff_status_store.rs", "tracker_tasks"),
    ("execution/studies.rs", "owner_questions"),
    ("execution/studies.rs", "tracker_tasks"),
    ("execution/submission.rs", "dispatch_attempts"),
    ("execution/tracker_cli.rs", "tracker_task_notes"),
    ("execution/worker_roster.rs", "ledger_entries"),
    ("execution/worker_roster.rs", "playbook_runs"),
    ("execution/worker_roster.rs", "pr_owners"),
    ("execution/worker_roster.rs", "staff_copy"),
    ("execution/worker_roster.rs", "tracker_prs"),
    ("execution/worker_roster.rs", "tracker_tasks"),
    ("execution/workflow_cli.rs", "ledger_entries"),
    ("execution/workflow_cli.rs", "pr_owners"),
    ("execution/workflow_store.rs", "pending_launches"),
    ("execution/workflow_store.rs", "tracker_prs"),
    ("execution/workflow_store.rs", "tracker_tasks"),
];

fn is_execution_sub_owner(file: &str, table: &str) -> bool {
    match table {
        "dispatch_control" | "dispatch_hosts" | "dispatch_queue" | "dispatch_actions"
        | "dispatch_attempts" => file.starts_with("execution/dispatch/"),
        "coordinator_terms" | "coordinator_notes" => file == "execution/handoffs.rs",
        "coordinator_checkpoint" | "coordinator_handoffs" | "coordinator_profiles" => {
            file == "execution/handoff_store.rs"
        }
        "tracker_view" => file == "execution/tracker.rs",
        "tracker_sync_state" => {
            matches!(file, "execution/tracker.rs" | "execution/workboard_sync.rs")
        }
        "tracker_tasks" | "tracker_prs" => file == "execution/workboard_sync.rs",
        "status_clocks" | "check_digest" | "check_receipt" | "check_followup" | "topic_reports"
        | "briefings" | "release_history" => file == "execution/digest_store.rs",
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
        _ => false,
    }
}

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

fn permitted_with_tracking(
    file: &str,
    table: &str,
    stmt: &Statement,
    observed_cross_reads: Option<&mut BTreeSet<(String, String)>>,
) -> bool {
    if file == "execution/legacy_import.rs"
        && matches!(stmt, Statement::Query(_))
        && LEGACY_EXTERNAL_TABLES.contains(&table)
    {
        return true;
    }
    let Some((_, owner)) = OWNERS.iter().find(|(name, _)| *name == table) else {
        return false;
    };
    if owner.contains('/') {
        if file != *owner {
            return false;
        }
        return matches!(
            stmt,
            Statement::Query(_)
                | Statement::Insert(_)
                | Statement::Update(_)
                | Statement::Delete(_)
        );
    }
    if file.split('/').next() != Some(*owner) {
        return false;
    }
    match stmt {
        Statement::Query(_) => {
            if *owner == "execution" && !is_execution_sub_owner(file, table) {
                if let Some(seen) = observed_cross_reads {
                    seen.insert((file.to_owned(), table.to_owned()));
                }
                return EXECUTION_CROSS_READ_BASELINE.contains(&(file, table));
            }
            true
        }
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
    check_sql_with_tracking(file, sql, None)
}

fn check_sql_with_tracking(
    file: &str,
    sql: &str,
    mut observed_cross_reads: Option<&mut BTreeSet<(String, String)>>,
) -> Result<(), String> {
    if file == "execution/backup.rs" && sql.trim() == "VACUUM INTO ?" {
        return Ok(());
    }
    let statements =
        Parser::parse_sql(&SQLiteDialect {}, sql).map_err(|e| format!("{file} {e} in {sql}"))?;
    for statement in &statements {
        let violation = visit_relations(statement, |relation| {
            let name = relation.to_string().to_lowercase();
            if name == "json_each" {
                return ControlFlow::Continue(());
            }
            if permitted_with_tracking(file, &name, statement, observed_cross_reads.as_deref_mut())
            {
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

fn drain_tokens(input: ParseStream<'_>) -> syn::Result<()> {
    input.step(|cursor| {
        let mut c = *cursor;
        while let Some((_, next)) = c.token_tree() {
            c = next;
        }
        Ok(((), c))
    })
}

struct MacroSqlFirst(Expr);
impl Parse for MacroSqlFirst {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let sql: Expr = input.parse()?;
        drain_tokens(input)?;
        Ok(Self(sql))
    }
}

struct MacroSqlAfterType(Expr);
impl Parse for MacroSqlAfterType {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let _ty: Type = input.parse()?;
        let _comma: Token![,] = input.parse()?;
        let sql: Expr = input.parse()?;
        drain_tokens(input)?;
        Ok(Self(sql))
    }
}

struct ConcatArgs(Punctuated<Expr, Token![,]>);
impl Parse for ConcatArgs {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        Ok(Self(Punctuated::parse_terminated(input)?))
    }
}

fn eval_static_sql_expr(expr: &Expr) -> Result<String, &'static str> {
    match expr {
        Expr::Lit(literal) => match &literal.lit {
            Lit::Str(s) => Ok(s.value()),
            _ => Err("expected string literal"),
        },
        Expr::Group(group) => eval_static_sql_expr(&group.expr),
        Expr::Paren(paren) => eval_static_sql_expr(&paren.expr),
        Expr::Binary(bin) if matches!(bin.op, BinOp::Add(_)) => {
            let mut out = eval_static_sql_expr(&bin.left)?;
            out.push_str(&eval_static_sql_expr(&bin.right)?);
            Ok(out)
        }
        Expr::Macro(expr_mac) if expr_mac.mac.path.is_ident("concat") => {
            let parsed: ConcatArgs =
                syn::parse2(expr_mac.mac.tokens.clone()).map_err(|_| "invalid concat! args")?;
            let mut out = String::new();
            for part in &parsed.0 {
                out.push_str(&eval_static_sql_expr(part)?);
            }
            Ok(out)
        }
        _ => Err("non-literal SQL expression"),
    }
}

fn is_query_builder_new(call: &ExprCall) -> bool {
    let Expr::Path(path) = call.func.as_ref() else {
        return false;
    };
    let segs: Vec<String> = path
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    matches!(segs.as_slice(), [.., prev, last] if prev == "QueryBuilder" && last == "new")
}

fn flatten_expr_chain(mut expr: &Expr) -> (&Expr, Vec<&ExprMethodCall>) {
    let mut chain = Vec::new();
    while let Expr::MethodCall(call) = expr {
        chain.push(call);
        expr = &call.receiver;
    }
    chain.reverse();
    (expr, chain)
}

fn flatten_method_call_chain(call: &ExprMethodCall) -> (&Expr, Vec<&ExprMethodCall>) {
    let (root, mut chain) = flatten_expr_chain(&call.receiver);
    chain.push(call);
    (root, chain)
}

fn simple_pat_ident(pat: &Pat) -> Option<String> {
    match pat {
        Pat::Ident(pat_ident) => Some(pat_ident.ident.to_string()),
        Pat::Type(pat_type) => simple_pat_ident(&pat_type.pat),
        _ => None,
    }
}

struct QbBuffer {
    sql: String,
    dirty: bool,
}

struct Queries<'a> {
    file: &'a str,
    observed_cross_reads: &'a mut BTreeSet<(String, String)>,
    violations: Vec<String>,
    qb_scopes: Vec<BTreeMap<String, QbBuffer>>,
    in_cfg_test: bool,
}

impl<'a> Queries<'a> {
    fn new(file: &'a str, observed_cross_reads: &'a mut BTreeSet<(String, String)>) -> Self {
        Self {
            file,
            observed_cross_reads,
            violations: Vec::new(),
            qb_scopes: vec![BTreeMap::new()],
            in_cfg_test: false,
        }
    }

    fn verify_sql(&mut self, sql: &str) {
        let tracker = (!self.in_cfg_test).then_some(&mut *self.observed_cross_reads);
        if let Err(err) = check_sql_with_tracking(self.file, sql, tracker) {
            self.violations.push(err);
        }
    }

    fn verify_static_arg(&mut self, expr: Option<&Expr>, context: &str) -> Option<String> {
        let Some(first) = expr else {
            self.violations
                .push(format!("{} requires static SQL in {context}", self.file));
            return None;
        };
        match eval_static_sql_expr(first) {
            Ok(sql) => Some(sql),
            Err(reason) => {
                self.violations.push(format!(
                    "{} requires static SQL in {context} ({reason})",
                    self.file
                ));
                None
            }
        }
    }

    fn flush_buffer(&mut self, buf: &QbBuffer) {
        if buf.dirty && !buf.sql.is_empty() {
            self.verify_sql(&buf.sql);
        }
    }

    fn push_scope(&mut self) {
        self.qb_scopes.push(BTreeMap::new());
    }

    fn pop_scope(&mut self) {
        if let Some(scope) = self.qb_scopes.pop() {
            for (_, buf) in scope {
                self.flush_buffer(&buf);
            }
        }
    }

    fn flush_query_builders(&mut self) {
        while !self.qb_scopes.is_empty() {
            self.pop_scope();
        }
        self.qb_scopes.push(BTreeMap::new());
    }

    fn find_qb_scope(&self, name: &str) -> Option<usize> {
        self.qb_scopes
            .iter()
            .rposition(|scope| scope.contains_key(name))
    }

    fn insert_qb_in_current_scope(&mut self, name: String, buf: QbBuffer) {
        if let Some(prev) = self
            .qb_scopes
            .last_mut()
            .and_then(|scope| scope.insert(name, buf))
        {
            self.flush_buffer(&prev);
        }
    }

    fn apply_qb_chain(&mut self, buf: &mut QbBuffer, methods: &[&ExprMethodCall]) {
        let mut built = false;
        for m in methods {
            for arg in &m.args {
                self.visit_expr(arg);
            }
            if built {
                continue;
            }
            let method = m.method.to_string();
            match method.as_str() {
                "push" | "push_unseparated" => {
                    if let Some(part) =
                        self.verify_static_arg(m.args.first(), &format!("QueryBuilder::{method}"))
                    {
                        buf.sql.push_str(&part);
                        buf.dirty = true;
                    }
                }
                "push_bind" => {
                    buf.sql.push_str(" ? ");
                    buf.dirty = true;
                }
                "build" | "build_query_as" | "build_query_scalar" | "sql" => {
                    if !buf.sql.is_empty() {
                        let sql = buf.sql.clone();
                        self.verify_sql(&sql);
                    }
                    buf.dirty = false;
                    built = true;
                }
                "reset" => {
                    if buf.dirty && !buf.sql.is_empty() {
                        let sql = buf.sql.clone();
                        self.verify_sql(&sql);
                    }
                    buf.sql.clear();
                    buf.dirty = false;
                }
                other => {
                    self.violations.push(format!(
                        "{} uses unsupported QueryBuilder method `{other}`",
                        self.file
                    ));
                }
            }
        }
    }

    fn eval_qb_new_chain(&mut self, call: &ExprCall, methods: &[&ExprMethodCall]) -> QbBuffer {
        for arg in call.args.iter().skip(1) {
            self.visit_expr(arg);
        }
        let mut buf = match self.verify_static_arg(call.args.first(), "QueryBuilder::new") {
            Some(sql) => QbBuffer { sql, dirty: true },
            None => QbBuffer {
                sql: String::new(),
                dirty: false,
            },
        };
        self.apply_qb_chain(&mut buf, methods);
        buf
    }

    fn try_eval_qb_init(&mut self, expr: &Expr) -> Option<QbBuffer> {
        let (root, methods) = flatten_expr_chain(expr);
        let Expr::Call(call) = root else {
            return None;
        };
        if !is_query_builder_new(call) {
            return None;
        }
        Some(self.eval_qb_new_chain(call, &methods))
    }
}

fn has_cfg_test_attr(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if !attr.path().is_ident("cfg") {
            return false;
        }
        let mut is_test = false;
        let _ = attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("test") {
                is_test = true;
            }
            Ok(())
        });
        is_test
    })
}

impl<'ast> Visit<'ast> for Queries<'_> {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        let prev = self.in_cfg_test;
        if has_cfg_test_attr(&item.attrs) {
            self.in_cfg_test = true;
        }
        visit::visit_item_mod(self, item);
        self.in_cfg_test = prev;
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        let prev_test = self.in_cfg_test;
        if has_cfg_test_attr(&item.attrs) {
            self.in_cfg_test = true;
        }
        self.push_scope();
        visit::visit_item_fn(self, item);
        self.pop_scope();
        self.in_cfg_test = prev_test;
    }

    fn visit_block(&mut self, block: &'ast syn::Block) {
        self.push_scope();
        visit::visit_block(self, block);
        self.pop_scope();
    }

    fn visit_expr_closure(&mut self, closure: &'ast ExprClosure) {
        self.push_scope();
        visit::visit_expr_closure(self, closure);
        self.pop_scope();
    }

    fn visit_local(&mut self, local: &'ast syn::Local) {
        let ident = simple_pat_ident(&local.pat);
        if let Some(init) = &local.init
            && let Some(buf) = self.try_eval_qb_init(&init.expr)
        {
            if let Some(name) = ident {
                self.insert_qb_in_current_scope(name, buf);
            } else {
                self.flush_buffer(&buf);
            }
            if let Some((_, diverge)) = &init.diverge {
                self.visit_expr(diverge);
            }
            return;
        }
        visit::visit_local(self, local);
        if let Some(name) = ident
            && let Some(prev) = self
                .qb_scopes
                .last_mut()
                .and_then(|scope| scope.remove(&name))
        {
            self.flush_buffer(&prev);
        }
    }

    fn visit_expr_assign(&mut self, assign: &'ast ExprAssign) {
        if let Expr::Path(path) = assign.left.as_ref()
            && let Some(ident) = path.path.get_ident()
        {
            let name = ident.to_string();
            if let Some(buf) = self.try_eval_qb_init(&assign.right) {
                if let Some(scope_idx) = self.find_qb_scope(&name) {
                    if let Some(prev) = self.qb_scopes[scope_idx].insert(name, buf) {
                        self.flush_buffer(&prev);
                    }
                } else {
                    self.insert_qb_in_current_scope(name, buf);
                }
                return;
            }
            if let Some(scope_idx) = self.find_qb_scope(&name) {
                self.visit_expr(&assign.right);
                if let Some(prev) = self.qb_scopes[scope_idx].remove(&name) {
                    self.flush_buffer(&prev);
                }
                return;
            }
        }
        visit::visit_expr_assign(self, assign);
    }

    fn visit_path(&mut self, path: &'ast SynPath) {
        if path.segments.iter().any(|s| s.ident == "QueryBuilder") {
            let rendered = path
                .segments
                .iter()
                .map(|s| s.ident.to_string())
                .collect::<Vec<_>>()
                .join("::");
            self.violations.push(format!(
                "{} uses unsupported QueryBuilder path `{rendered}`",
                self.file
            ));
        }
        visit::visit_path(self, path);
    }

    fn visit_expr_path(&mut self, expr_path: &'ast ExprPath) {
        if let Some(ident) = expr_path.path.get_ident() {
            let name = ident.to_string();
            if self.find_qb_scope(&name).is_some() {
                self.violations.push(format!(
                    "{} escapes tracked QueryBuilder `{name}` outside a direct method chain",
                    self.file
                ));
            }
        }
        visit::visit_expr_path(self, expr_path);
    }

    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        if is_query_builder_new(call) {
            let buf = self.eval_qb_new_chain(call, &[]);
            self.flush_buffer(&buf);
            return;
        }
        if let Expr::Path(path) = call.func.as_ref()
            && let Some(method) = path.path.segments.last()
            && matches!(
                method.ident.to_string().as_str(),
                "query"
                    | "query_as"
                    | "query_scalar"
                    | "query_with"
                    | "query_as_with"
                    | "query_scalar_with"
                    | "raw_sql"
            )
            && let Some(sql) = self.verify_static_arg(call.args.first(), &method.ident.to_string())
        {
            self.verify_sql(&sql);
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_expr_method_call(&mut self, call: &'ast ExprMethodCall) {
        let (root, methods) = flatten_method_call_chain(call);
        if let Expr::Call(inner) = root
            && is_query_builder_new(inner)
        {
            let buf = self.eval_qb_new_chain(inner, &methods);
            self.flush_buffer(&buf);
            return;
        }
        if let Expr::Path(recv) = root
            && let Some(ident) = recv.path.get_ident()
        {
            let name = ident.to_string();
            if let Some(scope_idx) = self.find_qb_scope(&name)
                && let Some(mut buf) = self.qb_scopes[scope_idx].remove(&name)
            {
                self.apply_qb_chain(&mut buf, &methods);
                self.qb_scopes[scope_idx].insert(name, buf);
                return;
            }
        }
        visit::visit_expr_method_call(self, call);
    }

    fn visit_expr_macro(&mut self, expr_mac: &'ast ExprMacro) {
        if let Some(last) = expr_mac.mac.path.segments.last() {
            let name = last.ident.to_string();
            match name.as_str() {
                "query" | "query_scalar" | "query_unchecked" | "query_scalar_unchecked" => {
                    match syn::parse2::<MacroSqlFirst>(expr_mac.mac.tokens.clone()) {
                        Ok(parsed) => {
                            if let Some(sql) =
                                self.verify_static_arg(Some(&parsed.0), &format!("{name}!"))
                            {
                                self.verify_sql(&sql);
                            }
                        }
                        Err(e) => self
                            .violations
                            .push(format!("{} requires static SQL in {name}!: {e}", self.file)),
                    }
                }
                "query_as" | "query_as_unchecked" => {
                    match syn::parse2::<MacroSqlAfterType>(expr_mac.mac.tokens.clone()) {
                        Ok(parsed) => {
                            if let Some(sql) =
                                self.verify_static_arg(Some(&parsed.0), &format!("{name}!"))
                            {
                                self.verify_sql(&sql);
                            }
                        }
                        Err(e) => self
                            .violations
                            .push(format!("{} requires static SQL in {name}!: {e}", self.file)),
                    }
                }
                "query_file"
                | "query_file_as"
                | "query_file_scalar"
                | "query_file_unchecked"
                | "query_file_as_unchecked"
                | "query_file_scalar_unchecked" => {
                    self.violations.push(format!(
                        "{} uses forbidden `{name}!` macro (inline static SQL required for ownership verification)",
                        self.file
                    ));
                }
                _ => {}
            }
        }
        visit::visit_expr_macro(self, expr_mac);
    }
}

fn inspect(
    dir: &Path,
    root: &Path,
    observed_cross_reads: &mut BTreeSet<(String, String)>,
    violations: &mut Vec<String>,
) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .expect("walk intake sources")
        .map(|e| e.expect("read entry").path())
        .collect();
    entries.sort();
    for file in entries {
        if file.is_dir() {
            inspect(&file, root, observed_cross_reads, violations);
        } else if file.extension().is_some_and(|ext| ext == "rs") {
            let syntax = syn::parse_file(&fs::read_to_string(&file).expect("read Rust source"))
                .expect("parse Rust source");
            let relative = file
                .strip_prefix(root)
                .expect("inspected file is under src")
                .to_string_lossy()
                .replace('\\', "/");
            if relative == "requests.rs" {
                assert!(
                    interface_only(&syntax),
                    "keep decisions in the owning feature, not requests.rs"
                );
            }
            let mut visitor = Queries::new(&relative, observed_cross_reads);
            visitor.visit_file(&syntax);
            visitor.flush_query_builders();
            violations.extend(visitor.violations);
        }
    }
}

#[test]
fn queries_stay_with_their_owner() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut observed_cross_reads = BTreeSet::new();
    let mut violations = Vec::new();
    inspect(&root, &root, &mut observed_cross_reads, &mut violations);
    assert!(
        violations.is_empty(),
        "ownership violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );

    let baseline: BTreeSet<(String, String)> = EXECUTION_CROSS_READ_BASELINE
        .iter()
        .map(|(f, t)| ((*f).to_owned(), (*t).to_owned()))
        .collect();
    let stale: Vec<String> = baseline
        .difference(&observed_cross_reads)
        .map(|(f, t)| format!("(\"{f}\", \"{t}\")"))
        .collect();
    assert!(
        stale.is_empty(),
        "stale EXECUTION_CROSS_READ_BASELINE entries (remove them to shrink the baseline):\n{}",
        stale.join("\n")
    );
}

#[test]
fn no_new_tables_in_legacy_execution_bucket() {
    let actual: BTreeSet<&str> = OWNERS
        .iter()
        .filter(|(_, owner)| *owner == "execution")
        .map(|(table, _)| *table)
        .collect();
    let allowed: BTreeSet<&str> = LEGACY_EXECUTION_BUCKET_TABLES.iter().copied().collect();

    let added: Vec<&&str> = actual.difference(&allowed).collect();
    assert!(
        added.is_empty(),
        "new SQLite table(s) added to legacy \"execution\" mega-bucket: {added:?}. Give every new table its own dedicated owner module."
    );
    let stale: Vec<&&str> = allowed.difference(&actual).collect();
    assert!(
        stale.is_empty(),
        "stale LEGACY_EXECUTION_BUCKET_TABLES entries (remove them to shrink the allowlist): {stale:?}"
    );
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
fn only_coordinator_registry_accesses_coordinators() {
    assert!(
        check_sql(
            "execution/coordinator_registry.rs",
            "INSERT INTO coordinators(project, name, role, host_server_id, session_id, active, updated_at) VALUES('p', 'pp', 'secondary', '', '81a6317a-1111-4222-8333-444444444444', 1, 1)"
        )
        .is_ok()
    );
    assert!(
        check_sql(
            "execution/coordinator_registry.rs",
            "SELECT * FROM coordinators WHERE project='p'"
        )
        .is_ok()
    );
    for (file, sql) in [
        (
            "paseo/routing.rs",
            "SELECT * FROM coordinators WHERE project='p'",
        ),
        (
            "execution/ledger_relay.rs",
            "SELECT * FROM coordinators WHERE project='p'",
        ),
        (
            "execution/studies.rs",
            "SELECT * FROM coordinators WHERE project='p'",
        ),
        (
            "execution/tracker.rs",
            "INSERT INTO coordinators(project, name, role, session_id, updated_at) VALUES('p', 'pp', 'secondary', 'id', 1)",
        ),
        (
            "execution/handoff_store.rs",
            "UPDATE coordinators SET active=0 WHERE project='p' AND name='pp'",
        ),
        (
            "execution/digest_store.rs",
            "DELETE FROM coordinators WHERE project='p' AND name='pp'",
        ),
        ("work/items.rs", "SELECT * FROM coordinators"),
    ] {
        assert!(
            check_sql(file, sql).unwrap_err().contains("no authority"),
            "expected ownership failure for {file}: {sql}"
        );
    }
}

#[test]
fn only_ledger_relay_accesses_ledger_relay_cursors() {
    assert!(
        check_sql(
            "execution/ledger_relay.rs",
            "INSERT INTO ledger_relay_cursors(project, coordinator_name, last_ledger_id) VALUES('p', 'pp', 1)"
        )
        .is_ok()
    );
    assert!(
        check_sql(
            "execution/ledger_relay.rs",
            "SELECT * FROM ledger_relay_cursors WHERE project='p'"
        )
        .is_ok()
    );
    for (file, sql) in [
        (
            "execution/coordinator_registry.rs",
            "SELECT * FROM ledger_relay_cursors WHERE project='p'",
        ),
        (
            "execution/ledger_bus.rs",
            "INSERT INTO ledger_relay_cursors(project, coordinator_name, last_ledger_id) VALUES('p', 'main', 1)",
        ),
        (
            "execution/digest_store.rs",
            "UPDATE ledger_relay_cursors SET last_ledger_id=5 WHERE project='p'",
        ),
        (
            "execution/monitor_loop.rs",
            "DELETE FROM ledger_relay_cursors WHERE project='p'",
        ),
        ("work/items.rs", "SELECT * FROM ledger_relay_cursors"),
        ("requests/view.rs", "SELECT * FROM ledger_relay_cursors"),
    ] {
        assert!(
            check_sql(file, sql).unwrap_err().contains("no authority"),
            "expected ownership failure for {file}: {sql}"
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

#[test]
fn scanner_catches_query_with_query_builder_and_sqlx_macros() {
    let cases = [
        (
            "execution/tracker.rs",
            r#"fn f() { let _ = sqlx::query_with("SELECT * FROM pr_watches", args); }"#,
            "pr_watches",
        ),
        (
            "execution/tracker.rs",
            r#"fn f() {
                let mut qb = sqlx::QueryBuilder::new("SELECT * FROM studies WHERE id = ");
                qb.push_bind(id);
                qb.push(" AND status = 'open'");
            }"#,
            "studies",
        ),
        (
            "execution/tracker.rs",
            r#"fn f() { let _ = sqlx::query!("SELECT * FROM owner_summaries"); }"#,
            "owner_summaries",
        ),
        (
            "execution/tracker.rs",
            r#"fn f() { let _ = sqlx::query_as!(Row, "SELECT * FROM ledger_relay_state"); }"#,
            "ledger_relay_state",
        ),
        (
            "execution/tracker.rs",
            r#"fn f() { let _ = sqlx::query_scalar!("SELECT COUNT(*) FROM pr_watches"); }"#,
            "pr_watches",
        ),
    ];

    for (file, code, expected_table) in cases {
        let syntax = syn::parse_file(code).expect("parse synthetic Rust");
        let mut observed = BTreeSet::new();
        let mut visitor = Queries::new(file, &mut observed);
        visitor.visit_file(&syntax);
        visitor.flush_query_builders();
        assert!(
            visitor
                .violations
                .iter()
                .any(|v| v.contains("no authority") && v.contains(expected_table)),
            "expected scanner to reject {expected_table} in {code}, got {:?}",
            visitor.violations
        );
    }
}

fn scan_synthetic(file: &str, code: &str) -> Vec<String> {
    let syntax = syn::parse_file(code).expect("parse synthetic Rust");
    let mut observed = BTreeSet::new();
    let mut visitor = Queries::new(file, &mut observed);
    visitor.visit_file(&syntax);
    visitor.flush_query_builders();
    visitor.violations
}

#[test]
fn scanner_catches_query_builder_chains_shadowing_reuse_and_dynamic_tails() {
    let cases = [
        (
            "chained push on local",
            r#"fn f() {
                let mut qb = sqlx::QueryBuilder::new("SELECT *");
                let _ = qb.push(" ").push("FROM pr_watches").build();
            }"#,
            "pr_watches",
        ),
        (
            "chained push on QueryBuilder::new",
            r#"fn f() {
                let _ = sqlx::QueryBuilder::new("SELECT * ").push("FROM ").push("studies").build();
            }"#,
            "studies",
        ),
        (
            "shadowed unverified builder",
            r#"fn f() {
                let mut qb = sqlx::QueryBuilder::new("SELECT * FROM studies");
                let mut qb = sqlx::QueryBuilder::new("SELECT 1");
                let _ = qb.build();
            }"#,
            "studies",
        ),
        (
            "builder reuse after reset",
            r#"fn f() {
                let mut qb = sqlx::QueryBuilder::new("SELECT * FROM pr_watches");
                qb.reset();
                qb.push("SELECT 1");
                let _ = qb.build();
            }"#,
            "pr_watches",
        ),
        (
            "dynamic tail in QueryBuilder::push",
            r#"fn f(tail: &str) {
                let mut qb = sqlx::QueryBuilder::new("SELECT *");
                qb.push(tail);
            }"#,
            "requires static SQL",
        ),
        (
            "unsupported QueryBuilder method fails closed",
            r#"fn f() {
                let mut qb = sqlx::QueryBuilder::new("INSERT INTO studies(id)");
                qb.push_values([1], |mut b, v| { b.push_bind(v); });
            }"#,
            "unsupported QueryBuilder method",
        ),
        (
            "QueryBuilder::separated handle fails closed",
            r#"fn f() {
                let mut qb = sqlx::QueryBuilder::new("SELECT * ");
                let mut s = qb.separated(", ");
                s.push("x FROM pr_watches");
            }"#,
            "unsupported QueryBuilder method `separated`",
        ),
        (
            "QueryBuilder alias move fails closed",
            r#"fn f() {
                let mut qb = sqlx::QueryBuilder::new("SELECT * ");
                let mut q2 = qb;
                q2.push("FROM pr_watches");
            }"#,
            "escapes tracked QueryBuilder `qb`",
        ),
        (
            "parenthesized mutable borrow of QueryBuilder fails closed",
            r#"fn f() {
                let mut qb = sqlx::QueryBuilder::new("SELECT * ");
                (&mut qb).push("FROM pr_watches");
            }"#,
            "escapes tracked QueryBuilder `qb`",
        ),
        (
            "function taking &mut QueryBuilder fails closed",
            r#"fn add(q: &mut sqlx::QueryBuilder<sqlx::Sqlite>) {
                q.push("FROM pr_watches");
            }"#,
            "unsupported QueryBuilder path",
        ),
        (
            "QueryBuilder::with_arguments fails closed",
            r#"fn f() {
                let _ = sqlx::QueryBuilder::with_arguments("SELECT * FROM pr_watches", args);
            }"#,
            "unsupported QueryBuilder path",
        ),
    ];

    for (label, code, expected) in cases {
        let violations = scan_synthetic("execution/tracker.rs", code);
        assert!(
            violations.iter().any(|v| v.contains(expected)),
            "case `{label}` expected violation containing `{expected}`, got {violations:?}"
        );
    }
}

#[test]
fn scanner_catches_sqlx_macro_concat_dynamic_and_query_file() {
    let cases = [
        (
            "query! + concat",
            r#"fn f() { let _ = sqlx::query!("SELECT * " + "FROM pr_watches"); }"#,
            "pr_watches",
        ),
        (
            "query_as! + concat",
            r#"fn f() { let _ = sqlx::query_as!(Row, "SELECT * " + "FROM ledger_relay_state", id); }"#,
            "ledger_relay_state",
        ),
        (
            "query_scalar! + concat",
            r#"fn f() { let _ = sqlx::query_scalar!("SELECT COUNT(*) " + "FROM studies"); }"#,
            "studies",
        ),
        (
            "dynamic macro SQL fails closed",
            r"fn f(sql: &str) { let _ = sqlx::query!(sql); }",
            "requires static SQL",
        ),
        (
            "query_file! forbidden",
            r#"fn f() { let _ = sqlx::query_file!("queries/read_studies.sql"); }"#,
            "forbidden `query_file!`",
        ),
        (
            "query_file_as! forbidden",
            r#"fn f() { let _ = sqlx::query_file_as!(Row, "queries/read_studies.sql"); }"#,
            "forbidden `query_file_as!`",
        ),
        (
            "query_file_scalar! forbidden",
            r#"fn f() { let _ = sqlx::query_file_scalar!("queries/count.sql"); }"#,
            "forbidden `query_file_scalar!`",
        ),
    ];

    for (label, code, expected) in cases {
        let violations = scan_synthetic("execution/tracker.rs", code);
        assert!(
            violations.iter().any(|v| v.contains(expected)),
            "case `{label}` expected violation containing `{expected}`, got {violations:?}"
        );
    }
}

#[test]
fn backup_vacuum_allowlist_and_new_execution_cross_reads_are_enforced() {
    assert!(
        check_sql("execution/backup.rs", "VACUUM INTO ?").is_ok(),
        "execution/backup.rs is allowlisted for VACUUM INTO ?"
    );
    assert!(
        check_sql("execution/tracker.rs", "VACUUM INTO ?").is_err(),
        "only execution/backup.rs may run VACUUM INTO ?"
    );
    assert!(
        check_sql("execution/backup.rs", "SELECT * FROM work_items")
            .unwrap_err()
            .contains("no authority"),
        "execution/backup.rs must still reject unauthorized table reads"
    );
    for (file, sql) in [
        ("execution/tracker.rs", "SELECT * FROM pr_watches"),
        ("execution/digest_store.rs", "SELECT * FROM studies"),
        ("execution/owner_summary.rs", "SELECT * FROM tracker_tasks"),
        ("execution/pr_watch.rs", "SELECT * FROM ledger_entries"),
    ] {
        assert!(
            check_sql(file, sql).unwrap_err().contains("no authority"),
            "new execution cross-owner SELECT must fail for ({file}, {sql})"
        );
    }
}
