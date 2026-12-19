//! Bearer-token JSON API over the `SQLite` ledger bus (`/api/bus/*`).
//!
//! Remote workers on the tailnet call it with `Authorization: Bearer <COORD_BUS_TOKEN>`.
//! Every route refuses with 401 unless the header matches a configured token; with no
//! token configured, every request is refused. The owner key acts as the owner: only it may
//! place or clear owner merge holds. Merge it after the owner router's layers
//! (`build_router(state).merge(bus_api::bus_router(bus))`) so the browser-only Origin
//! checks of the owner middleware do not apply to it.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::extract::{DefaultBodyLimit, Extension, Path, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use coord_intake::Reply;
use coord_intake::ledger_bus::{
    self, LedgerAddInput, LedgerTailQuery, OwnerHoldInput, PrOwnerInput, StackInput, TrainInput,
    TrainStateInput,
};
use serde::Deserialize;
use serde_json::{Value, json};

/// Environment variable holding the shared bus token for remote workers.
pub(crate) const BUS_TOKEN_ENV: &str = "COORD_BUS_TOKEN";
/// Tokens shorter than this are ignored, so a weak token cannot open the bus.
const MIN_TOKEN_CHARS: usize = 32;
const MAX_BODY_BYTES: usize = 64 * 1024;
/// Maximum HTTP request body for base64 artifact uploads (6 MiB covers 4 MiB decoded + envelope).
const MAX_ARTIFACT_BODY_BYTES: usize = 6 * 1024 * 1024;

/// Database path and accepted bearer tokens for the bus routes.
#[derive(Clone)]
pub(crate) struct BusState(Arc<Inner>);

type InvalidateHook = Arc<dyn Fn() + Send + Sync>;

struct Inner {
    db_path: String,
    tokens: Vec<(String, Principal)>,
    reports_dir: Option<PathBuf>,
    on_artifact_write: Option<InvalidateHook>,
    on_train_write: Option<InvalidateHook>,
    ledger_wakeup: Option<Arc<tokio::sync::Notify>>,
}

/// Who a bearer token speaks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Principal {
    /// A worker or coordinator holding the shared `COORD_BUS_TOKEN`.
    Worker,
    /// The owner, holding the owner key.
    Owner,
}

impl BusState {
    /// Accept worker and owner tokens; blank tokens and tokens under 32 characters are dropped.
    pub(crate) fn new(db_path: String, workers: Vec<String>, owners: Vec<String>) -> Self {
        let tokens = workers
            .into_iter()
            .map(|t| (t, Principal::Worker))
            .chain(owners.into_iter().map(|t| (t, Principal::Owner)))
            .map(|(t, who)| (t.trim().to_owned(), who))
            .filter(|(t, _)| t.chars().count() >= MIN_TOKEN_CHARS)
            .collect();
        Self(Arc::new(Inner {
            db_path,
            tokens,
            reports_dir: None,
            on_artifact_write: None,
            on_train_write: None,
            ledger_wakeup: None,
        }))
    }

    /// Register a callback invoked immediately after a successful `POST /api/bus/artifacts` write.
    pub(crate) fn with_artifact_invalidator<F>(self, hook: F) -> Self
    where
        F: Fn() + Send + Sync + 'static,
    {
        Self(Arc::new(Inner {
            db_path: self.0.db_path.clone(),
            tokens: self.0.tokens.clone(),
            reports_dir: self.0.reports_dir.clone(),
            on_artifact_write: Some(Arc::new(hook)),
            on_train_write: self.0.on_train_write.clone(),
            ledger_wakeup: self.0.ledger_wakeup.clone(),
        }))
    }

    /// Register a callback invoked immediately after a successful `/api/bus/train/*` or
    /// `/api/bus/holds*` mutation.
    pub(crate) fn with_train_invalidator<F>(self, hook: F) -> Self
    where
        F: Fn() + Send + Sync + 'static,
    {
        Self(Arc::new(Inner {
            db_path: self.0.db_path.clone(),
            tokens: self.0.tokens.clone(),
            reports_dir: self.0.reports_dir.clone(),
            on_artifact_write: self.0.on_artifact_write.clone(),
            on_train_write: Some(Arc::new(hook)),
            ledger_wakeup: self.0.ledger_wakeup.clone(),
        }))
    }

    /// Register a [`tokio::sync::Notify`] woken immediately after a successful
    /// `POST /api/bus/ledger` insert so the background ledger relay pushes with sub-second latency.
    pub(crate) fn with_ledger_wakeup(self, wakeup: Arc<tokio::sync::Notify>) -> Self {
        Self(Arc::new(Inner {
            db_path: self.0.db_path.clone(),
            tokens: self.0.tokens.clone(),
            reports_dir: self.0.reports_dir.clone(),
            on_artifact_write: self.0.on_artifact_write.clone(),
            on_train_write: self.0.on_train_write.clone(),
            ledger_wakeup: Some(wakeup),
        }))
    }

