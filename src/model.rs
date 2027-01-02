use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Missing(String),
    #[error("{0}")]
    Stale(String),
    #[error("{0}")]
    Internal(String),
}

pub type Result<T> = std::result::Result<T, Error>;

const PASSWORD_KEYS: &[&str] = &[
    "密码",
    "密碼",
    "口令",
    "password",
    "passwd",
    "passphrase",
    "pwd",
];

/// Guard ordinary memory paths against explicit password assignments and save
/// commands. This is a syntax check, not a classifier for arbitrary secrets.
pub fn contains_password(text: &str) -> bool {
    text.match_indices(['密', '口', 'p', 'P', '/'])
        .any(|(i, _)| {
            let (prefix, rest) = text.split_at(i);
            if let Some(args) = rest.strip_prefix("/seedmem-password") {
                return args.starts_with(char::is_whitespace) && !args.trim().is_empty();
            }
            let Some((key, tail)) = PASSWORD_KEYS.iter().find_map(|key| {
                let (head, tail) = rest.split_at_checked(key.len())?;
                head.eq_ignore_ascii_case(key).then_some((head, tail))
            }) else {
                return false;
            };
            if ["保存", "记住", "記住", "儲存"]
                .iter()
                .any(|verb| prefix.ends_with(verb))
                && tail.starts_with(char::is_whitespace)
                && !tail.trim().is_empty()
            {
                return true;
            }
            // Also cover quoted JSON keys and Markdown labels copied into evidence.
            let value = tail.trim_start_matches(['"', '\'', '`', '*']).trim_start();
            if let Some(rhs) = value.strip_prefix([':', '：', '=', '＝']) {
                return !rhs.trim().is_empty();
            }
            if key.is_ascii() && tail.starts_with(char::is_whitespace) {
                return value
                    .split_once(|c: char| c.is_whitespace() || matches!(c, ':' | '：' | '='))
                    .is_some_and(|(verb, rhs)| {
                        verb.eq_ignore_ascii_case("is") && !rhs.trim().is_empty()
                    });
            }
            if ["是否", "是什么", "是什麼", "是不是", "为什么", "为何"]
                .iter()
                .any(|question| value.starts_with(question))
            {
                return false;
            }
            ["是", "为", "為", "改为", "改成", "设为", "设置为"]
                .iter()
                .any(|verb| {
                    value
                        .strip_prefix(verb)
                        .is_some_and(|rhs| !rhs.trim().is_empty())
                })
        })
}

fn password_error() -> Error {
    Error::Invalid(
        "Password data cannot be used in ordinary Seedmem memory. Use the local password store."
            .into(),
    )
}

pub(crate) fn check_memory_text(text: &str) -> Result<()> {
    if contains_password(text) {
        return Err(password_error());
    }
    Ok(())
}

fn check_memory_fields(fields: &Map<String, Value>) -> Result<()> {
    for (key, value) in fields {
        let field = key.rsplit(['_', '-', '.']).next().unwrap_or_default();
        if PASSWORD_KEYS
            .iter()
            .any(|name| field.eq_ignore_ascii_case(name))
        {
            return Err(password_error());
        }
        check_memory_text(key)?;
        check_memory_json(value)?;
    }
    Ok(())
}

pub(crate) fn check_memory_json(value: &Value) -> Result<()> {
    match value {
        Value::String(text) => check_memory_text(text),
        Value::Object(fields) => check_memory_fields(fields),
        Value::Array(values) => values.iter().try_for_each(check_memory_json),
        _ => Ok(()),
    }
}

pub fn hash(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}

