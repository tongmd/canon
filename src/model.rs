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
        Ok(())
    }
}

pub fn validate_label(name: &str, value: &str, max: usize) -> Result<()> {
    if value.trim().is_empty() || value.len() > max || value.chars().any(char::is_control) {
        return Err(Error::Invalid(format!(
            "{name} must be nonempty and at most {max} bytes without control characters"
        )));
    }
    Ok(())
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
    #[serde(alias = "revision")]
    pub commit_id: Option<String>,
    pub event_id: Option<String>,
    #[serde(alias = "source_id")]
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
        Ok(())
    }
}
