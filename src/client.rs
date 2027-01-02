use crate::{
    engine::Engine,
    model::{IngestEvent, Receipt, Revert, check_memory_json, check_memory_text},
    protocol::{
        AlignRequest, AlignResult, HandshakeRequest, HandshakeResponse, PROTOCOL_VERSION,
        ProtocolDescriptor, domain_catalog,
    },
    search::{Memory, Recall},
};
use anyhow::{Context, Result, bail};
use reqwest::{Method, Response, Url};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};

#[derive(Clone, clap::Args)]
pub struct Access {
    #[arg(long, default_value_os_t = default_db())]
    pub db: PathBuf,
    #[arg(long, env = "SEEDMEM_URL")]
    pub url: Option<String>,
    #[arg(long, default_value = "default", env = "SEEDMEM_OWNER")]
    pub owner: String,
    #[arg(
        long,
        env = "SEEDMEM_TOKEN",
        conflicts_with = "token_file",
        hide_env_values = true
    )]
    pub token: Option<String>,
    #[arg(long, env = "SEEDMEM_TOKEN_FILE")]
    pub token_file: Option<PathBuf>,
}

pub fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

pub fn default_db() -> PathBuf {
    home().join(".seedmem/seedmem.db")
}

pub fn default_token_file() -> PathBuf {
    home().join(".seedmem/token")
}

impl Access {
    pub fn client(&self) -> Result<Client> {
        match &self.url {
            Some(url) => {
                let token = self.token.clone().or(self
                    .token_file
                    .as_ref()
                    .map(std::fs::read_to_string)
                    .transpose()?);
                Ok(Client::Remote(Remote::new(url, token)?))
            }
            None => Ok(Client::Local(Engine::open(&self.db, Default::default())?)),
        }
    }

    pub async fn recall(&self, request: &Recall) -> Result<Memory> {
        if self.url.is_some() {
            self.client()?.recall(&self.owner, request).await
        } else {
            Engine::recall_local(&self.db, &self.owner, request)
        }
    }
}

#[derive(Clone)]
pub enum Client {
    Local(Engine),
    Remote(Remote),
}

#[derive(Clone)]
pub struct Remote {
    http: reqwest::Client,
    base: Url,
    token: Option<String>,
}

impl Remote {
    pub fn new(url: &str, token: Option<String>) -> Result<Self> {
        let mut base = Url::parse(url.trim_end_matches('/')).context("Invalid Seedmem URL")?;
        if !matches!(base.scheme(), "http" | "https")
            || base.host_str().is_none()
            || base.query().is_some()
            || base.fragment().is_some()
            || !base.username().is_empty()
            || base.password().is_some()
        {
            bail!(
                "Seedmem URL must be an HTTP(S) base URL without credentials or query parameters"
            );
        }
        if let Some(path) = base.path().strip_suffix("/mcp") {
            let path = path.to_owned();
            base.set_path(&path);
        }
        let mut http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none());
        let loopback = base
            .host_str()
            .is_some_and(|host| matches!(host, "localhost" | "127.0.0.1" | "[::1]"));
        let token = token
            .or_else(|| {
                (loopback && base.port() == Some(19510))
                    .then(|| std::fs::read_to_string(default_token_file()).ok())
                    .flatten()
            })
            .map(|value| value.trim().to_string());
        if loopback {
            http = http.no_proxy();
        }
        Ok(Self {
            http: http.build()?,
            base,
            token,
        })
    }

    async fn response(
        &self,
        method: Method,
        path: &str,
        owner: &str,
        query: &[(&str, String)],
        body: Option<Value>,
    ) -> Result<Response> {
        // Check before constructing the URL (including recall GET parameters)
        // or serializing a request for an older or separately managed server.
        check_memory_text(owner)?;
        for (_, text) in query {
            check_memory_text(text)?;
        }
        if let Some(data) = &body {
            check_memory_json(data)?;
        }
        let mut url = self.base.clone();
        url.set_path(&format!(
            "{}{}",
            self.base.path().trim_end_matches('/'),
            path
        ));
        let mut request = self
            .http
            .request(method, url)
            .query(&[("owner", owner)])
            .query(query);
        if path.starts_with("/v1/ontology/") {
            request = request.timeout(Duration::from_secs(120));
        }
        if let Some(token) = &self.token {
            request = request.bearer_auth(token);
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request
            .send()
            .await
            .context("Seedmem server is unavailable")?;
        if !response.status().is_success() {
            let status = response.status();
            let body = response.json::<Value>().await.unwrap_or_default();
            let detail = body
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("request failed");
            bail!("Seedmem returned {status}: {detail}");
        }
        Ok(response)
    }

    async fn json<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        owner: &str,
        query: &[(&str, String)],
        body: Option<Value>,
    ) -> Result<T> {
        self.response(method, path, owner, query, body)
            .await?
            .json()
            .await
            .context("Invalid response from Seedmem")
    }
}

