use std::fmt;

use serde_json::Value;

#[derive(Debug)]
pub(crate) struct CommandReply {
    pub(crate) json: String,
    pub(crate) success: bool,
}

impl CommandReply {
    pub(crate) fn ok(value: &Value) -> Result<Self, AppError> {
        Ok(Self {
            json: serde_json::to_string(value)?,
            success: true,
        })
    }

    pub(crate) fn rejected(value: &Value) -> Result<Self, AppError> {
        Ok(Self {
            json: serde_json::to_string(value)?,
            success: false,
        })
    }
}

#[derive(Debug)]
pub(crate) enum AppError {
    Io(std::io::Error),
    Database(sqlx::Error),
    Migration(sqlx::migrate::MigrateError),
    Json(serde_json::Error),
    Invalid(String),
    Denied(String),
    Conflict(String),
    NotFound(String),
    ChangeConflict(String),
}

impl AppError {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::Io(_) => "io_error",
            Self::Database(_) => "database_error",
            Self::Migration(_) => "migration_error",
            Self::Json(_) => "invalid_json",
            Self::Invalid(_) => "invalid_input",
            Self::Denied(_) => "denied",
            Self::Conflict(_) => "conflict",
            Self::NotFound(_) => "not_found",
            Self::ChangeConflict(_) => "change_id_conflict",
        }
    }

    pub(crate) fn message(&self) -> String {
        match self {
            Self::Io(error) => error.to_string(),
            Self::Database(error) => error.to_string(),
            Self::Migration(error) => error.to_string(),
            Self::Json(error) => error.to_string(),
            Self::Invalid(message)
            | Self::Denied(message)
            | Self::Conflict(message)
            | Self::NotFound(message)
            | Self::ChangeConflict(message) => message.clone(),
        }
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}
impl std::error::Error for AppError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Database(error) => Some(error),
            Self::Migration(error) => Some(error),
            Self::Json(error) => Some(error),
            Self::Invalid(_)
            | Self::Denied(_)
            | Self::Conflict(_)
            | Self::NotFound(_)
            | Self::ChangeConflict(_) => None,
        }
    }
}

impl From<std::io::Error> for AppError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<sqlx::Error> for AppError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

impl From<sqlx::migrate::MigrateError> for AppError {
    fn from(error: sqlx::migrate::MigrateError) -> Self {
        Self::Migration(error)
    }
}

impl From<serde_json::Error> for AppError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}
