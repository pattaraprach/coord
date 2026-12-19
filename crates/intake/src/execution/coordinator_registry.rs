//! Single-writer `SQLite` registry for multi-coordinator identities (`coordinators`).
//!
//! Sole permitted reader and writer of the `coordinators` table (migration `0028_coordinators.sql`),
//! enforced by `crates/intake/tests/ownership.rs`. Pre-v28 databases degrade gracefully on read.

use std::fmt;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::error::{AppError, CommandReply};
use crate::{Reply, db};

use super::worker_roster::resolve_project;

/// Minimum `PRAGMA user_version` containing the `coordinators` table.
pub const MIN_COORDINATORS_SCHEMA_VERSION: i64 = 28;
/// Maximum character length of a normalized coordinator name.
const MAX_COORDINATOR_NAME_CHARS: usize = 32;
/// Maximum character length of a Paseo host server ID.
const MAX_SERVER_ID_CHARS: usize = 64;

/// Role held by a registered coordinator within a project.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum CoordinatorRole {
    /// Default primary coordinator (receives fallback `main`/`coord`/actionable `all` traffic).
    Primary,
    /// Additional co-located or remote coordinator (receives explicitly addressed traffic).
    #[default]
    Secondary,
}

impl CoordinatorRole {
    /// Wire representation stored in `coordinators.role`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::Secondary => "secondary",
        }
    }
}

impl fmt::Display for CoordinatorRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Error returned when parsing a [`CoordinatorRole`] from an unknown string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseCoordinatorRoleError {
    raw: String,
}

impl fmt::Display for ParseCoordinatorRoleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "invalid coordinator role '{}' (expected 'primary' or 'secondary')",
            self.raw
        )
    }
}

impl std::error::Error for ParseCoordinatorRoleError {}

impl FromStr for CoordinatorRole {
    type Err = ParseCoordinatorRoleError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        if trimmed.eq_ignore_ascii_case("primary") {
            Ok(Self::Primary)
        } else if trimmed.eq_ignore_ascii_case("secondary") {
            Ok(Self::Secondary)
        } else {
            Err(ParseCoordinatorRoleError {
                raw: trimmed.to_owned(),
            })
        }
    }
}

/// Filter controlling whether [`list_coordinators`] includes inactive coordinator rows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum CoordinatorListScope {
    /// Return only rows with `active = 1`.
    #[default]
    ActiveOnly,
    /// Return both active and inactive rows.
    IncludeInactive,
}

/// Input payload for registering or updating a coordinator in `SQLite`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterCoordinatorInput {
    /// Optional repository slug (`owner/repo`). Defaults via [`resolve_project`].
    pub project: Option<String>,
    /// Coordinator name (normalized lowercase, e.g. `main`, `pp`, `alpha`).
    pub name: String,
    /// Coordinator role (`primary` or `secondary`).
    pub role: CoordinatorRole,
    /// Optional linked remote Paseo server ID; empty or `None` means local loopback daemon.
    pub host_server_id: Option<String>,
    /// Paseo agent UUID (or `paseo/<server>/<uuid>` URI whose agent UUID is extracted).
    pub session_id: String,
}

/// Durable coordinator registration returned by CRUD and routing helpers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorRecord {
    /// Project slug (`owner/repo`).
    pub project: String,
    /// Normalized lowercase coordinator name.
    pub name: String,
    /// Coordinator role (`primary` or `secondary`).
    pub role: CoordinatorRole,
    /// Linked remote Paseo server ID, or empty string for local loopback daemon.
    pub host_server_id: String,
    /// Target Paseo agent UUID.
    pub session_id: String,
    /// Whether this coordinator is active for delivery.
    pub active: bool,
    /// Unix seconds when this registration was last updated.
    pub updated_at: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct CoordinatorRow {
    project: String,
    name: String,
    role: String,
    host_server_id: String,
    session_id: String,
    active: i64,
    updated_at: i64,
}

impl TryFrom<CoordinatorRow> for CoordinatorRecord {
    type Error = AppError;