impl Client {
    pub async fn recall(&self, owner: &str, query: &Recall) -> Result<Memory> {
        match self {
            Self::Local(engine) => Ok(engine.recall(owner, query)?),
            Self::Remote(remote) => {
                let mut params = vec![
                    ("scopes", query.scopes.join(",")),
                    ("query", query.query.clone()),
                    ("max_chars", query.max_chars.to_string()),
                ];
                if !query.domains.is_empty() {
                    params.push(("domains", query.domains.join(",")));
                }
                if let Some(client_id) = &query.client_id {
                    params.push(("client_id", client_id.clone()));
                }
                if let Some(since_rev) = query.since_rev {
                    params.push(("since_rev", since_rev.to_string()));
                }
                if let Some(project) = &query.project {
                    params.push(("project", project.clone()));
                }
                remote
                    .json(Method::GET, "/v1/memory", owner, &params, None)
                    .await
            }
        }
    }

    pub async fn ingest(&self, owner: &str, event: IngestEvent) -> Result<Receipt> {
        match self {
            Self::Local(engine) => Ok(engine.ingest(owner, event).await?),
            Self::Remote(remote) => {
                remote
                    .json(
                        Method::POST,
                        "/v1/events",
                        owner,
                        &[],
                        Some(serde_json::to_value(event)?),
                    )
                    .await
            }
        }
    }

    pub async fn revert(&self, owner: &str, request: Revert) -> Result<Receipt> {
        match self {
            Self::Local(engine) => Ok(engine.revert(owner, request).await?),
            Self::Remote(remote) => {
                remote
                    .json(
                        Method::POST,
                        "/v1/revert",
                        owner,
                        &[],
                        Some(serde_json::to_value(request)?),
                    )
                    .await
            }
        }
    }

    pub async fn history(&self, owner: &str, limit: usize) -> Result<Value> {
        match self {
            Self::Local(engine) => Ok(json!({"commits":engine.history(owner,None,limit).await?})),
            Self::Remote(remote) => {
                remote
                    .json(
                        Method::GET,
                        "/v1/merges",
                        owner,
                        &[("limit", limit.to_string())],
                        None,
                    )
                    .await
            }
        }
    }

    pub async fn export(&self, owner: &str, markdown: bool) -> Result<String> {
        match self {
            Self::Local(engine) => {
                let export = engine.export(owner).await?;
                if markdown {
                    Ok(export.markdown())
                } else {
                    Ok(serde_json::to_string_pretty(&export)?)
                }
            }
            Self::Remote(remote) => {
                let format = if markdown { "markdown" } else { "json" };
                Ok(remote
                    .response(
                        Method::GET,
                        "/v1/export",
                        owner,
                        &[("format", format.into())],
                        None,
                    )
                    .await?
                    .text()
                    .await?)
            }
        }
    }

    pub async fn protocol(&self, owner: &str) -> Result<ProtocolDescriptor> {
        match self {
            Self::Local(engine) => Ok(engine.protocol(owner)?),
            Self::Remote(remote) => {
                remote
                    .json(Method::GET, "/v1/protocol", owner, &[], None)
                    .await
            }
        }
    }

    pub async fn handshake(
        &self,
        owner: &str,
        request: HandshakeRequest,
    ) -> Result<HandshakeResponse> {
        match self {
            Self::Local(engine) => Ok(engine.handshake(owner, request).await?),
            Self::Remote(remote) => {
                remote
                    .json(
                        Method::POST,
                        "/v1/handshake",
                        owner,
                        &[],
                        Some(serde_json::to_value(request)?),
                    )
                    .await
            }
        }
    }

    pub async fn align(&self, owner: &str, request: &AlignRequest) -> Result<AlignResult> {
        match self {
            Self::Local(engine) => Ok(engine.align(owner, request)?),
            Self::Remote(remote) => {
                remote
                    .json(
                        Method::POST,
                        "/v1/align",
                        owner,
                        &[],
                        Some(serde_json::to_value(request)?),
                    )
                    .await
            }
        }
    }

