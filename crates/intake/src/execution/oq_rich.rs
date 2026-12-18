//! Owner questions (`oq`) with the decision the owner board renders: context (`body`), kind,
//! choices, and the asker's recommendation (`rec`, `why`).
//!
//! This is a superset of the legacy `oq add | answer | close | ls` commands, plus
//! `oq update REF` so the coordinator can prepare choices on a question that is already open.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use coord_domain::validate_owner_approval_paths_with_codeowners;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::{Row, SqliteConnection};

use crate::{
    Reply, db,
    error::{AppError, CommandReply},
};

use super::mockup_sync::{self, MockupSyncConfig};
use super::owner_work_store::{self, OqListFilter};

/// The owner board renders a trade-off line in at most this many characters.
const MAX_TRADEOFF_CHARS: usize = 195;
/// Owner decisions with longer prose must attach a structured explainer or mockup.
const MAX_UNSTRUCTURED_BODY_CHARS: usize = 350;
/// Generated choice keys stay short enough to read in an answer receipt.
const MAX_KEY_CHARS: usize = 32;
/// Schema version discriminator required on structured owner question explainers.
const EXPLAINER_SCHEMA: &str = "coord.question_explainer.v1";
/// Maximum raw UTF-8 byte size for a structured explainer payload (24 KiB).
const MAX_EXPLAINER_BYTES: usize = 24_576;
/// Maximum raw UTF-8 byte size read when discovering `.github/CODEOWNERS` (256 KiB).
const MAX_CODEOWNERS_BYTES: usize = 262_144;
/// Minimum `PRAGMA user_version` that includes `owner_questions.explainer_json`.
const MIN_EXPLAINER_SCHEMA_VERSION: i64 = 22;
/// Maximum number of top-level blocks in a structured explainer.
const MAX_EXPLAINER_BLOCKS: usize = 8;
/// Maximum JSON container nesting depth allowed in a structured explainer.
const MAX_EXPLAINER_DEPTH: usize = 8;
/// Maximum logical node count across blocks and nested items/nodes/options/steps.
const MAX_EXPLAINER_NODES: usize = 40;
/// Maximum byte length of a validated Coord catalog `fileId`.
const MAX_FILE_ID_CHARS: usize = 64;
/// Canonical choice key reserved for an owner-written manual reply.
const MANUAL_CHOICE_KEY: &str = "manual";
/// Allowlist of declarative primitives supported by `coord.question_explainer.v1`.
const EXPLAINER_BLOCK_TYPES: &[&str] = &[
    "SummaryCallout",
    "MetricStrip",
    "FlowDiagram",
    "OptionMatrix",
    "BeforeAfter",
    "StepTimeline",
    "RiskList",
    "EvidenceDrawer",
    "FileRef",
    "ScreenshotCompare",
];

const ADD_USAGE: &str = "oq add REF TITLE [--task W####] [--prs N,...] [--body TEXT] [--kind q|later] \
     [--choice \"[key:]Label[|detail]\"]... [--choices-json JSON] [--rec KEY --why TEXT] \
     [--explainer-json JSON|@path] [--mockup SLUG|HOST:PATH] [--owned-path PATH...]";
const UPDATE_USAGE: &str = "oq update REF [--title T] [--task W####] [--prs N,...] [--body TEXT] \
     [--kind q|later] [--choice \"[key:]Label[|detail]\"]... [--choices-json JSON] [--clear-choices] \
     [--rec KEY --why TEXT] [--explainer-json JSON|@path] [--clear-explainer] \
     [--mockup SLUG|HOST:PATH] [--owned-path PATH...]";

/// Run `oq add | update | show | answer | close | ls` against `coord.sqlite`, storing and returning
/// `body`, `kind`, `choices`, `rec` and `why` with every question.
pub async fn oq_cli_rich(db_path: &str, args: &[String], now_secs: i64) -> Reply {
    let mockup_config = MockupSyncConfig::from_env();
    run(db_path, args, now_secs, &mockup_config).await.into()
}

/// Run `oq` with an explicit [`MockupSyncConfig`] instead of reading environment variables.
pub async fn oq_cli_rich_with_mockups(
    db_path: &str,
    args: &[String],
    now_secs: i64,
    mockup_config: &MockupSyncConfig,
) -> Reply {
    run(db_path, args, now_secs, mockup_config).await.into()
}

async fn run(
    db_path: &str,
    args: &[String],
    now_secs: i64,
    mockup_config: &MockupSyncConfig,
) -> Result<CommandReply, AppError> {
    let Some(cmd) = args.first().map(String::as_str) else {
        return CommandReply::ok(&json!({
            "commands": [ADD_USAGE, UPDATE_USAGE, "oq show REF", "oq answer REF", "oq close REF", "oq ls [--all]"]
        }));
    };
    let rest = &args[1..];
    match cmd {
        "add" => add(db_path, rest, now_secs, mockup_config).await,
        "update" => update(db_path, rest, now_secs, mockup_config).await,
        "show" => show(db_path, rest).await,
        "answer" => set_status(db_path, rest, "answered", now_secs).await,
        "close" => set_status(db_path, rest, "closed", now_secs).await,
        "ls" => {
            let filter = if rest.first().map(String::as_str) == Some("--all") {
                OqListFilter::All
            } else {
                OqListFilter::OpenOnly
            };
            let mut conn = db::open_reader(db_path).await?;
            CommandReply::ok(&list_owner_questions_rich(&mut conn, filter).await?)
        }
        other => Err(AppError::Invalid(format!("unknown oq subcommand: {other}"))),
    }
}

/// Whether a question asks for a decision now or is parked for later.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QuestionKind {
    Decide,
    Later,
}

impl QuestionKind {
    fn parse(raw: &str) -> Result<Self, AppError> {
        match raw.trim() {
            "q" => Ok(Self::Decide),
            "later" => Ok(Self::Later),
            other => Err(AppError::Invalid(format!(
                "invalid --kind {other}: use q or later"
            ))),
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Decide => "q",
            Self::Later => "later",
        }
    }
}

/// One stored choice. The owner board shows `label`; `benefit` and `cost` become its trade-off.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Choice {
    key: String,
    label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    detail: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    benefit: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    cost: String,
}

/// How an `oq` command mutates the structured `explainer_json` payload.
#[derive(Debug, Default)]
enum ExplainerPatch {
    #[default]
    Keep,
    Set(String),
    Clear,
}

/// Options shared by `oq add` and `oq update`; `None` leaves the stored value alone.
#[derive(Debug, Default)]
struct Fields {
    title: Option<String>,
    task_id: Option<String>,
    prs: Option<String>,
    body: Option<String>,
    kind: Option<QuestionKind>,
    choices: Option<Vec<Choice>>,
    rec: Option<String>,
    why: Option<String>,
    explainer: ExplainerPatch,
    mockup: Option<String>,
    owned_paths: Vec<String>,
}

