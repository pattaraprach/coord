use crate::{error::AppError, requests};
use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;
use std::collections::BTreeSet;

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq, sqlx::FromRow)]
#[serde(deny_unknown_fields)]
pub(super) struct Item {
    pub(super) id: String,
    pub(super) request: i64,
    pub(super) revision: i64,
    pub(super) deliverable: String,
    pub(super) subject: String,
    pub(super) repo: String,
    pub(super) note: String,
    pub(super) check_at: i64,
}

impl Item {
    pub(super) async fn current(&self, db: &mut SqliteConnection) -> Result<bool, AppError> {
        Ok(
            requests::scope(db, self.request, self.revision, &self.deliverable).await?
                == requests::Scope::Open,
        )
    }

    pub(super) fn candidates(&self) -> BTreeSet<i64> {
        self.note
            .split(|c: char| c.is_whitespace() || ",;:()[]{}.!?".contains(c))
            .filter_map(|word| word.strip_prefix('#'))
            .filter(|digits| digits.bytes().all(|b| b.is_ascii_digit()))
            .filter_map(|digits| digits.parse::<i64>().ok())
            .filter(|n| *n > 0)
            .collect()
    }
}

pub(crate) fn validate_repo(repo: &str) -> Result<(), AppError> {
    let valid = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"-_.".contains(&c))
    };
    if repo
        .split_once('/')
        .is_some_and(|(org, project)| valid(org) && valid(project))
    {
        Ok(())
    } else {
        Err(AppError::Invalid(
            "expected lowercase owner/repository".into(),
        ))
    }
}

pub(super) async fn get(db: &mut SqliteConnection, id: &str) -> Result<Item, AppError> {
    sqlx::query_as("SELECT * FROM work_items WHERE id=?")
        .bind(id)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("no work item {id}")))
}

pub(super) async fn import(db: &mut SqliteConnection, item: &Item) -> Result<(), AppError> {
    validate_repo(&item.repo)?;
    if [&item.id, &item.subject, &item.note]
        .iter()
        .any(|s| s.trim().is_empty())
        || item.check_at <= 0
    {
        return Err(AppError::Invalid(
            "work needs identity, subject, note and check time".into(),
        ));
    }
    if let Some(prior) = sqlx::query_as::<_, Item>("SELECT * FROM work_items WHERE id=?")
        .bind(&item.id)
        .fetch_optional(&mut *db)
        .await?
    {
        return if prior == *item {
            Ok(())
        } else {
            Err(AppError::Conflict("work identity already used".into()))
        };
    }
    if !item.current(db).await? {
        return Err(AppError::Conflict(
            "target is not a current deliverable".into(),
        ));
    }
    sqlx::query("INSERT INTO work_items(id,request,revision,deliverable,subject,repo,note,check_at) VALUES(?,?,?,?,?,?,?,?)")
        .bind(&item.id).bind(item.request).bind(item.revision).bind(&item.deliverable).bind(&item.subject)
        .bind(&item.repo).bind(&item.note).bind(item.check_at).execute(db).await?;
    Ok(())
}

pub(super) async fn confirm(
    db: &mut SqliteConnection,
    id: &str,
    repo: &str,
    prs: &[i64],
) -> Result<(), AppError> {
    let item = get(db, id).await?;
    let links: BTreeSet<_> = prs.iter().copied().collect();
    if item.repo != repo
        || links.len() != prs.len()
        || links != item.candidates()
        || !item.current(db).await?
    {
        return Err(AppError::Conflict(
            "confirm every candidate for the current repository and scope".into(),
        ));
    }
    if links.is_empty() {
        sqlx::query("INSERT INTO independent_work(item) VALUES(?) ON CONFLICT(item) DO NOTHING")
            .bind(id)
            .execute(&mut *db)
            .await?;
    }
    for pr in links {
        sqlx::query(
            "INSERT INTO prerequisites(item,pr) VALUES(?,?) ON CONFLICT(item,pr) DO NOTHING",
        )
        .bind(id)
        .bind(pr)
        .execute(&mut *db)
        .await?;
    }
    Ok(())
}
