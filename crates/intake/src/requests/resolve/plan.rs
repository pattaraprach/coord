use super::Part;
use crate::error::AppError;
use coord_domain::ByteRange;
use serde_json::{Value, json};
use sqlx::{Row, SqliteConnection};
use std::collections::{BTreeMap, BTreeSet};
pub(super) struct PlannedAction {
    pub(super) seq: i64,
    pub(super) range: ByteRange,
    pub(super) kind: PlannedKind,
}

pub(super) enum PlannedKind {
    New {
        passage: String,
        title: Option<String>,
        deliverables: Vec<String>,
        criteria: BTreeMap<String, Vec<String>>,
    },
    Amend {
        passage: String,
        request: i64,
        base_revision: i64,
        new_revision: i64,
        title: String,
        deliverables: Vec<String>,
        criteria: BTreeMap<String, Vec<String>>,
    },
    Pending {
        passage: String,
    },
    NoWork {
        passage: String,
        reason: String,
    },
}

pub(super) struct PlanConflict {
    pub(super) reason: &'static str,
    pub(super) detail: Value,
}

fn validate_deliverables(
    deliverables: &[String],
    criteria: &BTreeMap<String, Vec<String>>,
) -> Result<(), AppError> {
    if deliverables.is_empty() {
        return Err(AppError::Invalid(
            "deliverables must contain at least one item".into(),
        ));
    }
    let mut seen = BTreeSet::new();
    for name in deliverables {
        if name.trim().is_empty() {
            return Err(AppError::Invalid(
                "deliverable name must not be empty".into(),
            ));
        }
        if !seen.insert(name.as_str()) {
            return Err(AppError::Invalid(format!(
                "duplicate deliverable name: {name}"
            )));
        }
    }
    for name in criteria.keys() {
        if !seen.contains(name.as_str()) {
            return Err(AppError::Invalid(format!(
                "criteria refer to unknown deliverable: {name}"
            )));
        }
    }
    Ok(())
}

pub(super) async fn build_plan(
    connection: &mut SqliteConnection,
    parts: &[Part],
    ranges: &[ByteRange],
) -> Result<Result<Vec<PlannedAction>, PlanConflict>, AppError> {
    let mut planned = Vec::with_capacity(parts.len());
    for (index, (part, range)) in parts.iter().zip(ranges.iter()).enumerate() {
        let seq = i64::try_from(index + 1)
            .map_err(|_| AppError::Invalid("too many resolution parts".into()))?;
        let kind = match part {
            Part::New {
                passage,
                title,
                deliverables,
                criteria,
            } => {
                validate_deliverables(deliverables, criteria)?;
                if let Some(value) = title
                    && value.trim().is_empty()
                {
                    return Err(AppError::Invalid("title must not be empty".into()));
                }
                PlannedKind::New {
                    passage: passage.clone(),
                    title: title.as_ref().map(|value| value.trim().to_owned()),
                    deliverables: deliverables.clone(),
                    criteria: criteria.clone(),
                }
            }
            Part::Amend {
                passage,
                request,
                base_revision,
                deliverables,
                title,
                criteria,
            } => match plan_amend(
                connection,
                passage,
                *request,
                *base_revision,
                deliverables,
                title.as_deref(),
                criteria,
            )
            .await?
            {
                Ok(kind) => kind,
                Err(conflict) => return Ok(Err(conflict)),
            },
            Part::Pending { passage } => PlannedKind::Pending {
                passage: passage.clone(),
            },
            Part::NoWork { passage, reason } => {
                if reason.trim().is_empty() {
                    return Err(AppError::Invalid(
                        "no_work requires a non-empty reason".into(),
                    ));
                }
                PlannedKind::NoWork {
                    passage: passage.clone(),
                    reason: reason.clone(),
                }
            }
        };
        planned.push(PlannedAction {
            seq,
            range: *range,
            kind,
        });
    }
    Ok(Ok(planned))
}

async fn plan_amend(
    connection: &mut SqliteConnection,
    passage: &str,
    request: i64,
    base_revision: i64,
    deliverables: &[String],
    title: Option<&str>,
    criteria: &BTreeMap<String, Vec<String>>,
) -> Result<Result<PlannedKind, PlanConflict>, AppError> {
    validate_deliverables(deliverables, criteria)?;
    if request < 1 || base_revision < 1 {
        return Err(AppError::Invalid(
            "amend requires positive request and base_revision".into(),
        ));
    }
    if let Some(value) = title
        && value.trim().is_empty()
    {
        return Err(AppError::Invalid("title must not be empty".into()));
    }
    let row = sqlx::query("SELECT title, current_revision FROM requests WHERE id = ?1")
        .bind(request)
        .fetch_optional(&mut *connection)
        .await?;
    let Some(row) = row else {
        return Ok(Err(PlanConflict {
            reason: "request_not_found",
            detail: json!({"request": request, "base_revision": base_revision}),
        }));
    };
    let current_title: String = row.get("title");
    let current_revision: i64 = row.get("current_revision");
    if current_revision != base_revision {
        return Ok(Err(PlanConflict {
            reason: "base_revision_conflict",
            detail: json!({
                "request": request,
                "base_revision": base_revision,
                "current_revision": current_revision,
            }),
        }));
    }
    if super::super::review::cancellation(connection, request)
        .await?
        .is_some()
    {
        return Ok(Err(PlanConflict {
            reason: "request_cancelled",
            detail: json!({"request":request}),
        }));
    }
    let previous_rows = sqlx::query(
        "SELECT name, criteria_json FROM deliverables \
         WHERE request_id = ?1 AND revision = ?2 ORDER BY position",
    )
    .bind(request)
    .bind(base_revision)
    .fetch_all(&mut *connection)
    .await?;
    let new_names: BTreeSet<&str> = deliverables.iter().map(String::as_str).collect();
    let mut previous_criteria = BTreeMap::new();
    let mut missing = Vec::new();
    for previous in &previous_rows {
        let name: String = previous.get("name");
        if !new_names.contains(name.as_str()) {
            missing.push(name.clone());
        }
        let criteria_json: String = previous.get("criteria_json");
        let list: Vec<String> = serde_json::from_str(&criteria_json)?;
        previous_criteria.insert(name, list);
    }
    if !missing.is_empty() {
        return Ok(Err(PlanConflict {
            reason: "deliverable_removed",
            detail: json!({
                "request": request,
                "base_revision": base_revision,
                "missing": missing,
                "submitted": deliverables,
            }),
        }));
    }
    for (name, list) in criteria {
        let retained = previous_criteria.entry(name.clone()).or_default();
        for criterion in list {
            if !retained.contains(criterion) {
                retained.push(criterion.clone());
            }
        }
    }
    let final_title = title.map_or(current_title, |value| value.trim().to_owned());
    let new_revision = base_revision
        .checked_add(1)
        .ok_or_else(|| AppError::Invalid("revision overflow".into()))?;
    Ok(Ok(PlannedKind::Amend {
        passage: passage.to_owned(),
        request,
        base_revision,
        new_revision,
        title: final_title,
        deliverables: deliverables.to_vec(),
        criteria: previous_criteria,
    }))
}
