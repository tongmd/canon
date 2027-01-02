use crate::{
    model::{Change, IngestEvent, Kind, Rule, hash},
    protocol::{
        AlignRequest, AlignResult, ClientManifest, PROTOCOL_VERSION, infer_domains, normalize_list,
    },
    search::tokens,
};
use chrono::{DateTime, Utc};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

const STOP: &[&str] = &[
    "always", "never", "use", "avoid", "prefer", "keep", "write", "make", "with", "the", "and",
    "for", "from", "are", "should", "must", "do", "not", "be", "to", "of", "in", "on", "is", "an",
    "as", "concise", "brief", "short", "detailed", "verbose", "long", "when", "please",
];

fn subjects(text: &str) -> HashSet<String> {
    tokens(text)
        .into_iter()
        .filter(|token| !STOP.contains(&token.as_str()))
        .map(|mut token| {
            if token.is_ascii() {
                for suffix in ["ing", "ed", "s"] {
                    if token.len() > suffix.len() + 3 && token.ends_with(suffix) {
                        token.truncate(token.len() - suffix.len());
                        break;
                    }
                }
            }
            token
        })
        .collect()
}

fn directive(text: &str) -> [i8; 3] {
    let words = tokens(text);
    let has = |list: &[&str]| words.iter().any(|word| list.contains(&word.as_str()));
    let sign = |yes: bool, no: bool| i8::from(yes) - i8::from(no);
    [
        sign(
            has(&["concise", "brief", "short"]) || text.contains("简洁") || text.contains("简短"),
            has(&["detailed", "verbose", "long"]) || text.contains("详细") || text.contains("冗长"),
        ),
        sign(
            has(&["always", "must"]) || text.contains("始终"),
            has(&["never"]) || text.contains("绝不"),
        ),
        sign(
            has(&["use", "prefer"]) || text.contains("使用"),
            has(&["avoid", "never"]) || text.contains("避免") || text.contains("不要"),
        ),
    ]
}

type Postings = HashMap<String, HashSet<String>>;

#[derive(Default)]
pub struct MatchIndex(Postings);

impl MatchIndex {
    pub fn update(&mut self, before: Option<&Rule>, after: Option<&Rule>) {
        if let Some(rule) = before.filter(|rule| rule.active) {
            for token in subjects(&rule.text) {
                if let Some(ids) = self.0.get_mut(&token) {
                    ids.remove(&rule.id);
                    if ids.is_empty() {
                        self.0.remove(&token);
                    }
                }
            }
        }
        if let Some(rule) = after.filter(|rule| rule.active) {
            for token in subjects(&rule.text) {
                self.0.entry(token).or_default().insert(rule.id.clone());
            }
        }
    }
}

pub struct Consolidated {
    pub rule_id: Option<String>,
    pub changes: Vec<Change>,
    pub conflicts: Vec<String>,
    pub effective_domains: Vec<String>,
    pub alignment_notes: Vec<String>,
}

