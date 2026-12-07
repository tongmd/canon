use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use canon::{
    client::{Access, Client},
    engine::Engine,
    hook::{self, Format},
    install, mcp, migrate,
    model::{IngestEvent, Kind, Revert},
    search::Recall,
    server,
};
use serde_json::{Value, json};
use tempfile::tempdir;
use tower::ServiceExt;

fn event(key: &str, scope: &str, text: &str) -> IngestEvent {
    IngestEvent {
        idempotency_key: key.into(),
        agent_id: "test-agent".into(),
        scope: scope.into(),
        text: text.into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn recall_search_merge_revert_and_reload() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("canon.db");
    let engine = Engine::open(&path, Default::default()).unwrap();
    let owner = "river";
    let mut expired = event("expired", "global", "Old rule");
    expired.expires_at = Some("2000-01-01T00:00:00Z".parse().unwrap());
    let mut project = event("specific", "coding", "Rust SQLite transaction settings");
    project.project = Some("alpha".into());
    let a = event("concise", "writing", "Keep weekly project reports concise.");
    let b = event(
        "detailed",
        "writing",
        "Write detailed weekly project reports.",
    );
    let c = event("similar", "writing", "Keep weekly project reports brief.");
    let receipts = engine
        .ingest_batch(
            owner,
            vec![
                event("pinned", "global", "Use clear language."),
                expired,
                project,
                event("zh", "research", "使用语义检索筛选文献"),
                a,
                b,
                c.clone(),
                c.clone(),
            ],
        )
        .await
        .unwrap();
    assert_eq!(receipts[5].status, "merged_with_conflict");
    assert_ne!(receipts[4].rule_id, receipts[5].rule_id);
    assert_eq!(receipts[4].rule_id, receipts[6].rule_id);
    assert_eq!(receipts[7].status, "already_processed");
    assert_eq!(receipts[6].event_id, receipts[7].event_id);

    let query = Recall {
        scopes: vec!["research".into()],
        query: "语义检索".into(),
        max_chars: 90,
        ..Default::default()
    };
    let memory = engine.recall(owner, &query).unwrap();
    assert_eq!(memory.rules.len(), 2);
    assert_eq!(memory.rules[0].scope, "global");
    assert!(memory.context.contains("语义检索"));
    assert!(!memory.context.contains("Old rule"));
    assert!(engine.recall("other", &query).unwrap().rules.is_empty());
    let scoped = Recall {
        scopes: vec!["coding".into()],
        query: "SQLite transaction".into(),
        project: Some("alpha".into()),
        ..Default::default()
    };
    assert_eq!(engine.recall(owner, &scoped).unwrap().rules.len(), 2);
    assert_eq!(
        engine
            .recall(
                owner,
                &Recall {
                    project: Some("beta".into()),
                    ..scoped
                }
            )
            .unwrap()
            .rules
            .len(),
        1
    );
    assert!(
        engine
            .recall(
                owner,
                &Recall {
                    max_chars: 4,
                    ..query
                }
            )
            .unwrap()
            .context
            .is_empty()
    );

    let now = engine.snapshot(owner).unwrap().revision;
    let undone = engine
        .revert(
            owner,
            Revert {
                event_id: Some(receipts[6].event_id.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(undone.revision, now + 1);
    assert!(
        engine
            .snapshot(owner)
            .unwrap()
            .rules
            .iter()
            .any(|r| r.text.contains("reports concise"))
    );
    assert_eq!(
        engine.ingest(owner, c.clone()).await.unwrap().status,
        "already_processed"
    );
    drop(engine);
    let engine = Engine::open(&path, Default::default()).unwrap();
    assert_eq!(
        engine.ingest(owner, c).await.unwrap().status,
        "already_processed"
    );
    let export = engine.export(owner).await.unwrap();
    assert_eq!(export.revision, now + 1);
    assert_eq!(export.commits[0].kind, "revert");
    assert!(export.markdown().contains("# Merge history"));
    assert_eq!(
        engine
            .snapshot(owner)
            .unwrap()
            .agents
            .iter()
            .find(|a| a.agent_id == "test-agent")
            .unwrap()
            .event_count,
        7
    );
}

async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    auth: bool,
    origin: Option<&str>,
) -> (StatusCode, String) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "canon.test");
    if auth {
        builder = builder.header("authorization", "Bearer testing-token");
    }
    if let Some(origin) = origin {
        builder = builder.header("origin", origin);
    }
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    let reply = app
        .clone()
        .oneshot(
            builder
                .body(body.map_or(Body::empty(), |json| Body::from(json.to_string())))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = reply.status();
    let body = to_bytes(reply.into_body(), 8 * 1024 * 1024).await.unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

#[tokio::test]
async fn http_and_legacy_liveui_contract() {
    let root = tempdir().unwrap();
    let engine = Engine::open(root.path().join("canon.db"), Default::default()).unwrap();
    let app = server::router(engine, "default".into(), Some("testing-token".into()));
    assert_eq!(
        send(&app, "GET", "/health", None, false, None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, "GET", "/v1/memory", None, false, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &app,
            "GET",
            "/v1/memory",
            None,
            true,
            Some("https://evil.test")
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let body = json!({"owner":"liveui-user","operation":"apply","arguments":{
        "rule_id":"ui-custom","scope":"liveui","project":null,"source_id":"liveui/s1","base_revision":"0",
        "text":"Test preference","evidence":"explicit","attributes":{"origin":"liveui","liveui_id":"custom","condition":"When testing","liveui_scope":"global"}
    }});
    let (status, result) = send(
        &app,
        "POST",
        "/v1/memory",
        Some(body.clone()),
        true,
        Some("http://canon.test"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(
        serde_json::from_str::<Value>(&result).unwrap()["revision"],
        "1"
    );
    assert!(
        send(&app, "POST", "/v1/memory", Some(body), true, None)
            .await
            .1
            .contains("already_processed")
    );
    let snapshot = json!({"owner":"liveui-user","operation":"snapshot"});
    let (status, result) = send(
        &app,
        "POST",
        "/v1/memory",
        Some(snapshot.clone()),
        true,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let state: Value = serde_json::from_str(&result).unwrap();
    assert_eq!(state["rules"][0]["id"], "ui-custom");
    assert_eq!(state["rules"][0]["attributes"]["liveui_id"], "custom");
    assert!(state["rules"][0]["updated_at"].is_string());
    let revert = json!({"owner":"liveui-user","operation":"revert","arguments":{
        "source_id":"liveui/s1","request_id":"liveui/r1","base_revision":"1"
    }});
    assert!(
        send(&app, "POST", "/v1/memory", Some(revert.clone()), true, None)
            .await
            .1
            .contains("reverted")
    );
    assert!(
        send(&app, "POST", "/v1/memory", Some(revert), true, None)
            .await
            .1
            .contains("already_processed")
    );
    assert_eq!(
        serde_json::from_str::<Value>(
            &send(&app, "POST", "/v1/memory", Some(snapshot), true, None)
                .await
                .1
        )
        .unwrap()["rules"],
        json!([])
    );
    let history = json!({"owner":"liveui-user","operation":"recall","arguments":{"revision":"1","scopes":["liveui"]}});
    assert!(
        send(&app, "POST", "/v1/memory", Some(history), true, None)
            .await
            .1
            .contains("Test preference")
    );
    let burst = json!({"owner":"river","events":[event("one","global","test river memory"),event("two","coding","observe SQLite")]});
    let (status, body) = send(&app, "POST", "/v1/events/batch", Some(burst), true, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let answer: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(answer["results"].as_array().unwrap().len(), 2);
    let first = answer["results"][0]["rule_id"].as_str().unwrap();
    let (status, _) = send(
        &app,
        "DELETE",
        &format!("/v1/rules/{first}?owner=river"),
        None,
        true,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let export = send(
        &app,
        "GET",
        "/v1/export?owner=river&format=markdown",
        None,
        true,
        None,
    )
    .await;
    assert!(export.1.contains("Merge history") && export.1.contains("test river memory"));
}

#[tokio::test]
async fn mcp_transports_and_hooks() {
    let root = tempdir().unwrap();
    let path = root.path().join("canon.db");
    let engine = Engine::open(&path, Default::default()).unwrap();
    engine
        .ingest(
            "default",
            event("hook", "global", "Follow established naming."),
        )
        .await
        .unwrap();
    let app = server::router(
        engine.clone(),
        "default".into(),
        Some("testing-token".into()),
    );
    let init = json!({"jsonrpc":"2.0","method":"initialize","id":1,"params":{"protocolVersion":"2025-03-26"}});
    let (status, reply) = send(&app, "POST", "/mcp", Some(init.clone()), true, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(reply.contains("2025-03-26"));
    let initialized = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
    let (status, reply) = send(&app, "POST", "/mcp", Some(initialized), true, None).await;
    assert_eq!((status, reply), (StatusCode::ACCEPTED, String::new()));
    assert_eq!(
        send(&app, "GET", "/mcp", None, true, None).await.0,
        StatusCode::METHOD_NOT_ALLOWED
    );
    assert_eq!(
        send(&app, "DELETE", "/mcp", None, true, None).await.0,
        StatusCode::METHOD_NOT_ALLOWED
    );
    let request =
        json!({"jsonrpc":"2.0","method":"tools/call","id":2,"params":{"name":"canon_status"}});
    let (status, reply) = send(&app, "POST", "/mcp", Some(request), true, None).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert!(reply.contains("active_rule_count"));
    let response = mcp::message(
        &Client::Local(engine),
        "default",
        br#"{"jsonrpc":"2.0","id":"list","method":"tools/list"}"#,
    )
    .await
    .unwrap();
    assert_eq!(response["result"]["tools"].as_array().unwrap().len(), 4);

    let access = Access {
        db: path,
        url: None,
        owner: "default".into(),
        token: None,
        token_file: None,
    };
    let output = hook::output(
        Format::Antigravity,
        &access,
        json!({"hookEventName":"PreInvocation","lastUserInput":"帮我修复代码"}),
    )
    .await
    .unwrap();
    assert!(
        output["injectSteps"][0]["systemMessage"]["systemMessage"]
            .as_str()
            .unwrap()
            .contains("Canon · 知我 snapshot rev=1")
    );
    let output = hook::output(Format::Claude, &access, json!({"prompt":"Write a draft"}))
        .await
        .unwrap();
    assert_eq!(
        output["hookSpecificOutput"]["hookEventName"],
        "UserPromptSubmit"
    );
    let output = hook::output(Format::Codex, &access, json!({"prompt":"Write a draft"}))
        .await
        .unwrap();
    assert!(
        output["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .contains("established naming")
    );
    let output = hook::output(Format::Opencode, &access, json!({"prompt":"Write a draft"}))
        .await
        .unwrap();
    assert!(
        output["additionalContext"]
            .as_str()
            .unwrap()
            .contains("established naming")
    );
}

#[tokio::test]
async fn migration_and_installer_are_idempotent() {
    let root = tempdir().unwrap();
    let from = root.path().join("legacy");
    std::fs::create_dir_all(from.join("rules/coding")).unwrap();
    std::fs::create_dir_all(from.join("events")).unwrap();
    let file = from.join("rules/coding/test.md");
    let before = "---\n{\"id\":\"test\",\"scope\":\"coding\",\"attributes\":{\"condition\":\"In tests\"}}\n---\nUse isolated stores.\n";
    std::fs::write(&file, before).unwrap();
    std::fs::write(
        from.join("events/event.json"),
        r#"{"kind":"feedback","source_id":"original","before":null,"after":"legacy"}"#,
    )
    .unwrap();
    let engine = Engine::open(root.path().join("canon.db"), Default::default()).unwrap();
    let first = migrate::run(&engine, &from, "default").await.unwrap();
    assert_eq!(
        (first.rules, first.historical_events, first.imported),
        (1, 1, 2)
    );
    let again = migrate::run(&engine, &from, "default").await.unwrap();
    assert_eq!(again.already_processed, 2);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
    assert_eq!(
        engine.snapshot("default").unwrap().rules[0]
            .condition
            .as_deref(),
        Some("In tests")
    );
    assert_eq!(
        engine
            .export("default")
            .await
            .unwrap()
            .commits
            .iter()
            .flat_map(|c| &c.events)
            .find(|r| r.event.kind == Kind::Observation)
            .unwrap()
            .event
            .attributes["source_id"],
        "original"
    );

    let home = root.path().join("home");
    for (path, contents) in [
        (
            ".codex/config.toml",
            "model = 'sample'\n[mcp_servers.other]\ncommand = 'other'\n",
        ),
        (
            ".claude/settings.json",
            r#"{"permissions":{"defaultMode":"default"}}"#,
        ),
        (".config/opencode/opencode.json", r#"{"theme":"system"}"#),
        (".qwen/settings.json", r#"{"theme":"system"}"#),
        (".dsh/profiles/web/cordis.patch.yml", "# comment\n[]\n"),
        (
            ".local/share/harness-telegram/deepseek/dsh/profiles/headless/cordis.patch.yml",
            "- id: llm-pi-ai\n  config:\n    provider: aliyun\n- insert:\n  - id: recallos-context\n    name: /old/recallos.mjs\n  - id: recallos-mcp\n    name: '@deepseek-ai/dsh-mcp-client'\n",
        ),
    ] {
        let path = home.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }
    let options = install::Options {
        home: home.clone(),
        url: "http://127.0.0.1:19510".into(),
        owner: "default".into(),
        targets: "all".into(),
        remote_mcp: false,
        remote_auth: false,
        token_file: None,
        binary: root.path().join("a path/canon"),
    };
    let report = install::run(&options).unwrap();
    assert!(
        report.changed.len() > 10 && report.backup.unwrap().join(".codex/config.toml").is_file()
    );
    assert!(install::run(&options).unwrap().changed.is_empty());
    let config = std::fs::read_to_string(home.join(".codex/config.toml")).unwrap();
    assert!(config.contains("[mcp_servers.canon]") && config.contains("[mcp_servers.other]"));
    assert!(
        home.join(".gemini/config/plugins/canon/skills/canon-memory/SKILL.md")
            .exists()
    );
    let dsh_web = std::fs::read_to_string(home.join(".dsh/profiles/web/cordis.patch.yml")).unwrap();
    assert!(
        dsh_web.contains("id: canon-context")
            && dsh_web.contains("id: canon-mcp")
            && !dsh_web.contains("[]")
    );
    let dsh_headless = std::fs::read_to_string(
        home.join(".local/share/harness-telegram/deepseek/dsh/profiles/headless/cordis.patch.yml"),
    )
    .unwrap();
    assert!(
        dsh_headless.contains("id: llm-pi-ai")
            && dsh_headless.contains("id: canon-mcp")
            && !dsh_headless.contains("recallos-")
    );
    let options = install::Options {
        remote_mcp: true,
        remote_auth: true,
        ..options
    };
    install::run(&options).unwrap();
    let config =
        std::fs::read_to_string(home.join(".gemini/config/plugins/canon/mcp_config.json")).unwrap();
    assert!(config.contains("/mcp?owner=default") && config.contains("Bearer ${CANON_TOKEN}"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn split_large_batches_and_isolate_owners() {
    let root = tempdir().unwrap();
    let path = root.path().join("canon.db");
    let engine = Engine::open(&path, Default::default()).unwrap();
    assert!(Engine::open(&path, Default::default()).is_err());
    let make_batch = |owner: &str| {
        (0..600)
            .map(|index| {
                let mut event = event(&format!("key/{index}"), "coding", owner);
                event.rule_id = Some("shared-rule-id".into());
                event
            })
            .collect()
    };
    let (first, second) = tokio::join!(
        engine.ingest_batch("first", make_batch("first")),
        engine.ingest_batch("second", make_batch("second")),
    );
    let (first, second) = (first.unwrap(), second.unwrap());
    assert_eq!(first.len(), 600);
    assert_eq!(second.len(), 600);
    assert_ne!(first[0].event_id, second[0].event_id);
    for owner in ["first", "second"] {
        let export = engine.export(owner).await.unwrap();
        assert_eq!(export.rules[0].text, owner);
        assert!(export.commits.len() >= 3);
        assert!(
            export
                .commits
                .iter()
                .all(|commit| commit.event_count <= 256)
        );
        assert_eq!(
            export
                .commits
                .iter()
                .map(|commit| commit.event_count)
                .sum::<usize>(),
            600
        );
    }
    let handle = engine.snapshot("first").unwrap();
    let stale = engine
        .revert(
            "first",
            Revert {
                event_id: Some(first[0].event_id.clone()),
                ..Default::default()
            },
        )
        .await;
    assert!(matches!(stale, Err(canon::model::Error::Stale(_))));
    let latest = engine
        .revert(
            "first",
            Revert {
                commit_id: Some(first[599].commit_id.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(latest.revision, handle.revision + 1);
}