    pub async fn status(&self, owner: &str) -> Result<Value> {
        match self {
            Self::Local(engine) => {
                let snapshot = engine.snapshot(owner)?;
                let now = chrono::Utc::now();
                let clients: Vec<_> = snapshot.clients.values().map(|c| (**c).clone()).collect();
                let domains: Vec<_> = domain_catalog().into_iter().map(|d| d.id).collect();
                Ok(json!({
                    "protocol_version": PROTOCOL_VERSION,
                    "revision": snapshot.revision,
                    "active_rule_count": snapshot.rules.iter().filter(|r| r.is_active(now)).count(),
                    "available_domains": domains,
                    "registered_clients": clients,
                    "connected_agents": snapshot.agents,
                    "recent_conflicts": snapshot.recent_conflicts
                }))
            }
            Self::Remote(remote) => {
                let reply: Value = remote.json(Method::POST,"/mcp",owner,&[],Some(json!({
                    "jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"seedmem_status","arguments":{}}
                }))).await?;
                let payload = reply
                    .pointer("/result/content/0/text")
                    .and_then(Value::as_str)
                    .context("Missing Seedmem status payload")?;
                Ok(serde_json::from_str(payload)?)
            }
        }
    }
}

use crate::ontology::*;
impl Client {
    pub async fn upsert_entity(&self, owner: &str, body: Entity) -> Result<EntityReceipt> {
        match self {
            Self::Local(e) => Ok(e.upsert_entity(owner, body).await?),
            Self::Remote(r) => {
                r.json(
                    Method::POST,
                    "/v1/ontology/entities",
                    owner,
                    &[],
                    Some(json!(body)),
                )
                .await
            }
        }
    }
    pub async fn get_entity(&self, owner: &str, id: &str) -> Result<Entity> {
        match self {
            Self::Local(e) => Ok(e.get_entity(owner, id)?),
            Self::Remote(r) => {
                r.json(
                    Method::GET,
                    &format!("/v1/ontology/entities/{}", encode_id(id)?),
                    owner,
                    &[],
                    None,
                )
                .await
            }
        }
    }
    pub async fn list_entities(&self, owner: &str) -> Result<Vec<Entity>> {
        match self {
            Self::Local(e) => Ok(e.list_entities(owner)?),
            Self::Remote(r) => {
                r.json(Method::GET, "/v1/ontology/entities", owner, &[], None)
                    .await
            }
        }
    }
    pub async fn patch_entity_fields(
        &self,
        owner: &str,
        id: &str,
        body: Fields,
    ) -> Result<EntityReceipt> {
        match self {
            Self::Local(e) => Ok(e.patch_entity_fields(owner, id, body).await?),
            Self::Remote(r) => {
                r.json(
                    Method::PATCH,
                    &format!("/v1/ontology/entities/{}", encode_id(id)?),
                    owner,
                    &[],
                    Some(json!(body)),
                )
                .await
            }
        }
    }
    pub async fn delete_entity(&self, owner: &str, id: &str) -> Result<EntityReceipt> {
        match self {
            Self::Local(e) => Ok(e.delete_entity(owner, id).await?),
            Self::Remote(r) => {
                r.json(
                    Method::DELETE,
                    &format!("/v1/ontology/entities/{}", encode_id(id)?),
                    owner,
                    &[],
                    None,
                )
                .await
            }
        }
    }
    pub async fn upsert_binding(&self, owner: &str, body: Binding) -> Result<Binding> {
        match self {
            Self::Local(e) => Ok(e.upsert_binding(owner, body).await?),
            Self::Remote(r) => {
                r.json(
                    Method::POST,
                    "/v1/ontology/bindings",
                    owner,
                    &[],
                    Some(json!(body)),
                )
                .await
            }
        }
    }
    pub async fn list_bindings(
        &self,
        owner: &str,
        entity_id: Option<&str>,
    ) -> Result<Vec<Binding>> {
        match self {
            Self::Local(e) => Ok(e.list_bindings(owner, entity_id)?),
            Self::Remote(r) => {
                r.json(
                    Method::GET,
                    "/v1/ontology/bindings",
                    owner,
                    &entity_id
                        .map(|i| ("entity_id", i.to_string()))
                        .into_iter()
                        .collect::<Vec<_>>(),
                    None,
                )
                .await
            }
        }
    }
    pub async fn delete_binding(&self, owner: &str, id: &str) -> Result<Binding> {
        match self {
            Self::Local(e) => Ok(e.delete_binding(owner, id).await?),
            Self::Remote(r) => {
                r.json(
                    Method::DELETE,
                    &format!("/v1/ontology/bindings/{}", encode_id(id)?),
                    owner,
                    &[],
                    None,
                )
                .await
            }
        }
    }
    pub async fn list_trigger_runs(
        &self,
        owner: &str,
        entity_id: Option<&str>,
    ) -> Result<Vec<TriggerRun>> {
        match self {
            Self::Local(e) => Ok(e.list_trigger_runs(owner, entity_id).await?),
            Self::Remote(r) => {
                r.json(
                    Method::GET,
                    "/v1/ontology/runs",
                    owner,
                    &entity_id
                        .map(|i| ("entity_id", i.to_string()))
                        .into_iter()
                        .collect::<Vec<_>>(),
                    None,
                )
                .await
            }
        }
    }
    pub async fn verify_ontology(
        &self,
        owner: &str,
        entity_id: Option<&str>,
    ) -> Result<Vec<VerifyItem>> {
        match self {
            Self::Local(e) => Ok(e.verify_ontology(owner, entity_id).await?),
            Self::Remote(r) => {
                r.json(
                    Method::GET,
                    "/v1/ontology/verify",
                    owner,
                    &entity_id
                        .map(|i| ("entity_id", i.to_string()))
                        .into_iter()
                        .collect::<Vec<_>>(),
                    None,
                )
                .await
            }
        }
    }
    pub async fn sync_ontology(
        &self,
        owner: &str,
        entity_id: Option<&str>,
    ) -> Result<Vec<TriggerRun>> {
        match self {
            Self::Local(e) => Ok(e.sync_ontology(owner, entity_id).await?),
            Self::Remote(r) => {
                r.json(
                    Method::POST,
                    "/v1/ontology/sync",
                    owner,
                    &entity_id
                        .map(|i| ("entity_id", i.to_string()))
                        .into_iter()
                        .collect::<Vec<_>>(),
                    None,
                )
                .await
            }
        }
    }
}
fn encode_id(id: &str) -> Result<String> {
    check_memory_text(id)?;
    if matches!(id, "" | "." | "..") {
        bail!("Invalid ontology id");
    }
    Ok(id.bytes().map(|b| format!("%{b:02X}")).collect())
}

