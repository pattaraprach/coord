//! Owner questions (`oq`) with the decision the owner board renders: context (`body`), kind,
//! choices, and the asker's recommendation (`rec`, `why`).
//!
//! This is a superset of the legacy `oq add | answer | close | ls` commands, plus
//! `oq update REF` so the coordinator can prepare choices on a question that is already open.

use coord_domain::validate_owner_approval_paths;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Row, SqliteConnection};

use crate::{
    Reply, db,
    error::{AppError, CommandReply},
};

use super::owner_work_store::{self, OqListFilter};

/// The owner board renders a trade-off line in at most this many characters.
const MAX_TRADEOFF_CHARS: usize = 195;
/// Generated choice keys stay short enough to read in an answer receipt.
const MAX_KEY_CHARS: usize = 32;

const ADD_USAGE: &str = "oq add REF TITLE [--task W####] [--prs N,...] [--body TEXT] [--kind q|later] \
     [--choice \"[key:]Label[|detail]\"]... [--choices-json JSON] [--rec KEY --why TEXT] [--owned-path PATH...]";
const UPDATE_USAGE: &str = "oq update REF [--title T] [--task W####] [--prs N,...] [--body TEXT] \
     [--kind q|later] [--choice \"[key:]Label[|detail]\"]... [--choices-json JSON] [--clear-choices] \
     [--rec KEY --why TEXT] [--owned-path PATH...]";

/// Run `oq add | update | answer | close | ls` against `coord.sqlite`, storing and returning
/// `body`, `kind`, `choices`, `rec` and `why` with every question.
pub async fn oq_cli_rich(db_path: &str, args: &[String], now_secs: i64) -> Reply {
    run(db_path, args, now_secs).await.into()
}

async fn run(db_path: &str, args: &[String], now_secs: i64) -> Result<CommandReply, AppError> {
    let Some(cmd) = args.first().map(String::as_str) else {
        return CommandReply::ok(&json!({
            "commands": [ADD_USAGE, UPDATE_USAGE, "oq answer REF", "oq close REF", "oq ls [--all]"]
        }));
    };
    let rest = &args[1..];
    match cmd {
        "add" => add(db_path, rest, now_secs).await,
        "update" => update(db_path, rest, now_secs).await,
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
    }

    /// Check the row and resolve `rec` from a choice label to its key.
    fn validate(&mut self) -> Result<(), AppError> {
        if self.item_ref.is_empty() || self.title.is_empty() {
            return Err(AppError::Invalid(
                "oq ref and title must not be empty".into(),
            ));
        }
        if self.rec.is_empty() {
            return Ok(());
        }
        if self.why.is_empty() {
            return Err(AppError::Invalid(
                "--rec needs --why: state in one sentence why you recommend it".into(),
            ));
        }
        if self.choices.is_empty() {
            return Ok(());
        }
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
        Ok(())
    }

    fn to_json(&self) -> Value {
        json!({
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
        })
    }
}

fn set_trimmed(slot: &mut String, value: Option<String>) {
    if let Some(value) = value {
        value.trim().clone_into(slot);
    }
}

async fn add(db_path: &str, rest: &[String], now_secs: i64) -> Result<CommandReply, AppError> {
    let [item_ref, title, options @ ..] = rest else {
        return Err(AppError::Invalid(format!("Use {ADD_USAGE}")));
    };
    let fields = parse_fields(options, "add")?;
    check_owned_paths(&fields)?;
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
        created_at: now_secs,
        updated_at: now_secs,
    };
    question.apply(fields);
    question.validate()?;
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res = add_owner_question_rich(&mut conn, &question).await;
    finish(&mut conn, res).await
}

async fn update(db_path: &str, rest: &[String], now_secs: i64) -> Result<CommandReply, AppError> {
    let [item_ref, options @ ..] = rest else {
        return Err(AppError::Invalid(format!("Use {UPDATE_USAGE}")));
    };
    let fields = parse_fields(options, "update")?;
    if fields.is_empty() {
        return Err(AppError::Invalid(format!(
            "oq update needs at least one change. Use {UPDATE_USAGE}"
        )));
    }
    check_owned_paths(&fields)?;
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res = update_owner_question_rich(&mut conn, item_ref.trim(), fields, now_secs).await;
    finish(&mut conn, res).await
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
    validate_owner_approval_paths(first_pr, &fields.owned_paths).map_err(AppError::Invalid)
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

/// Insert or replace one owner question with its full decision content, reopening it.
async fn add_owner_question_rich(
    conn: &mut SqliteConnection,
    question: &Question,
) -> Result<Value, AppError> {
    let choices_json = serde_json::to_string(&question.choices)?;
    sqlx::query(
        "INSERT INTO owner_questions \
           (ref, task_id, prs, title, status, body, kind, choices_json, rec, why, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(ref) DO UPDATE SET \
           task_id = excluded.task_id, prs = excluded.prs, title = excluded.title, \
           status = excluded.status, body = excluded.body, kind = excluded.kind, \
           choices_json = excluded.choices_json, rec = excluded.rec, why = excluded.why, \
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
    now_secs: i64,
) -> Result<Value, AppError> {
    let Some(mut question) = read_question(conn, item_ref).await? else {
        return Err(AppError::NotFound(format!("oq item not found: {item_ref}")));
    };
    question.apply(fields);
    question.validate()?;
    // The owner board keys drafts on `v{updated_at}`, so every edit must change it.
    question.updated_at = now_secs.max(question.updated_at.saturating_add(1));
    let choices_json = serde_json::to_string(&question.choices)?;
    sqlx::query(
        "UPDATE owner_questions SET task_id = ?, prs = ?, title = ?, body = ?, kind = ?, \
           choices_json = ?, rec = ?, why = ?, updated_at = ? WHERE ref = ?",
    )
    .bind(&question.task_id)
    .bind(&question.prs)
    .bind(&question.title)
    .bind(&question.body)
    .bind(question.kind.as_str())
    .bind(&choices_json)
    .bind(&question.rec)
    .bind(&question.why)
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
         created_at, updated_at FROM owner_questions WHERE ref = ?",
    )
    .bind(item_ref)
    .fetch_optional(conn)
    .await?;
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
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    })
}

/// List owner questions with their decision content in one query.
pub(super) async fn list_owner_questions_rich(
    conn: &mut SqliteConnection,
    filter: OqListFilter,
) -> Result<Value, AppError> {
    let query = match filter {
        OqListFilter::OpenOnly => sqlx::query(
            "SELECT ref, task_id, prs, title, status, body, kind, choices_json, rec, why, \
         created_at, updated_at FROM owner_questions WHERE status = 'open' ORDER BY ref",
        ),
        OqListFilter::All => sqlx::query(
            "SELECT ref, task_id, prs, title, status, body, kind, choices_json, rec, why, \
         created_at, updated_at FROM owner_questions ORDER BY updated_at DESC, ref",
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
            created_at: 1,
            updated_at: 1,
        };
        question.validate().unwrap();
        assert_eq!(question.rec, "go", "a label resolves to its key");
        question.rec = "nope".into();
        assert!(question.validate().is_err());
    }
}