impl Fields {
    const fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.task_id.is_none()
            && self.prs.is_none()
            && self.body.is_none()
            && self.kind.is_none()
            && self.choices.is_none()
            && self.rec.is_none()
            && self.why.is_none()
            && matches!(self.explainer, ExplainerPatch::Keep)
            && self.mockup.is_none()
    }
}

/// A full `owner_questions` row as `oq add` writes it and `oq update` rewrites it.
#[derive(Debug)]
struct Question {
    item_ref: String,
    task_id: String,
    prs: String,
    title: String,
    status: String,
    body: String,
    kind: QuestionKind,
    choices: Vec<Choice>,
    rec: String,
    why: String,
    explainer_json: String,
    created_at: i64,
    updated_at: i64,
}

impl Question {
    fn apply(&mut self, fields: Fields) {
        let Fields {
            title,
            task_id,
            prs,
            body,
            kind,
            choices,
            rec,
            why,
            explainer,
            mockup: _,
            owned_paths: _,
        } = fields;
        set_trimmed(&mut self.title, title);
        set_trimmed(&mut self.task_id, task_id);
        set_trimmed(&mut self.prs, prs);
        set_trimmed(&mut self.body, body);
        set_trimmed(&mut self.rec, rec);
        set_trimmed(&mut self.why, why);
        if let Some(kind) = kind {
            self.kind = kind;
        }
        if let Some(choices) = choices {
            self.choices = choices;
        }
        match explainer {
            ExplainerPatch::Keep => {}
            ExplainerPatch::Set(raw) => self.explainer_json = raw,
            ExplainerPatch::Clear => self.explainer_json.clear(),
        }
    }

    /// Check the row, resolve `rec` from a choice label to its key, and validate any explainer.
    fn validate(&mut self) -> Result<(), AppError> {
        if self.item_ref.is_empty() || self.title.is_empty() {
            return Err(AppError::Invalid(
                "oq ref and title must not be empty".into(),
            ));
        }
        if !self.rec.is_empty() {
            if self.why.is_empty() {
                return Err(AppError::Invalid(
                    "--rec needs --why: state in one sentence why you recommend it".into(),
                ));
            }
            if !self.choices.is_empty() {
                let rec = self.rec.as_str();
                let key = self
                    .choices
                    .iter()
                    .find(|c| c.key == rec)
                    .or_else(|| {
                        self.choices
                            .iter()
                            .find(|c| c.label.eq_ignore_ascii_case(rec))
                    })
                    .map(|c| c.key.clone())
                    .ok_or_else(|| {
                        AppError::Invalid(format!("--rec {rec} matches no choice key or label"))
                    })?;
                self.rec = key;
            }
        }
        if !self.explainer_json.trim().is_empty() {
            self.explainer_json = validate_explainer(&self.explainer_json, &self.choices)?;
        }
        if self.kind == QuestionKind::Decide && self.explainer_json.trim().is_empty() {
            let len = self.body.trim().chars().count();
            if len > MAX_UNSTRUCTURED_BODY_CHARS {
                return Err(AppError::Invalid(format!(
                    "oq body is {len} chars (max {MAX_UNSTRUCTURED_BODY_CHARS} without --explainer-json). Shorten --body to 1-2 lead sentences or attach --explainer-json / --mockup"
                )));
            }
        }
        Ok(())
    }

    fn to_json(&self) -> Value {
        let mut out = json!({
            "ref": self.item_ref,
            "task_id": self.task_id,
            "prs": self.prs,
            "title": self.title,
            "status": self.status,
            "body": self.body,
            "kind": self.kind.as_str(),
            "choices": self.choices,
            "rec": self.rec,
            "why": self.why,
            "created_at": self.created_at,
            "updated_at": self.updated_at
        });
        if !self.explainer_json.is_empty()
            && let Ok(explainer) = serde_json::from_str::<Value>(&self.explainer_json)
            && explainer.is_object()
        {
            out["explainer"] = explainer;
        }
        out
    }
}

fn set_trimmed(slot: &mut String, value: Option<String>) {
    if let Some(value) = value {
        value.trim().clone_into(slot);
    }
}

async fn add(
    db_path: &str,
    rest: &[String],
    now_secs: i64,
    mockup_config: &MockupSyncConfig,
) -> Result<CommandReply, AppError> {
    let [item_ref, title, options @ ..] = rest else {
        return Err(AppError::Invalid(format!("Use {ADD_USAGE}")));
    };
    let mut fields = parse_fields(options, "add")?;
    check_owned_paths(&fields)?;
    let explicit_mockup = validate_explicit_mockup(fields.mockup.take(), mockup_config)?;
    let mut question = Question {
        item_ref: item_ref.trim().to_owned(),
        task_id: String::new(),
        prs: String::new(),
        title: title.trim().to_owned(),
        status: "open".to_owned(),
        body: String::new(),
        kind: QuestionKind::Decide,
        choices: Vec::new(),
        rec: String::new(),
        why: String::new(),
        explainer_json: String::new(),
        created_at: now_secs,
        updated_at: now_secs,
    };
    question.apply(fields);
    let blocks = if let Some(explicit) = explicit_mockup {
        resolve_explicit_mockup_blocks(&explicit, mockup_config).await?
    } else if let Some(reference) =
        mockup_sync::detect_mockup_reference_in_body(&question.body, &mockup_config.remote_dir)
    {
        mockup_sync::resolve_and_build_mockup_blocks(mockup_config, &reference).await
    } else {
        Vec::new()
    };
    if let Some(merged) = mockup_sync::build_explainer_with_mockups(
        &question.explainer_json,
        &question.title,
        &question.body,
        &blocks,
    ) {
        question.explainer_json = merged;
    }
    question.validate()?;
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res = add_owner_question_rich(&mut conn, &question).await;
    finish(&mut conn, res).await
}

async fn update(
    db_path: &str,
    rest: &[String],
    now_secs: i64,
    mockup_config: &MockupSyncConfig,
) -> Result<CommandReply, AppError> {
    let [item_ref, options @ ..] = rest else {
        return Err(AppError::Invalid(format!("Use {UPDATE_USAGE}")));
    };
    let mut fields = parse_fields(options, "update")?;
    if fields.is_empty() {
        return Err(AppError::Invalid(format!(
            "oq update needs at least one change. Use {UPDATE_USAGE}"
        )));
    }
    check_owned_paths(&fields)?;
    let explicit_mockup = validate_explicit_mockup(fields.mockup.take(), mockup_config)?;
    let item_ref = item_ref.trim();
    let mockup_blocks =
        resolve_update_mockup_blocks(db_path, item_ref, &fields, explicit_mockup, mockup_config)
            .await?;
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res =
        update_owner_question_rich(&mut conn, item_ref, fields, &mockup_blocks, now_secs).await;
    finish(&mut conn, res).await
}