pub fn global() -> String {
    "global".into()
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Upsert,
    Delete,
    Observation,
    Revert,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct IngestEvent {
    pub idempotency_key: String,
    pub agent_id: String,
    #[serde(default = "global")]
    pub scope: String,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub rule_id: Option<String>,
    #[serde(default)]
    pub kind: Kind,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub evidence: String,
    #[serde(default)]
    pub condition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remind_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub attributes: Map<String, Value>,
    #[serde(default)]
    pub active: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub domains: Vec<String>,
}

impl IngestEvent {
    pub fn validate(&self) -> Result<()> {
        for (name, value, max) in [
            ("idempotency_key", self.idempotency_key.as_str(), 512),
            ("agent_id", self.agent_id.as_str(), 200),
            ("scope", self.scope.as_str(), 100),
        ] {
            validate_label(name, value, max)?;
        }
        if let Some(project) = &self.project {
            validate_label("project", project, 200)?;
        }
        if let Some(rule_id) = &self.rule_id {
            validate_label("rule_id", rule_id, 256)?;
        }
        if let Some(client_id) = &self.client_id {
            validate_label("client_id", client_id, 128)?;
        }
        if self.domains.len() > 32 {
            return Err(Error::Invalid(
                "domains may contain at most 32 entries".into(),
            ));
        }
        for domain in &self.domains {
            validate_label("domain", domain, 64)?;
        }
        if self.kind == Kind::Revert || (self.kind == Kind::Delete && self.rule_id.is_none()) {
            return Err(Error::Invalid(
                "Use the revert endpoint for reverts and provide rule_id for deletes".into(),
            ));
        }
        if (self.kind == Kind::Upsert && self.text.trim().is_empty())
            || self.text.len() > 65_536
            || self.evidence.len() > 65_536
            || self
                .condition
                .as_ref()
                .is_some_and(|value| value.len() > 65_536)
        {
            return Err(Error::Invalid(
                "Upserts require text and text fields must fit within 64 KiB".into(),
            ));
        }
        if let (Some(remind), Some(expire)) = (self.remind_at, self.expires_at)
            && expire <= remind
        {
            return Err(Error::Invalid(
                "expires_at must be later than remind_at".into(),
            ));
        }
        check_memory_text(&self.text)?;
        check_memory_text(&self.evidence)?;
        if let Some(condition) = &self.condition {
            check_memory_text(condition)?;
        }
        check_memory_fields(&self.attributes)
    }
}

pub fn validate_label(name: &str, value: &str, max: usize) -> Result<()> {
    if value.trim().is_empty() || value.len() > max || value.chars().any(char::is_control) {
        return Err(Error::Invalid(format!(
            "{name} must be nonempty and at most {max} bytes without control characters"
        )));
    }
    check_memory_text(value)
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Rule {
    pub id: String,
    pub scope: String,
    pub project: Option<String>,
    pub text: String,
    pub evidence: String,
    pub condition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remind_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
    pub priority: i32,
    pub active: bool,
    pub agent_id: String,
    pub source_id: String,
    pub revision: u64,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub attributes: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub domains: Vec<String>,
}

impl Rule {
    pub fn is_active(&self, now: DateTime<Utc>) -> bool {
        self.active && self.expires_at.is_none_or(|end| end > now)
    }

    pub fn is_due(&self, now: DateTime<Utc>) -> bool {
        self.is_active(now) && self.remind_at.is_some_and(|due| due <= now)
    }

    pub fn is_scheduled(&self, now: DateTime<Utc>) -> bool {
        self.is_active(now) && self.remind_at.is_some_and(|due| due > now)
    }

    pub fn effective_domains(&self) -> Vec<String> {
        crate::protocol::infer_rule_domains(self)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Receipt {
    pub revision: u64,
    pub status: String,
    pub rule_id: Option<String>,
    pub commit_id: String,
    pub event_id: String,
    pub conflict_notes: Vec<String>,
    pub latency_us: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effective_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alignment_notes: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Agent {
    pub agent_id: String,
    pub last_seen: DateTime<Utc>,
    pub event_count: u64,
    pub last_revision: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Change {
    pub rule_id: String,
    pub before: Option<Rule>,
    pub after: Option<Rule>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RecordedEvent {
    pub event_id: String,
    pub event: IngestEvent,
    pub changes: Vec<Change>,
    pub receipt: Receipt,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MergeCommit {
    pub commit_id: String,
    pub revision: u64,
    pub kind: String,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub event_count: usize,
    pub agent_ids: Vec<String>,
    pub conflict_notes: Vec<String>,
    pub before_json: Vec<Option<Rule>>,
    pub after_json: Vec<Option<Rule>>,
    pub rule_ids: Vec<String>,
    pub latency_us: u64,
    pub target: Option<String>,
    pub reason: Option<String>,
    #[serde(default)]
    pub events: Vec<RecordedEvent>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Revert {
    pub commit_id: Option<String>,
    pub event_id: Option<String>,
    pub idempotency_key: Option<String>,
    pub reason: Option<String>,
    pub request_id: Option<String>,
}

impl Revert {
    pub fn validate(&self) -> Result<()> {
        let count = [&self.commit_id, &self.event_id, &self.idempotency_key]
            .into_iter()
            .filter(|item| item.is_some())
            .count();
        if let Some(key) = &self.request_id {
            validate_label("request_id", key, 512)?;
        }
        if count != 1 {
            return Err(Error::Invalid(
                "Provide exactly one commit_id, event_id, or idempotency_key".into(),
            ));
        }
        for text in [
            &self.commit_id,
            &self.event_id,
            &self.idempotency_key,
            &self.reason,
        ]
        .into_iter()
        .flatten()
        {
            check_memory_text(text)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod password_tests {
    use super::*;

    #[test]
    fn distinguishes_assignments_from_discussion() {
        for text in [
            "邮箱密码是 fiction-only",
            "密码：\nfiction-only",
            "密碼為fiction-only",
            "DB_PASSWORD = fiction-only",
            "My Password is fiction-only",
            "Password is:fiction-only",
            r#"{"password":"fiction-only"}"#,
            "**密码**: fiction-only",
            "保存密码 example user\nfiction-only",
            "记住密码 example user",
            "/seedmem-password example user\nfiction-only",
        ] {
            assert!(contains_password(text));
        }
        for text in [
            "Seedmem 要支持保存密码",
            "不要保存密码",
            "怎样记住密码？",
            "我的邮箱密码是什么？",
            "密码是否安全？",
            "密码为什么失效了？",
            "密码策略要支持长口令",
            "Password policy",
            "passwordless=true",
            "password_required=true",
        ] {
            assert!(!contains_password(text));
        }
    }
}