    /// Pin an explicit reports root directory (used by isolated HTTP tests).
    #[cfg(test)]
    pub(crate) fn with_reports_dir(self, reports_dir: PathBuf) -> Self {
        Self(Arc::new(Inner {
            db_path: self.0.db_path.clone(),
            tokens: self.0.tokens.clone(),
            reports_dir: Some(reports_dir),
            on_artifact_write: self.0.on_artifact_write.clone(),
            on_train_write: self.0.on_train_write.clone(),
            ledger_wakeup: self.0.ledger_wakeup.clone(),
        }))
    }

    /// Accept `COORD_BUS_TOKEN` as a worker and, when given, the owner key as the owner.
    pub(crate) fn from_env(db_path: String, owner_key: Option<String>) -> Self {
        let env_token = std::env::var(BUS_TOKEN_ENV).ok();
        Self::new(
            db_path,
            env_token.into_iter().collect(),
            owner_key.into_iter().collect(),
        )
    }

    fn db(&self) -> &str {
        &self.0.db_path
    }

    fn reports_root(&self) -> Option<PathBuf> {
        self.0
            .reports_dir
            .clone()
            .or_else(coord_intake::mockup_sync::reports_root_from_env)
    }

    fn notify_artifact_write(&self) {
        if let Some(hook) = &self.0.on_artifact_write {
            hook();
        }
    }

    fn notify_train_write(&self) {
        if let Some(hook) = &self.0.on_train_write {
            hook();
        }
    }

    fn notify_ledger_write(&self) {
        if let Some(wakeup) = &self.0.ledger_wakeup {
            wakeup.notify_one();
        }
    }

    /// Compare against every token without stopping early, each comparison constant-time.
    /// The owner wins when a token is configured for both roles.
    fn principal(&self, header: &str) -> Option<Principal> {
        let (worker, owner) = self
            .0
            .tokens
            .iter()
            .fold((false, false), |(w, o), (token, who)| {
                let hit = coord_intake::verify_owner_bearer(header, token);
                match who {
                    Principal::Worker => (w | hit, o),
                    Principal::Owner => (w, o | hit),
                }
            });
        if owner {
            Some(Principal::Owner)
        } else if worker {
            Some(Principal::Worker)
        } else {
            None
        }
    }
}

impl fmt::Debug for BusState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BusState")
            .field("db_path", &self.0.db_path)
            .field("tokens", &self.0.tokens.len())
            .finish()
    }
}

/// Routes for the ledger, PR owners, dev-stack slots, merge train, owner holds, and artifact uploads.
///
/// The router sets no fallback, so it can be merged into a router that has one.
pub(crate) fn bus_router(state: BusState) -> Router {
    let standard = Router::new()
        .route("/api/bus/ledger", get(tail).post(add))
        .route("/api/bus/review-verdict", get(verdict))
        .route("/api/bus/pr-owners", get(owners).post(set_owner))
        .route("/api/bus/pr-owners/{pr}", delete(remove_owner))
        .route("/api/bus/stack", get(stack))
        .route("/api/bus/stack/take", post(take))
        .route("/api/bus/stack/free", post(free))
        .route("/api/bus/train", get(train))
        .route("/api/bus/train/enqueue", post(enqueue))
        .route("/api/bus/train/state", post(set_train_state))
        .route("/api/bus/train/drop", post(drop_from_train))
        .route("/api/bus/holds", get(holds).post(set_hold))
        .route("/api/bus/holds/{pr}", delete(clear_hold))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES));

    let artifacts = Router::new()
        .route("/api/bus/artifacts", post(upload_artifact))
        .layer(DefaultBodyLimit::max(MAX_ARTIFACT_BODY_BYTES));

    standard
        .merge(artifacts)
        .route_layer(middleware::from_fn_with_state(state.clone(), require_token))
        .with_state(state)
}

async fn require_token(State(bus): State<BusState>, mut req: Request, next: Next) -> Response {
    let presented = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if let Some(principal) = bus.principal(presented) {
        req.extensions_mut().insert(principal);
        next.run(req).await
    } else {
        refusal(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "send Authorization: Bearer <COORD_BUS_TOKEN>",
        )
    }
}

