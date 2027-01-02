use crate::{
    engine::Engine,
    mcp,
    model::{Error, IngestEvent, Kind, Result, Revert, global},
    protocol::{
        AlignRequest, AlignResult, HandshakeRequest, HandshakeResponse, PROTOCOL_EDITION,
        PROTOCOL_VERSION, ProtocolDescriptor, preset_manifests,
    },
    search::{DEFAULT_MAX_CHARS, Recall},
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{delete, get, post},
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{sync::Arc, time::Instant};
use subtle::ConstantTimeEq;
use uuid::Uuid;

#[derive(Clone)]
struct App {
    engine: Engine,
    token: Option<Arc<str>>,
    default_owner: Arc<str>,
    started: Instant,
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            Self::Invalid(message) => (StatusCode::BAD_REQUEST, message),
            Self::Missing(message) => (StatusCode::NOT_FOUND, message),
            Self::Stale(message) => (StatusCode::UNPROCESSABLE_ENTITY, message),
            Self::Internal(detail) => {
                eprintln!("Seedmem API: {detail}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Seedmem could not complete the request".into(),
                )
            }
        };
        (status, Json(json!({"error":message}))).into_response()
    }
}

pub fn router(engine: Engine, default_owner: String, token: Option<String>) -> Router {
    let state = App {
        engine,
        token: token.map(Arc::from),
        default_owner: Arc::from(default_owner),
        started: Instant::now(),
    };
    let ontology = Router::new()
        .route("/entities", get(list_entities).post(upsert_entity))
        .route(
            "/entities/{entity_id}",
            get(get_entity)
                .patch(patch_entity_fields)
                .delete(delete_entity),
        )
        .route("/bindings", get(list_bindings).post(upsert_binding))
        .route("/bindings/{binding_id}", delete(delete_binding))
        .route("/runs", get(list_trigger_runs))
        .route("/verify", get(verify_ontology))
        .route("/sync", post(sync_ontology));
    let api = Router::new()
        .nest("/v1/ontology", ontology)
        .route("/v1/protocol", get(protocol_info))
        .route("/v1/handshake", post(handshake))
        .route("/v1/clients", get(clients))
        .route(
            "/v1/clients/{client_id}/manifest",
            get(client_manifest).put(put_client_manifest),
        )
        .route("/v1/align", post(align_rule))
        .route("/v1/sync", get(sync_delta))
        .route("/v1/events", post(ingest))
        .route("/v1/events/batch", post(batch))
        .route("/v1/memory", get(recall))
        .route("/v1/rules", get(rules))
        .route("/v1/rules/{rule_id}", delete(delete_rule))
        .route("/v1/merges", get(history))
        .route("/v1/revert", post(revert))
        .route("/v1/agents", get(agents))
        .route("/v1/export", get(export))
        .route(
            "/mcp",
            post(mcp_post).get(mcp_no_stream).delete(mcp_no_stream),
        )
        .route_layer(middleware::from_fn_with_state(state.clone(), authorize))
        .layer(DefaultBodyLimit::max(4 * 1024 * 1024));
    Router::new()
        .route(
            "/",
            get(|| async { Html(include_str!("../web/index.html")) }),
        )
        .route(
            "/index.html",
            get(|| async { Html(include_str!("../web/index.html")) }),
        )
        .route(
            "/assets/seedmem-logo.svg",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/svg+xml")],
                    include_str!("../assets/seedmem-logo.svg"),
                )
            }),
        )
        .route(
            "/favicon.svg",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/svg+xml")],
                    include_str!("../assets/seedmem-logo.svg"),
                )
            }),
        )
        .route(
            "/favicon-96x96.png",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/png")],
                    include_bytes!("../assets/favicon-96x96.png").as_slice(),
                )
            }),
        )
        .route(
            "/apple-touch-icon.png",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/png")],
                    include_bytes!("../assets/seedmem-icon-192.png").as_slice(),
                )
            }),
        )
        .route(
            "/seedmem-banner.png",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/png")],
                    include_bytes!("../assets/seedmem-banner.png").as_slice(),
                )
            }),
        )
        .route(
            "/favicon.ico",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/x-icon")],
                    include_bytes!("../assets/favicon.ico").as_slice(),
                )
            }),
        )
        .route("/health", get(health))
        .merge(api)
        .with_state(state)
}