#[cfg(test)]
mod password_tests {
    use super::*;

    fn event() -> IngestEvent {
        IngestEvent {
            idempotency_key: "example".into(),
            agent_id: "test".into(),
            scope: "global".into(),
            text: "A normal preference".into(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn rejects_ordinary_memory_and_remote_queries_without_echoing_input() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(dir.path().join("test.db"), Default::default()).unwrap();
        // A request sent accidentally will fail with a different error.
        let remote = Remote::new("http://127.0.0.1:0", None).unwrap();
        let sample = "密码：fiction-only";
        let mut bad = event();
        bad.evidence = sample.into();
        assert!(
            engine
                .ingest_batch("test", vec![event(), bad.clone()])
                .await
                .is_err()
        );
        assert_eq!(engine.owner_count(), 0);

        for client in [Client::Local(engine), Client::Remote(remote)] {
            let request = AlignRequest {
                condition: Some(sample.into()),
                text: "A normal preference".into(),
                ..Default::default()
            };
            let mut nested = event();
            nested
                .attributes
                .insert("data".into(), json!([{"passWORD": "fiction-only"}]));
            for err in [
                client.ingest("test", bad.clone()).await.unwrap_err(),
                client.ingest("test", nested).await.unwrap_err(),
                client.align("test", &request).await.unwrap_err(),
            ] {
                assert!(err.to_string().contains("Password data"));
                assert!(!format!("{err:#}").contains("fiction-only"));
            }
            if matches!(client, Client::Remote(_)) {
                let query = Recall {
                    query: sample.into(),
                    ..Default::default()
                };
                let err = client.recall("test", &query).await.unwrap_err();
                assert!(err.to_string().contains("Password data"));
                assert!(!format!("{err:#}").contains("fiction-only"));
            }
        }
    }
}