/// Refuse a worker on an owner-only route.
fn owner_only(principal: Principal) -> Option<Response> {
    (principal != Principal::Owner).then(|| {
        refusal(
            StatusCode::FORBIDDEN,
            "denied",
            "only the owner key may place or clear owner holds",
        )
    })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct VerdictQuery {
    pr: i64,
    head_sha: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HostQuery {
    host: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ArtifactUploadInput {
    slug: String,
    filename: String,
    content_base64: String,
}

type JsonBody<T> = Result<Json<T>, JsonRejection>;
type QueryArgs<T> = Result<Query<T>, QueryRejection>;
type PrPath = Result<Path<i64>, PathRejection>;

async fn add(State(bus): State<BusState>, body: JsonBody<LedgerAddInput>) -> Response {
    match body {
        Ok(Json(mut input)) => {
            input.source.get_or_insert_with(|| "http".to_owned());
            let reply = ledger_bus::ledger_add(bus.db(), &input).await;
            if reply.succeeded() {
                bus.notify_ledger_write();
            }
            respond(&reply)
        }
        Err(e) => invalid(&e.body_text()),
    }
}

async fn tail(State(bus): State<BusState>, query: QueryArgs<LedgerTailQuery>) -> Response {
    match query {
        Ok(Query(query)) => respond(&ledger_bus::ledger_tail(bus.db(), &query).await),
        Err(e) => invalid(&e.body_text()),
    }
}

async fn verdict(State(bus): State<BusState>, query: QueryArgs<VerdictQuery>) -> Response {
    match query {
        Ok(Query(q)) => {
            respond(&ledger_bus::review_verdict(bus.db(), q.pr, q.head_sha.as_deref()).await)
        }
        Err(e) => invalid(&e.body_text()),
    }
}

async fn owners(State(bus): State<BusState>) -> Response {
    respond(&ledger_bus::pr_owner_list(bus.db()).await)
}

async fn set_owner(State(bus): State<BusState>, body: JsonBody<PrOwnerInput>) -> Response {
    match body {
        Ok(Json(input)) => respond(&ledger_bus::pr_owner_set(bus.db(), &input).await),
        Err(e) => invalid(&e.body_text()),
    }
}

async fn remove_owner(State(bus): State<BusState>, pr: PrPath) -> Response {
    match pr {
        Ok(Path(pr)) => respond(&ledger_bus::pr_owner_remove(bus.db(), pr).await),
        Err(e) => invalid(&e.body_text()),
    }
}

async fn stack(State(bus): State<BusState>, query: QueryArgs<HostQuery>) -> Response {
    match query {
        Ok(Query(q)) => respond(&ledger_bus::stack_list(bus.db(), q.host.as_deref()).await),
        Err(e) => invalid(&e.body_text()),
    }
}

async fn take(State(bus): State<BusState>, body: JsonBody<StackInput>) -> Response {
    match body {
        Ok(Json(input)) => respond(&ledger_bus::stack_take(bus.db(), &input).await),
        Err(e) => invalid(&e.body_text()),
    }
}

async fn free(State(bus): State<BusState>, body: JsonBody<StackInput>) -> Response {
    match body {
        Ok(Json(input)) => respond(&ledger_bus::stack_free(bus.db(), &input).await),
        Err(e) => invalid(&e.body_text()),
    }
}

async fn train(State(bus): State<BusState>) -> Response {
    respond(&ledger_bus::train_list(bus.db()).await)
}

async fn enqueue(State(bus): State<BusState>, body: JsonBody<TrainInput>) -> Response {
    match body {
        Ok(Json(input)) => {
            respond_train_mutation(&bus, &ledger_bus::train_enqueue(bus.db(), &input).await)
        }
        Err(e) => invalid(&e.body_text()),
    }
}

async fn set_train_state(State(bus): State<BusState>, body: JsonBody<TrainStateInput>) -> Response {
    match body {
        Ok(Json(input)) => respond_train_mutation(
            &bus,
            &ledger_bus::train_set_state(
                bus.db(),
                input.pr,
                &input.state,
                input.by.as_deref(),
                input.note.as_deref(),
                now_unix_secs(),
            )
            .await,
        ),
        Err(e) => invalid(&e.body_text()),
    }
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

async fn drop_from_train(State(bus): State<BusState>, body: JsonBody<TrainInput>) -> Response {
    match body {
        Ok(Json(input)) => {
            respond_train_mutation(&bus, &ledger_bus::train_drop(bus.db(), &input).await)
        }
        Err(e) => invalid(&e.body_text()),
    }
}

async fn holds(State(bus): State<BusState>) -> Response {
    respond(&ledger_bus::owner_hold_list(bus.db()).await)
}

async fn set_hold(
    State(bus): State<BusState>,
    Extension(principal): Extension<Principal>,
    body: JsonBody<OwnerHoldInput>,
) -> Response {
    if let Some(refused) = owner_only(principal) {
        return refused;
    }
    match body {
        Ok(Json(input)) => {
            respond_train_mutation(&bus, &ledger_bus::owner_hold_set(bus.db(), &input).await)
        }
        Err(e) => invalid(&e.body_text()),
    }
}

async fn clear_hold(
    State(bus): State<BusState>,
    Extension(principal): Extension<Principal>,
    pr: PrPath,
) -> Response {
    if let Some(refused) = owner_only(principal) {
        return refused;
    }
    match pr {
        Ok(Path(pr)) => {
            respond_train_mutation(&bus, &ledger_bus::owner_hold_clear(bus.db(), pr).await)
        }
        Err(e) => invalid(&e.body_text()),
    }
}

async fn upload_artifact(
    State(bus): State<BusState>,
    body: JsonBody<ArtifactUploadInput>,
) -> Response {
    let input = match body {
        Ok(Json(input)) => input,
        Err(err) => {
            let status = err.status();
            if status == StatusCode::PAYLOAD_TOO_LARGE {
                return refusal(status, "payload_too_large", &err.body_text());
            }
            return invalid(&err.body_text());
        }
    };
    let Some(reports_root) = bus.reports_root() else {
        return refusal(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            "COORD_REPORTS is not configured",
        );
    };
    match tokio::task::spawn_blocking(move || {
        coord_intake::mockup_sync::store_uploaded_artifact(
            &reports_root,
            &input.slug,
            &input.filename,
            &input.content_base64,
        )
    })
    .await
    {
        Ok(Ok(stored)) => {
            bus.notify_artifact_write();
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "path": stored.path,
                    "file_id": stored.file_id,
                    "bytes": stored.bytes
                })),
            )
                .into_response()
        }
        Ok(Err(coord_intake::mockup_sync::MockupUploadError::InvalidInput(message))) => {
            invalid(&message)
        }
        Ok(Err(err)) => refusal(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            &err.to_string(),
        ),
        Err(_) => refusal(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "artifact upload worker failed",
        ),
    }
}

