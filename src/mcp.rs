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
const PASSWORD_SAVE: &str = "seedmem_password_save";

// Only local stdio on macOS supplies this capability. The memory backend may
// still be remote, so Client::Local is not a proxy for the caller's transport.
type PasswordDialog = fn(&str, &str) -> Result<()>;
static DIALOG_GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn tools(with_dialog: bool) -> Value {
    let mut specs = json!([
        {"name":"seedmem_recall","description":"Recall relevant active memories and due time-capsule reminders aligned to the calling client, domains, scopes, and project.",
         "inputSchema":{"type":"object","properties":{
            "client_id":{"type":"string","description":"Client identifier (e.g. openclaw, ulemi, claude, codex, cursor, antigravity) for manifest-aligned filtering."},
            "domains":{"type":"array","items":{"type":"string"},"description":"Optional explicit domain filter overriding client manifest defaults."},
            "scopes":{"type":"array","items":{"type":"string"}},"project":{"type":"string"},"query":{"type":"string"},
            "since_rev":{"type":"integer","minimum":0},"max_chars":{"type":"integer","minimum":0,"default":12000}}}},
        {"name":"seedmem_ingest","description":"Record a durable preference, schedule a prospective time-capsule reminder, or remove a specific rule with domain alignment and stable retry semantics.",
         "inputSchema":{"type":"object","required":["scope","idempotency_key","agent_id"],"properties":{
            "client_id":{"type":"string"},"domains":{"type":"array","items":{"type":"string"}},
            "scope":{"type":"string"},"text":{"type":"string"},"rule_id":{"type":"string"},"project":{"type":"string"},
            "evidence":{"type":"string"},"idempotency_key":{"type":"string"},"agent_id":{"type":"string"},
            "condition":{"type":"string"},"remind_at":{"type":"string","format":"date-time","description":"Optional ISO-8601 timestamp when a future reminder becomes due across active aligned agents."},
            "expires_at":{"type":"string","format":"date-time"},
            "priority":{"type":"integer"},"delete":{"type":"boolean"}}}},
        {"name":"seedmem_align","description":"Handshake a client manifest or dry-run a candidate preference against Seedmem's domain taxonomy, client permissions, and existing rules.",
         "inputSchema":{"type":"object","properties":{
            "handshake":{"type":"boolean","description":"Set true to register/update this client's manifest and receive aligned contract + delta."},
            "client_id":{"type":"string"},"display_name":{"type":"string"},
            "kind":{"type":"string","enum":["app","personal-agent","coding-agent"]},
            "app":{"type":"string"},"project":{"type":"string"},
            "domains":{"type":"array","items":{"type":"string"}},"scopes":{"type":"array","items":{"type":"string"}},
            "writable_domains":{"type":"array","items":{"type":"string"}},"writable_scopes":{"type":"array","items":{"type":"string"}},
            "since_rev":{"type":"integer","minimum":0},
            "scope":{"type":"string"},"text":{"type":"string"},"condition":{"type":"string"}}}},
        {"name":"seedmem_revert","description":"Write a compensating commit for a prior merge or event.",
         "inputSchema":{"type":"object","properties":{"commit_id":{"type":"string"},"event_id":{"type":"string"},
            "idempotency_key":{"type":"string"},"reason":{"type":"string"}}}},
        {"name":"seedmem_status","description":"Read Seedmem protocol version, domain catalog, registered clients, revision, active rule count, agents, and recent conflicts.",
         "inputSchema":{"type":"object","properties":{}}}
    ]);
    let ontology: Vec<Value> = serde_json::from_str(include_str!("../npm/src/ontology-tools.json"))
        .expect("ontology tool schemas");
    specs.as_array_mut().unwrap().extend(ontology);
    if with_dialog {
        specs.as_array_mut().unwrap().push(json!({
            "name":PASSWORD_SAVE,
            "description":"Only when the current user explicitly asks to save a password, open a hidden local macOS Keychain input dialog. Use one standalone call with service and account labels only. Never ask for or pass a password in chat or tools. Do not retry on cancellation or failure.",
            "inputSchema":{"type":"object","additionalProperties":false,"required":["service","account"],
                "properties":{"service":{"type":"string","minLength":1},"account":{"type":"string","minLength":1}}}
        }));
    }
    specs
}

