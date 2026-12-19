use super::{AppError, Coordinator, DEFAULT_EXPIRY, DEFAULT_ROTATE, SqliteConnection, Value, json};

#[derive(PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Access {
    Active,
    Candidate,
}

#[derive(sqlx::FromRow)]
struct Term {
    generation: i64,
    session: String,
    nominated: i64,
    activated: Option<i64>,
    rotate_after: i64,
    expires_after: i64,
    reason: Option<String>,
    #[sqlx(default)]
    retired: bool,
}

impl Term {
    fn matches(&self, binding: &Coordinator) -> bool {
        self.generation == binding.generation && self.session == binding.session
    }

    fn expires(&self) -> i64 {
        if self.retired {
            return 0;
        }
        self.activated
            .unwrap_or(self.nominated)
            .saturating_add(self.expires_after)
    }
}

pub(super) struct Terms {
    active: Option<Term>,
    pending: Option<Term>,
}

fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:/".contains(&b))
}

impl Terms {
    pub(super) async fn load(db: &mut SqliteConnection) -> Result<Self, AppError> {
        let active: Option<Term> = sqlx::query_as(
            "SELECT * FROM coordinator_terms WHERE activated IS NOT NULL \
             ORDER BY generation DESC LIMIT 1",
        )
        .fetch_optional(&mut *db)
        .await?;
        let pending = sqlx::query_as(
            "SELECT * FROM coordinator_terms WHERE activated IS NULL AND generation>? \
         ORDER BY generation DESC LIMIT 1",
        )
        .bind(active.as_ref().map_or(0, |t| t.generation))
        .fetch_optional(db)
        .await?;
        Ok(Self { active, pending })
    }

    fn latest(&self) -> Option<&Term> {
        self.pending.as_ref().or(self.active.as_ref())
    }

    pub(super) fn summary(&self, now: i64) -> Value {
        let active = self.active.as_ref().map(|t| {
            let rotate_at = t
                .activated
                .unwrap_or(t.nominated)
                .saturating_add(t.rotate_after);
            let reason = if now >= t.expires() {
                Some("expired")
            } else {
                t.reason.as_deref().or((now >= rotate_at).then_some("age"))
            };
            json!({"session":t.session,"generation":t.generation,"since":t.activated,
                "rotate_at":rotate_at,"expires_at":t.expires(),"reason":reason})
        });
        let candidate = self.pending.as_ref().map(|t| {
            json!({"session":t.session,"generation":t.generation,
            "expires_at":t.expires(),"expired":now>=t.expires()})
        });
        json!({"role":"main-coordinator","latest":self.latest().map_or(0,|t|t.generation),"active":active,"candidate":candidate})
    }

    pub(super) fn authorize(&self, binding: &Coordinator, now: i64) -> Result<Access, AppError> {
        for (term, state) in [
            (&self.active, Access::Active),
            (&self.pending, Access::Candidate),
        ] {
            if term
                .as_ref()
                .is_some_and(|t| t.matches(binding) && now < t.expires())
            {
                return Ok(state);
            }
        }
        Err(AppError::Denied("expired or superseded coordinator".into()))
    }

    pub(super) async fn attach(
        &self,
        db: &mut SqliteConnection,
        session: &str,
        now: i64,
    ) -> Result<Value, AppError> {
        let prior:Vec<i64>=sqlx::query_scalar("SELECT generation FROM coordinator_terms WHERE session=? ORDER BY generation DESC LIMIT 2")
            .bind(session).fetch_all(&mut *db).await?;
        let generation = match prior.as_slice() {
            [] => {
                let latest = self.latest().map_or(0, |t| t.generation);
                self.nominate(db, session, latest, now, DEFAULT_ROTATE, DEFAULT_EXPIRY)
                    .await?;
                latest + 1
            }
            [generation] => {
                let binding = Coordinator::bind(session.to_owned(), *generation);
                self.authorize(&binding, now)?;
                *generation
            }
            _ => {
                return Err(AppError::Denied(
                    "ambiguous session, use an explicit generation".into(),
                ));
            }
        };
        Ok(json!({"generation":generation}))
    }

    pub(super) async fn nominate(
        &self,
        db: &mut SqliteConnection,
        session: &str,
        expected: i64,
        now: i64,
        rotate: i64,
        expires: i64,
    ) -> Result<(), AppError> {
        if !valid_id(session) || rotate < 1 || expires <= rotate || expires > 2_592_000 {
            return Err(AppError::Invalid(
                "invalid session or rotation interval".into(),
            ));
        }
        let generation = expected
            .checked_add(1)
            .ok_or_else(|| AppError::Invalid("generation overflow".into()))?;
        if self.latest().is_some_and(|t| {
            !t.retired
                && t.generation == generation
                && t.session == session
                && t.rotate_after == rotate
                && t.expires_after == expires
        }) {
            return Ok(());
        }
        if expected != self.latest().map_or(0, |t| t.generation)
            || self.active.as_ref().is_some_and(|t| t.session == session)
        {
            return Err(AppError::Conflict(
                "check latest generation and choose a fresh session".into(),
            ));
        }
        sqlx::query("INSERT INTO coordinator_terms(generation,session,nominated,rotate_after,expires_after) VALUES(?,?,?,?,?)")
            .bind(generation).bind(session).bind(now).bind(rotate).bind(expires).execute(db).await?;
        Ok(())
    }

    pub(super) async fn activate(
        &self,
        db: &mut SqliteConnection,
        binding: &Coordinator,
        now: i64,
    ) -> Result<(), AppError> {
        if self.authorize(binding, now)? != Access::Candidate {
            return Err(AppError::Denied("candidate required".into()));
        }
        sqlx::query(
            "UPDATE coordinator_terms SET activated=? WHERE generation=? AND activated IS NULL",
        )
        .bind(now)
        .bind(binding.generation)
        .execute(db)
        .await?;
        Ok(())
    }