async fn authorize(State(app): State<App>, request: Request, next: Next) -> Response {
    if app.token.is_none() && request.uri().path().starts_with("/v1/ontology/") {
        return StatusCode::FORBIDDEN.into_response();
    }
    if !valid_origin(request.headers()) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"error":"Origin is not allowed"})),
        )
            .into_response();
    }
    if let Some(token) = &app.token {
        let credential = request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            .and_then(|h| h.strip_prefix("Bearer "));
        if !credential.is_some_and(|given| bool::from(given.as_bytes().ct_eq(token.as_bytes()))) {
            return (
                StatusCode::UNAUTHORIZED,
                [(header::WWW_AUTHENTICATE, "Bearer")],
                Json(json!({"error":"Bearer token required"})),
            )
                .into_response();
        }
    }
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn valid_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Some(host) = headers.get(header::HOST) else {
        return false;
    };
    let origin = origin
        .to_str()
        .ok()
        .and_then(|value| value.parse::<reqwest::Url>().ok());
    origin.is_some_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.path() == "/"
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && host.to_str().is_ok_and(|host| {
                reqwest::Url::parse(&format!("{}://{host}", url.scheme()))
                    .is_ok_and(|expected| expected.origin() == url.origin())
            })
    })
}

impl App {
    fn owner<'a>(&'a self, owner: &'a Option<String>) -> &'a str {
        owner.as_deref().unwrap_or(&self.default_owner)
    }
}

#[derive(Default, Deserialize)]
struct Params {
    entity_id: Option<String>,
    owner: Option<String>,
    scopes: Option<String>,
    domains: Option<String>,
    client_id: Option<String>,
    since_rev: Option<u64>,
    project: Option<String>,
    query: Option<String>,
    max_chars: Option<usize>,
    include_inactive: Option<bool>,
    limit: Option<usize>,
    before: Option<u64>,
    format: Option<String>,
}

async fn health(State(app): State<App>) -> Json<Value> {
    Json(
        json!({"status":"ok","service":"seedmem","version":env!("CARGO_PKG_VERSION"),
        "protocol_version":PROTOCOL_VERSION,"protocol_edition":PROTOCOL_EDITION,
        "owners":app.engine.owner_count(),"uptime_ms":app.started.elapsed().as_millis()}),
    )
}

async fn protocol_info(
    State(app): State<App>,
    Query(params): Query<Params>,
) -> Result<Json<ProtocolDescriptor>> {
    Ok(Json(app.engine.protocol(app.owner(&params.owner))?))
}

#[derive(Deserialize)]
struct HandshakeBody {
    owner: Option<String>,
    #[serde(flatten)]
    request: HandshakeRequest,
}

async fn handshake(
    State(app): State<App>,
    Query(params): Query<Params>,
    Json(body): Json<HandshakeBody>,
) -> Result<Json<HandshakeResponse>> {
    let owner_opt = body.owner.or(params.owner);
    Ok(Json(
        app.engine
            .handshake(app.owner(&owner_opt), body.request)
            .await?,
    ))
}

#[derive(Default, Deserialize)]
struct ManifestBody {
    owner: Option<String>,
    display_name: Option<String>,
    kind: Option<crate::protocol::ClientKind>,
    app: Option<String>,
    project: Option<String>,
    domains: Option<Vec<String>>,
    scopes: Option<Vec<String>>,
    writable_domains: Option<Vec<String>>,
    writable_scopes: Option<Vec<String>>,
    protocol_version: Option<u32>,
    since_rev: Option<u64>,
    capabilities: Option<Vec<String>>,
}

async fn put_client_manifest(
    State(app): State<App>,
    Path(client_id): Path<String>,
    Query(params): Query<Params>,
    Json(body): Json<ManifestBody>,
) -> Result<Json<HandshakeResponse>> {
    let owner_opt = body.owner.or(params.owner);
    let request = HandshakeRequest {
        client_id,
        display_name: body.display_name,
        kind: body.kind,
        app: body.app,
        project: body.project,
        domains: body.domains,
        scopes: body.scopes,
        writable_domains: body.writable_domains,
        writable_scopes: body.writable_scopes,
        protocol_version: body.protocol_version,
        since_rev: body.since_rev,
        capabilities: body.capabilities,
    };
    Ok(Json(
        app.engine.handshake(app.owner(&owner_opt), request).await?,
    ))
}