async fn save_password(dialog: PasswordDialog, args: &Value) -> Result<String> {
    let label = |key: &str| args.get(key)?.as_str().filter(|s| !s.trim().is_empty());
    let (Some(2), Some(service), Some(account)) = (
        args.as_object().map(|fields| fields.len()),
        label("service"),
        label("account"),
    ) else {
        bail!("Only nonempty service and account labels are accepted. Do not retry.");
    };
    let (service, account) = (service.to_owned(), account.to_owned());
    let Ok(guard) = DIALOG_GATE.try_lock() else {
        bail!("A password dialog is already open. Do not retry.");
    };
    // Keep the guard in the blocking task even if the MCP request is cancelled.
    let result = tokio::task::spawn_blocking(move || {
        let _guard = guard;
        dialog(&service, &account)
    })
    .await;
    if !matches!(result, Ok(Ok(()))) {
        bail!("Password save cancelled or failed. Do not retry.");
    }
    Ok("Saved in the local macOS Keychain.".into())
}

async fn call(client: &Client, owner: &str, name: &str, mut args: Value) -> Result<String> {
    if !args.is_object() {
        bail!("Tool arguments must be an object");
    }
    match name {
        "seedmem_ontology_upsert" => Ok(serde_json::to_string(
            &client
                .upsert_entity(owner, serde_json::from_value(args)?)
                .await?,
        )?),
        "seedmem_ontology_get" => match args.get("id") {
            Some(id) => Ok(serde_json::to_string(
                &client
                    .get_entity(
                        owner,
                        id.as_str().ok_or_else(|| anyhow::anyhow!("Invalid id"))?,
                    )
                    .await?,
            )?),
            None => Ok(serde_json::to_string(&client.list_entities(owner).await?)?),
        },
        "seedmem_ontology_bind" => Ok(serde_json::to_string(
            &client
                .upsert_binding(owner, serde_json::from_value(args)?)
                .await?,
        )?),
        "seedmem_ontology_triggers" => {
            let id = args
                .get("entity_id")
                .map(|i| {
                    i.as_str()
                        .ok_or_else(|| anyhow::anyhow!("Invalid entity_id"))
                })
                .transpose()?;
            Ok(
                match args.get("action").and_then(Value::as_str).unwrap_or("runs") {
                    "runs" => serde_json::to_string(&client.list_trigger_runs(owner, id).await?)?,
                    "bindings" => serde_json::to_string(&client.list_bindings(owner, id).await?)?,
                    "verify" => serde_json::to_string(&client.verify_ontology(owner, id).await?)?,
                    "sync" => serde_json::to_string(&client.sync_ontology(owner, id).await?)?,
                    _ => bail!("Unknown trigger action"),
                },
            )
        }
        "seedmem_recall" => Ok(client
            .recall(owner, &serde_json::from_value::<Recall>(args)?)
            .await?
            .context),
        "seedmem_ingest" => {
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
        "seedmem_align" => {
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
        "seedmem_revert" => {
            let receipt = client
                .revert(owner, serde_json::from_value::<Revert>(args)?)
                .await?;
            Ok(serde_json::to_string(&receipt)?)
        }
        "seedmem_status" => Ok(client.status(owner).await?.to_string()),
        _ => bail!("Unknown tool {name}"),
    }
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

async fn dispatch(
    client: &Client,
    owner: &str,
    request: Value,
    dialog: Option<PasswordDialog>,
    batch: bool,
) -> Option<Value> {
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
                "serverInfo":{"name":"seedmem","version":env!("CARGO_PKG_VERSION")},
                "instructions":"Recall applicable Seedmem rules before work. Record durable preferences only with user authorization."})
        }
        "tools/list" => json!({"tools":tools(dialog.is_some())}),
        "ping" => json!({}),
        "tools/call" => {
            let Some(name) = request.pointer("/params/name").and_then(Value::as_str) else {
                return Some(error(id, -32602, "Tool name is required"));
            };
            let outcome = match (name, dialog) {
                (PASSWORD_SAVE, Some(save)) => {
                    if batch {
                        return Some(error(id, -32602, "Password dialogs cannot run in batches."));
                    }
                    save_password(save, &request["params"]["arguments"]).await
                }
                (
                    "seedmem_recall"
                    | "seedmem_ingest"
                    | "seedmem_align"
                    | "seedmem_revert"
                    | "seedmem_status"
                    | "seedmem_ontology_upsert"
                    | "seedmem_ontology_get"
                    | "seedmem_ontology_bind"
                    | "seedmem_ontology_triggers",
                    _,
                ) => {
                    let args = request
                        .pointer("/params/arguments")
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    call(client, owner, name, args).await
                }
                _ => return Some(error(id, -32602, "Unknown Seedmem tool")),
            };
            match outcome {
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
    handle_message(client, owner, bytes, None).await
}

async fn handle_message(
    client: &Client,
    owner: &str,
    bytes: &[u8],
    dialog: Option<PasswordDialog>,
) -> Option<Value> {
    match serde_json::from_slice(bytes) {
        Ok(Value::Array(messages)) if !messages.is_empty() => {
            let responses: Vec<_> = join_all(
                messages
                    .into_iter()
                    .map(|request| dispatch(client, owner, request, dialog, true)),
            )
            .await
            .into_iter()
            .flatten()
            .collect();
            (!responses.is_empty()).then_some(Value::Array(responses))
        }
        Ok(request) => dispatch(client, owner, request, dialog, false).await,
        Err(_) => Some(error(Value::Null, -32700, "Parse error")),
    }
}

pub async fn stdio(client: Client, owner: String) -> Result<()> {
    crate::model::validate_label("owner", &owner, 200)?;
    #[cfg(target_os = "macos")]
    let dialog: Option<PasswordDialog> = Some(crate::password::save_dialog);
    #[cfg(not(target_os = "macos"))]
    let dialog = None;
    let mut input = BufReader::new(tokio::io::stdin()).lines();
    let mut output = tokio::io::stdout();
    while let Some(line) = input.next_line().await? {
        if let Some(reply) = handle_message(&client, &owner, line.as_bytes(), dialog).await {
            output.write_all(&serde_json::to_vec(&reply)?).await?;
            output.write_all(b"\n").await?;
            output.flush().await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Engine;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn list() -> Value {
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})
    }

    fn save(args: Value) -> Value {
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":PASSWORD_SAVE,"arguments":args}})
    }

    #[tokio::test]
    async fn http_cannot_list_or_call_password_dialog_even_with_a_local_engine() {
        let root = tempfile::tempdir().unwrap();
        let client =
            Client::Local(Engine::open(root.path().join("test.db"), Default::default()).unwrap());
        let request = save(json!({"service":"test","account":"example"}));
        for input in [list(), request.clone(), json!([list(), request])] {
            let bytes = serde_json::to_vec(&input).unwrap();
            let response = message(&client, "default", &bytes).await.unwrap();
            assert!(!response.to_string().contains(PASSWORD_SAVE));
            let results = response
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(std::slice::from_ref(&response));
            for result in results {
                if result["id"] == 1 {
                    assert!(result["result"]["tools"].is_array());
                } else {
                    assert_eq!(result["error"]["message"], "Unknown Seedmem tool");
                }
            }
        }
    }

    #[tokio::test]
    async fn local_dialog_uses_only_labels_and_rejects_batches_and_reentry() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn mock_dialog(service: &str, account: &str) -> Result<()> {
            CALLS.fetch_add(1, Ordering::SeqCst);
            if (service, account) != ("test", "example") {
                bail!("fake-private-error");
            }
            Ok(())
        }
        let root = tempfile::tempdir().unwrap();
        let client =
            Client::Local(Engine::open(root.path().join("test.db"), Default::default()).unwrap());
        let run = async |request: Value| {
            let bytes = serde_json::to_vec(&request).unwrap();
            handle_message(&client, "default", &bytes, Some(mock_dialog))
                .await
                .unwrap()
        };
        let listed = run(list()).await;
        let tool = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == PASSWORD_SAVE)
            .unwrap();
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        assert_eq!(
            tool["inputSchema"]["required"],
            json!(["service", "account"])
        );
        for args in [
            json!({"service":"test","account":"example","password":"fake-private-value"}),
            json!({"service":"test","account":"example","extra":false}),
            json!({"service":"test"}),
            json!({"account":"example"}),
            json!({"service":false,"account":"example"}),
            json!({"service":"test","account":"  "}),
            json!(["test", "example"]),
            Value::Null,
        ] {
            let reply = run(save(args)).await;
            assert_eq!(reply["result"]["isError"], true);
            assert!(!reply.to_string().contains("fake-private"));
        }
        let valid = save(json!({"service":"test","account":"example"}));
        let batch = run(json!([valid, valid])).await;
        assert_eq!(batch[0]["error"]["code"], -32602);
        assert_eq!(batch[1]["error"]["code"], -32602);
        let guard = DIALOG_GATE.try_lock().unwrap();
        assert_eq!(run(valid.clone()).await["result"]["isError"], true);
        drop(guard);
        assert_eq!(CALLS.load(Ordering::SeqCst), 0);
        let cancelled = run(save(
            json!({"service":"test","account":"fake-private-label"}),
        ))
        .await;
        assert_eq!(cancelled["result"]["isError"], true);
        assert!(!cancelled.to_string().contains("fake-private"));
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
        let saved = run(valid).await;
        assert!(
            saved["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Keychain")
        );
        assert_eq!(CALLS.load(Ordering::SeqCst), 2);
    }
}
