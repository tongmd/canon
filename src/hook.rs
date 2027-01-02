use crate::{client::Access, search::Recall};
use anyhow::Result;
use serde_json::{Value, json};
use std::{io::Read, path::Path};
use zeroize::{Zeroize, Zeroizing};

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Format {
    Antigravity,
    Claude,
    Codex,
    Opencode,
}

pub const SCOPES: &[(&str, &[&str])] = &[
    (
        "research",
        &[
            "research",
            "paper",
            "experiment",
            "arxiv",
            "literature",
            "ablation",
            "论文",
            "文献",
            "研究",
            "实验",
            "科研",
            "推导",
        ],
    ),
    (
        "coding",
        &[
            "code",
            "coding",
            "implement",
            "rust",
            "python",
            "debug",
            "refactor",
            "test",
            "bug",
            "repository",
            "代码",
            "编程",
            "实现",
            "开发",
            "测试",
            "修复",
            "重构",
        ],
    ),
    (
        "writing",
        &[
            "write",
            "writing",
            "draft",
            "rewrite",
            "polish",
            "translate",
            "edit",
            "撰写",
            "润色",
            "修改",
            "翻译",
            "写作",
            "写一",
        ],
    ),
    ("liveui", &["liveui", "guios", "appworld"]),
    (
        "life",
        &[
            "life", "health", "travel", "food", "dinner", "fitness", "personal", "生活", "健康",
            "旅游", "饮食", "健身", "旅行",
        ],
    ),
];

pub fn scopes(prompt: &str) -> Vec<String> {
    let prompt = prompt.to_lowercase();
    let words: Vec<_> = prompt.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    SCOPES
        .iter()
        .filter(|(_, terms)| {
            terms.iter().any(|term| {
                if term.is_ascii() {
                    words.iter().any(|word| {
                        word == term || word.strip_suffix('s').is_some_and(|word| word == *term)
                    })
                } else {
                    prompt.contains(term)
                }
            })
        })
        .map(|(scope, _)| (*scope).into())
        .collect()
}

fn local_config(cwd: &str) -> (Option<String>, Option<String>) {
    let cwd = Path::new(cwd);
    for path in cwd.ancestors().map(|dir| dir.join(".seedmem.json")) {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let Ok(config) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        let project = config
            .get("project")
            .and_then(Value::as_str)
            .or_else(|| config.pointer("/project/id").and_then(Value::as_str))
            .or_else(|| config.pointer("/project/name").and_then(Value::as_str))
            .filter(|name| !name.trim().is_empty())
            .map(str::to_owned);
        let client_id = config
            .get("client_id")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .map(str::to_owned);
        if project.is_some() || client_id.is_some() {
            return (project, client_id);
        }
    }
    (None, None)
}

fn default_client_id(format: Format) -> &'static str {
    match format {
        Format::Antigravity => "antigravity",
        Format::Claude => "claude",
        Format::Codex => "codex",
        Format::Opencode => "opencode",
    }
}

pub async fn output(format: Format, access: &Access, mut input: Value) -> Result<Value> {
    let event = input
        .get("hook_event_name")
        .or_else(|| input.get("hookEventName"))
        .and_then(Value::as_str);
    let submit = match format {
        Format::Antigravity => event == Some("PreInvocation"),
        Format::Claude | Format::Codex => event == Some("UserPromptSubmit"),
        Format::Opencode => event == Some("chat.message"),
    };
    let prompt = input
        .get("lastUserInput")
        .or_else(|| input.get("prompt"))
        .or_else(|| input.get("text"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if let Some((notice, consume)) = crate::password::hook(prompt, submit) {
        // Never resolve project configuration, remote credentials or search for a password request.
        for key in ["prompt", "lastUserInput", "text"] {
            if let Some(Value::String(value)) = input.get_mut(key) {
                value.zeroize();
            }
        }
        if consume && matches!(format, Format::Claude | Format::Codex) {
            return Ok(json!({"decision":"block", "reason":notice}));
        }
        return Ok(context_output(format, notice));
    }
    let cwd = input
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty());
    let (project, configured_client) = cwd.map(local_config).unwrap_or((None, None));
    let client_id = input
        .get("client_id")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .or(configured_client)
        .or_else(|| Some(default_client_id(format).into()));
    let mut scopes = scopes(prompt);
    // A general prompt should receive globally applicable memories.
    if scopes.is_empty() {
        scopes.push("global".into());
    }
    let request = Recall {
        scopes,
        project,
        client_id,
        // Free-form chat can include an unlabelled password. Automatic remote
        // hooks use the inferred scopes only. Explicit search remains available.
        query: if access.url.is_some() {
            String::new()
        } else {
            prompt.into()
        },
        ..Default::default()
    };
    let memory =
        tokio::time::timeout(std::time::Duration::from_secs(3), access.recall(&request)).await??;
    if memory.context.is_empty() {
        return Ok(json!({}));
    }
    let context = format!(
        "Seedmem snapshot rev={}\n{}",
        memory.revision, memory.context
    );
    Ok(context_output(format, &context))
}

fn context_output(format: Format, context: &str) -> Value {
    match format {
        Format::Antigravity => json!({"injectSteps":[{"systemMessage":{"systemMessage":context}}]}),
        Format::Claude | Format::Codex => {
            json!({"hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":context}})
        }
        Format::Opencode => json!({"additionalContext":context}),
    }
}

pub async fn run(format: Format, access: &Access) {
    let mut input = Zeroizing::new(String::new());
    let parsed = std::io::stdin()
        .take(1024 * 1024)
        .read_to_string(&mut input)
        .ok()
        .and_then(|_| serde_json::from_str(&input).ok());
    input.zeroize();
    let result = if let Some(input) = parsed {
        match output(format, access, input).await {
            Ok(value) => value,
            Err(error) => {
                eprintln!("Seedmem hook: {error:#}");
                json!({})
            }
        }
    } else {
        json!({})
    };
    println!("{result}");
}