struct ExplicitMockup {
    spec: String,
    reference: mockup_sync::MockupReference,
}

fn validate_explicit_mockup(
    raw: Option<String>,
    mockup_config: &MockupSyncConfig,
) -> Result<Option<ExplicitMockup>, AppError> {
    let Some(spec) = raw else {
        return Ok(None);
    };
    let trimmed = spec.trim();
    let reference = mockup_sync::parse_mockup_spec(trimmed, &mockup_config.remote_dir)
        .ok_or_else(|| AppError::Invalid(format!("invalid --mockup reference: {spec}")))?;
    Ok(Some(ExplicitMockup {
        spec: trimmed.to_owned(),
        reference,
    }))
}

async fn resolve_explicit_mockup_blocks(
    explicit: &ExplicitMockup,
    mockup_config: &MockupSyncConfig,
) -> Result<Vec<Value>, AppError> {
    let blocks =
        mockup_sync::resolve_and_build_mockup_blocks(mockup_config, &explicit.reference).await;
    if blocks.is_empty() {
        return Err(empty_explicit_mockup_error(&explicit.spec, mockup_config));
    }
    Ok(blocks)
}

fn empty_explicit_mockup_error(spec: &str, mockup_config: &MockupSyncConfig) -> AppError {
    match mockup_config.reports_root.as_deref() {
        None => AppError::Invalid(format!(
            "--mockup {spec} could not locate synced mockups: COORD_REPORTS is unset and $HOME/coord/reports was not found"
        )),
        Some(reports_root) => {
            let mockups_dir = reports_root.join("mockups");
            AppError::Invalid(format!(
                "--mockup {spec} resolved 0 images/artifacts under {}/ (check slug name or run mockup sync/upload)",
                mockups_dir.display()
            ))
        }
    }
}

async fn resolve_update_mockup_blocks(
    db_path: &str,
    item_ref: &str,
    fields: &Fields,
    explicit_mockup: Option<ExplicitMockup>,
    mockup_config: &MockupSyncConfig,
) -> Result<Vec<Value>, AppError> {
    if let Some(explicit) = explicit_mockup {
        return resolve_explicit_mockup_blocks(&explicit, mockup_config).await;
    }
    let wants_auto = !matches!(fields.explainer, ExplainerPatch::Clear)
        && (fields.body.is_some() || matches!(fields.explainer, ExplainerPatch::Set(_)));
    if !wants_auto {
        return Ok(Vec::new());
    }
    let reference = if let Some(body) = fields.body.as_deref() {
        mockup_sync::detect_mockup_reference_in_body(body, &mockup_config.remote_dir)
    } else if std::path::Path::new(db_path).exists()
        && let Ok(mut conn) = db::open_reader(db_path).await
        && let Ok(Some(existing)) = read_question(&mut conn, item_ref).await
    {
        mockup_sync::detect_mockup_reference_in_body(&existing.body, &mockup_config.remote_dir)
    } else {
        None
    };
    Ok(match reference {
        Some(found) => mockup_sync::resolve_and_build_mockup_blocks(mockup_config, &found).await,
        None => Vec::new(),
    })
}

async fn show(db_path: &str, rest: &[String]) -> Result<CommandReply, AppError> {
    let [item_ref] = rest else {
        return Err(AppError::Invalid("Use oq show REF".into()));
    };
    let item_ref = item_ref.trim();
    if item_ref.is_empty() {
        return Err(AppError::Invalid("Use oq show REF".into()));
    }
    let mut conn = db::open_reader(db_path).await?;
    let Some(question) = read_question_readonly(&mut conn, item_ref).await? else {
        return Err(AppError::Invalid(format!("unknown oq ref: {item_ref}")));
    };
    CommandReply::ok(&question.to_json())
}

async fn set_status(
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
    finish(&mut conn, res).await
}