    pub(super) async fn signal(
        &self,
        db: &mut SqliteConnection,
        generation: i64,
        reason: &str,
    ) -> Result<(), AppError> {
        if self
            .active
            .as_ref()
            .is_none_or(|t| t.generation != generation)
            || !matches!(
                reason,
                "owner" | "compaction" | "milestone" | "unresponsive" | "review"
            )
        {
            return Err(AppError::Invalid(
                "expected current generation and known rotation reason".into(),
            ));
        }
        sqlx::query("UPDATE coordinator_terms SET reason=? WHERE generation=?")
            .bind(reason)
            .bind(generation)
            .execute(db)
            .await?;
        Ok(())
    }

    pub(super) async fn note(
        &self,
        db: &mut SqliteConnection,
        binding: &Coordinator,
        now: i64,
        id: &str,
        kind: &str,
        text: &str,
    ) -> Result<Value, AppError> {
        if self.authorize(binding, now)? != Access::Active {
            return Err(AppError::Denied("read-only candidate".into()));
        }
        if !valid_id(id)
            || !matches!(kind, "decision" | "risk" | "next" | "assumption")
            || text.trim().is_empty()
            || text.len() > 768
        {
            return Err(AppError::Invalid("invalid note".into()));
        }
        let prior: Option<(i64, String, String)> =
            sqlx::query_as("SELECT generation,kind,body FROM coordinator_notes WHERE id=?")
                .bind(id)
                .fetch_optional(&mut *db)
                .await?;
        if let Some((generation, old_kind, body)) = prior {
            if generation != binding.generation || old_kind != kind || body != text {
                return Err(AppError::Conflict("note ID already in use".into()));
            }
        } else {
            sqlx::query(
                "INSERT INTO coordinator_notes(id,generation,recorded,kind,body) VALUES(?,?,?,?,?)",
            )
            .bind(id)
            .bind(binding.generation)
            .bind(now)
            .bind(kind)
            .bind(text)
            .execute(db)
            .await?;
        }
        Ok(json!({"id":id,"generation":binding.generation}))
    }
}

pub(super) async fn notes(db: &mut SqliteConnection) -> Result<Vec<Value>, AppError> {
    let rows: Vec<(String, i64, i64, String, String)> = sqlx::query_as(
        "SELECT id,generation,recorded,kind,body FROM coordinator_notes ORDER BY rowid DESC",
    )
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|(id,generation,recorded,kind,body)|json!({"id":id,"generation":generation,"recorded":recorded,"kind":kind,"text":body})).collect())
}

pub(super) async fn retire_all(db: &mut SqliteConnection) -> Result<(), AppError> {
    sqlx::query("UPDATE coordinator_terms SET retired=1 WHERE retired=0")
        .execute(&mut *db)
        .await?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TermInfo {
    pub(super) generation: i64,
    pub(super) session: String,
    pub(super) nominated: i64,
    pub(super) activated: Option<i64>,
    pub(super) rotate_after: i64,
    pub(super) expires_after: i64,
    pub(super) retired: bool,
}

impl From<Term> for TermInfo {
    fn from(term: Term) -> Self {
        Self {
            generation: term.generation,
            session: term.session,
            nominated: term.nominated,
            activated: term.activated,
            rotate_after: term.rotate_after,
            expires_after: term.expires_after,
            retired: term.retired,
        }
    }
}

pub(super) async fn load_active_and_candidate(
    db: &mut SqliteConnection,
) -> Result<(Option<TermInfo>, Option<TermInfo>), AppError> {
    let terms = Terms::load(db).await?;
    Ok((
        terms.active.map(TermInfo::from),
        terms.pending.map(TermInfo::from),
    ))
}

pub(super) async fn authorize_on_conn(
    db: &mut SqliteConnection,
    binding: &Coordinator,
    now: i64,
) -> Result<Access, AppError> {
    Terms::load(db).await?.authorize(binding, now)
}

pub(super) async fn nominate_candidate_on_conn(
    db: &mut SqliteConnection,
    session: &str,
    expected_generation: i64,
    now: i64,
    rotate_after: i64,
    expires_after: i64,
) -> Result<i64, AppError> {
    let terms = Terms::load(db).await?;
    terms
        .nominate(
            db,
            session,
            expected_generation,
            now,
            rotate_after,
            expires_after,
        )
        .await?;
    expected_generation
        .checked_add(1)
        .ok_or_else(|| AppError::Invalid("generation overflow".into()))
}

pub(super) async fn activate_candidate_on_conn(
    db: &mut SqliteConnection,
    binding: &Coordinator,
    now: i64,
) -> Result<(), AppError> {
    let terms = Terms::load(db).await?;
    terms.activate(db, binding, now).await
}

pub(super) async fn retire_prior_on_conn(
    db: &mut SqliteConnection,
    active_generation: i64,
) -> Result<u64, AppError> {
    let res =
        sqlx::query("UPDATE coordinator_terms SET retired=1 WHERE generation < ? AND retired=0")
            .bind(active_generation)
            .execute(&mut *db)
            .await?;
    Ok(res.rows_affected())
}

pub(super) async fn retire_candidate_on_conn(
    db: &mut SqliteConnection,
    generation: i64,
) -> Result<u64, AppError> {
    let res = sqlx::query(
        "UPDATE coordinator_terms SET retired=1 WHERE generation = ? AND activated IS NULL AND retired=0",
    )
    .bind(generation)
    .execute(&mut *db)
    .await?;
    Ok(res.rows_affected())
}
