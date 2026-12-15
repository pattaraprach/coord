use super::items::Item;
use crate::{
    decisions::{self, Approval},
    error::AppError,
    evidence::{self, State},
};
use serde::Serialize;
use serde_json::Value;
use sqlx::SqliteConnection;

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    ScopeChanged,
    NeedsClarification,
    Cancelled,
    Satisfied,
    Revoked,
    NeedsLinks,
    NeedsDecision,
    Waiting,
    NeedsApproval,
    Eligible,
}

impl Status {
    fn next(&self) -> (&'static str, &'static str) {
        match self {
            Self::Cancelled => ("none", "request cancelled"),
            Self::Satisfied => ("none", "requirement already covered"),
            Self::NeedsClarification => ("owner", "clarify unresolved input"),
            Self::ScopeChanged => ("owner", "review the amended scope"),
            Self::Revoked => ("owner", "review revoked approval"),
            Self::NeedsLinks => ("owner", "confirm prerequisite PRs"),
            Self::NeedsDecision => ("owner", "resolve the closed, unmerged PR"),
            Self::Waiting => ("source", "refresh missing or open PRs"),
            Self::NeedsApproval => ("owner", "approve the exact subject and revision"),
            Self::Eligible => ("execution", "check capacity and obtain a grant"),
        }
    }
}

#[derive(Debug, Serialize)]
struct Prerequisite {
    pr: i64,
    state: Option<State>,
}

struct Assessment {
    status: Status,
    approval: Approval,
    links: Vec<Prerequisite>,
}

fn assess(approval: Approval, links: &[Prerequisite]) -> Status {
    if approval == Approval::Revoked {
        Status::Revoked
    } else if links.is_empty() {
        Status::NeedsLinks
    } else if links.iter().any(|link| link.state == Some(State::Closed)) {
        Status::NeedsDecision
    } else if links.iter().any(|link| link.state != Some(State::Merged)) {
        Status::Waiting
    } else if approval == Approval::Pending {
        Status::NeedsApproval
    } else {
        Status::Eligible
    }
}

async fn evaluate(db: &mut SqliteConnection, item: &Item) -> Result<Assessment, AppError> {
    use crate::requests::{Scope, scope};
    let scope = scope(db, item.request, item.revision, &item.deliverable).await?;
    let approval = decisions::approval(db, &item.id, item.revision, &item.subject).await?;
    let prs: Vec<i64> = sqlx::query_scalar("SELECT pr FROM prerequisites WHERE item=? ORDER BY pr")
        .bind(&item.id)
        .fetch_all(&mut *db)
        .await?;
    let mut links = Vec::with_capacity(prs.len());
    for pr in prs {
        let state = evidence::latest(db, &item.repo, pr)
            .await?
            .map(|(_, state)| state);
        links.push(Prerequisite { pr, state });
    }
    Ok(Assessment {
        status: match scope {
            Scope::Open => assess(approval, &links),
            Scope::Pending => Status::NeedsClarification,
            Scope::Changed => Status::ScopeChanged,
            Scope::Cancelled => Status::Cancelled,
            Scope::Satisfied => Status::Satisfied,
        },
        approval,
        links,
    })
}

pub(super) async fn release(db: &mut SqliteConnection, item: &Item) -> Result<bool, AppError> {
    if evaluate(db, item).await?.status != Status::Eligible {
        return Ok(false);
    }
    let result = sqlx::query("UPDATE work_items SET released=1 WHERE id=? AND released=0")
        .bind(&item.id)
        .execute(db)
        .await?;
    Ok(result.rows_affected() == 1)
}

#[derive(Serialize)]
struct WorkView<'a> {
    #[serde(flatten)]
    item: &'a Item,
    status: Status,
    next_actor: &'static str,
    next_action: &'static str,
    due: Option<bool>,
    approval: Approval,
    candidates: std::collections::BTreeSet<i64>,
    links: Vec<Prerequisite>,
}

pub(crate) async fn list(
    db: &mut SqliteConnection,
    as_of: Option<i64>,
) -> Result<Vec<Value>, AppError> {
    if crate::db::version(db).await? < 2 {
        return Ok(vec![]);
    }
    let items: Vec<Item> = sqlx::query_as("SELECT * FROM work_items ORDER BY check_at,id")
        .fetch_all(&mut *db)
        .await?;
    let mut results = Vec::with_capacity(items.len());
    for item in items {
        let Assessment {
            status,
            approval,
            links,
        } = evaluate(db, &item).await?;
        let (actor, action) = status.next();
        let due = as_of.map(|now| {
            !matches!(
                status,
                Status::Eligible | Status::Cancelled | Status::Satisfied
            ) && now >= item.check_at
        });
        results.push(serde_json::to_value(WorkView {
            item: &item,
            status,
            next_actor: actor,
            next_action: action,
            due,
            approval,
            candidates: item.candidates(),
            links,
        })?);
    }
    Ok(results)
}