    fn try_from(row: CoordinatorRow) -> Result<Self, Self::Error> {
        let role = CoordinatorRole::from_str(&row.role)
            .map_err(|err| AppError::Invalid(err.to_string()))?;
        Ok(Self {
            project: row.project,
            name: row.name,
            role,
            host_server_id: row.host_server_id,
            session_id: row.session_id,
            active: row.active != 0,
            updated_at: row.updated_at,
        })
    }
}

/// Normalize and validate a coordinator name (`[a-z0-9_-]`, 1..=32 ASCII chars).
///
/// # Errors
///
/// Returns an error description if the name is empty, too long, or contains disallowed characters.
pub fn normalize_coordinator_name(raw: &str) -> Result<String, String> {
    let normalized = raw.trim().to_ascii_lowercase();
    if normalized.is_empty() || normalized.len() > MAX_COORDINATOR_NAME_CHARS {
        return Err(format!(
            "coordinator name must be 1..={MAX_COORDINATOR_NAME_CHARS} ASCII characters"
        ));
    }
    if !normalized
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
    {
        return Err(format!(
            "invalid coordinator name '{raw}' (use lowercase letters, digits, '-' or '_')"
        ));
    }
    Ok(normalized)
}

/// Extract a canonical lowercase Paseo agent UUID from either a bare UUID or `paseo/<server>/<uuid>`.
#[must_use]
pub fn extract_session_uuid(raw: &str) -> Option<String> {
    let candidate = raw.trim().rsplit('/').next()?.trim();
    coord_domain::is_valid_uuid(candidate).then(|| candidate.to_ascii_lowercase())
}

/// Resolve optional attribution fields (`owner_coordinator`, `owner_coordinator_session`) using
/// explicit flags first, then `COORD_COORDINATOR_NAME` / `COORD_PASEO_AGENT`, defaulting
/// `owner_coordinator` to `"main"`.
///
/// # Errors
///
/// Returns an error description if an explicitly provided coordinator name or session UUID is invalid.
pub fn resolve_owner_coordinator_attribution(
    explicit_coordinator: Option<&str>,
    explicit_session: Option<&str>,
) -> Result<(String, Option<String>), String> {
    resolve_owner_coordinator_attribution_with_env(explicit_coordinator, explicit_session, |key| {
        std::env::var(key).ok()
    })
}

pub(crate) fn resolve_owner_coordinator_attribution_with_env<F>(
    explicit_coordinator: Option<&str>,
    explicit_session: Option<&str>,
    get_env: F,
) -> Result<(String, Option<String>), String>
where
    F: Fn(&str) -> Option<String>,
{
    let coordinator = if let Some(raw) = explicit_coordinator
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        normalize_coordinator_name(raw)?
    } else if let Some(env_name) = get_env("COORD_COORDINATOR_NAME")
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        normalize_coordinator_name(env_name)?
    } else {
        "main".to_owned()
    };

    let session = if let Some(raw) = explicit_session.map(str::trim).filter(|s| !s.is_empty()) {
        let Some(uuid) = extract_session_uuid(raw) else {
            return Err(format!("invalid coordinator session UUID '{raw}'"));
        };
        Some(uuid)
    } else {
        get_env("COORD_PASEO_AGENT")
            .as_deref()
            .and_then(extract_session_uuid)
    };

    Ok((coordinator, session))
}

fn validate_server_id(raw: Option<&str>) -> Result<String, AppError> {
    let trimmed = raw.map_or("", str::trim);
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.len() > MAX_SERVER_ID_CHARS
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err(AppError::Invalid(format!(
            "invalid Paseo server_id '{trimmed}'"
        )));
    }
    Ok(trimmed.to_owned())
}

/// Register or update a coordinator row in `SQLite` `coordinators`.
///
/// Registering a `primary` coordinator demotes any other `primary` row in the same project to
/// `secondary` atomically inside `BEGIN IMMEDIATE` so at most one active primary exists.
pub async fn register_coordinator(
    db_path: &str,
    input: &RegisterCoordinatorInput,
    now_secs: i64,
) -> Reply {
    register_coordinator_inner(db_path, input, now_secs)
        .await
        .into()
}

