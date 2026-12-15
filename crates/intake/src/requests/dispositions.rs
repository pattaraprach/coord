use crate::error::AppError;
use sqlx::SqliteConnection;
#[derive(Debug, sqlx::FromRow)]
pub(super) struct Disposition {
    pub(super) change_id: String,
    pub(super) actor: String,
    pub(super) seq: i64,
    pub(super) kind: String,
    pub(super) passage: String,
    pub(super) start_byte: i64,
    pub(super) end_byte: i64,
    pub(super) request_id: Option<i64>,
    pub(super) revision: Option<i64>,
    pub(super) title: Option<String>,
    pub(super) deliverables_json: Option<String>,
    pub(super) criteria_json: Option<String>,
    pub(super) reason: Option<String>,
}

pub(super) async fn load_dispositions(
    connection: &mut SqliteConnection,
    receipt_id: i64,
) -> Result<Vec<Disposition>, AppError> {
    Ok(sqlx::query_as::<_, Disposition>(
        "SELECT change_id, actor, seq, kind, passage, start_byte, end_byte, request_id,
                revision, title, deliverables_json, criteria_json, reason
         FROM dispositions WHERE receipt_id=?1 ORDER BY id",
    )
    .bind(receipt_id)
    .fetch_all(connection)
    .await?)
}

fn to_usize(value: i64, field: &str) -> Result<usize, AppError> {
    usize::try_from(value)
        .map_err(|_| AppError::Invalid(format!("stored {field} is out of range: {value}")))
}

pub(super) fn resolved_intervals(
    dispositions: &[Disposition],
) -> Result<Vec<(usize, usize)>, AppError> {
    dispositions
        .iter()
        .filter(|d| d.kind != "pending")
        .map(|d| {
            Ok((
                to_usize(d.start_byte, "start_byte")?,
                to_usize(d.end_byte, "end_byte")?,
            ))
        })
        .collect()
}
