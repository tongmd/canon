use crate::{
    engine::Engine,
    model::{IngestEvent, Kind, global, hash},
};
use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

#[derive(Default, Serialize)]
pub struct Report {
    pub rules: usize,
    pub historical_events: usize,
    pub imported: usize,
    pub already_processed: usize,
}

fn paths(root: &Path, extension: &str, results: &mut Vec<PathBuf>) -> Result<()> {
    if !root.is_dir() {
        return Ok(());
    }
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            paths(&path, extension, results)?;
        }
        if kind.is_file() && path.extension().and_then(|value| value.to_str()) == Some(extension) {
            results.push(path);
        }
    }
    Ok(())
}

fn markdown(content: &str) -> Result<(Map<String, Value>, &str)> {
    if let Some(block) = content.strip_prefix("---\n") {
        let (header, text) = block
            .split_once("\n---\n")
            .context("Unterminated RecallOS metadata")?;
        let metadata =
            serde_json::from_str(header).context("RecallOS metadata must be a JSON object")?;
        Ok((metadata, text.trim()))
    } else {
        Ok((Map::new(), content.trim()))
    }
}

pub async fn run(engine: &Engine, root: &Path, owner: &str) -> Result<Report> {
    anyhow::ensure!(
        root.is_dir(),
        "RecallOS directory does not exist: {}",
        root.display()
    );
    let mut rule_paths = Vec::new();
    let mut event_paths = Vec::new();
    paths(&root.join("rules"), "md", &mut rule_paths)?;
    paths(&root.join("events"), "json", &mut event_paths)?;
    rule_paths.sort();
    event_paths.sort();
    let mut report = Report::default();
    let mut events = Vec::new();
    for path in event_paths {
        let mut value: Value = serde_json::from_slice(&std::fs::read(&path)?)
            .with_context(|| format!("Read {}", path.display()))?;
        let metadata = value
            .as_object_mut()
            .with_context(|| format!("Expected an object in {}", path.display()))?;
        let source = metadata
            .get("source_id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let key = path
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        events.push(IngestEvent {
            idempotency_key: format!("recallos-migrate/event/{}", hash(key)),
            agent_id: "recallos-migrate".into(),
            scope: global(),
            kind: Kind::Observation,
            evidence: source.into(),
            attributes: std::mem::take(metadata),
            ..Default::default()
        });
        report.historical_events += 1;
    }
    for path in rule_paths {
        let raw = std::fs::read_to_string(&path)?.replace("\r\n", "\n");
        let (meta, text) = markdown(&raw).with_context(|| format!("Read {}", path.display()))?;
        let relative = path
            .strip_prefix(root)?
            .to_string_lossy()
            .replace('\\', "/");
        let parts: Vec<_> = relative.split('/').collect();
        let inferred_scope = parts
            .get(parts.len().saturating_sub(2))
            .copied()
            .filter(|value| *value != "rules")
            .unwrap_or("global");
        let scope = meta
            .get("scope")
            .and_then(Value::as_str)
            .unwrap_or(inferred_scope)
            .to_owned();
        let project = meta
            .get("project")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                (parts.get(1) == Some(&"projects") && parts.len() >= 5).then(|| parts[2].to_owned())
            });
        let id = meta
            .get("id")
            .and_then(Value::as_str)
            .or_else(|| path.file_stem().and_then(|name| name.to_str()))
            .context("Missing rule ID")?;
        let mut attributes = meta
            .get("attributes")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        attributes.insert("canon_legacy_id".into(), json!(id));
        if let Some(source) = meta.get("source_id") {
            attributes.insert("canon_original_source_id".into(), source.clone());
        }
        if let Some(updated) = meta.get("updated_at") {
            attributes.insert("imported_updated_at".into(), updated.clone());
        }
        let condition = attributes
            .get("condition")
            .or_else(|| meta.get("condition"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let expires_at = attributes
            .get("expires_at")
            .or_else(|| meta.get("expires_at"))
            .filter(|v| !v.is_null())
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .with_context(|| format!("Read expiration in {}", path.display()))?;
        let seed = format!("{scope}\0{}\0{id}", project.as_deref().unwrap_or_default());
        events.push(IngestEvent {
            idempotency_key: format!("recallos-migrate/rule/{}/{}", hash(&relative), hash(&raw)),
            agent_id: "recallos-migrate".into(),
            scope,
            project,
            rule_id: Some(format!("legacy-{}", &hash(&seed)[..32])),
            kind: Kind::Upsert,
            text: text.into(),
            evidence: meta
                .get("evidence")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .into(),
            condition,
            expires_at,
            priority: meta
                .get("priority")
                .and_then(Value::as_i64)
                .and_then(|p| p.try_into().ok())
                .unwrap_or(0),
            attributes,
            ..Default::default()
        });
        report.rules += 1;
    }
    for event in &events {
        event.validate()?;
    }
    let mut events = events.into_iter();
    while events.len() > 0 {
        let batch = events.by_ref().take(256).collect();
        for receipt in engine.ingest_batch(owner, batch).await? {
            if receipt.status == "already_processed" {
                report.already_processed += 1;
            } else {
                report.imported += 1;
            }
        }
    }
    Ok(report)
}
