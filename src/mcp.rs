use crate::{
    client::Client,
    model::{IngestEvent, Kind, Revert},
    protocol::{AlignRequest, HandshakeRequest},
    search::Recall,
};
use anyhow::{Result, bail};
use futures::future::join_all;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use uuid::Uuid;

pub const PROTOCOL: &str = "2025-03-26";

fn tools() -> Value {
    json!([
        {"name":"canon_recall","description":"Recall relevant active memories and due time-capsule reminders aligned to the calling client, domains, scopes, and project.",
         "inputSchema":{"type":"object","properties":{
            "client_id":{"type":"string","description":"Client identifier (e.g. openclaw, ulemi, claude, codex, cursor, antigravity) for manifest-aligned filtering."},
            "domains":{"type":"array","items":{"type":"string"},"description":"Optional explicit domain filter overriding client manifest defaults."},
            "scopes":{"type":"array","items":{"type":"string"}},"project":{"type":"string"},"query":{"type":"string"},
            "since_rev":{"type":"integer","minimum":0},"max_chars":{"type":"integer","minimum":0,"default":12000}}}},
        {"name":"canon_ingest","description":"Record a durable preference, schedule a prospective time-capsule reminder, or remove a specific rule with domain alignment and stable retry semantics.",
         "inputSchema":{"type":"object","required":["scope","idempotency_key","agent_id"],"properties":{
            "client_id":{"type":"string"},"domains":{"type":"array","items":{"type":"string"}},
            "scope":{"type":"string"},"text":{"type":"string"},"rule_id":{"type":"string"},"project":{"type":"string"},
            "evidence":{"type":"string"},"idempotency_key":{"type":"string"},"agent_id":{"type":"string"},
            "condition":{"type":"string"},"remind_at":{"type":"string","format":"date-time","description":"Optional ISO-8601 timestamp when a future reminder becomes due across active aligned agents."},
            "expires_at":{"type":"string","format":"date-time"},
            "priority":{"type":"integer"},"delete":{"type":"boolean"}}}},
        {"name":"canon_align","description":"Handshake a client manifest or dry-run a candidate preference against Canon's domain taxonomy, client permissions, and existing rules.",
         "inputSchema":{"type":"object","properties":{
            "handshake":{"type":"boolean","description":"Set true to register/update this client's manifest and receive aligned contract + delta."},
            "client_id":{"type":"string"},"display_name":{"type":"string"},
            "kind":{"type":"string","enum":["app","personal-agent","coding-agent"]},
            "app":{"type":"string"},"project":{"type":"string"},
            "domains":{"type":"array","items":{"type":"string"}},"scopes":{"type":"array","items":{"type":"string"}},
            "writable_domains":{"type":"array","items":{"type":"string"}},"writable_scopes":{"type":"array","items":{"type":"string"}},
            "since_rev":{"type":"integer","minimum":0},
            "scope":{"type":"string"},"text":{"type":"string"},"condition":{"type":"string"}}}},
        {"name":"canon_revert","description":"Write a compensating commit for a prior merge or event.",
         "inputSchema":{"type":"object","properties":{"commit_id":{"type":"string"},"event_id":{"type":"string"},
            "idempotency_key":{"type":"string"},"reason":{"type":"string"}}}},
        {"name":"canon_status","description":"Read Canon protocol version, domain catalog, registered clients, revision, active rule count, agents, and recent conflicts.",
         "inputSchema":{"type":"object","properties":{}}}
    ])
}