async fn register_coordinator_inner(
    db_path: &str,
    input: &RegisterCoordinatorInput,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let project = resolve_project(input.project.as_deref());
    let name = normalize_coordinator_name(&input.name).map_err(AppError::Invalid)?;
    let session_id = extract_session_uuid(&input.session_id).ok_or_else(|| {
        AppError::Invalid(format!(
            "invalid Paseo agent session UUID '{}'",
            input.session_id
        ))
    })?;
    let host_server_id = validate_server_id(input.host_server_id.as_deref())?;
    let now = now_secs.max(0);

    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let outcome = async {
        if input.role == CoordinatorRole::Primary {
            sqlx::query(
                "UPDATE coordinators \
                 SET role = 'secondary', updated_at = ?1 \
                 WHERE project = ?2 AND name != ?3 AND role = 'primary'",
            )
            .bind(now)
            .bind(&project)
            .bind(&name)
            .execute(&mut conn)
            .await?;
        }
        sqlx::query(
            "INSERT INTO coordinators \
             (project, name, role, host_server_id, session_id, active, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6) \
             ON CONFLICT(project, name) DO UPDATE SET \
               role = excluded.role, \
               host_server_id = excluded.host_server_id, \
               session_id = excluded.session_id, \
               active = 1, \
               updated_at = excluded.updated_at",
        )
        .bind(&project)
        .bind(&name)
        .bind(input.role.as_str())
        .bind(&host_server_id)
        .bind(&session_id)
        .bind(now)
        .execute(&mut conn)
        .await?;

        let row: CoordinatorRow = sqlx::query_as(
            "SELECT project, name, role, host_server_id, session_id, active, updated_at \
             FROM coordinators WHERE project = ?1 AND name = ?2",
        )
        .bind(&project)
        .bind(&name)
        .fetch_one(&mut conn)
        .await?;
        CoordinatorRecord::try_from(row)
    }
    .await;

    match outcome {
        Ok(record) => {
            db::commit(&mut conn).await?;
            CommandReply::ok(&json!({ "coordinator": record }))
        }
        Err(err) => {
            let _ = db::rollback(&mut conn).await;
            Err(err)
        }
    }
}

/// List registered coordinators for a project (degrades cleanly on pre-v28 databases).
pub async fn list_coordinators(
    db_path: &str,
    project: Option<&str>,
    scope: CoordinatorListScope,
) -> Reply {
    list_coordinators_inner(db_path, project, scope)
        .await
        .into()
}

async fn list_coordinators_inner(
    db_path: &str,
    project: Option<&str>,
    scope: CoordinatorListScope,
) -> Result<CommandReply, AppError> {
    let project_key = resolve_project(project);
    let records = load_coordinators_inner(db_path, &project_key, scope).await?;
    CommandReply::ok(&json!({
        "project": project_key,
        "include_inactive": scope == CoordinatorListScope::IncludeInactive,
        "count": records.len(),
        "coordinators": records
    }))
}

/// Remove a registered coordinator by `(project, name)`.
pub async fn remove_coordinator(db_path: &str, project: Option<&str>, name: &str) -> Reply {
    remove_coordinator_inner(db_path, project, name)
        .await
        .into()
}

async fn remove_coordinator_inner(
    db_path: &str,
    project: Option<&str>,
    name: &str,
) -> Result<CommandReply, AppError> {
    let project_key = resolve_project(project);
    let normalized = normalize_coordinator_name(name).map_err(AppError::Invalid)?;
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res = sqlx::query("DELETE FROM coordinators WHERE project = ?1 AND name = ?2")
        .bind(&project_key)
        .bind(&normalized)
        .execute(&mut conn)
        .await;
    match res {
        Ok(done) if done.rows_affected() > 0 => {
            db::commit(&mut conn).await?;
            CommandReply::ok(&json!({
                "project": project_key,
                "name": normalized,
                "removed": true
            }))
        }
        Ok(_) => {
            db::commit(&mut conn).await?;
            Err(AppError::NotFound(format!(
                "coordinator '{normalized}' not found in {project_key}"
            )))
        }
        Err(err) => {
            let _ = db::rollback(&mut conn).await;
            Err(AppError::from(err))
        }
    }
}

