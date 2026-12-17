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

#[derive(Debug, thiserror::Error)]
pub(crate) enum AppError {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Database(#[from] sqlx::Error),
    #[error("{0}")]
    Migration(#[from] sqlx::migrate::MigrateError),
    #[error("{0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Denied(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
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
        self.to_string()
    }
}
