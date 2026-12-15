mod admission;
mod attempts;
mod capacity;
mod control;
mod view;

use crate::{
    Reply, db,
    error::{AppError, CommandReply},
    fault,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::SqliteConnection;
pub(crate) use view::{overview, schedule};

const PICKUP: i64 = 120;
const MILESTONE: i64 = 900;

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Status,
    Bind(crate::project::Binding),
    Freeze,
    Resume,
    Host(capacity::Observation),
    Enqueue(admission::Requirements),
    Claim(admission::Claim),
    Ack(attempts::Update),
    Decline(attempts::Update),
    Progress(attempts::Update),
    Result(attempts::Update),
    Reconcile(attempts::Recovery),
}

fn label(value: &str) -> Result<(), AppError> {
    if value.trim().is_empty()
        || value.trim() != value
        || value.len() > 256
        || value.contains(char::is_control)
    {
        return Err(AppError::Invalid(
            "expected a nonblank identifier of at most 256 bytes".into(),
        ));
    }
    Ok(())
}

impl Command {
    fn action(&self) -> Option<&str> {
        match self {
            Self::Claim(c) => Some(&c.action),
            Self::Ack(u) | Self::Decline(u) | Self::Progress(u) | Self::Result(u) => {
                Some(&u.action)
            }
            Self::Reconcile(r) => Some(&r.action),
            Self::Bind(_)
            | Self::Host(_)
            | Self::Enqueue(_)
            | Self::Status
            | Self::Freeze
            | Self::Resume => None,
        }
    }

    async fn apply(&self, conn: &mut SqliteConnection, now: i64) -> Result<Value, AppError> {
        use attempts::Event;
        match self {
            Self::Bind(binding) => binding.bind(conn).await,
            Self::Freeze => control::freeze(conn, now).await,
            Self::Resume => control::resume(conn).await,
            Self::Status => overview(conn, now).await,
            Self::Host(h) => h.observe(conn, now).await,
            Self::Enqueue(q) => q.enqueue(conn, now).await,
            Self::Claim(c) => c.claim(conn, now).await,
            Self::Decline(u) => u.apply(conn, now, Event::Decline).await,
            Self::Ack(u) => u.apply(conn, now, Event::Ack).await,
            Self::Progress(u) => u.apply(conn, now, Event::Progress).await,
            Self::Result(u) => u.apply(conn, now, Event::Result).await,
            Self::Reconcile(r) => r.apply(conn, now).await,
        }
    }

    async fn record(&self, conn: &mut SqliteConnection, now: i64) -> Result<Value, AppError> {
        let Some(action) = self.action() else {
            return self.apply(conn, now).await;
        };
        label(action)?;
        let body = serde_json::to_string(self)?;
        if let Some((prior, reply)) = sqlx::query_as::<_, (String, String)>(
            "SELECT body,reply FROM dispatch_actions WHERE action=?",
        )
        .bind(action)
        .fetch_optional(&mut *conn)
        .await?
        {
            if body != prior {
                return Err(AppError::Conflict(
                    "action already used for a different request".into(),
                ));
            }
            let mut value: Value = serde_json::from_str(&reply)?;
            if let Self::Claim(c) = self {
                if !value["assignment"].is_null() {
                    c.check_replay(conn, now).await?;
                }
                value["replayed"] = json!(true);
            }
            if let Self::Ack(u) | Self::Progress(u) = self {
                u.check_pickup(conn, now).await?;
                if matches!(self, Self::Ack(_)) {
                    value["replayed"] = json!(true);
                }
            }
            return Ok(value);
        }
        let reply = self.apply(conn, now).await?;
        if matches!(self, Self::Claim(_)) && reply["assignment"].is_null() {
            return Ok(reply);
        }
        sqlx::query("INSERT INTO dispatch_actions(action,recorded_at,body,reply) VALUES(?,?,?,?)")
            .bind(action)
            .bind(now)
            .bind(body)
            .bind(serde_json::to_string(&reply)?)
            .execute(conn)
            .await?;
        Ok(reply)
    }

    async fn write(&self, conn: &mut SqliteConnection, now: i64) -> Result<CommandReply, AppError> {
        control::advance(conn, now).await?;
        if matches!(self, Self::Claim(_)) && control::paused(conn).await? {
            return CommandReply::ok(&json!({"assignment":null,"paused":true}));
        }
        CommandReply::ok(&self.record(conn, now).await?)
    }
}

/// Inspect or advance the durable dispatch ledger using a trusted clock and caller identity.
/// No operation starts an external process.
pub async fn dispatch(path: &str, now: i64, input: &str) -> Reply {
    async {
        if !(0..=i64::MAX - MILESTONE).contains(&now) {
            return Err(AppError::Invalid("invalid dispatch clock".into()));
        }
        let command: Command = serde_json::from_str(input)?;
        if matches!(command, Command::Status) {
            if !crate::project::reserved(path) && !std::path::Path::new(path).try_exists()? {
                return CommandReply::ok(&json!({"hosts":[],"queue":[],"paused":false}));
            }
            let mut conn = db::open_reader(path).await?;
            return CommandReply::ok(&overview(&mut conn, now).await?);
        }
        if let Command::Bind(binding) = &command {
            binding.initialize(path)?;
        }
        let mut conn = db::open_writer(path).await?;
        let _fleet = if matches!(command, Command::Freeze) {
            None
        } else {
            crate::project::serialize(&mut conn).await?
        };
        db::begin_immediate(&mut conn).await?;
        match command.write(&mut conn, now).await {
            Ok(reply) => {
                fault::crash_if("before_dispatch_commit");
                db::commit(&mut conn).await?;
                fault::crash_if("after_dispatch_commit");
                Ok(reply)
            }
            Err(error) => {
                db::rollback(&mut conn).await?;
                Err(error)
            }
        }
    }
    .await
    .into()
}
