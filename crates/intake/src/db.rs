use std::time::Duration;

use sqlx::Connection;
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection, SqliteJournalMode, SqliteSynchronous};

use crate::error::AppError;

const BUSY_TIMEOUT: Duration = Duration::from_secs(15);

pub(crate) async fn open_writer(path: &str) -> Result<SqliteConnection, AppError> {
    // WAL setup and SQLx migration discovery can race before SQLite applies its busy timeout.
    let lock_path = format!("{path}.coord-init.lock");
    let guard = tokio::task::spawn_blocking(move || {
        let file = std::fs::File::options()
            .create(true)
            .append(true)
            .open(lock_path)?;
        file.lock()?;
        Ok::<_, std::io::Error>(file)
    })
    .await
    .map_err(std::io::Error::other)??;
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(!crate::project::reserved(path))
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Full)
        .foreign_keys(true)
        .busy_timeout(BUSY_TIMEOUT);
    let mut connection = SqliteConnection::connect_with(&options).await?;
    sqlx::migrate!("./migrations")
        .run_direct(&mut connection)
        .await?;
    drop(guard);
    Ok(connection)
}

pub(crate) async fn open_reader(path: &str) -> Result<SqliteConnection, AppError> {
    let read_only = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .busy_timeout(BUSY_TIMEOUT);
    let mut connection = SqliteConnection::connect_with(&read_only).await?;
    sqlx::query("BEGIN").execute(&mut connection).await?;
    Ok(connection)
}

pub(crate) async fn begin_immediate(connection: &mut SqliteConnection) -> Result<(), AppError> {
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *connection)
        .await?;
    Ok(())
}

pub(crate) async fn commit(connection: &mut SqliteConnection) -> Result<(), AppError> {
    sqlx::query("COMMIT").execute(&mut *connection).await?;
    Ok(())
}

pub(crate) async fn rollback(connection: &mut SqliteConnection) -> Result<(), AppError> {
    sqlx::query("ROLLBACK").execute(&mut *connection).await?;
    Ok(())
}

pub(crate) async fn version(connection: &mut SqliteConnection) -> Result<i64, AppError> {
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(connection)
        .await?;
    Ok(version)
}
