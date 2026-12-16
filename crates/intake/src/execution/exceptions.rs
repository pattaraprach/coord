use super::{
    AppError, CommandReply, Coordinator, Reply, Terms, Value, db, json, tracker, unix_seconds,
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};

type Index = BTreeMap<String, [u8; 32]>;

#[derive(Debug, Default)]
pub(super) struct History(VecDeque<(String, Index)>);

fn compact(text: &Value, limit: usize) -> String {
    text.as_str()
        .unwrap_or_default()
        .chars()
        .take(limit)
        .collect()
}

fn project(task: &Value, at: i64) -> Option<Value> {
    let check = &task["clock"]["check"];
    let due = check["dueAt"].as_i64().filter(|t| *t > 0)?;
    let warn = check["warnAt"].as_i64().unwrap_or(due);
    if at < warn && at < due {
        return None;
    }
    let title = task["display"].get("title").unwrap_or(&task["title"]);
    let mut row = json!({
        "id":task["id"], "title":compact(title,96), "state":compact(&task["state"],32),
        "level":if at>=due {"red"} else {"warning"},
        "actor":check["actor"].as_str().unwrap_or("coordinator"),
        "reason":compact(&check["reason"],120),"action":compact(&check["action"],160),
        "due_ms":due
    });
    if let Some(scope) = task.get("scope") {
        row["scope"] = scope.clone();
    }
    if let Some(signals) = task["clock"]["conditions"].as_array() {
        let also = signals
            .iter()
            .filter(|signal| {
                signal["reason"] != check["reason"]
                    && signal["warnAt"].as_i64().is_some_and(|warn| warn <= at)
            })
            .take(4)
            .map(|signal| compact(&signal["reason"], 100))
            .collect::<Vec<_>>();
        if !also.is_empty() {
            row["also"] = json!(also);
        }
    }
    Some(row)
}

fn index(tasks: &[Value], at: i64) -> Result<(Index, Vec<Value>), AppError> {
    let mut keys = Index::new();
    let mut rows = Vec::new();
    for task in tasks {
        let Some(mut row) = project(task, at) else {
            continue;
        };
        let id = task["id"]
            .as_str()
            .ok_or_else(|| AppError::Invalid("missing task ID".into()))?;
        if id.len() > 256 {
            return Err(AppError::Invalid("oversized task ID".into()));
        }
        let stable = (
            &row,
            &task["who"],
            &task["next"],
            &task["waits"],
            &task["clock"]["since"],
            &task["prs"],
        );
        let digest = Sha256::digest(serde_json::to_vec(&stable)?);
        if keys.insert(id.to_owned(), digest.into()).is_some() {
            return Err(AppError::Invalid("duplicate task ID".into()));
        }
        if let Some(age) = tracker::age(task, at) {
            row["minutes_in_status"] = json!(age);
        }
        if let Some(deadline) = row["due_ms"].as_i64() {
            if deadline <= at {
                row["minutes_late"] = json!((at - deadline) / 60_000);
            } else {
                row["minutes_left"] = json!((deadline - at).saturating_add(59_999) / 60_000);
            }
        }
        rows.push(row);
    }
    rows.sort_by(|a, b| {
        a["due_ms"]
            .as_i64()
            .cmp(&b["due_ms"].as_i64())
            .then_with(|| a["id"].as_str().cmp(&b["id"].as_str()))
    });
    Ok((keys, rows))
}

impl History {
    fn page(
        &mut self,
        tasks: &[Value],
        at: i64,
        since: Option<&str>,
        pin: Option<&str>,
        offset: usize,
    ) -> Result<CommandReply, AppError> {
        let (keys, mut rows) = index(tasks, at)?;
        let version = format!("{:x}", Sha256::digest(serde_json::to_vec(&keys)?));
        let previous = since.and_then(|key| self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v));
        let reset = previous.is_none();
        if pin.is_some_and(|p| p != version)
            || (offset > 0 && (pin.is_none() || (since.is_some() && reset)))
        {
            return Err(AppError::Conflict(
                "checks changed, restart from the first page".into(),
            ));
        }
        if let Some(old) = previous {
            rows.retain(|row| {
                row["id"]
                    .as_str()
                    .is_some_and(|id| keys.get(id) != old.get(id))
            });
            rows.extend(
                old.keys()
                    .filter(|id| !keys.contains_key(*id))
                    .map(|id| json!({"id":id,"level":"cleared"})),
            );
        }
        let total = rows.len();
        let tail = rows
            .get(offset..)
            .ok_or_else(|| AppError::Invalid("offset past end".into()))?;
        let mut items = Vec::new();
        let mut remaining = 8000;
        for row in tail {
            let size = serde_json::to_vec(row)?.len() + 1;
            if size > 8000 {
                return Err(AppError::Invalid("oversized check".into()));
            }
            if size > remaining {
                break;
            }
            remaining -= size;
            items.push(row);
        }
        let end = offset + items.len();
        let reply = CommandReply::ok(&json!({"version":version,"observed_ms":at,"reset":reset,
            "active":keys.len(),"items":items,"next":(end<total).then_some(end)}))?;
        if !self.0.iter().any(|(k, _)| k == &version) {
            self.0.push_front((version, keys));
            self.0.truncate(3);
        }
        Ok(reply)
    }
}

impl Coordinator {
    /// Read private exceptions without granting a handoff or returning unrelated tasks.
    pub async fn checks(
        &self,
        path: &str,
        since: Option<&str>,
        version: Option<&str>,
        offset: usize,
    ) -> Reply {
        async {
            let mut conn = db::open_reader(path).await?;
            let now = unix_seconds()?;
            Terms::load(&mut conn).await?.authorize(self, now)?;
            let source = tracker::read(&mut conn).await?;
            let tasks = source.tasks()?;
            let Some(at) = source
                .last_good
                .filter(|_| source.available(now) && tasks.iter().all(|t| !t["clock"].is_null()))
            else {
                return CommandReply::ok(&json!({"unavailable":true}));
            };
            self.history
                .lock()
                .await
                .page(&tasks, at, since, version, offset)
        }
        .await
        .into()
    }

    /// Return one current task for a coordinator investigating an exception.
    pub async fn task(&self, path: &str, id: &str) -> Reply {
        async {
            let mut conn = db::open_reader(path).await?;
            let now = unix_seconds()?;
            Terms::load(&mut conn).await?.authorize(self, now)?;
            let source = tracker::read(&mut conn).await?;
            let Some(at) = source.last_good.filter(|_| source.available(now)) else {
                return CommandReply::ok(&json!({"unavailable":true}));
            };
            let mut task = source
                .tasks()?
                .into_iter()
                .find(|task| task["id"] == id)
                .ok_or_else(|| AppError::Invalid("task unavailable".into()))?;
            tracker::add_elapsed(&mut task, at);
            if serde_json::to_vec(&task)?.len() > 12000 {
                return Err(AppError::Invalid("oversized task, refer to owner".into()));
            }
            CommandReply::ok(&task)
        }
        .await
        .into()
    }
}