pub fn consolidate(
    event: &IngestEvent,
    rules: &HashMap<String, Arc<Rule>>,
    index: &MatchIndex,
    staged: &HashMap<String, Option<Arc<Rule>>>,
    manifest: Option<&ClientManifest>,
    revision: u64,
    now: DateTime<Utc>,
) -> Consolidated {
    let mut result = Consolidated {
        rule_id: event.rule_id.clone(),
        changes: Vec::new(),
        conflicts: Vec::new(),
        effective_domains: Vec::new(),
        alignment_notes: Vec::new(),
    };
    if event.kind == Kind::Observation {
        return result;
    }

    let get = |id: &str| {
        staged
            .get(id)
            .map_or_else(|| rules.get(id), Option::as_ref)
            .map(Arc::as_ref)
    };
    let signature = if event.kind == Kind::Upsert
        && (event.rule_id.is_none() || directive(&event.text) != [0; 3])
    {
        subjects(&event.text)
    } else {
        HashSet::new()
    };
    let stance = if signature.is_empty() {
        [0; 3]
    } else {
        directive(&event.text)
    };
    let mut seed = String::new();
    if event.rule_id.is_none() {
        let mut stems: Vec<_> = signature.iter().map(String::as_str).collect();
        stems.sort_unstable();
        let stem = if stems.is_empty() {
            tokens(&event.text).join(" ")
        } else {
            stems.join(" ")
        };
        seed = format!(
            "{}\0{}\0{}\0{:?}",
            event.scope,
            event.project.as_deref().unwrap_or_default(),
            stem,
            directive(&event.text)
        );
    }
    let mut best: Option<(f32, &str)> = None;
    if !signature.is_empty() {
        let candidates: HashSet<&str> = signature
            .iter()
            .filter_map(|token| index.0.get(token))
            .flatten()
            .map(String::as_str)
            .chain(staged.keys().map(String::as_str))
            .collect();
        for id in candidates {
            let Some(rule) = get(id).filter(|rule| rule.is_active(now)) else {
                continue;
            };
            if event.rule_id.as_deref() == Some(id)
                || (rule.scope != event.scope && rule.scope != "global" && event.scope != "global")
                || (rule.project.is_some()
                    && event.project.is_some()
                    && rule.project != event.project)
            {
                continue;
            }
            let other = subjects(&rule.text);
            let common = signature.intersection(&other).count();
            if common == 0 {
                continue;
            }
            if stance
                .into_iter()
                .zip(directive(&rule.text))
                .any(|(a, b)| a * b < 0)
            {
                result
                    .conflicts
                    .push(format!("Potential contradiction with rule {id}"));
                continue;
            }
            let overlap = common as f32 / signature.union(&other).count() as f32;
            if event.rule_id.is_none()
                && rule.scope == event.scope
                && rule.project == event.project
                && directive(&rule.text) == stance
                && overlap >= 0.65
                && (common >= 2 || signature == other)
                && best
                    .is_none_or(|(score, name)| overlap > score || (overlap == score && id < name))
            {
                best = Some((overlap, id));
            }
        }
    }
    result.conflicts.sort_unstable();
    result.conflicts.truncate(16);
    let id = event
        .rule_id
        .clone()
        .or_else(|| best.map(|(_, id)| id.to_string()))
        .unwrap_or_else(|| format!("rule-{}", &hash(&seed)[..32]));
    let before = get(&id).cloned();
    let effective_domains = if !event.domains.is_empty() {
        normalize_list(&event.domains)
    } else if let Some(list) = event
        .attributes
        .get("domains")
        .and_then(serde_json::Value::as_array)
    {
        let extracted: Vec<String> = list
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_owned)
            .collect();
        let normalized = normalize_list(extracted);
        if normalized.is_empty() {
            infer_domains(
                &event.scope,
                event.project.as_deref(),
                &event.text,
                event.condition.as_deref(),
                manifest,
            )
        } else {
            normalized
        }
    } else if event.kind == Kind::Delete {
        before
            .as_ref()
            .map(Rule::effective_domains)
            .unwrap_or_default()
    } else {
        result
            .alignment_notes
            .push("Seedmem auto-classified rule domains from scope, project, and content.".into());
        infer_domains(
            &event.scope,
            event.project.as_deref(),
            &event.text,
            event.condition.as_deref(),
            manifest,
        )
    };
    let after = if event.kind == Kind::Delete {
        before.as_ref().map(|rule| Rule {
            active: false,
            agent_id: event.agent_id.clone(),
            source_id: event.idempotency_key.clone(),
            updated_at: now,
            revision,
            ..rule.clone()
        })
    } else {
        Some(Rule {
            id: id.clone(),
            scope: event.scope.clone(),
            project: event.project.clone(),
            text: event.text.trim().into(),
            evidence: event.evidence.clone(),
            condition: event.condition.clone(),
            remind_at: event.remind_at,
            expires_at: event.expires_at,
            priority: event.priority,
            active: event.active.unwrap_or(true),
            agent_id: event.agent_id.clone(),
            source_id: event.idempotency_key.clone(),
            updated_at: now,
            revision,
            attributes: event.attributes.clone(),
            domains: effective_domains.clone(),
        })
    };
    if before.is_some() || after.is_some() {
        result.changes.push(Change {
            rule_id: id.clone(),
            before,
            after,
        });
    }
    result.effective_domains = effective_domains;
    result.rule_id = Some(id);
    result
}

