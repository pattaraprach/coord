//! The only entry points into local request intake.
//!
//! A caller cannot capture directly into the source journal.
//! ```compile_fail,E0603
//! use coord_intake::messaging::capture_event;
//! ```
//! Or acquire a raw writer.
//! ```compile_fail,E0603
//! use coord_intake::db::open_writer;
//! ```
mod db;
mod error;
mod fault;
mod messaging;
mod requests;

use error::{AppError, CommandReply};
use serde_json::json;
use std::path::Path;

/// Result of an intake operation, including structured refusals.
#[derive(Debug)]
pub struct Reply(CommandReply);

impl Reply {
    /// Returns the durable response or an explanation of the refusal.
    pub fn json(&self) -> &str {
        &self.0.json
    }
    /// Indicates whether the operation succeeded.
    pub fn succeeded(&self) -> bool {
        self.0.success
    }
}

impl From<Result<CommandReply, AppError>> for Reply {
    fn from(result: Result<CommandReply, AppError>) -> Self {
        Self(result.unwrap_or_else(|e| CommandReply {
            success: false,
            json: json!({"error":e.code(),"message":e.message()}).to_string(),
        }))
    }
}

/// Capture a JSON source event and create triage in one transaction.
pub async fn capture(path: &str, event: &str) -> Reply {
    async {
        let input = serde_json::from_str(event)?;
        let mut conn = db::open_writer(path).await?;
        requests::capture(&mut conn, &input).await
    }
    .await
    .into()
}

/// Apply a JSON disposition after checking the actor and revision.
pub async fn resolve(path: &str, change: &str) -> Reply {
    async {
        let input = serde_json::from_str(change)?;
        let mut conn = db::open_writer(path).await?;
        requests::resolve(&mut conn, &input).await
    }
    .await
    .into()
}

/// Read one consistent snapshot of all captured work.
pub async fn inbox(path: &str) -> Reply {
    async {
        if !Path::new(path).try_exists()? {
            return CommandReply::ok(&requests::empty_inbox());
        }
        let mut conn = db::open_reader(path).await?;
        let view = requests::inbox(&mut conn).await?;
        CommandReply::ok(&view)
    }
    .await
    .into()
}

/// Read one receipt and the revisions it affected.
pub async fn inspect(path: &str, id: i64) -> Reply {
    async {
        if id < 1 {
            return Err(AppError::Invalid("receipt must be positive".into()));
        }
        if !Path::new(path).try_exists()? {
            return Err(AppError::NotFound(format!("no receipt {id}")));
        }
        let mut conn = db::open_reader(path).await?;
        let view = requests::inspect(&mut conn, id).await?;
        CommandReply::ok(&view)
    }
    .await
    .into()
}
