//! Canonical entities and immutable events delivered to external bindings.
use crate::model::{Error, check_memory_json, validate_label};
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{io::Write, path::Path, process::Stdio, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub type Fields = Map<String, Value>;
fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Relation {
    pub predicate: String,
    pub target_id: String,
    #[serde(default)]
    pub metadata: Fields,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entity {
    pub id: String,
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub fields: Fields,
    #[serde(default)]
    pub relations: Vec<Relation>,
    #[serde(default)]
    pub version: u64,
    #[serde(default)]
    pub revision: u64,
    #[serde(default = "yes")]
    pub active: bool,
    #[serde(default)]
    pub updated_at: DateTime<Utc>,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DriverKind {
    FileBlock,
    JsonPatch,
    #[serde(rename = "github_repo")]
    GitHubRepo,
    Webhook,
    Command,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TriggerMode {
    #[default]
    Auto,
    DryRun,
    Manual,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Binding {
    pub id: String,
    pub entity_id: String,
    #[serde(default)]
    pub name: String,
    pub driver: DriverKind,
    #[serde(default)]
    pub watch_fields: Vec<String>,
    pub config: Fields,
    #[serde(default)]
    pub mode: TriggerMode,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub updated_at: DateTime<Utc>,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Queued,
    Running,
    Succeeded,
    DryRunOk,
    Failed,
    Skipped,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TriggerRun {
    pub run_id: String,
    pub idempotency_key: String,
    pub entity_id: String,
    pub entity_version: u64,
    pub binding_id: String,
    pub driver: DriverKind,
    pub mode: TriggerMode,
    pub changed_fields: Vec<String>,
    pub status: RunStatus,
    pub summary: String,
    pub output: Value,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct EntityReceipt {
    pub entity: Entity,
    pub revision: u64,
    pub changed_fields: Vec<String>,
    pub runs: Vec<TriggerRun>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct VerifyItem {
    pub binding_id: String,
    pub entity_id: String,
    pub driver: DriverKind,
    pub in_sync: bool,
    pub summary: String,
    pub expected_preview: String,
    pub actual_preview: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Event {
    pub run_id: String,
    pub entity_id: String,
    pub entity_version: u64,
    pub changed_fields: Vec<String>,
    pub before: Option<Entity>,
    pub after: Entity,
    pub binding: Binding,
}

impl Entity {
    pub(crate) fn validate(&self) -> Result<(), Error> {
        validate_label("entity id", &self.id, 512)?;
        validate_label("kind", &self.kind, 128)?;
        check_memory_json(&json!(self))
    }
    pub(crate) fn changes(&self, old: Option<&Self>) -> Vec<String> {
        let mut keys = std::collections::BTreeSet::new();
        for k in self
            .fields
            .keys()
            .chain(old.into_iter().flat_map(|e| e.fields.keys()))
        {
            if self.fields.get(k) != old.and_then(|e| e.fields.get(k)) {
                keys.insert(k.clone());
            }
        }
        for (key, changed) in [
            ("title", old.is_none_or(|e| e.title != self.title)),
            ("kind", old.is_none_or(|e| e.kind != self.kind)),
            ("aliases", old.is_none_or(|e| e.aliases != self.aliases)),
            (
                "relations",
                old.is_none_or(|e| e.relations != self.relations),
            ),
            ("active", old.is_none_or(|e| e.active != self.active)),
        ] {
            if changed {
                keys.insert(key.into());
            }
        }
        keys.into_iter().collect()
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum JsonPatchOp {
    Set {
        path: String,
        value: Value,
    },
    Match {
        array_path: String,
        match_key: String,
        match_value: Value,
        set: Fields,
    },
}
impl Binding {
    pub(crate) fn validate(&self) -> Result<(), Error> {
        validate_label("binding id", &self.id, 512)?;
        check_memory_json(&json!(self))?;
        self.config_check()
            .map_err(|e| Error::Invalid(e.to_string()))
    }
    fn string(&self, key: &str) -> Result<&str> {
        self.config
            .get(key)
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .with_context(|| format!("Missing or invalid {key}"))
    }
    fn config_check(&self) -> Result<()> {
        match self.driver {
            DriverKind::FileBlock => {
                self.string("path")?;
                self.string("template")?;
            }
            DriverKind::JsonPatch => {
                self.string("path")?;
                self.operations()?;
            }
            DriverKind::GitHubRepo => {
                let repo = self.string("repo")?;
                ensure!(
                    repo.split('/').count() == 2
                        && repo.split('/').all(|p| !matches!(p, "" | "." | "..")
                            && p.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))),
                    "Expected owner/name"
                );
                if self.config.contains_key("api_base") {
                    let url = reqwest::Url::parse(self.string("api_base")?)?;
                    ensure!(
                        matches!(
                            url.host_str(),
                            Some("127.0.0.1" | "[::1]" | "localhost" | "api.github.com")
                        ) && (url.scheme() == "https" || url.host_str() != Some("api.github.com")),
                        "Expected GitHub or loopback API"
                    );
                }
            }
            DriverKind::Webhook => {
                reqwest::Url::parse(self.string("url")?)?;
            }
            DriverKind::Command => {
                self.argv()?;
                self.timeout()?;
            }
        }
        Ok(())
    }
    fn timeout(&self) -> Result<Duration> {
        let secs = self
            .config
            .get("timeout_secs")
            .map_or(Some(60), Value::as_u64)
            .context("Invalid timeout_secs")?;
        ensure!(secs > 0 && secs <= 86400, "timeout_secs must be 1..86400");
        Ok(Duration::from_secs(secs))
    }
    fn argv(&self) -> Result<Vec<String>> {
        let args: Vec<String> =
            serde_json::from_value(self.config.get("argv").cloned().unwrap_or_default())?;
        ensure!(!args.is_empty(), "Expected nonempty argv");
        Ok(args)
    }
    fn operations(&self) -> Result<Vec<JsonPatchOp>> {
        Ok(serde_json::from_value(
            self.config.get("operations").cloned().unwrap_or_default(),
        )?)
    }
}

fn lookup<'a>(mut value: &'a Value, path: &str) -> Result<&'a Value> {
    for key in path.split('.') {
        value = value.get(key).with_context(|| format!("Missing {path}"))?;
    }
    Ok(value)
}
fn render(mut template: &str, root: &Value) -> Result<String> {
    let mut output = String::new();
    while let Some((prefix, rest)) = template.split_once("{{") {
        output.push_str(prefix);
        let (name, tail) = rest.split_once("}}").context("Unclosed template")?;
        let val = lookup(root, name.trim())?;
        if let Some(s) = val.as_str() {
            output.push_str(s)
        } else {
            output.push_str(&val.to_string())
        }
        template = tail;
    }
    output.push_str(template);
    Ok(output)
}
fn expand(value: &mut Value, root: &Value) -> Result<()> {
    match value {
        Value::String(s) => {
            if let Some(name) = s
                .strip_prefix("{{")
                .and_then(|s| s.strip_suffix("}}"))
                .filter(|s| !s.contains("}}"))
            {
                *value = lookup(root, name.trim())?.clone();
            } else {
                *s = render(s, root)?;
            }
        }
        Value::Array(list) => {
            for v in list {
                expand(v, root)?;
            }
        }
        Value::Object(map) => {
            for v in map.values_mut() {
                expand(v, root)?;
            }
        }
        _ => (),
    }
    Ok(())
}
fn assign(mut target: &mut Value, path: &str, value: Value) -> Result<()> {
    let mut parts = path.split('.').peekable();
    while let Some(key) = parts.next() {
        ensure!(!key.is_empty(), "Empty JSON key");
        let map = target.as_object_mut().context("Expected JSON object")?;
        if parts.peek().is_none() {
            map.insert(key.into(), value);
            break;
        }
        target = map.entry(key).or_insert_with(|| json!({}));
    }
    Ok(())
}
fn patch(target: &mut Value, op: JsonPatchOp, root: &Value) -> Result<()> {
    match op {
        JsonPatchOp::Set { path, mut value } => {
            expand(&mut value, root)?;
            assign(target, &path, value)?;
        }
        JsonPatchOp::Match {
            array_path,
            match_key,
            mut match_value,
            set,
        } => {
            expand(&mut match_value, root)?;
            let mut array = target;
            if !array_path.is_empty() {
                for k in array_path.split('.') {
                    array = array.get_mut(k).context("Missing array path")?;
                }
            }
            let item = array
                .as_array_mut()
                .context("Expected array")?
                .iter_mut()
                .find(|v| v.get(&match_key) == Some(&match_value))
                .context("No matching array entry")?;
            for (path, mut v) in set {
                expand(&mut v, root)?;
                assign(item, &path, v)?;
            }
        }
    }
    Ok(())
}
fn preview(s: &str) -> String {
    s.chars().take(512).collect()
}
fn file(binding: &Binding, entity: &Entity, write: bool) -> Result<(bool, String, String)> {
    let path = Path::new(binding.string("path")?);
    let original = std::fs::read_to_string(path)?;
    let root = json!({"entity":entity});
    let (updated, same, expected, actual) = if binding.driver == DriverKind::FileBlock {
        let marker = |key: &str, prefix: &str| {
            binding
                .config
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("<!-- {prefix}seedmem:binding={} -->", binding.id))
        };
        let start = marker("start_marker", "");
        let end = marker("end_marker", "/");
        ensure!(
            !start.is_empty()
                && !end.is_empty()
                && original.matches(&start).count() == 1
                && original.matches(&end).count() == 1,
            "Expected one marker pair"
        );
        let (left, tail) = original.split_once(&start).unwrap();
        let (old, right) = tail.split_once(&end).context("Invalid marker order")?;
        let text = render(binding.string("template")?, &root)?;
        let nl = if old.starts_with("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        let new = format!("{nl}{}{nl}", text.trim_end_matches(['\r', '\n']));
        (
            format!("{left}{start}{new}{end}{right}"),
            old == new,
            preview(&new),
            preview(old),
        )
    } else {
        let old: Value = serde_json::from_str(&original)?;
        let mut new = old.clone();
        for op in binding.operations()? {
            patch(&mut new, op, &root)?;
        }
        let text = format!("{}\n", serde_json::to_string_pretty(&new)?);
        let expected = preview(&text);
        (text, new == old, expected, preview(&original))
    };
    if write && !same {
        let mut temp = tempfile::NamedTempFile::new_in(path.parent().context("Missing parent")?)?;
        temp.write_all(updated.as_bytes())?;
        temp.as_file()
            .set_permissions(std::fs::metadata(path)?.permissions())?;
        temp.as_file().sync_all()?;
        temp.persist(path)?;
    }
    Ok((same, expected, actual))
}

async fn capture(mut reader: impl tokio::io::AsyncRead + Unpin) -> Result<String> {
    let mut buf = Vec::new();
    (&mut reader).take(8192).read_to_end(&mut buf).await?;
    tokio::io::copy(&mut reader, &mut tokio::io::sink()).await?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}
async fn command(event: &Event, run: &mut TriggerRun) -> Result<()> {
    let b = &event.binding;
    let argv = b.argv()?;
    let payload = serde_json::to_string(event)?;
    let mut cmd = tokio::process::Command::new(&argv[0]);
    if b.config.contains_key("cwd") {
        cmd.current_dir(b.string("cwd")?);
    }
    let mut child = cmd
        .args(&argv[1..])
        .env("SEEDMEM_EVENT_JSON", &payload)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (status, out, err, _) = tokio::time::timeout(b.timeout()?, async {
        tokio::join!(child.wait(), capture(stdout), capture(stderr), async move {
            let result = input.write_all(payload.as_bytes()).await;
            drop(input);
            result
        })
    })
    .await
    .context("Command timed out")?;
    let status = status?;
    run.output = json!({"exit_code":status.code(),"stdout":out?,"stderr":err?});
    ensure!(status.success(), "Command failed ({status})");
    Ok(())
}
fn github_body(b: &Binding, e: &Entity) -> Result<Value> {
    let mut body = json!({});
    for key in ["description", "homepage", "topics"] {
        if let Some(v) = b.config.get(key) {
            body[key] = v.clone();
        }
    }
    expand(&mut body, &json!({"entity":e}))?;
    Ok(body)
}
fn github_request(
    http: &reqwest::Client,
    b: &Binding,
    method: reqwest::Method,
) -> Result<reqwest::RequestBuilder> {
    let base = b
        .config
        .get("api_base")
        .and_then(Value::as_str)
        .unwrap_or("https://api.github.com");
    let token = std::env::var("GITHUB_TOKEN")
        .or_else(|_| std::env::var("GH_TOKEN"))
        .context("Missing GitHub token")?;
    Ok(http
        .request(
            method,
            format!("{}/repos/{}", base.trim_end_matches('/'), b.string("repo")?),
        )
        .bearer_auth(token)
        .header("Accept", "application/vnd.github+json"))
}
async fn deliver(http: &reqwest::Client, event: Event, run: &mut TriggerRun) -> Result<()> {
    use hmac::{Hmac, Mac};
    let b = &event.binding;
    let dry = b.mode == TriggerMode::DryRun;
    let request = match b.driver {
        DriverKind::FileBlock | DriverKind::JsonPatch => {
            let (same, expected, _) =
                tokio::task::spawn_blocking(move || file(&event.binding, &event.after, !dry))
                    .await??;
            run.output = json!({"changed":!same,"expected_preview":expected});
            return Ok(());
        }
        DriverKind::Command => {
            if !dry {
                command(&event, run).await?;
            }
            return Ok(());
        }
        DriverKind::GitHubRepo => {
            let body = github_body(b, &event.after)?;
            if dry {
                run.output = body;
                return Ok(());
            }
            github_request(http, b, reqwest::Method::PATCH)?.json(&body)
        }
        DriverKind::Webhook => {
            let bytes = serde_json::to_vec(&event)?;
            let mut req = http
                .post(b.string("url")?)
                .header("Content-Type", "application/json")
                .header("X-Seedmem-Event", "entity.updated")
                .header("X-Seedmem-Entity", &event.entity_id)
                .header("X-Seedmem-Run-Id", &run.run_id)
                .header("Idempotency-Key", &run.idempotency_key);
            if b.config.contains_key("secret_env") {
                let secret =
                    std::env::var(b.string("secret_env")?).context("Missing webhook secret")?;
                let mut mac = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes())?;
                mac.update(&bytes);
                req = req.header(
                    "X-Seedmem-Signature",
                    format!("sha256={:x}", mac.finalize().into_bytes()),
                );
            }
            if dry {
                req.build()?;
                return Ok(());
            }
            req.body(bytes)
        }
    };
    let status = request.send().await.map_err(|e| e.without_url())?.status();
    run.output = json!({"status":status.as_u16()});
    ensure!(status.is_success(), "HTTP {status}");
    Ok(())
}

pub(crate) struct Dispatcher {
    permits: tokio::sync::Semaphore,
    locks: dashmap::DashMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>,
    http: reqwest::Client,
}
impl Dispatcher {
    pub fn new() -> Result<Self> {
        Ok(Self {
            permits: tokio::sync::Semaphore::new(16),
            locks: Default::default(),
            http: reqwest::Client::builder()
                .user_agent("seedmem")
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(30))
                .build()?,
        })
    }
    async fn lock(&self, key: String) -> tokio::sync::OwnedMutexGuard<()> {
        let mutex = self.locks.entry(key).or_default().clone();
        mutex.lock_owned().await
    }
    async fn target(&self, b: &Binding) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        let key = match b.driver {
            DriverKind::FileBlock | DriverKind::JsonPatch => {
                let path = Path::new(b.string("path").ok()?);
                format!(
                    "file:{}",
                    tokio::fs::canonicalize(path)
                        .await
                        .unwrap_or_else(|_| path.into())
                        .display()
                )
            }
            DriverKind::GitHubRepo => format!("github:{}", b.string("repo").ok()?.to_lowercase()),
            _ => return None,
        };
        Some(self.lock(key).await)
    }
    pub async fn execute(&self, owner: &str, event: Event, mut run: TriggerRun) -> TriggerRun {
        let _binding = self
            .lock(json!([owner, event.binding.id]).to_string())
            .await;
        let _target = self.target(&event.binding).await;
        let _permit = self.permits.acquire().await.unwrap();
        let result = deliver(&self.http, event, &mut run).await;
        let (status, summary) = match result {
            Ok(()) if run.mode == TriggerMode::DryRun => {
                (RunStatus::DryRunOk, "Dry run completed".to_string())
            }
            Ok(()) => (RunStatus::Succeeded, "Delivered".to_string()),
            Err(e) => (RunStatus::Failed, e.to_string()),
        };
        run.status = status;
        run.summary = summary;
        run.finished_at = Some(Utc::now());
        run
    }
    pub async fn verify(&self, b: Binding, e: Entity) -> VerifyItem {
        let _target = self.target(&b).await;
        let _permit = self.permits.acquire().await.unwrap();
        let mut item = VerifyItem {
            binding_id: b.id.clone(),
            entity_id: e.id.clone(),
            driver: b.driver,
            in_sync: false,
            summary: String::new(),
            expected_preview: String::new(),
            actual_preview: String::new(),
        };
        let result: Result<_> = async {
            match b.driver {
                DriverKind::FileBlock | DriverKind::JsonPatch => {
                    tokio::task::spawn_blocking(move || file(&b, &e, false)).await?
                }
                DriverKind::GitHubRepo => {
                    let expected = github_body(&b, &e)?;
                    let actual: Value = github_request(&self.http, &b, reqwest::Method::GET)?
                        .send()
                        .await?
                        .error_for_status()?
                        .json()
                        .await?;
                    let mut selected = json!({});
                    for key in expected.as_object().unwrap().keys() {
                        selected[key] = actual[key].clone();
                    }
                    Ok((
                        expected == selected,
                        preview(&expected.to_string()),
                        preview(&selected.to_string()),
                    ))
                }
                _ => bail!("Delivery-only binding has no readable state"),
            }
        }
        .await;
        match result {
            Ok((same, expected, actual)) => {
                item.in_sync = same;
                item.summary = if same { "In sync" } else { "Drift detected" }.into();
                item.expected_preview = expected;
                item.actual_preview = actual;
            }
            Err(e) => item.summary = e.to_string(),
        }
        item
    }
}