/// Fetch one active registered coordinator by name (pre-v28 read-degradation safe).
///
/// # Errors
///
/// Returns an error string if the database cannot be opened or the name is invalid.
pub async fn get_coordinator(
    db_path: &str,
    project: Option<&str>,
    name: &str,
) -> Result<Option<CoordinatorRecord>, String> {
    let project_key = resolve_project(project);
    get_coordinator_inner(db_path, &project_key, name)
        .await
        .map_err(|err| err.message())
}

pub(crate) async fn get_coordinator_inner(
    db_path: &str,
    project: &str,
    name: &str,
) -> Result<Option<CoordinatorRecord>, AppError> {
    let normalized = normalize_coordinator_name(name).map_err(AppError::Invalid)?;
    if !Path::new(db_path).try_exists()? {
        return Ok(None);
    }
    let mut conn = db::open_reader(db_path).await?;
    if db::version(&mut conn).await? < MIN_COORDINATORS_SCHEMA_VERSION {
        return Ok(None);
    }
    let row: Option<CoordinatorRow> = sqlx::query_as(
        "SELECT project, name, role, host_server_id, session_id, active, updated_at \
         FROM coordinators \
         WHERE project = ?1 AND name = ?2 AND active = 1",
    )
    .bind(project)
    .bind(&normalized)
    .fetch_optional(&mut conn)
    .await?;
    row.map(CoordinatorRecord::try_from).transpose()
}

/// Resolve the active `role = 'primary'` coordinator for `project` (pre-v28 read-degradation safe).
///
/// # Errors
///
/// Returns an error string if the database cannot be opened or queried.
pub async fn resolve_primary_coordinator(
    db_path: &str,
    project: Option<&str>,
) -> Result<Option<CoordinatorRecord>, String> {
    let project_key = resolve_project(project);
    resolve_primary_coordinator_inner(db_path, &project_key)
        .await
        .map_err(|err| err.message())
}

pub(crate) async fn resolve_primary_coordinator_inner(
    db_path: &str,
    project: &str,
) -> Result<Option<CoordinatorRecord>, AppError> {
    if !Path::new(db_path).try_exists()? {
        return Ok(None);
    }
    let mut conn = db::open_reader(db_path).await?;
    if db::version(&mut conn).await? < MIN_COORDINATORS_SCHEMA_VERSION {
        return Ok(None);
    }
    let row: Option<CoordinatorRow> = sqlx::query_as(
        "SELECT project, name, role, host_server_id, session_id, active, updated_at \
         FROM coordinators \
         WHERE project = ?1 AND role = 'primary' AND active = 1 \
         ORDER BY CASE WHEN name = 'main' THEN 0 ELSE 1 END, updated_at DESC \
         LIMIT 1",
    )
    .bind(project)
    .fetch_optional(&mut conn)
    .await?;
    row.map(CoordinatorRecord::try_from).transpose()
}

/// Return all active coordinators registered for `project` (primary first, then by name).
///
/// # Errors
///
/// Returns an error string if the database cannot be opened or queried.
pub async fn list_active_coordinators(
    db_path: &str,
    project: Option<&str>,
) -> Result<Vec<CoordinatorRecord>, String> {
    let project_key = resolve_project(project);
    load_coordinators_inner(db_path, &project_key, CoordinatorListScope::ActiveOnly)
        .await
        .map_err(|err| err.message())
}

pub(crate) async fn list_active_coordinators_for_project(
    db_path: &str,
    project: &str,
) -> Result<Vec<CoordinatorRecord>, AppError> {
    load_coordinators_inner(db_path, project, CoordinatorListScope::ActiveOnly).await
}

