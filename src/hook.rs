use crate::{client::Access, search::Recall};
use anyhow::Result;
use serde_json::{Value, json};
use std::{io::Read, path::Path};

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
    ("liveui", &["liveui", "ulemi", "guios", "appworld"]),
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

fn project(cwd: &str) -> Option<String> {
    let cwd = Path::new(cwd);
    cwd.ancestors()
        .flat_map(|dir| [dir.join(".canon.json"), dir.join(".recallos.json")])
        .find_map(|path| {
            let config = serde_json::from_slice::<Value>(&std::fs::read(path).ok()?).ok()?;
            config
                .get("project")
                .and_then(Value::as_str)
                .or_else(|| config.pointer("/project/id").and_then(Value::as_str))
                .or_else(|| config.pointer("/project/name").and_then(Value::as_str))
                .filter(|name| !name.trim().is_empty())
                .map(str::to_owned)
        })
}

pub async fn output(format: Format, access: &Access, input: Value) -> Result<Value> {
    let prompt = input
        .get("lastUserInput")
        .or_else(|| input.get("prompt"))
        .or_else(|| input.get("text"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let cwd = input
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty());
    let mut scopes = scopes(prompt);
    // A general prompt should receive globally applicable memories.
    if scopes.is_empty() {
        scopes.push("global".into());
    }
    let request = Recall {
        scopes,
        project: cwd.and_then(project),
        query: prompt.into(),
        ..Default::default()
    };
    let memory =
        tokio::time::timeout(std::time::Duration::from_secs(3), access.recall(&request)).await??;
    if memory.context.is_empty() {
        return Ok(json!({}));
    }
    let context = format!(
        "Canon · 知我 snapshot rev={}\n{}",
        memory.revision, memory.context
    );
    Ok(match format {
        Format::Antigravity => json!({"injectSteps":[{"systemMessage":{"systemMessage":context}}]}),
        Format::Claude | Format::Codex => {
            json!({"hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":context}})
        }
        Format::Opencode => json!({"additionalContext":context}),
    })
}

pub async fn run(format: Format, access: &Access) {
    let mut input = String::new();
    let parsed = std::io::stdin()
        .take(1024 * 1024)
        .read_to_string(&mut input)
        .ok()
        .and_then(|_| serde_json::from_str(&input).ok());
    let result = if let Some(input) = parsed {
        match output(format, access, input).await {
            Ok(value) => value,
            Err(error) => {
                eprintln!("Canon hook: {error:#}");
                json!({})
            }
        }
    } else {
        json!({})
    };
    println!("{result}");
}