fn respond_train_mutation(bus: &BusState, reply: &Reply) -> Response {
    if reply.succeeded() {
        bus.notify_train_write();
    }
    respond(reply)
}

/// Pass the engine's JSON through, mapping its error code to an HTTP status.
fn respond(reply: &Reply) -> Response {
    let status = if reply.succeeded() {
        StatusCode::OK
    } else {
        let parsed: Option<Value> = serde_json::from_str(reply.json()).ok();
        match parsed.as_ref().and_then(|v| v["error"].as_str()) {
            Some("invalid_input" | "invalid_json") => StatusCode::BAD_REQUEST,
            Some("not_found") => StatusCode::NOT_FOUND,
            Some("conflict" | "change_id_conflict") => StatusCode::CONFLICT,
            Some("denied") => StatusCode::FORBIDDEN,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        }
    };
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        reply.json().to_owned(),
    )
        .into_response()
}

fn invalid(message: &str) -> Response {
    refusal(StatusCode::BAD_REQUEST, "invalid_input", message)
}

fn refusal(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({"error": code, "message": message}))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn bus_state_with_reports_dir_overrides_env() {
        let dir = PathBuf::from("/tmp/coord-bus-reports-test");
        let state = BusState::new("coord.sqlite".into(), vec!["a".repeat(32)], vec![])
            .with_reports_dir(dir.clone());
        assert_eq!(state.reports_root(), Some(dir));
    }

    #[tokio::test]
    async fn bus_state_invalidator_builders_preserve_fields_and_fire_hooks() {
        let dir = PathBuf::from("/tmp/coord-bus-invalidators-test");
        let artifact_hits = Arc::new(AtomicUsize::new(0));
        let train_hits = Arc::new(AtomicUsize::new(0));
        let ledger_wakeup = Arc::new(tokio::sync::Notify::new());
        let state = BusState::new("coord.sqlite".into(), vec!["a".repeat(32)], vec![])
            .with_artifact_invalidator({
                let hits = Arc::clone(&artifact_hits);
                move || {
                    hits.fetch_add(1, Ordering::AcqRel);
                }
            })
            .with_train_invalidator({
                let hits = Arc::clone(&train_hits);
                move || {
                    hits.fetch_add(1, Ordering::AcqRel);
                }
            })
            .with_ledger_wakeup(Arc::clone(&ledger_wakeup))
            .with_reports_dir(dir.clone());

        assert_eq!(state.reports_root(), Some(dir));
        state.notify_artifact_write();
        state.notify_train_write();
        state.notify_ledger_write();
        ledger_wakeup.notified().await;
        assert_eq!(artifact_hits.load(Ordering::Acquire), 1);
        assert_eq!(train_hits.load(Ordering::Acquire), 1);
    }
}
