//! Read-only `SQLite` snapshot of task, pull request, and owner-question rows
//! used to build artifact cross-reference links.

use std::path::Path;

use sqlx::SqliteConnection;

use crate::{db, error::AppError};

/// Minimum `PRAGMA user_version` containing `tracker_tasks` and `tracker_prs`.
const MIN_TRACKER_SCHEMA_VERSION: i64 = 10;
/// Minimum `PRAGMA user_version` containing `owner_questions`.
const MIN_QUESTIONS_SCHEMA_VERSION: i64 = 12;

/// One task row read from `tracker_tasks`.
#[derive(Debug, Clone, Default, PartialEq, Eq, sqlx::FromRow)]
#[non_exhaustive]
pub struct ReferenceTaskRow {
    /// Project key owning the task row.
    pub project: String,
    /// Work item identifier (for example `W1577`).
    pub id: String,
    /// Task title as synced from the tracker.
    pub title: String,
    /// Next-step note on the task.
    pub next: String,
}

/// One pull request row read from `tracker_prs`.
#[derive(Debug, Clone, Default, PartialEq, Eq, sqlx::FromRow)]
#[non_exhaustive]
pub struct ReferencePrRow {
    /// Project key owning the pull request row.
    pub project: String,
    /// Pull request number.
    pub n: i64,
    /// Linked work item identifier, or empty when unlinked.
    pub task: String,
    /// Pull request title as synced from GitHub.
    pub title: String,
}

/// One owner question row read from `owner_questions`.
#[derive(Debug, Clone, Default, PartialEq, Eq, sqlx::FromRow)]
#[non_exhaustive]
pub struct ReferenceQuestionRow {
    /// Owner question reference (for example `T1218M.9`).
    #[sqlx(rename = "ref")]
    pub item_ref: String,
    /// Linked work item identifier, or empty when unlinked.
    pub task_id: String,
    /// Space- or comma-separated pull request numbers associated with the question.
    pub prs: String,
    /// Question title.
    pub title: String,
}

/// Read-only snapshot of tracker and owner-question rows for cross-reference indexing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ReferenceRows {
    /// Rows from `tracker_tasks`.
    pub tasks: Vec<ReferenceTaskRow>,
    /// Rows from `tracker_prs`.
    pub prs: Vec<ReferencePrRow>,
    /// Rows from `owner_questions`.
    pub questions: Vec<ReferenceQuestionRow>,
}

/// Load task, pull request, and owner-question rows from `coord.sqlite` in read-only mode.
///
/// Returns empty rows when the database file does not exist yet or cannot be read.
pub async fn load_artifact_reference_rows(path: &str) -> ReferenceRows {
    read_reference_rows(path).await.unwrap_or_default()
}

async fn read_reference_rows(path: &str) -> Result<ReferenceRows, AppError> {
    if !Path::new(path).try_exists()? {
        return Ok(ReferenceRows::default());
    }
    let mut conn = db::open_reader(path).await?;
    let version = db::version(&mut conn).await?;
    let mut rows = ReferenceRows::default();
    if version >= MIN_TRACKER_SCHEMA_VERSION {
        rows.tasks = query_tasks(&mut conn).await?;
        rows.prs = query_prs(&mut conn).await?;
    }
    if version >= MIN_QUESTIONS_SCHEMA_VERSION {
        rows.questions = query_questions(&mut conn).await?;
    }
    Ok(rows)
}

async fn query_tasks(conn: &mut SqliteConnection) -> Result<Vec<ReferenceTaskRow>, AppError> {
    let rows = sqlx::query_as(
        "SELECT project, id, title, next \
         FROM tracker_tasks \
         ORDER BY project, id",
    )
    .fetch_all(conn)
    .await?;
    Ok(rows)
}

async fn query_prs(conn: &mut SqliteConnection) -> Result<Vec<ReferencePrRow>, AppError> {
    let rows = sqlx::query_as(
        "SELECT project, n, task, title \
         FROM tracker_prs \
         ORDER BY project, n",
    )
    .fetch_all(conn)
    .await?;
    Ok(rows)
}

async fn query_questions(
    conn: &mut SqliteConnection,
) -> Result<Vec<ReferenceQuestionRow>, AppError> {
    let rows = sqlx::query_as(
        "SELECT ref, task_id, prs, title \
         FROM owner_questions \
         ORDER BY ref",
    )
    .fetch_all(conn)
    .await?;
    Ok(rows)
}
