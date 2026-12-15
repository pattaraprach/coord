use crate::{db, error::AppError, work};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::SqliteConnection;
use std::{
    fs::File,
    path::{Path, PathBuf},
};

const PROJECT_DB: &str = "project.coord.sqlite";

pub(crate) fn reserved(path: &str) -> bool {
    Path::new(path).file_name().is_some_and(|f| f == PROJECT_DB)
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    project: String,
    members: Vec<String>,
    repositories: Vec<String>,
}

fn invalid() -> AppError {
    AppError::Conflict("missing or inconsistent workspace membership".into())
}

fn valid_id(id: &str) -> bool {
    (1..=48).contains(&id.len())
        && id.as_bytes()[0].is_ascii_lowercase()
        && id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

async fn filename(conn: &mut SqliteConnection) -> Result<PathBuf, AppError> {
    let (_, name, path): (i64, String, String) = sqlx::query_as("PRAGMA database_list")
        .fetch_one(conn)
        .await?;
    if name != "main" || path.is_empty() {
        return Err(invalid());
    }
    Ok(Path::new(&path).canonicalize()?)
}

fn root(path: &Path) -> Result<&Path, AppError> {
    path.parent().and_then(Path::parent).ok_or_else(invalid)
}

pub(crate) async fn serialize(conn: &mut SqliteConnection) -> Result<Option<File>, AppError> {
    let path = filename(conn).await?;
    if path.file_name().is_none_or(|f| f != PROJECT_DB) {
        if load(conn).await?.is_some() {
            return Err(invalid());
        }
        return Ok(None);
    }
    let lock = root(&path)?.join(".fleet.lock");
    let file = tokio::task::spawn_blocking(move || -> std::io::Result<File> {
        let file = File::options().create(true).append(true).open(lock)?;
        file.lock()?;
        Ok(file)
    })
    .await
    .map_err(std::io::Error::other)??;
    Ok(Some(file))
}

async fn load(conn: &mut SqliteConnection) -> Result<Option<Binding>, AppError> {
    if db::version(conn).await? < 8 {
        return Ok(None);
    }
    let row: Option<String> =
        sqlx::query_scalar("SELECT binding FROM project_binding WHERE singleton=1")
            .fetch_optional(conn)
            .await?;
    Ok(row.as_deref().map(serde_json::from_str).transpose()?)
}

impl Binding {
    pub(crate) fn initialize(&self, path: &str) -> Result<(), AppError> {
        let file = Path::new(path);
        if !file.try_exists()? {
            let parent = file.parent().ok_or_else(invalid)?.canonicalize()?;
            self.check(&parent.join(file.file_name().ok_or_else(invalid)?))?;
            File::create_new(file)?;
        }
        Ok(())
    }

    fn check(&self, path: &Path) -> Result<(), AppError> {
        if !(1..=32).contains(&self.members.len())
            || !self.members.contains(&self.project)
            || !self.members.iter().all(|id| valid_id(id))
            || self.members.windows(2).any(|pair| pair[0] >= pair[1])
            || self.repositories.windows(2).any(|pair| pair[0] >= pair[1])
            || self.repositories.is_empty()
            || root(path)?.join(&self.project).join(PROJECT_DB) != path
        {
            return Err(invalid());
        }
        for repo in &self.repositories {
            work::validate_repo(repo)?;
        }
        Ok(())
    }

    pub(crate) async fn bind(&self, conn: &mut SqliteConnection) -> Result<Value, AppError> {
        self.check(&filename(conn).await?)?;
        if let Some(prior) = load(conn).await? {
            if self.project != prior.project
                || !prior.members.iter().all(|id| self.members.contains(id))
                || !prior
                    .repositories
                    .iter()
                    .all(|repo| self.repositories.contains(repo))
            {
                return Err(invalid());
            }
        } else if work::repositories(conn)
            .await?
            .iter()
            .any(|repo| !self.repositories.contains(repo))
        {
            return Err(AppError::Conflict(
                "project must include every existing work repository".into(),
            ));
        }
        sqlx::query("INSERT INTO project_binding(singleton,binding) VALUES(1,?) ON CONFLICT(singleton) DO UPDATE SET binding=excluded.binding")
            .bind(serde_json::to_string(self)?).execute(conn).await?;
        Ok(json!({"project":self.project}))
    }
}

pub(crate) async fn identity(conn: &mut SqliteConnection) -> Result<Option<String>, AppError> {
    Ok(load(conn).await?.map(|p| p.project))
}

pub(crate) async fn require_repo(conn: &mut SqliteConnection, repo: &str) -> Result<(), AppError> {
    if let Some(project) = load(conn).await?
        && !project.repositories.iter().any(|r| r == repo)
    {
        return Err(AppError::Denied("repository outside project".into()));
    }
    Ok(())
}

pub(crate) async fn peers(conn: &mut SqliteConnection) -> Result<Vec<SqliteConnection>, AppError> {
    let path = filename(conn).await?;
    let Some(binding) = load(conn).await? else {
        if path.file_name().is_some_and(|f| f == PROJECT_DB) {
            return Err(invalid());
        }
        return Ok(Vec::new());
    };
    binding.check(&path)?;
    let mut peers = Vec::new();
    for id in &binding.members {
        if id == &binding.project {
            continue;
        }
        let file = root(&path)?.join(id).join(PROJECT_DB);
        if file.canonicalize()? != file {
            return Err(invalid());
        }
        let mut other = db::open_reader(file.to_str().ok_or_else(invalid)?).await?;
        let member = load(&mut other).await?.ok_or_else(invalid)?;
        if member.project != *id || member.members != binding.members {
            return Err(invalid());
        }
        peers.push(other);
    }
    Ok(peers)
}