pub fn preview_alignment(
    request: &AlignRequest,
    rules: &[Arc<Rule>],
    manifest: Option<&ClientManifest>,
    now: DateTime<Utc>,
) -> AlignResult {
    let mut notes = Vec::new();
    let requested_scope = request
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut recommended_project = request
        .project
        .clone()
        .or_else(|| manifest.and_then(|m| m.project.clone()));
    let mut recommended_scope = match (requested_scope, manifest) {
        (Some(scope), _) => scope.to_owned(),
        (None, Some(m)) => {
            if m.writable_scopes.iter().any(|s| s == "project") && recommended_project.is_some() {
                "project".into()
            } else {
                m.writable_scopes
                    .first()
                    .filter(|s| s.as_str() != "*")
                    .cloned()
                    .unwrap_or_else(|| "global".into())
            }
        }
        (None, None) => "global".into(),
    };
    if recommended_scope == "global" && manifest.is_none_or(|m| m.project.is_none()) {
        recommended_project = request.project.clone();
    }

    let inferred_domains = infer_domains(
        &recommended_scope,
        recommended_project.as_deref(),
        &request.text,
        request.condition.as_deref(),
        manifest,
    );
    let mut effective_domains = if request.domains.is_empty() {
        inferred_domains.clone()
    } else {
        normalize_list(&request.domains)
    };

    let mut allowed = true;
    if let Some(m) = manifest {
        if !m.can_write_scope(&recommended_scope, recommended_project.as_deref()) {
            if requested_scope.is_some() {
                allowed = false;
                notes.push(format!(
                    "Client '{}' cannot write to scope '{}' (allowed scopes: {}).",
                    m.client_id,
                    recommended_scope,
                    m.writable_scopes.join(", ")
                ));
            }
            if let Some(fallback) = m.writable_scopes.first().filter(|s| s.as_str() != "*") {
                notes.push(format!(
                    "Recommended scope '{}' for client '{}'.",
                    fallback, m.client_id
                ));
                recommended_scope = fallback.clone();
                if recommended_scope == "project" && recommended_project.is_none() {
                    recommended_project = m.project.clone();
                }
            }
        }
        let disallowed: Vec<String> = effective_domains
            .iter()
            .filter(|d| !m.can_write_domain(d))
            .cloned()
            .collect();
        if !disallowed.is_empty() {
            if !request.domains.is_empty() {
                allowed = false;
                notes.push(format!(
                    "Client '{}' is not permitted to write domains [{}] (writable_domains: [{}]).",
                    m.client_id,
                    disallowed.join(", "),
                    m.writable_domains.join(", ")
                ));
            } else {
                let filtered: Vec<String> = effective_domains
                    .into_iter()
                    .filter(|d| m.can_write_domain(d))
                    .collect();
                effective_domains = if filtered.is_empty() {
                    m.writable_domains
                        .iter()
                        .filter(|d| d.as_str() != "*")
                        .cloned()
                        .collect()
                } else {
                    filtered
                };
                notes.push(format!(
                    "Constrained inferred domains to client '{}' writable_domains: [{}].",
                    m.client_id,
                    effective_domains.join(", ")
                ));
            }
        }
    }

    let mut conflicts = Vec::new();
    let mut matching_rule_id = None;
    if !request.text.trim().is_empty() {
        let sig = subjects(&request.text);
        let stance = directive(&request.text);
        let mut best_overlap = 0.0f32;
        for rule in rules.iter().filter(|r| r.is_active(now)) {
            if rule.project.is_some()
                && recommended_project.is_some()
                && rule.project != recommended_project
            {
                continue;
            }
            let other = subjects(&rule.text);
            let common = sig.intersection(&other).count();
            if common == 0 {
                continue;
            }
            if stance
                .into_iter()
                .zip(directive(&rule.text))
                .any(|(a, b)| a * b < 0)
            {
                conflicts.push(format!(
                    "Potential contradiction with rule {} ({})",
                    rule.id, rule.text
                ));
                continue;
            }
            let union = sig.union(&other).count();
            if union > 0 {
                let overlap = common as f32 / union as f32;
                if overlap >= 0.65 && (common >= 2 || sig == other) && overlap > best_overlap {
                    best_overlap = overlap;
                    matching_rule_id = Some(rule.id.clone());
                }
            }
        }
    }
    conflicts.sort_unstable();
    conflicts.truncate(16);

    AlignResult {
        protocol_version: PROTOCOL_VERSION,
        allowed,
        client_id: manifest
            .map(|m| m.client_id.clone())
            .or_else(|| request.client_id.clone()),
        recommended_scope,
        recommended_project,
        effective_domains,
        inferred_domains,
        matching_rule_id,
        conflicts,
        notes,
    }
}