async fn client_manifest(
    State(app): State<App>,
    Path(client_id): Path<String>,
    Query(params): Query<Params>,
) -> Result<Json<Value>> {
    let snapshot = app.engine.snapshot(app.owner(&params.owner))?;
    let registered = snapshot
        .clients
        .contains_key(&client_id.to_ascii_lowercase());
    let manifest = snapshot
        .resolve_client(&client_id)
        .ok_or_else(|| Error::Missing(format!("Client '{client_id}' is not registered")))?;
    Ok(Json(json!({
        "revision": snapshot.revision,
        "registered": registered,
        "manifest": manifest
    })))
}

async fn clients(State(app): State<App>, Query(params): Query<Params>) -> Result<Json<Value>> {
    let snapshot = app.engine.snapshot(app.owner(&params.owner))?;
    let registered: Vec<_> = snapshot.clients.values().map(|c| (**c).clone()).collect();
    let presets = preset_manifests();
    Ok(Json(json!({
        "revision": snapshot.revision,
        "protocol_version": PROTOCOL_VERSION,
        "registered": registered,
        "presets": presets
    })))
}

#[derive(Deserialize)]
struct AlignBody {
    owner: Option<String>,
    #[serde(flatten)]
    request: AlignRequest,
}

async fn align_rule(
    State(app): State<App>,
    Query(params): Query<Params>,
    Json(body): Json<AlignBody>,
) -> Result<Json<AlignResult>> {
    let owner_opt = body.owner.or(params.owner);
    Ok(Json(
        app.engine.align(app.owner(&owner_opt), &body.request)?,
    ))
}

async fn sync_delta(State(app): State<App>, Query(params): Query<Params>) -> Result<Json<Value>> {
    let owner = app.owner(&params.owner);
    let snapshot = app.engine.snapshot(owner)?;
    let since = params.since_rev.unwrap_or(0);
    let request = recall_from_params(&params);
    let delta = snapshot.delta_for(&request, since, Utc::now());
    let manifest = request
        .client_id
        .as_deref()
        .and_then(|id| snapshot.resolve_client(id));
    Ok(Json(json!({
        "protocol_version": PROTOCOL_VERSION,
        "revision": snapshot.revision,
        "client_id": manifest.as_ref().map(|m| &m.client_id).or(request.client_id.as_ref()),
        "manifest_revision": manifest.as_ref().map(|m| m.manifest_revision),
        "delta": delta
    })))
}

#[derive(Deserialize)]
struct EventBody {
    owner: Option<String>,
    #[serde(flatten)]
    event: IngestEvent,
}

