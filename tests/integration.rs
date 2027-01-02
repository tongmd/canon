use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use seedmem::{
    client::{Access, Client},
    engine::Engine,
    hook::{self, Format},
    install, mcp,
    model::{IngestEvent, Revert},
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
    let path = dir.path().join("seedmem.db");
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
        .header("host", "seedmem.test");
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
async fn http_auth_and_batch_contract() {
    let root = tempdir().unwrap();
    let engine = Engine::open(root.path().join("seedmem.db"), Default::default()).unwrap();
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
    let path = root.path().join("seedmem.db");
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
        json!({"jsonrpc":"2.0","method":"tools/call","id":2,"params":{"name":"seedmem_status"}});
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
    assert_eq!(response["result"]["tools"].as_array().unwrap().len(), 9);
    let align_call = json!({
        "jsonrpc": "2.0",
        "method": "tools/call",
        "id": 3,
        "params": {
            "name": "seedmem_align",
            "arguments": {
                "handshake": true,
                "client_id": "betty",
                "since_rev": 0
            }
        }
    });
    let (status, reply) = send(&app, "POST", "/mcp", Some(align_call), true, None).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert!(reply.contains("Muse") && reply.contains("personal-life"));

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
            .contains("Seedmem snapshot rev=1")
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
async fn installer_is_idempotent() {
    let root = tempdir().unwrap();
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
            "- id: llm-pi-ai\n  config:\n    provider: aliyun\n",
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
        binary: root.path().join("a path/seedmem"),
    };
    let report = install::run(&options).unwrap();
    assert!(
        report.changed.len() > 10 && report.backup.unwrap().join(".codex/config.toml").is_file()
    );
    assert!(install::run(&options).unwrap().changed.is_empty());
    let config = std::fs::read_to_string(home.join(".codex/config.toml")).unwrap();
    assert!(config.contains("[mcp_servers.seedmem]") && config.contains("[mcp_servers.other]"));
    assert!(
        home.join(".gemini/config/plugins/seedmem/skills/seedmem/SKILL.md")
            .exists()
    );
    let dsh_web = std::fs::read_to_string(home.join(".dsh/profiles/web/cordis.patch.yml")).unwrap();
    assert!(
        dsh_web.contains("# comment")
            && dsh_web.contains("id: seedmem-context")
            && dsh_web.contains("id: seedmem-mcp")
            && !dsh_web.contains("[]")
    );
    let dsh_headless = std::fs::read_to_string(
        home.join(".local/share/harness-telegram/deepseek/dsh/profiles/headless/cordis.patch.yml"),
    )
    .unwrap();
    assert!(dsh_headless.contains("id: llm-pi-ai") && dsh_headless.contains("id: seedmem-mcp"));
    let options = install::Options {
        remote_mcp: true,
        remote_auth: true,
        ..options
    };
    install::run(&options).unwrap();
    let config =
        std::fs::read_to_string(home.join(".gemini/config/plugins/seedmem/mcp_config.json"))
            .unwrap();
    assert!(config.contains("/mcp?owner=default") && config.contains("Bearer ${SEEDMEM_TOKEN}"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn split_large_batches_and_isolate_owners() {
    let root = tempdir().unwrap();
    let path = root.path().join("seedmem.db");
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
    assert!(matches!(stale, Err(seedmem::model::Error::Stale(_))));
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

#[tokio::test]
async fn client_manifest_handshake_domain_isolation_and_delta_sync() {
    let root = tempdir().unwrap();
    let path = root.path().join("seedmem.db");
    let engine = Engine::open(&path, Default::default()).unwrap();
    let app = server::router(engine, "tong".into(), Some("testing-token".into()));

    // 1. Protocol discovery exposes standard domains and endpoints.
    let (status, proto_raw) = send(&app, "GET", "/v1/protocol", None, true, None).await;
    assert_eq!(status, StatusCode::OK, "{proto_raw}");
    let proto: Value = serde_json::from_str(&proto_raw).unwrap();
    assert_eq!(proto["protocol_version"], 2);
    assert!(
        proto["available_domains"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["id"] == "personal-apps")
    );

    // 2. Seed heterogeneous rules across ops, research, coding, personal-life, ui-taste, ulemi, and benchmark.
    let seed = json!({
        "events": [
            {
                "idempotency_key": "seed/ops",
                "agent_id": "antigravity",
                "scope": "global",
                "domains": ["ops"],
                "text": "访问 测试服务器使用 ssh demo@192.0.2.10"
            },
            {
                "idempotency_key": "seed/arxiv",
                "agent_id": "antigravity",
                "scope": "global",
                "domains": ["research"],
                "text": "投稿 arXiv 分类永远不要选择 cs.AI"
            },
            {
                "idempotency_key": "seed/ui",
                "agent_id": "codex",
                "scope": "global",
                "domains": ["ui-taste"],
                "text": "所有网页都不要使用中点作装饰分隔符"
            },
            {
                "idempotency_key": "seed/betty-rock",
                "agent_id": "codex",
                "scope": "global",
                "domains": ["personal-life", "communication"],
                "text": "Muse 里的助手叫 Betty，Dots 里的助手叫 Rock"
            },
            {
                "idempotency_key": "seed/ulemi-proj",
                "agent_id": "ulemi",
                "client_id": "ulemi",
                "scope": "project",
                "project": "ulemi",
                "text": "打开应用优先展示清单内容，折叠新增表单"
            },
            {
                "idempotency_key": "seed/bench",
                "agent_id": "liveui",
                "scope": "liveui",
                "text": "Saved notes must use AppWorld simple_note prefixed LiveUI演示756"
            }
        ]
    });
    let (status, seed_reply) = send(&app, "POST", "/v1/events/batch", Some(seed), true, None).await;
    assert_eq!(status, StatusCode::OK, "{seed_reply}");

    // 3. Handshake Ulemi, Betty, Rock, and Codex.
    for client_id in ["ulemi", "betty", "rock", "codex"] {
        let (status, hs_raw) = send(
            &app,
            "POST",
            "/v1/handshake",
            Some(json!({"client_id": client_id, "since_rev": 0})),
            true,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{hs_raw}");
        let hs: Value = serde_json::from_str(&hs_raw).unwrap();
        assert_eq!(hs["manifest"]["client_id"], client_id);
        assert!(hs["delta"]["has_changes"].as_bool().unwrap());
    }

    // 4. Ulemi recall receives ONLY ui-taste, communication, and project=ulemi rules (zero ops/arxiv/benchmark!).
    let (status, ulemi_raw) =
        send(&app, "GET", "/v1/memory?client_id=ulemi", None, true, None).await;
    assert_eq!(status, StatusCode::OK, "{ulemi_raw}");
    let ulemi_mem: Value = serde_json::from_str(&ulemi_raw).unwrap();
    let ulemi_ctx = ulemi_mem["context"].as_str().unwrap();
    assert!(ulemi_ctx.contains("不要使用中点"));
    assert!(ulemi_ctx.contains("优先展示清单内容"));
    assert!(!ulemi_ctx.contains("192.0.2.10"));
    assert!(!ulemi_ctx.contains("cs.AI"));
    assert!(!ulemi_ctx.contains("LiveUI演示756"));

    // 5. Betty recall receives personal-life + ui-taste + communication (zero SSH/arXiv/benchmark!).
    let (_, betty_raw) = send(&app, "GET", "/v1/memory?client_id=betty", None, true, None).await;
    let betty_ctx = serde_json::from_str::<Value>(&betty_raw).unwrap()["context"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(betty_ctx.contains("Betty"));
    assert!(!betty_ctx.contains("192.0.2.10"));
    assert!(!betty_ctx.contains("cs.AI"));
    assert!(!betty_ctx.contains("LiveUI演示756"));
    assert!(!betty_ctx.contains("优先展示清单内容"));

    // 6. Codex recall receives ops + arxiv + ui-taste + Betty/Rock, but zero LiveUI演示756 benchmark noise!
    let (_, codex_raw) = send(&app, "GET", "/v1/memory?client_id=codex", None, true, None).await;
    let codex_ctx = serde_json::from_str::<Value>(&codex_raw).unwrap()["context"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(codex_ctx.contains("192.0.2.10"));
    assert!(codex_ctx.contains("cs.AI"));
    assert!(!codex_ctx.contains("LiveUI演示756"));

    // 7. Negotiated alignment & write-boundary guardrail: Ulemi cannot write global ops rules.
    let (status, align_raw) = send(
        &app,
        "POST",
        "/v1/align",
        Some(json!({
            "client_id": "ulemi",
            "scope": "global",
            "domains": ["ops"],
            "text": "Change SSH port"
        })),
        true,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{align_raw}");
    let aligned: Value = serde_json::from_str(&align_raw).unwrap();
    assert_eq!(aligned["allowed"], false);
    assert_eq!(aligned["recommended_scope"], "project");
    assert_eq!(aligned["recommended_project"], "ulemi");

    let (status, forbidden_write) = send(
        &app,
        "POST",
        "/v1/events",
        Some(json!({
            "idempotency_key": "ulemi/bad-global",
            "agent_id": "ulemi",
            "client_id": "ulemi",
            "scope": "global",
            "text": "Overwrite global SSH settings"
        })),
        true,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{forbidden_write}");

    // 8. Delta sync tracks client-relevant additions after base_rev.
    let base_rev = ulemi_mem["revision"].as_u64().unwrap();
    let (status, ok_write) = send(
        &app,
        "POST",
        "/v1/events",
        Some(json!({
            "idempotency_key": "ulemi/new-pref",
            "agent_id": "ulemi",
            "client_id": "ulemi",
            "scope": "project",
            "project": "ulemi",
            "text": "默认不填充虚假示例数据"
        })),
        true,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{ok_write}");
    let (status, sync_raw) = send(
        &app,
        "GET",
        &format!("/v1/sync?client_id=ulemi&since_rev={base_rev}"),
        None,
        true,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sync_raw}");
    let sync: Value = serde_json::from_str(&sync_raw).unwrap();
    assert_eq!(sync["delta"]["has_changes"], true);
    assert_eq!(sync["delta"]["upserted_rules"].as_array().unwrap().len(), 1);

    // 9. Registered client manifests survive Engine restart.
    drop(app);
    let reopened = Engine::open(&path, Default::default()).unwrap();
    let snapshot = reopened.snapshot("tong").unwrap();
    assert!(snapshot.clients.contains_key("ulemi"));
    assert!(snapshot.clients.contains_key("betty"));
    assert!(snapshot.clients.contains_key("rock"));
}

#[tokio::test]
async fn prospective_time_capsule_relay_and_domain_isolation() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("seedmem-time-capsule.db");
    let engine = Engine::open(&path, Default::default()).unwrap();
    let owner = "capsule-user";

    let due_date: chrono::DateTime<chrono::Utc> = "2027-12-20T09:00:00Z".parse().unwrap();
    let before_due: chrono::DateTime<chrono::Utc> = "2027-06-01T09:00:00Z".parse().unwrap();
    let on_due: chrono::DateTime<chrono::Utc> = "2027-12-21T10:00:00Z".parse().unwrap();

    // A rarely opened travel mini-app writes a 1-year reminder and then goes dormant.
    let mut capsule = event(
        "trip-mini-app/passport-renewal",
        "life",
        "Renew passport six months before winter conference travel.",
    );
    capsule.agent_id = "trip-mini-app".into();
    capsule.domains = vec!["personal-life".into()];
    capsule.remind_at = Some(due_date);

    let mut coding_pref = event(
        "codex/cargo-test",
        "coding",
        "Run cargo test before pushing Rust changes.",
    );
    coding_pref.domains = vec!["coding".into()];

    engine
        .ingest_batch(owner, vec![capsule, coding_pref])
        .await
        .unwrap();

    let snapshot = engine.snapshot(owner).unwrap();

    // 1. Six months early: empty or daily-agenda recall in OpenClaw is NOT polluted by future reminders.
    let openclaw_daily = Recall {
        client_id: Some("openclaw".into()),
        query: "today morning schedule".into(),
        ..Default::default()
    };
    let early_mem = snapshot.recall_at(&openclaw_daily, before_due);
    assert!(!early_mem.context.contains("Renew passport"));

    // 2. Six months early: explicit keyword lookup DOES find the scheduled time capsule for OpenClaw,
    //    but NEVER leaks it to Codex (coding domain).
    let openclaw_lookup = Recall {
        client_id: Some("openclaw".into()),
        query: "passport".into(),
        ..Default::default()
    };
    let lookup_mem = snapshot.recall_at(&openclaw_lookup, before_due);
    assert!(
        lookup_mem
            .context
            .contains("[scheduled 2027-12-20, life] Renew passport")
    );

    let ulemi_lookup = Recall {
        client_id: Some("ulemi".into()),
        query: "passport".into(),
        ..Default::default()
    };
    assert!(
        !snapshot
            .recall_at(&ulemi_lookup, before_due)
            .context
            .contains("Renew passport")
    );

    // 3. One year later (due date reached): OpenClaw receives the due reminder at the very top
    //    even when the user never mentions passports, while Ulemi (ui-taste/personal-apps only) stays isolated.
    let due_mem = snapshot.recall_at(&openclaw_daily, on_due);
    assert!(
        due_mem
            .context
            .starts_with("- [due 2027-12-20, life] Renew passport"),
        "Expected due time capsule at top of context, got: {}",
        due_mem.context
    );
    let ulemi_on_due = Recall {
        client_id: Some("ulemi".into()),
        query: String::new(),
        ..Default::default()
    };
    assert!(
        !snapshot
            .recall_at(&ulemi_on_due, on_due)
            .context
            .contains("Renew passport")
    );
}

use seedmem::ontology::{Binding, Entity, Fields, RunStatus};
use std::fs;
const PROJECT: &str = "project/acme-cli";
fn project(id: &str) -> Entity {
    serde_json::from_value(json!({"id":id,"kind":"project","title":"Acme CLI","fields":{"homepage":"old","details":{"name":"Acme"}}})).unwrap()
}
fn binding(id: &str, driver: &str, config: Value) -> Binding {
    serde_json::from_value(json!({"id":id,"entity_id":PROJECT,"driver":driver,"config":config}))
        .unwrap()
}
fn fields(v: Value) -> Fields {
    serde_json::from_value(v).unwrap()
}
async fn listen(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}
fn fixture() -> (tempfile::TempDir, Engine) {
    let dir = tempdir().unwrap();
    let engine = Engine::open(dir.path().join("test.db"), Default::default()).unwrap();
    (dir, engine)
}
fn block(dir: &tempfile::TempDir) -> Binding {
    let path = dir.path().join("README.md");
    fs::write(
        &path,
        "intro\n<!-- seedmem:binding=doc -->\nold\n<!-- /seedmem:binding=doc -->\nend",
    )
    .unwrap();
    binding(
        "doc",
        "file_block",
        json!({"path":path,"template":"{{entity.fields.details.name}} {{entity.fields.homepage}} v{{entity.version}}"}),
    )
}

#[tokio::test]
async fn ontology_multi_target() {
    let (dir, e) = fixture();
    let (tx, mut rx) = tokio::sync::mpsc::channel(2);
    let url = listen(Router::new().route(
        "/",
        axum::routing::post(
            move |headers: axum::http::HeaderMap, axum::Json(body): axum::Json<Value>| async move {
                tx.send((headers, body)).await.unwrap();
            },
        ),
    ))
    .await;
    e.upsert_entity("test", project(PROJECT)).await.unwrap();
    let catalog = dir.path().join("catalog.json");
    fs::write(
        &catalog,
        json!({"publications":[{"id":PROJECT},{"id":"other"}]}).to_string(),
    )
    .unwrap();
    let config = json!({"path":catalog,"operations":[{"path":"site.homepage","value":"{{entity.fields.homepage}}"},{"array_path":"publications","match_key":"id","match_value":"{{entity.id}}","set":{"code":"{{entity.fields.repo}}","url":"{{entity.fields.homepage}}"}}]});
    fs::write(
        dir.path().join("workflow.sh"),
        r#"cat > event.json
printf '%s' "$SEEDMEM_EVENT_JSON" > env.json
echo done
echo detail >&2"#,
    )
    .unwrap();
    for b in [
        block(&dir),
        binding("catalog", "json_patch", config),
        binding(
            "flow",
            "command",
            json!({"cwd":dir.path(),"argv":["sh","workflow.sh"]}),
        ),
        binding("notify", "webhook", json!({"url":url})),
    ] {
        e.upsert_binding("test", b).await.unwrap();
    }
    let changes = fields(json!({"homepage":"https://acme.dev","repo":"acme/cli"}));
    let receipt = e
        .patch_entity_fields("test", PROJECT, changes.clone())
        .await
        .unwrap();
    assert_eq!(receipt.changed_fields, ["homepage", "repo"]);
    assert_eq!(receipt.runs.len(), 4);
    assert!(
        receipt
            .runs
            .iter()
            .all(|r| r.status == RunStatus::Succeeded && r.finished_at.is_some()),
        "{receipt:?}"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("README.md")).unwrap(),
        "intro\n<!-- seedmem:binding=doc -->\nAcme https://acme.dev v2\n<!-- /seedmem:binding=doc -->\nend"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(catalog).unwrap()).unwrap(),
        json!({"site":{"homepage":"https://acme.dev"},"publications":[{"id":PROJECT,"code":"acme/cli","url":"https://acme.dev"},{"id":"other"}]})
    );
    let event = fs::read(dir.path().join("event.json")).unwrap();
    assert_eq!(event, fs::read(dir.path().join("env.json")).unwrap());
    let event: Value = serde_json::from_slice(&event).unwrap();
    let flow = receipt
        .runs
        .iter()
        .find(|r| r.binding_id == "flow")
        .unwrap();
    assert_eq!(
        flow.output,
        json!({"exit_code":0,"stdout":"done\n","stderr":"detail\n"})
    );
    assert_eq!(event["run_id"], flow.run_id);
    let (headers, body) = rx.recv().await.unwrap();
    assert_eq!(headers["x-seedmem-entity"], PROJECT);
    assert_eq!(headers["x-seedmem-event"], "entity.updated");
    let hook = receipt
        .runs
        .iter()
        .find(|r| r.binding_id == "notify")
        .unwrap();
    assert_eq!(headers["x-seedmem-run-id"], hook.run_id);
    assert_eq!(headers["idempotency-key"], hook.idempotency_key);
    assert_eq!(body["before"]["fields"]["homepage"], "old");
    assert_eq!(body["after"], event["after"]);
    assert_eq!(body["after"]["fields"]["repo"], "acme/cli");
    assert_eq!(body["changed_fields"], json!(["homepage", "repo"]));
    assert!(
        e.patch_entity_fields("test", PROJECT, changes)
            .await
            .unwrap()
            .runs
            .is_empty()
    );
    assert_eq!(e.list_trigger_runs("test", None).await.unwrap().len(), 4);
}

#[tokio::test]
async fn ontology_github_cli_waits_for_mock() {
    let (dir, e) = fixture();
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let url = listen(Router::new().route(
        "/repos/acme/cli",
        axum::routing::patch(
            move |headers: axum::http::HeaderMap, axum::Json(body): axum::Json<Value>| async move {
                tx.send((headers, body)).await.unwrap();
            },
        ),
    ))
    .await;
    e.upsert_entity("default", project(PROJECT)).await.unwrap();
    e.upsert_binding("default",binding("github","github_repo",json!({"repo":"acme/cli","api_base":url,"description":"{{entity.title}}","homepage":"{{entity.fields.homepage}}","topics":["{{entity.kind}}"]}))).await.unwrap();
    drop(e);
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_seedmem"))
        .current_dir(dir.path())
        .env_remove("SEEDMEM_URL")
        .env("SEEDMEM_OWNER", "default")
        .env("GITHUB_TOKEN", "mock-token")
        .args([
            "ontology",
            "--db",
            "test.db",
            "entity",
            "set",
            PROJECT,
            "homepage=https://acme.dev",
        ])
        .output()
        .await
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let receipt: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(receipt["runs"][0]["status"], "succeeded", "{receipt}");
    let (headers, body) = rx.try_recv().unwrap();
    assert_eq!(headers["authorization"], "Bearer mock-token");
    assert_eq!(
        body,
        json!({"description":"Acme CLI","homepage":"https://acme.dev","topics":["project"]})
    );
}

#[tokio::test]
async fn ontology_watch_dry_run_verify_and_sync() {
    let (dir, e) = fixture();
    e.upsert_entity("test", project(PROJECT)).await.unwrap();
    let mut b = block(&dir);
    b.mode = seedmem::ontology::TriggerMode::DryRun;
    b.watch_fields = vec!["homepage".into()];
    e.upsert_binding("test", b.clone()).await.unwrap();
    assert!(
        e.patch_entity_fields("test", PROJECT, fields(json!({"repo":"acme/cli"})))
            .await
            .unwrap()
            .runs
            .is_empty()
    );
    let r = e
        .patch_entity_fields("test", PROJECT, fields(json!({"homepage":"acme.dev"})))
        .await
        .unwrap();
    assert_eq!(r.runs[0].status, RunStatus::DryRunOk);
    assert!(
        !fs::read_to_string(dir.path().join("README.md"))
            .unwrap()
            .contains("acme.dev")
    );
    assert!(!e.verify_ontology("test", None).await.unwrap()[0].in_sync);
    b.mode = seedmem::ontology::TriggerMode::Manual;
    e.upsert_binding("test", b).await.unwrap();
    assert!(
        e.patch_entity_fields("test", PROJECT, fields(json!({"homepage":"updated"})))
            .await
            .unwrap()
            .runs
            .is_empty()
    );
    assert_eq!(
        e.sync_ontology("test", Some(PROJECT)).await.unwrap()[0].status,
        RunStatus::Succeeded
    );
    assert!(e.verify_ontology("test", None).await.unwrap()[0].in_sync);
    block(&dir);
    assert!(!e.verify_ontology("test", None).await.unwrap()[0].in_sync);
    e.sync_ontology("test", None).await.unwrap();
    assert!(e.verify_ontology("test", None).await.unwrap()[0].in_sync);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ontology_concurrent_writes() {
    let (dir, e) = fixture();
    let catalog = dir.path().join("catalog.json");
    fs::write(&catalog, "{}").unwrap();
    for n in 0..6 {
        let id = if n == 0 {
            PROJECT.into()
        } else {
            format!("project/acme-{n}")
        };
        e.upsert_entity("test", project(&id)).await.unwrap();
        let mut b = binding(
            &format!("json-{n}"),
            "json_patch",
            json!({"path":catalog,"operations":[{"path":format!("entry{n}.version"),"value":"{{entity.version}}"},{"path":format!("entry{n}.homepage"),"value":"{{entity.fields.homepage}}"}]}),
        );
        b.entity_id = id;
        e.upsert_binding("test", b).await.unwrap();
    }
    e.upsert_binding("test", block(&dir)).await.unwrap();
    let mut jobs = tokio::task::JoinSet::new();
    for entity in e.list_entities("test").unwrap() {
        for i in 0..20 {
            let e = e.clone();
            let id = entity.id.clone();
            jobs.spawn(async move {
                e.patch_entity_fields(
                    "test",
                    &id,
                    fields(json!({"homepage":i,format!("key{i}"):true})),
                )
                .await
                .unwrap()
            });
        }
    }
    let mut versions = std::collections::HashSet::new();
    let mut revisions = std::collections::HashSet::new();
    while let Some(result) = jobs.join_next().await {
        let r = result.unwrap();
        assert!(versions.insert((r.entity.id.clone(), r.entity.version)));
        assert!(revisions.insert(r.revision));
        assert_eq!(r.runs.len(), if r.entity.id == PROJECT { 2 } else { 1 });
        assert!(r.runs.iter().all(|r| r.status == RunStatus::Succeeded));
    }
    assert_eq!(versions.len(), 120);
    let data: Value = serde_json::from_slice(&fs::read(catalog).unwrap()).unwrap();
    for n in 0..6 {
        let id = if n == 0 {
            PROJECT.into()
        } else {
            format!("project/acme-{n}")
        };
        let entity = e.get_entity("test", &id).unwrap();
        assert_eq!(entity.version, 21);
        for i in 0..20 {
            assert_eq!(entity.fields[&format!("key{i}")], true);
        }
        assert_eq!(
            data[format!("entry{n}")],
            json!({"version":21,"homepage":entity.fields["homepage"]})
        );
    }
    assert!(
        e.verify_ontology("test", None)
            .await
            .unwrap()
            .iter()
            .all(|item| item.in_sync)
    );
    let runs = e.list_trigger_runs("test", None).await.unwrap();
    assert_eq!(runs.len(), 140);
    assert_eq!(
        runs.iter()
            .map(|r| &r.idempotency_key)
            .collect::<std::collections::HashSet<_>>()
            .len(),
        140
    );
    for binding in e.list_bindings("test", None).unwrap() {
        assert_eq!(
            runs.iter()
                .filter(|r| r.binding_id == binding.id)
                .map(|r| r.entity_version)
                .collect::<Vec<_>>(),
            (2..=21).rev().collect::<Vec<_>>()
        );
    }
    drop(e);
    let e = Engine::open(dir.path().join("test.db"), Default::default()).unwrap();
    assert_eq!(e.get_entity("test", PROJECT).unwrap().version, 21);
    assert_eq!(e.list_trigger_runs("test", None).await.unwrap().len(), 140);
    assert!(e.wait_for_runs("test").await.unwrap().is_empty());
}