async fn call(client: &Client, owner: &str, name: &str, mut args: Value) -> Result<String> {
    if !args.is_object() {
        bail!("Tool arguments must be an object");
    }
    match name {
        "canon_recall" => Ok(client
            .recall(owner, &serde_json::from_value::<Recall>(args)?)
            .await?
            .context),
        "canon_ingest" => {
            if args.get("delete").and_then(Value::as_bool) == Some(true) {
                args["kind"] = json!(Kind::Delete);
            }
            // Explicit keys allow callers to retry across transports.
            if let Some(object) = args.as_object_mut() {
                object
                    .entry("idempotency_key")
                    .or_insert_with(|| json!(Uuid::new_v4().to_string()));
                object.entry("agent_id").or_insert_with(|| json!("mcp"));
            }
            let receipt = client
                .ingest(owner, serde_json::from_value::<IngestEvent>(args)?)
                .await?;
            Ok(serde_json::to_string(&receipt)?)
        }
        "canon_align" => {
            if args.get("handshake").and_then(Value::as_bool) == Some(true) {
                let request: HandshakeRequest = serde_json::from_value(args)?;
                Ok(serde_json::to_string(
                    &client.handshake(owner, request).await?,
                )?)
            } else if args
                .get("text")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
            {
                let request: AlignRequest = serde_json::from_value(args)?;
                Ok(serde_json::to_string(
                    &client.align(owner, &request).await?,
                )?)
            } else {
                Ok(serde_json::to_string(&client.protocol(owner).await?)?)
            }
        }
        "canon_revert" => {
            let receipt = client
                .revert(owner, serde_json::from_value::<Revert>(args)?)
                .await?;
            Ok(serde_json::to_string(&receipt)?)
        }
        "canon_status" => Ok(client.status(owner).await?.to_string()),
        _ => bail!("Unknown tool {name}"),
    }
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

async fn dispatch(client: &Client, owner: &str, request: Value) -> Option<Value> {
    let id = request.get("id").cloned();
    let method = request.get("method").and_then(Value::as_str);
    if request.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
        || id
            .as_ref()
            .is_some_and(|id| !id.is_string() && !id.is_number() && !id.is_null())
    {
        return Some(error(Value::Null, -32600, "Invalid Request"));
    }
    let Some(method) = method else {
        if id.is_some() && (request.get("result").is_some() ^ request.get("error").is_some()) {
            return None;
        }
        return Some(error(Value::Null, -32600, "Invalid Request"));
    };
    let id = id?;
    let result = match method {
        "initialize" => {
            if request
                .pointer("/params/protocolVersion")
                .and_then(Value::as_str)
                .is_none()
            {
                return Some(error(id, -32602, "Initialize requires protocolVersion"));
            }
            json!({"protocolVersion":PROTOCOL,"capabilities":{"tools":{}},
                "serverInfo":{"name":"canon","version":env!("CARGO_PKG_VERSION")},
                "instructions":"Recall applicable Canon rules before work. Record durable preferences only with user authorization."})
        }
        "tools/list" => json!({"tools":tools()}),
        "ping" => json!({}),
        "tools/call" => {
            let Some(name) = request.pointer("/params/name").and_then(Value::as_str) else {
                return Some(error(id, -32602, "Tool name is required"));
            };
            if !matches!(
                name,
                "canon_recall" | "canon_ingest" | "canon_align" | "canon_revert" | "canon_status"
            ) {
                return Some(error(id, -32602, "Unknown Canon tool"));
            }
            let args = request
                .pointer("/params/arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match call(client, owner, name, args).await {
                Ok(text) => json!({"content":[{"type":"text","text":text}]}),
                Err(error) => {
                    json!({"content":[{"type":"text","text":error.to_string()}],"isError":true})
                }
            }
        }
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

pub async fn message(client: &Client, owner: &str, bytes: &[u8]) -> Option<Value> {
    match serde_json::from_slice(bytes) {
        Ok(Value::Array(messages)) if !messages.is_empty() => {
            let responses: Vec<_> = join_all(
                messages
                    .into_iter()
                    .map(|request| dispatch(client, owner, request)),
            )
            .await
            .into_iter()
            .flatten()
            .collect();
            (!responses.is_empty()).then_some(Value::Array(responses))
        }
        Ok(request) => dispatch(client, owner, request).await,
        Err(_) => Some(error(Value::Null, -32700, "Parse error")),
    }
}

pub async fn stdio(client: Client, owner: String) -> Result<()> {
    crate::model::validate_label("owner", &owner, 200)?;
    let mut input = BufReader::new(tokio::io::stdin()).lines();
    let mut output = tokio::io::stdout();
    while let Some(line) = input.next_line().await? {
        if let Some(reply) = message(&client, &owner, line.as_bytes()).await {
            output.write_all(&serde_json::to_vec(&reply)?).await?;
            output.write_all(b"\n").await?;
            output.flush().await?;
        }
    }
    Ok(())
}