/// Look up an active coordinator matching a Paseo agent session UUID (used on answer retries).
pub(crate) async fn find_active_coordinator_by_session(
    db_path: &str,
    session_id: &str,
) -> Result<Option<CoordinatorRecord>, AppError> {
    let Some(uuid) = extract_session_uuid(session_id) else {
        return Ok(None);
    };
    if !Path::new(db_path).try_exists()? {
        return Ok(None);
    }
    let mut conn = db::open_reader(db_path).await?;
    if db::version(&mut conn).await? < MIN_COORDINATORS_SCHEMA_VERSION {
        return Ok(None);
    }
    let row: Option<CoordinatorRow> = sqlx::query_as(
        "SELECT project, name, role, host_server_id, session_id, active, updated_at \
         FROM coordinators \
         WHERE lower(session_id) = ?1 AND active = 1 \
         ORDER BY updated_at DESC \
         LIMIT 1",
    )
    .bind(&uuid)
    .fetch_optional(&mut conn)
    .await?;
    row.map(CoordinatorRecord::try_from).transpose()
}

async fn load_coordinators_inner(
    db_path: &str,
    project: &str,
    scope: CoordinatorListScope,
) -> Result<Vec<CoordinatorRecord>, AppError> {
    if !Path::new(db_path).try_exists()? {
        return Ok(Vec::new());
    }
    let mut conn = db::open_reader(db_path).await?;
    if db::version(&mut conn).await? < MIN_COORDINATORS_SCHEMA_VERSION {
        return Ok(Vec::new());
    }
    let rows: Vec<CoordinatorRow> = match scope {
        CoordinatorListScope::ActiveOnly => {
            sqlx::query_as(
                "SELECT project, name, role, host_server_id, session_id, active, updated_at \
                 FROM coordinators \
                 WHERE project = ?1 AND active = 1 \
                 ORDER BY CASE WHEN role = 'primary' THEN 0 ELSE 1 END, name ASC",
            )
            .bind(project)
            .fetch_all(&mut conn)
            .await?
        }
        CoordinatorListScope::IncludeInactive => {
            sqlx::query_as(
                "SELECT project, name, role, host_server_id, session_id, active, updated_at \
                 FROM coordinators \
                 WHERE project = ?1 \
                 ORDER BY active DESC, CASE WHEN role = 'primary' THEN 0 ELSE 1 END, name ASC",
            )
            .bind(project)
            .fetch_all(&mut conn)
            .await?
        }
    };
    rows.into_iter().map(CoordinatorRecord::try_from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_name_and_role_parsing() {
        assert_eq!(normalize_coordinator_name(" Main ").unwrap(), "main");
        assert_eq!(normalize_coordinator_name("PP").unwrap(), "pp");
        assert_eq!(normalize_coordinator_name("alpha-1").unwrap(), "alpha-1");
        assert!(normalize_coordinator_name("").is_err());
        assert!(normalize_coordinator_name("bad name").is_err());
        assert!(normalize_coordinator_name("bad/slash").is_err());

        assert_eq!(
            "primary".parse::<CoordinatorRole>(),
            Ok(CoordinatorRole::Primary)
        );
        assert_eq!(
            "SECONDARY".parse::<CoordinatorRole>(),
            Ok(CoordinatorRole::Secondary)
        );
        assert!("worker".parse::<CoordinatorRole>().is_err());
    }

    #[test]
    fn attribution_prefers_explicit_then_env_then_main() {
        let uuid = "81a6317a-1111-4222-8333-444444444444";
        let (name, sess) =
            resolve_owner_coordinator_attribution_with_env(None, None, |_| None).unwrap();
        assert_eq!(name, "main");
        assert_eq!(sess, None);

        let (name, sess) =
            resolve_owner_coordinator_attribution_with_env(None, None, |key| match key {
                "COORD_COORDINATOR_NAME" => Some("PP".to_owned()),
                "COORD_PASEO_AGENT" => Some(uuid.to_owned()),
                _ => None,
            })
            .unwrap();
        assert_eq!(name, "pp");
        assert_eq!(sess.as_deref(), Some(uuid));

        let (name, sess) =
            resolve_owner_coordinator_attribution_with_env(Some("Alpha"), Some(uuid), |_| {
                Some("ignored".to_owned())
            })
            .unwrap();
        assert_eq!(name, "alpha");
        assert_eq!(sess.as_deref(), Some(uuid));
    }
}