async fn finish(
    conn: &mut SqliteConnection,
    res: Result<Value, AppError>,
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

fn check_owned_paths(fields: &Fields) -> Result<(), AppError> {
    if fields.owned_paths.is_empty() {
        return Ok(());
    }
    let first_pr = fields
        .prs
        .as_deref()
        .unwrap_or_default()
        .split([',', ' ', '#'])
        .find_map(|tok| tok.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let codeowners = discover_codeowners();
    validate_owner_approval_paths_with_codeowners(
        first_pr,
        &fields.owned_paths,
        codeowners.as_deref(),
    )
    .map_err(AppError::Invalid)
}

fn discover_codeowners() -> Option<String> {
    let mut candidates: Vec<PathBuf> = Vec::with_capacity(3);
    if let Some(env_path) = std::env::var_os("COORD_CODEOWNERS")
        && !env_path.is_empty()
    {
        candidates.push(PathBuf::from(env_path));
    }
    candidates.push(PathBuf::from(".github/CODEOWNERS"));
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        candidates.push(PathBuf::from(home).join("src/rsh-erp/.github/CODEOWNERS"));
    }
    candidates
        .iter()
        .find_map(|path| read_bounded_utf8(path, MAX_CODEOWNERS_BYTES))
}

fn read_bounded_utf8(path: &Path, max_bytes: usize) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let limit = u64::try_from(max_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut buf = Vec::new();
    file.take(limit).read_to_end(&mut buf).ok()?;
    if buf.len() > max_bytes {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn parse_fields(options: &[String], cmd: &str) -> Result<Fields, AppError> {
    let mut fields = Fields::default();
    let mut i = 0_usize;
    while i < options.len() {
        let flag = options[i].as_str();
        match flag {
            "--title" if cmd == "update" => fields.title = Some(take(options, &mut i, flag)?),
            "--task" => fields.task_id = Some(take(options, &mut i, flag)?),
            "--prs" | "--pr" => fields.prs = Some(take(options, &mut i, flag)?),
            "--body" => fields.body = Some(take(options, &mut i, flag)?),
            "--kind" => fields.kind = Some(QuestionKind::parse(&take(options, &mut i, flag)?)?),
            "--rec" => fields.rec = Some(take(options, &mut i, flag)?),
            "--why" => fields.why = Some(take(options, &mut i, flag)?),
            "--owned-path" => fields.owned_paths.push(take(options, &mut i, flag)?),
            "--choice" => {
                let choice = parse_choice_text(&take(options, &mut i, flag)?)?;
                fields.choices.get_or_insert_default().push(choice);
            }
            "--choices-json" => {
                let parsed = parse_choices_json(&take(options, &mut i, flag)?)?;
                fields.choices.get_or_insert_default().extend(parsed);
            }
            "--clear-choices" if cmd == "update" => fields.choices = Some(Vec::new()),
            "--explainer-json" => {
                let raw = load_explainer_arg(&take(options, &mut i, flag)?)?;
                fields.explainer = ExplainerPatch::Set(raw);
            }
            "--clear-explainer" if cmd == "update" => fields.explainer = ExplainerPatch::Clear,
            "--mockup" => fields.mockup = Some(take(options, &mut i, flag)?),
            other => {
                return Err(AppError::Invalid(format!(
                    "unknown oq {cmd} option: {other}"
                )));
            }
        }
        i += 1;
    }
    if let Some(choices) = &fields.choices {
        check_unique_keys(choices)?;
    }
    Ok(fields)
}

fn take(args: &[String], idx: &mut usize, name: &str) -> Result<String, AppError> {
    *idx += 1;
    args.get(*idx)
        .cloned()
        .ok_or_else(|| AppError::Invalid(format!("missing value for {name}")))
}

/// Parse `Label`, `key:Label`, `[key:]Label|detail` or `[key:]Label|benefit|cost`.
fn parse_choice_text(raw: &str) -> Result<Choice, AppError> {
    let mut parts = raw.split('|').map(str::trim);
    let head = parts.next().unwrap_or_default();
    let rest: Vec<&str> = parts.collect();
    let (key, label) = match head.split_once(':') {
        Some((key, label)) if is_explicit_key(key.trim()) => (key.trim(), label.trim()),
        _ => ("", head),
    };
    let (detail, benefit, cost) = match rest.as_slice() {
        [] => ("", "", ""),
        [detail] => (*detail, "", ""),
        [benefit, cost] => ("", *benefit, *cost),
        _ => {
            return Err(AppError::Invalid(format!(
                "--choice {raw}: use [key:]Label, [key:]Label|detail or [key:]Label|benefit|cost"
            )));
        }
    };
    build_choice(key, label, detail, benefit, cost)
}

/// Parse a JSON array whose items are choice strings, `[key, label]` pairs, or objects with
/// `label` (or `title`), optional `key`, `detail` (or `summary`), `benefit` (or `pros`) and
/// `cost` (or `cons`). `pros` and `cons` may be string arrays.
fn parse_choices_json(raw: &str) -> Result<Vec<Choice>, AppError> {
    let value: Value = serde_json::from_str(raw)
        .map_err(|err| AppError::Invalid(format!("--choices-json is not valid JSON: {err}")))?;
    let Value::Array(items) = value else {
        return Err(AppError::Invalid(
            "--choices-json must be a JSON array of choices".into(),
        ));
    };
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            parse_choice_value(item).map_err(|err| {
                AppError::Invalid(format!("--choices-json item {index}: {}", err.message()))
            })
        })
        .collect()
}

fn parse_choice_value(item: &Value) -> Result<Choice, AppError> {
    match item {
        Value::String(text) => parse_choice_text(text),
        Value::Array(pair) => match pair.as_slice() {
            [Value::String(key), Value::String(label)] => build_choice(key, label, "", "", ""),
            _ => Err(AppError::Invalid(
                "a choice array must be [\"key\", \"label\"]".into(),
            )),
        },
        Value::Object(obj) => {
            let text = |names: &[&str]| -> Result<String, AppError> {
                for name in names {
                    match obj.get(*name) {
                        None | Some(Value::Null) => {}
                        Some(Value::String(s)) => return Ok(s.trim().to_owned()),
                        Some(Value::Array(lines)) => {
                            let joined: Option<Vec<&str>> =
                                lines.iter().map(|l| l.as_str().map(str::trim)).collect();
                            return joined.map(|parts| parts.join("; ")).ok_or_else(|| {
                                AppError::Invalid(format!("{name} must hold only strings"))
                            });
                        }
                        Some(_) => {
                            return Err(AppError::Invalid(format!("{name} must be a string")));
                        }
                    }
                }
                Ok(String::new())
            };
            build_choice(
                &text(&["key"])?,
                &text(&["label", "title"])?,
                &text(&["detail", "summary"])?,
                &text(&["benefit", "pros"])?,
                &text(&["cost", "cons"])?,
            )
        }
        _ => Err(AppError::Invalid(
            "a choice must be a string, a [key, label] pair or an object".into(),
        )),
    }
}

fn build_choice(
    key: &str,
    label: &str,
    detail: &str,
    benefit: &str,
    cost: &str,
) -> Result<Choice, AppError> {
    let label = label.trim();
    if label.is_empty() {
        return Err(AppError::Invalid("a choice needs a label".into()));
    }
    let key = key.trim();
    let key = if key.is_empty() {
        slug(label)
    } else if is_explicit_key(key) {
        key.to_owned()
    } else {
        return Err(AppError::Invalid(format!(
            "choice key {key}: use lowercase letters, digits, - or _ (at most {MAX_KEY_CHARS})"
        )));
    };
    for (name, text) in [("benefit", benefit), ("cost", cost)] {
        if text.chars().count() > MAX_TRADEOFF_CHARS {
            return Err(AppError::Invalid(format!(
                "choice {key} {name} is longer than {MAX_TRADEOFF_CHARS} characters"
            )));
        }
    }
    if benefit.trim().is_empty() != cost.trim().is_empty() {
        return Err(AppError::Invalid(format!(
            "choice {key} needs both a benefit and a cost, or neither"
        )));
    }
    Ok(Choice {
        key,
        label: label.to_owned(),
        detail: detail.trim().to_owned(),
        benefit: benefit.trim().to_owned(),
        cost: cost.trim().to_owned(),
    })
}

fn is_explicit_key(raw: &str) -> bool {
    let mut bytes = raw.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && raw.len() <= MAX_KEY_CHARS
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// Derive a key from a label: lowercase ASCII words joined by `-`.
fn slug(label: &str) -> String {
    let mut out = String::new();
    for word in label
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        if out.len() + word.len() + 1 > MAX_KEY_CHARS {
            break;
        }
        if !out.is_empty() {
            out.push('-');
        }
        out.push_str(&word.to_ascii_lowercase());
    }
    if out.is_empty() {
        // A label with no ASCII word still needs a stable key.
        out.push_str("choice");
    }
    out
}

fn check_unique_keys(choices: &[Choice]) -> Result<(), AppError> {
    for (i, choice) in choices.iter().enumerate() {
        if choices[..i].iter().any(|c| c.key == choice.key) {
            return Err(AppError::Invalid(format!(
                "two choices share the key {}: give each a distinct key:Label",
                choice.key
            )));
        }
    }
    Ok(())
}

/// Resolve an inline `--explainer-json` value or read UTF-8 JSON from `@path`.
fn load_explainer_arg(raw: &str) -> Result<String, AppError> {
    let loaded = if let Some(path) = raw.strip_prefix('@') {
        let path = path.trim();
        if path.is_empty() {
            return Err(AppError::Invalid(
                "--explainer-json @path requires a file path".into(),
            ));
        }
        let file = std::fs::File::open(path).map_err(|err| {
            AppError::Invalid(format!(
                "failed to read --explainer-json file {path}: {err}"
            ))
        })?;
        let limit = u64::try_from(MAX_EXPLAINER_BYTES)
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        let mut buf = Vec::new();
        file.take(limit).read_to_end(&mut buf).map_err(|err| {
            AppError::Invalid(format!(
                "failed to read --explainer-json file {path}: {err}"
            ))
        })?;
        if buf.len() > MAX_EXPLAINER_BYTES {
            return Err(AppError::Invalid(format!(
                "--explainer-json file {path} exceeds {MAX_EXPLAINER_BYTES} bytes"
            )));
        }
        String::from_utf8(buf).map_err(|_| {
            AppError::Invalid(format!("--explainer-json file {path} is not valid UTF-8"))
        })?
    } else {
        raw.to_owned()
    };
    if loaded.trim().is_empty() {
        return Err(AppError::Invalid(
            "--explainer-json must be a JSON object (use --clear-explainer to remove)".into(),
        ));
    }
    Ok(loaded)
}

/// Validate a `coord.question_explainer.v1` payload and return its canonical compacted JSON.
fn validate_explainer(raw: &str, choices: &[Choice]) -> Result<String, AppError> {
    if raw.len() > MAX_EXPLAINER_BYTES {
        return Err(AppError::Invalid(format!(
            "--explainer-json exceeds {MAX_EXPLAINER_BYTES} bytes"
        )));
    }
    let value: Value = serde_json::from_str(raw)
        .map_err(|err| AppError::Invalid(format!("--explainer-json is not valid JSON: {err}")))?;
    let Some(obj) = value.as_object() else {
        return Err(AppError::Invalid(
            "--explainer-json must be a JSON object".into(),
        ));
    };
    let schema = obj.get("schema").and_then(Value::as_str);
    if schema != Some(EXPLAINER_SCHEMA) {
        return Err(AppError::Invalid(format!(
            "--explainer-json schema must be {EXPLAINER_SCHEMA}"
        )));
    }
    let Some(blocks) = obj.get("blocks").and_then(Value::as_array) else {
        return Err(AppError::Invalid(
            "--explainer-json blocks must be a JSON array".into(),
        ));
    };
    if blocks.is_empty() || blocks.len() > MAX_EXPLAINER_BLOCKS {
        return Err(AppError::Invalid(format!(
            "--explainer-json blocks must contain 1..={MAX_EXPLAINER_BLOCKS} blocks"
        )));
    }
    if json_container_depth(&value) > MAX_EXPLAINER_DEPTH {
        return Err(AppError::Invalid(format!(
            "--explainer-json nesting depth exceeds {MAX_EXPLAINER_DEPTH}"
        )));
    }
    if count_logical_nodes(blocks) > MAX_EXPLAINER_NODES {
        return Err(AppError::Invalid(format!(
            "--explainer-json logical node count exceeds {MAX_EXPLAINER_NODES}"
        )));
    }
    for (index, block) in blocks.iter().enumerate() {
        validate_explainer_block(block, index, choices)?;
    }
    validate_file_ids(&value)?;
    let compact = serde_json::to_string(&value)?;
    if compact.len() > MAX_EXPLAINER_BYTES {
        return Err(AppError::Invalid(format!(
            "--explainer-json exceeds {MAX_EXPLAINER_BYTES} bytes"
        )));
    }
    Ok(compact)
}

fn validate_explainer_block(
    block: &Value,
    index: usize,
    choices: &[Choice],
) -> Result<(), AppError> {
    let Some(obj) = block.as_object() else {
        return Err(AppError::Invalid(format!(
            "explainer block {index} must be a JSON object"
        )));
    };
    let Some(block_type) = obj.get("type").and_then(Value::as_str) else {
        return Err(AppError::Invalid(format!(
            "explainer block {index} is missing string type"
        )));
    };
    if !EXPLAINER_BLOCK_TYPES.contains(&block_type) {
        return Err(AppError::Invalid(format!(
            "explainer block {index} has unknown type: {block_type}"
        )));
    }
    match block_type {
        "OptionMatrix" => validate_option_matrix(obj, index, choices)?,
        "FileRef" => require_file_id_field(obj, &format!("explainer block {index} FileRef"))?,
        "ScreenshotCompare" => {
            for side in ["before", "after"] {
                let Some(side_obj) = obj.get(side).and_then(Value::as_object) else {
                    return Err(AppError::Invalid(format!(
                        "explainer block {index} ScreenshotCompare.{side} must be an object"
                    )));
                };
                require_file_id_field(
                    side_obj,
                    &format!("explainer block {index} ScreenshotCompare.{side}"),
                )?;
            }
        }
        "BeforeAfter" => {
            for side in ["before", "after"] {
                if let Some(side_obj) = obj.get(side).and_then(Value::as_object)
                    && side_obj.get("kind").and_then(Value::as_str) == Some("screenshot")
                {
                    require_file_id_field(
                        side_obj,
                        &format!("explainer block {index} BeforeAfter.{side}"),
                    )?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn validate_option_matrix(
    block: &Map<String, Value>,
    index: usize,
    choices: &[Choice],
) -> Result<(), AppError> {
    let Some(options) = block.get("options").and_then(Value::as_array) else {
        return Err(AppError::Invalid(format!(
            "explainer block {index} OptionMatrix requires an options array"
        )));
    };
    for (opt_idx, opt) in options.iter().enumerate() {
        let Some(opt_obj) = opt.as_object() else {
            return Err(AppError::Invalid(format!(
                "explainer block {index} OptionMatrix option {opt_idx} must be an object"
            )));
        };
        let Some(raw_key) = opt_obj.get("choiceKey") else {
            continue;
        };
        if raw_key.is_null() {
            continue;
        }
        let Some(key) = raw_key.as_str() else {
            return Err(AppError::Invalid(format!(
                "explainer block {index} OptionMatrix option {opt_idx} choiceKey must be a string"
            )));
        };
        if !is_explicit_key(key) {
            return Err(AppError::Invalid(format!(
                "explainer block {index} OptionMatrix invalid choiceKey: {key}"
            )));
        }
        if !choices.is_empty()
            && key != MANUAL_CHOICE_KEY
            && !choices.iter().any(|choice| choice.key == key)
        {
            return Err(AppError::Invalid(format!(
                "explainer block {index} OptionMatrix choiceKey '{key}' matches no defined choice"
            )));
        }
    }
    Ok(())
}

fn require_file_id_field(obj: &Map<String, Value>, context: &str) -> Result<(), AppError> {
    match obj.get("fileId").and_then(Value::as_str) {
        Some(id) if is_valid_file_id(id) => Ok(()),
        Some(id) => Err(AppError::Invalid(format!(
            "{context} has invalid fileId: {id}"
        ))),
        None => Err(AppError::Invalid(format!(
            "{context} is missing string fileId"
        ))),
    }
}

fn validate_file_ids(value: &Value) -> Result<(), AppError> {
    match value {
        Value::Array(items) => {
            for item in items {
                validate_file_ids(item)?;
            }
        }
        Value::Object(map) => {
            for (key, val) in map {
                if key == "fileId" {
                    let Some(id) = val.as_str() else {
                        return Err(AppError::Invalid("fileId must be a string".into()));
                    };
                    if !is_valid_file_id(id) {
                        return Err(AppError::Invalid(format!("invalid fileId: {id}")));
                    }
                } else {
                    validate_file_ids(val)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn is_valid_file_id(id: &str) -> bool {
    if id.is_empty() || id.len() > MAX_FILE_ID_CHARS || id.contains("..") || id.contains('/') {
        return false;
    }
    let lower = id.to_ascii_lowercase();
    if lower.starts_with("http:")
        || lower.starts_with("https:")
        || lower.starts_with("data:")
        || lower.starts_with("javascript:")
    {
        return false;
    }
    let mut bytes = id.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphanumeric())
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn json_container_depth(value: &Value) -> usize {
    match value {
        Value::Array(items) => 1 + items.iter().map(json_container_depth).max().unwrap_or(0),
        Value::Object(map) => 1 + map.values().map(json_container_depth).max().unwrap_or(0),
        _ => 0,
    }
}

fn count_logical_nodes(blocks: &[Value]) -> usize {
    blocks
        .iter()
        .map(|block| {
            let nested: usize = ["items", "nodes", "options", "steps"]
                .iter()
                .filter_map(|key| block.get(*key).and_then(Value::as_array))
                .map(Vec::len)
                .sum();
            1 + nested
        })
        .sum()
}

/// Insert or replace one owner question with its full decision content, reopening it.
async fn add_owner_question_rich(
    conn: &mut SqliteConnection,
    question: &Question,
) -> Result<Value, AppError> {
    let choices_json = serde_json::to_string(&question.choices)?;
    sqlx::query(
        "INSERT INTO owner_questions \
           (ref, task_id, prs, title, status, body, kind, choices_json, rec, why, explainer_json, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(ref) DO UPDATE SET \
           task_id = excluded.task_id, prs = excluded.prs, title = excluded.title, \
           status = excluded.status, body = excluded.body, kind = excluded.kind, \
           choices_json = excluded.choices_json, rec = excluded.rec, why = excluded.why, \
           explainer_json = excluded.explainer_json, \
           updated_at = MAX(excluded.updated_at, owner_questions.updated_at + 1)",
    )
    .bind(&question.item_ref)
    .bind(&question.task_id)
    .bind(&question.prs)
    .bind(&question.title)
    .bind(&question.status)
    .bind(&question.body)
    .bind(question.kind.as_str())
    .bind(&choices_json)
    .bind(&question.rec)
    .bind(&question.why)
    .bind(&question.explainer_json)
    .bind(question.created_at)
    .bind(question.updated_at)
    .execute(&mut *conn)
    .await?;
    read_question(conn, &question.item_ref)
        .await?
        .map(|stored| stored.to_json())
        .ok_or_else(|| AppError::NotFound(format!("oq item not found: {}", question.item_ref)))
}

/// Change the given fields of an existing owner question and move its revision forward.
async fn update_owner_question_rich(
    conn: &mut SqliteConnection,
    item_ref: &str,
    fields: Fields,
    mockup_blocks: &[Value],
    now_secs: i64,
) -> Result<Value, AppError> {
    let Some(mut question) = read_question(conn, item_ref).await? else {
        return Err(AppError::NotFound(format!("oq item not found: {item_ref}")));
    };
    question.apply(fields);
    if let Some(merged) = mockup_sync::build_explainer_with_mockups(
        &question.explainer_json,
        &question.title,
        &question.body,
        mockup_blocks,
    ) {
        question.explainer_json = merged;
    }
    question.validate()?;
    // The owner board keys drafts on `v{updated_at}`, so every edit must change it.
    question.updated_at = now_secs.max(question.updated_at.saturating_add(1));
    let choices_json = serde_json::to_string(&question.choices)?;
    sqlx::query(
        "UPDATE owner_questions SET task_id = ?, prs = ?, title = ?, body = ?, kind = ?, \
           choices_json = ?, rec = ?, why = ?, explainer_json = ?, updated_at = ? WHERE ref = ?",
    )
    .bind(&question.task_id)
    .bind(&question.prs)
    .bind(&question.title)
    .bind(&question.body)
    .bind(question.kind.as_str())
    .bind(&choices_json)
    .bind(&question.rec)
    .bind(&question.why)
    .bind(&question.explainer_json)
    .bind(question.updated_at)
    .bind(&question.item_ref)
    .execute(&mut *conn)
    .await?;
    Ok(question.to_json())
}

async fn read_question(
    conn: &mut SqliteConnection,
    item_ref: &str,
) -> Result<Option<Question>, AppError> {
    let row = sqlx::query(
        "SELECT ref, task_id, prs, title, status, body, kind, choices_json, rec, why, \
         explainer_json, created_at, updated_at FROM owner_questions WHERE ref = ?",
    )
    .bind(item_ref)
    .fetch_optional(conn)
    .await?;
    row.as_ref().map(question_from_row).transpose()
}

async fn read_question_readonly(
    conn: &mut SqliteConnection,
    item_ref: &str,
) -> Result<Option<Question>, AppError> {
    let has_explainer = db::version(conn).await? >= MIN_EXPLAINER_SCHEMA_VERSION;
    let query = if has_explainer {
        sqlx::query(
            "SELECT ref, task_id, prs, title, status, body, kind, choices_json, rec, why, \
             explainer_json, created_at, updated_at FROM owner_questions WHERE ref = ?",
        )
    } else {
        sqlx::query(
            "SELECT ref, task_id, prs, title, status, body, kind, choices_json, rec, why, \
             '' AS explainer_json, created_at, updated_at FROM owner_questions WHERE ref = ?",
        )
    };
    let row = query.bind(item_ref).fetch_optional(conn).await?;
    row.as_ref().map(question_from_row).transpose()
}

fn question_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<Question, AppError> {
    let kind: String = row.get("kind");
    let choices_json: String = row.get("choices_json");
    Ok(Question {
        item_ref: row.get("ref"),
        task_id: row.get("task_id"),
        prs: row.get("prs"),
        title: row.get("title"),
        status: row.get("status"),
        body: row.get("body"),
        kind: QuestionKind::parse(&kind)?,
        choices: serde_json::from_str(&choices_json)?,
        rec: row.get("rec"),
        why: row.get("why"),
        explainer_json: row.get("explainer_json"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    })
}

/// List owner questions with their decision content in one query.
pub(super) async fn list_owner_questions_rich(
    conn: &mut SqliteConnection,
    filter: OqListFilter,
) -> Result<Value, AppError> {
    let has_explainer = db::version(conn).await? >= MIN_EXPLAINER_SCHEMA_VERSION;
    let query = match (filter, has_explainer) {
        (OqListFilter::OpenOnly, true) => sqlx::query(
            "SELECT ref, task_id, prs, title, status, body, kind, choices_json, rec, why, \
         explainer_json, created_at, updated_at FROM owner_questions WHERE status = 'open' ORDER BY ref",
        ),
        (OqListFilter::All, true) => sqlx::query(
            "SELECT ref, task_id, prs, title, status, body, kind, choices_json, rec, why, \
         explainer_json, created_at, updated_at FROM owner_questions ORDER BY updated_at DESC, ref",
        ),
        (OqListFilter::OpenOnly, false) => sqlx::query(
            "SELECT ref, task_id, prs, title, status, body, kind, choices_json, rec, why, \
         '' AS explainer_json, created_at, updated_at FROM owner_questions WHERE status = 'open' ORDER BY ref",
        ),
        (OqListFilter::All, false) => sqlx::query(
            "SELECT ref, task_id, prs, title, status, body, kind, choices_json, rec, why, \
         '' AS explainer_json, created_at, updated_at FROM owner_questions ORDER BY updated_at DESC, ref",
        ),
    };
    let rows = query.fetch_all(conn).await?;
    let items = rows
        .iter()
        .map(|row| question_from_row(row).map(|q| q.to_json()))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({ "count": items.len(), "items": items }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choice_text_forms_normalize() {
        let plain = parse_choice_text("Ship it now").unwrap();
        assert_eq!(
            (plain.key.as_str(), plain.label.as_str()),
            ("ship-it-now", "Ship it now")
        );

        let keyed = parse_choice_text("hotfix:Ship as a hotfix|Goes out tonight").unwrap();
        assert_eq!(keyed.key, "hotfix");
        assert_eq!(keyed.label, "Ship as a hotfix");
        assert_eq!(keyed.detail, "Goes out tonight");

        let tradeoff = parse_choice_text("wait:Wait for the train|Safer|Slower").unwrap();
        assert_eq!(
            (tradeoff.benefit.as_str(), tradeoff.cost.as_str()),
            ("Safer", "Slower")
        );

        // A colon inside a sentence is part of the label, not a key.
        let sentence = parse_choice_text("Option A: keep the cache").unwrap();
        assert_eq!(sentence.label, "Option A: keep the cache");
        assert_eq!(sentence.key, "option-a-keep-the-cache");

        assert!(parse_choice_text("a|b|c|d").is_err());
        assert!(parse_choice_text("key:").is_err());
    }

    #[test]
    fn choices_json_accepts_strings_pairs_and_objects() {
        let parsed = parse_choices_json(
            r#"["yes:Yes", ["no", "No"], {"label": "Later", "pros": ["calm", "cheap"], "cons": "slow"}]"#,
        )
        .unwrap();
        let keys: Vec<&str> = parsed.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, ["yes", "no", "later"]);
        assert_eq!(parsed[2].benefit, "calm; cheap");
        assert_eq!(parsed[2].cost, "slow");

        let bad = parse_choices_json("[{\"label\": ").unwrap_err();
        assert!(
            bad.message().contains("not valid JSON"),
            "{}",
            bad.message()
        );
        assert!(parse_choices_json("{\"label\": \"x\"}").is_err());
        assert!(parse_choices_json("[{\"label\": \"x\", \"benefit\": \"only one\"}]").is_err());
        assert!(parse_choices_json("[42]").is_err());
    }

    #[test]
    fn duplicate_keys_and_unknown_rec_are_rejected() {
        let dup = parse_fields(
            &[
                "--choice".into(),
                "Yes".into(),
                "--choice".into(),
                "yes:Again".into(),
            ],
            "add",
        )
        .unwrap_err();
        assert!(
            dup.message().contains("share the key yes"),
            "{}",
            dup.message()
        );

        let mut question = Question {
            item_ref: "T1.1".into(),
            task_id: String::new(),
            prs: String::new(),
            title: "Ship?".into(),
            status: "open".into(),
            body: String::new(),
            kind: QuestionKind::Decide,
            choices: vec![parse_choice_text("go:Ship it").unwrap()],
            rec: "Ship it".into(),
            why: "It is ready".into(),
            explainer_json: String::new(),
            created_at: 1,
            updated_at: 1,
        };
        question.validate().unwrap();
        assert_eq!(question.rec, "go", "a label resolves to its key");
        question.rec = "nope".into();
        assert!(question.validate().is_err());
    }

    fn t1218m_7_explainer() -> Value {
        json!({
            "schema": "coord.question_explainer.v1",
            "summary": "25 merged PRs wait on main; #3025 Language fix is isolated and reversible.",
            "blocks": [
                {
                    "type": "SummaryCallout",
                    "tone": "warn",
                    "title": "Staging hold active on 0.26.4",
                    "text": "25 merged PRs include 2 schema migrations not yet smoke-tested.",
                    "badge": "Hold"
                },
                {
                    "type": "OptionMatrix",
                    "title": "Release path trade-off",
                    "criteria": [
                        { "id": "speed", "label": "Time to fix" },
                        { "id": "risk", "label": "Blast radius" }
                    ],
                    "options": [
                        {
                            "choiceKey": "hotfix",
                            "label": "Hotfix #3025 only",
                            "recommended": true,
                            "scores": {
                                "speed": { "text": "Tonight", "tone": "good" },
                                "risk": { "text": "1 PR, reversible", "tone": "good" }
                            },
                            "pros": ["Unblocks Language bug tonight"],
                            "cons": ["Needs a second cut for 0.26.4"]
                        },
                        {
                            "choiceKey": "cut-all",
                            "label": "Cut full 0.26.4",
                            "scores": {
                                "speed": { "text": "Tomorrow", "tone": "warn" },
                                "risk": { "text": "25 PRs + 2 migrations", "tone": "risk" }
                            }
                        }
                    ]
                },
                {
                    "type": "BeforeAfter",
                    "title": "Booking language selector",
                    "mode": "split",
                    "before": {
                        "kind": "wireframe",
                        "label": "Current",
                        "heading": "Transfer Booking",
                        "rows": [
                            { "label": "Language", "value": "Blank on reload", "tone": "risk" }
                        ]
                    },
                    "after": {
                        "kind": "wireframe",
                        "label": "With #3025",
                        "heading": "Transfer Booking",
                        "rows": [
                            { "label": "Language", "value": "Persisted locale", "tone": "good" }
                        ]
                    },
                    "highlights": ["Fixes lost locale selection on mobile reload"]
                }
            ]
        })
    }

    fn flow_and_evidence_explainer() -> Value {
        json!({
            "schema": "coord.question_explainer.v1",
            "blocks": [
                {
                    "type": "FlowDiagram",
                    "title": "Migration promotion graph",
                    "direction": "LR",
                    "defaultSelectedId": "m1",
                    "nodes": [
                        {
                            "id": "m1",
                            "label": "PR #3021",
                            "status": "done",
                            "detail": {
                                "summary": "Adds nullable column",
                                "refs": ["#3021"],
                                "facts": [
                                    { "key": "Lock", "value": "Metadata only" }
                                ]
                            }
                        },
                        {
                            "id": "m2",
                            "label": "PR #3025",
                            "status": "current"
                        }
                    ],
                    "edges": [
                        { "from": "m1", "to": "m2", "label": "requires", "kind": "normal" }
                    ]
                },
                {
                    "type": "EvidenceDrawer",
                    "title": "Migration SQL preview",
                    "items": [
                        {
                            "kind": "kv",
                            "title": "Impact",
                            "pairs": [
                                { "key": "Tables", "value": "bookings", "mono": true }
                            ]
                        },
                        {
                            "kind": "code",
                            "language": "sql",
                            "content": "ALTER TABLE bookings ADD COLUMN locale TEXT;"
                        }
                    ]
                }
            ]
        })
    }

    #[test]
    fn validate_explainer_accepts_realistic_payloads_and_compacts_json() {
        let choices = vec![
            parse_choice_text("hotfix:Hotfix #3025").unwrap(),
            parse_choice_text("cut-all:Cut full 0.26.4").unwrap(),
        ];
        let pretty = serde_json::to_string_pretty(&t1218m_7_explainer()).unwrap();
        let compact = validate_explainer(&pretty, &choices).unwrap();
        assert!(!compact.contains('\n'), "stored JSON must be compacted");
        let parsed: Value = serde_json::from_str(&compact).unwrap();
        assert_eq!(parsed["schema"], EXPLAINER_SCHEMA);
        assert_eq!(parsed["blocks"].as_array().unwrap().len(), 3);

        let flow_raw = serde_json::to_string_pretty(&flow_and_evidence_explainer()).unwrap();
        let flow_compact = validate_explainer(&flow_raw, &[]).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&flow_compact).unwrap()["blocks"][0]["type"],
            "FlowDiagram"
        );
    }

    #[test]
    fn validate_explainer_rejects_oversize_bad_schema_unknown_block_and_bounds() {
        let big_text = "x".repeat(MAX_EXPLAINER_BYTES);
        let oversize = json!({
            "schema": EXPLAINER_SCHEMA,
            "blocks": [{ "type": "SummaryCallout", "tone": "info", "title": "t", "text": big_text }]
        })
        .to_string();
        assert!(
            validate_explainer(&oversize, &[])
                .unwrap_err()
                .message()
                .contains("24576")
        );

        let bad_schema = json!({
            "schema": "coord.question_explainer.v2",
            "blocks": [{ "type": "SummaryCallout", "tone": "info", "title": "t", "text": "x" }]
        })
        .to_string();
        assert!(
            validate_explainer(&bad_schema, &[])
                .unwrap_err()
                .message()
                .contains("schema must be")
        );

        let bad_block = json!({
            "schema": EXPLAINER_SCHEMA,
            "blocks": [{ "type": "RawHtml", "html": "<script>alert(1)</script>" }]
        })
        .to_string();
        assert!(
            validate_explainer(&bad_block, &[])
                .unwrap_err()
                .message()
                .contains("unknown type: RawHtml")
        );

        let empty_blocks = json!({ "schema": EXPLAINER_SCHEMA, "blocks": [] }).to_string();
        assert!(validate_explainer(&empty_blocks, &[]).is_err());

        let too_deep = json!({
            "schema": EXPLAINER_SCHEMA,
            "blocks": [{ "type": "SummaryCallout", "extra": [[[[[[["too deep"]]]]]]] }]
        })
        .to_string();
        assert!(
            validate_explainer(&too_deep, &[])
                .unwrap_err()
                .message()
                .contains("nesting depth")
        );

        let many_items: Vec<Value> = (0..10).map(|i| json!({"id": i})).collect();
        let too_many_nodes = json!({
            "schema": EXPLAINER_SCHEMA,
            "blocks": [
                { "type": "RiskList", "items": many_items },
                { "type": "RiskList", "items": many_items },
                { "type": "RiskList", "items": many_items },
                { "type": "RiskList", "items": many_items }
            ]
        })
        .to_string();
        assert!(
            validate_explainer(&too_many_nodes, &[])
                .unwrap_err()
                .message()
                .contains("logical node count")
        );
    }

    #[test]
    fn validate_explainer_enforces_file_ids_and_choice_keys() {
        for bad_id in [
            "",
            "http://evil.example/a.png",
            "https://evil.example/a.png",
            "data:image/png;base64,AAAA",
            "data:abc123",
            "javascript:alert",
            "../secret.png",
            "dir/file.png",
            "has space.png",
            &"a".repeat(65),
        ] {
            let payload = json!({
                "schema": EXPLAINER_SCHEMA,
                "blocks": [{ "type": "FileRef", "fileId": bad_id, "label": "Mockup" }]
            })
            .to_string();
            assert!(
                validate_explainer(&payload, &[]).is_err(),
                "expected fileId rejection for {bad_id:?}"
            );
        }

        let valid_file = json!({
            "schema": EXPLAINER_SCHEMA,
            "blocks": [{ "type": "FileRef", "fileId": "handoff:shot_01.png", "label": "Mockup" }]
        })
        .to_string();
        assert!(validate_explainer(&valid_file, &[]).is_ok());

        let choices = vec![parse_choice_text("hotfix:Hotfix").unwrap()];
        let unknown_key = json!({
            "schema": EXPLAINER_SCHEMA,
            "blocks": [{
                "type": "OptionMatrix",
                "criteria": [{ "id": "c1", "label": "Risk" }],
                "options": [
                    { "choiceKey": "hotfix", "label": "Hotfix", "scores": {} },
                    { "choiceKey": "nonexistent", "label": "Other", "scores": {} }
                ]
            }]
        })
        .to_string();
        assert!(
            validate_explainer(&unknown_key, &choices)
                .unwrap_err()
                .message()
                .contains("matches no defined choice")
        );

        let manual_key = json!({
            "schema": EXPLAINER_SCHEMA,
            "blocks": [{
                "type": "OptionMatrix",
                "criteria": [{ "id": "c1", "label": "Risk" }],
                "options": [
                    { "choiceKey": "hotfix", "label": "Hotfix", "scores": {} },
                    { "choiceKey": "manual", "label": "Custom", "scores": {} }
                ]
            }]
        })
        .to_string();
        assert!(validate_explainer(&manual_key, &choices).is_ok());
    }
}