async fn ingest(
    State(app): State<App>,
    Query(params): Query<Params>,
    Json(body): Json<EventBody>,
) -> Result<Json<crate::model::Receipt>> {
    Ok(Json(
        app.engine
            .ingest(app.owner(&body.owner.or(params.owner)), body.event)
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Batch {
    Object {
        owner: Option<String>,
        events: Vec<IngestEvent>,
    },
    Array(Vec<IngestEvent>),
}

async fn batch(
    State(app): State<App>,
    Query(params): Query<Params>,
    Json(body): Json<Batch>,
) -> Result<Json<Value>> {
    let (owner, events) = match body {
        Batch::Object { owner, events } => (owner.or(params.owner), events),
        Batch::Array(events) => (params.owner, events),
    };
    if events.is_empty() || events.len() > 4096 {
        return Err(Error::Invalid("Supply between 1 and 4096 events".into()));
    }
    let owner = app.owner(&owner);
    let receipts = app.engine.ingest_batch(owner, events).await?;
    Ok(Json(
        json!({"revision":app.engine.snapshot(owner)?.revision,"results":receipts}),
    ))
}

fn split_csv(raw: Option<&str>) -> Vec<String> {
    raw.unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn recall_from_params(params: &Params) -> Recall {
    Recall {
        scopes: split_csv(params.scopes.as_deref()),
        domains: split_csv(params.domains.as_deref()),
        client_id: params.client_id.clone(),
        since_rev: params.since_rev,
        project: params.project.clone(),
        query: params.query.clone().unwrap_or_default(),
        max_chars: params.max_chars.unwrap_or(DEFAULT_MAX_CHARS),
    }
}

async fn recall(
    State(app): State<App>,
    Query(params): Query<Params>,
) -> Result<Json<crate::search::Memory>> {
    let request = recall_from_params(&params);
    Ok(Json(app.engine.recall(app.owner(&params.owner), &request)?))
}

async fn rules(State(app): State<App>, Query(params): Query<Params>) -> Result<Json<Value>> {
    let snapshot = app.engine.snapshot(app.owner(&params.owner))?;
    let now = Utc::now();
    let domain_filter = split_csv(params.domains.as_deref());
    let rules: Vec<_> = snapshot
        .rules
        .iter()
        .filter(|r| params.include_inactive == Some(true) || r.is_active(now))
        .filter(|r| {
            if domain_filter.is_empty() {
                true
            } else {
                let effective = r.effective_domains();
                effective
                    .iter()
                    .any(|d| d == "all" || domain_filter.contains(d))
            }
        })
        .map(|r| {
            let mut val = serde_json::to_value(r.as_ref()).unwrap_or_default();
            if let Some(obj) = val.as_object_mut()
                && obj
                    .get("domains")
                    .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
            {
                obj.insert("domains".into(), json!(r.effective_domains()));
            }
            val
        })
        .collect();
    Ok(Json(
        json!({"owner":app.owner(&params.owner),"revision":snapshot.revision,"protocol_version":PROTOCOL_VERSION,"rules":rules}),
    ))
}

async fn delete_rule(
    State(app): State<App>,
    Query(params): Query<Params>,
    Path(rule_id): Path<String>,
) -> Result<Json<crate::model::Receipt>> {
    let owner = app.owner(&params.owner);
    if !app
        .engine
        .snapshot(owner)?
        .rules
        .iter()
        .any(|r| r.id == rule_id && r.active)
    {
        return Err(Error::Missing("Active rule was not found".into()));
    }
    Ok(Json(
        app.engine
            .ingest(
                owner,
                IngestEvent {
                    idempotency_key: Uuid::new_v4().to_string(),
                    agent_id: "dashboard".into(),
                    scope: global(),
                    rule_id: Some(rule_id),
                    kind: Kind::Delete,
                    ..Default::default()
                },
            )
            .await?,
    ))
}

async fn history(State(app): State<App>, Query(params): Query<Params>) -> Result<Json<Value>> {
    let commits = app
        .engine
        .history(
            app.owner(&params.owner),
            params.before,
            params.limit.unwrap_or(30),
        )
        .await?;
    Ok(Json(json!({"commits":commits})))
}

#[derive(Deserialize)]
struct RevertBody {
    owner: Option<String>,
    #[serde(flatten)]
    request: Revert,
}

async fn revert(
    State(app): State<App>,
    Query(params): Query<Params>,
    Json(body): Json<RevertBody>,
) -> Result<Json<crate::model::Receipt>> {
    Ok(Json(
        app.engine
            .revert(app.owner(&body.owner.or(params.owner)), body.request)
            .await?,
    ))
}

async fn agents(State(app): State<App>, Query(params): Query<Params>) -> Result<Json<Value>> {
    let snapshot = app.engine.snapshot(app.owner(&params.owner))?;
    Ok(Json(
        json!({"revision":snapshot.revision,"agents":snapshot.agents}),
    ))
}

async fn export(State(app): State<App>, Query(params): Query<Params>) -> Result<Response> {
    let document = app.engine.export(app.owner(&params.owner)).await?;
    match params.format.as_deref().unwrap_or("json") {
        "json" => Ok((
            [(
                header::CONTENT_DISPOSITION,
                "attachment; filename=seedmem.json",
            )],
            Json(document),
        )
            .into_response()),
        "md" | "markdown" => Ok((
            [
                (header::CONTENT_TYPE, "text/markdown; charset=utf-8"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=seedmem.md",
                ),
            ],
            document.markdown(),
        )
            .into_response()),
        _ => Err(Error::Invalid("Use format=json or format=markdown".into())),
    }
}

async fn mcp_post(
    State(app): State<App>,
    Query(params): Query<Params>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if headers
        .get(header::CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .is_none_or(|h| {
            !h.split(';')
                .next()
                .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("application/json"))
        })
    {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    }
    if app.token.is_none()
        && let Ok(payload) = serde_json::from_slice::<Value>(&body)
    {
        let requests = payload
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(std::slice::from_ref(&payload));
        if requests.iter().any(|r| {
            r.pointer("/params/name")
                .and_then(Value::as_str)
                .is_some_and(|s| s.starts_with("seedmem_ontology_"))
        }) {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    let client = crate::client::Client::Local(app.engine);
    let owner = params.owner.as_deref().unwrap_or(&app.default_owner);
    if let Err(error) = crate::model::validate_label("owner", owner, 200) {
        return error.into_response();
    }
    match mcp::message(&client, owner, &body).await {
        Some(reply) => {
            let accept = headers
                .get(header::ACCEPT)
                .and_then(|h| h.to_str().ok())
                .unwrap_or("*/*");
            if !accept.contains("application/json")
                && !accept.contains("*/*")
                && accept.contains("text/event-stream")
            {
                (
                    [(header::CONTENT_TYPE, "text/event-stream")],
                    format!("event: message\ndata: {reply}\n\n"),
                )
                    .into_response()
            } else {
                Json(reply).into_response()
            }
        }
        None => StatusCode::ACCEPTED.into_response(),
    }
}

async fn mcp_no_stream() -> impl IntoResponse {
    (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST")])
}

use crate::ontology::*;
async fn upsert_entity(
    State(app): State<App>,
    Query(params): Query<Params>,
    Json(body): Json<Entity>,
) -> Result<Json<EntityReceipt>> {
    Ok(Json(
        app.engine
            .upsert_entity(app.owner(&params.owner), body)
            .await?,
    ))
}
async fn get_entity(
    State(app): State<App>,
    Query(params): Query<Params>,
    Path(id): Path<String>,
) -> Result<Json<Entity>> {
    Ok(Json(app.engine.get_entity(app.owner(&params.owner), &id)?))
}
async fn list_entities(
    State(app): State<App>,
    Query(params): Query<Params>,
) -> Result<Json<Vec<Entity>>> {
    Ok(Json(app.engine.list_entities(app.owner(&params.owner))?))
}
async fn patch_entity_fields(
    State(app): State<App>,
    Query(params): Query<Params>,
    Path(id): Path<String>,
    Json(body): Json<Fields>,
) -> Result<Json<EntityReceipt>> {
    Ok(Json(
        app.engine
            .patch_entity_fields(app.owner(&params.owner), &id, body)
            .await?,
    ))
}
async fn delete_entity(
    State(app): State<App>,
    Query(params): Query<Params>,
    Path(id): Path<String>,
) -> Result<Json<EntityReceipt>> {
    Ok(Json(
        app.engine
            .delete_entity(app.owner(&params.owner), &id)
            .await?,
    ))
}
async fn upsert_binding(
    State(app): State<App>,
    Query(params): Query<Params>,
    Json(body): Json<Binding>,
) -> Result<Json<Binding>> {
    Ok(Json(
        app.engine
            .upsert_binding(app.owner(&params.owner), body)
            .await?,
    ))
}
async fn list_bindings(
    State(app): State<App>,
    Query(params): Query<Params>,
) -> Result<Json<Vec<Binding>>> {
    Ok(Json(app.engine.list_bindings(
        app.owner(&params.owner),
        params.entity_id.as_deref(),
    )?))
}
async fn delete_binding(
    State(app): State<App>,
    Query(params): Query<Params>,
    Path(id): Path<String>,
) -> Result<Json<Binding>> {
    Ok(Json(
        app.engine
            .delete_binding(app.owner(&params.owner), &id)
            .await?,
    ))
}
async fn list_trigger_runs(
    State(app): State<App>,
    Query(params): Query<Params>,
) -> Result<Json<Vec<TriggerRun>>> {
    Ok(Json(
        app.engine
            .list_trigger_runs(app.owner(&params.owner), params.entity_id.as_deref())
            .await?,
    ))
}
async fn verify_ontology(
    State(app): State<App>,
    Query(params): Query<Params>,
) -> Result<Json<Vec<VerifyItem>>> {
    Ok(Json(
        app.engine
            .verify_ontology(app.owner(&params.owner), params.entity_id.as_deref())
            .await?,
    ))
}
async fn sync_ontology(
    State(app): State<App>,
    Query(params): Query<Params>,
) -> Result<Json<Vec<TriggerRun>>> {
    Ok(Json(
        app.engine
            .sync_ontology(app.owner(&params.owner), params.entity_id.as_deref())
            .await?,
    ))
}
