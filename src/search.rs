use crate::{
    consolidator::preview_alignment,
    model::{Agent, Rule},
    protocol::{
        AlignRequest, AlignResult, ClientManifest, DeltaSummary, PROTOCOL_VERSION, normalize_list,
        preset_manifest,
    },
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

pub const DEFAULT_MAX_CHARS: usize = 12_000;

fn default_protocol_version() -> u32 {
    PROTOCOL_VERSION
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Recall {
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub query: String,
    #[serde(default = "default_max_chars")]
    pub max_chars: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_rev: Option<u64>,
}

fn default_max_chars() -> usize {
    DEFAULT_MAX_CHARS
}

impl Default for Recall {
    fn default() -> Self {
        Self {
            scopes: Vec::new(),
            project: None,
            query: String::new(),
            max_chars: DEFAULT_MAX_CHARS,
            client_id: None,
            domains: Vec::new(),
            since_rev: None,
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Memory {
    pub revision: u64,
    pub rules: Vec<Arc<Rule>>,
    pub context: String,
    pub truncated: bool,
    #[serde(default = "default_protocol_version")]
    pub protocol_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effective_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta: Option<DeltaSummary>,
}

pub struct CompiledSnapshot {
    pub revision: u64,
    pub rules: Vec<Arc<Rule>>,
    pub agents: Vec<Agent>,
    pub clients: BTreeMap<String, Arc<ClientManifest>>,
    pub recent_conflicts: Vec<String>,
    globals: Vec<usize>,
    scoped: Vec<usize>,
    timed: Vec<usize>,
    rule_domains: Vec<Vec<String>>,
    postings: HashMap<String, Vec<(usize, f32)>>,
    by_scope: HashMap<String, Vec<usize>>,
    by_project: HashMap<String, Vec<usize>>,
    lines: Vec<(String, usize)>,
}

impl CompiledSnapshot {
    pub fn new(
        revision: u64,
        rules: impl IntoIterator<Item = Arc<Rule>>,
        agents: Vec<Agent>,
        recent_conflicts: Vec<String>,
    ) -> Self {
        Self::with_clients(revision, rules, agents, BTreeMap::new(), recent_conflicts)
    }

    pub fn with_clients(
        revision: u64,
        rules: impl IntoIterator<Item = Arc<Rule>>,
        mut agents: Vec<Agent>,
        clients: BTreeMap<String, Arc<ClientManifest>>,
        recent_conflicts: Vec<String>,
    ) -> Self {
        let mut rules: Vec<_> = rules.into_iter().collect();
        rules.sort_unstable_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then(b.revision.cmp(&a.revision))
                .then(a.id.cmp(&b.id))
        });
        agents.sort_unstable_by(|a, b| {
            b.last_seen
                .cmp(&a.last_seen)
                .then(a.agent_id.cmp(&b.agent_id))
        });
        let rule_domains: Vec<Vec<String>> = rules.iter().map(|r| r.effective_domains()).collect();
        let mut globals = Vec::new();
        let mut scoped = Vec::new();
        let mut timed = Vec::new();
        let mut terms = Vec::new();
        let mut total_terms = 0;
        let mut by_scope = HashMap::<String, Vec<usize>>::new();
        let mut by_project = HashMap::<String, Vec<usize>>::new();
        for (index, rule) in rules.iter().enumerate().filter(|(_, rule)| rule.active) {
            if rule.remind_at.is_some() {
                timed.push(index);
            }
            if rule.scope == "global" {
                globals.push(index);
                if let Some(project) = &rule.project {
                    by_project.entry(project.clone()).or_default().push(index);
                }
            } else {
                scoped.push(index);
                by_scope.entry(rule.scope.clone()).or_default().push(index);
                if let Some(project) = &rule.project {
                    by_project.entry(project.clone()).or_default().push(index);
                }
            }
            if rule.scope != "global" || rule.remind_at.is_some() {
                let mut frequency = HashMap::<String, usize>::new();
                let mut length = 0;
                for token in tokens(&rule.text)
                    .into_iter()
                    .chain(rule.condition.iter().flat_map(|text| tokens(text)))
                {
                    *frequency.entry(token).or_default() += 1;
                    length += 1;
                }
                total_terms += length;
                terms.push((index, length, frequency));
            }
        }
        let indexed_docs = terms.len().max(1);
        let average = (total_terms as f32 / indexed_docs as f32).max(1.0);
        let mut postings = HashMap::<String, Vec<(usize, f32)>>::new();
        for (index, length, frequency) in terms {
            let norm = 1.2 * (0.25 + 0.75 * length as f32 / average);
            for (token, count) in frequency {
                let tf = count as f32;
                postings
                    .entry(token)
                    .or_default()
                    .push((index, tf * 2.2 / (tf + norm)));
            }
        }
        for entries in postings.values_mut() {
            let df = entries.len() as f32;
            let idf = ((indexed_docs as f32 - df + 0.5) / (df + 0.5)).ln_1p();
            for (_, weight) in entries {
                *weight *= idf;
            }
        }
        let lines = rules
            .iter()
            .map(|rule| {
                let line = match rule
                    .condition
                    .as_deref()
                    .filter(|condition| !condition.is_empty())
                {
                    Some(condition) => format!("- [{}] {} ({condition})\n", rule.scope, rule.text),
                    None => format!("- [{}] {}\n", rule.scope, rule.text),
                };
                let count = line.chars().count();
                (line, count)
            })
            .collect();
        Self {
            revision,
            rules,
            agents,
            clients,
            recent_conflicts,
            globals,
            scoped,
            timed,
            rule_domains,
            postings,
            by_scope,
            by_project,
            lines,
        }
    }

    pub fn resolve_client(&self, client_id: &str) -> Option<ClientManifest> {
        let key = client_id.trim().to_ascii_lowercase();
        self.clients
            .get(&key)
            .map(|item| (**item).clone())
            .or_else(|| preset_manifest(&key))
    }

    pub fn align(&self, request: &AlignRequest) -> AlignResult {
        let manifest = request
            .client_id
            .as_deref()
            .and_then(|id| self.resolve_client(id));
        preview_alignment(request, &self.rules, manifest.as_ref(), Utc::now())
    }

    fn matches_view(
        &self,
        index: usize,
        effective_project: &Option<String>,
        effective_scopes: &[String],
        effective_domains: &[String],
        has_manifest: bool,
        allow_benchmark: bool,
    ) -> bool {
        let rule = &self.rules[index];
        let r_domains = &self.rule_domains[index];
        let is_benchmark_only = !r_domains.is_empty() && r_domains.iter().all(|d| d == "benchmark");
        if is_benchmark_only && !allow_benchmark {
            return false;
        }
        if rule.project.is_some() && &rule.project != effective_project {
            return false;
        }
        let domain_ok = effective_domains.is_empty()
            || effective_domains.iter().any(|d| d == "*")
            || r_domains
                .iter()
                .any(|d| d == "all" || effective_domains.contains(d));
        if !domain_ok {
            return false;
        }
        if rule.project.is_some() && &rule.project == effective_project {
            return true;
        }
        if rule.scope == "global" {
            return true;
        }
        if !effective_scopes.is_empty() {
            effective_scopes.contains(&rule.scope)
        } else if has_manifest {
            allow_benchmark || rule.scope != "liveui"
        } else if effective_project.is_some() {
            false
        } else {
            allow_benchmark || rule.scope != "liveui"
        }
    }

    pub fn delta_for(
        &self,
        request: &Recall,
        since_revision: u64,
        now: DateTime<Utc>,
    ) -> DeltaSummary {
        let manifest = request
            .client_id
            .as_deref()
            .and_then(|id| self.resolve_client(id));
        let effective_project = request
            .project
            .clone()
            .or_else(|| manifest.as_ref().and_then(|m| m.project.clone()));
        let effective_domains = if !request.domains.is_empty() {
            normalize_list(&request.domains)
        } else if let Some(m) = &manifest {
            m.domains.clone()
        } else {
            Vec::new()
        };
        let effective_scopes = if !request.scopes.is_empty() {
            request.scopes.clone()
        } else if let Some(m) = &manifest {
            m.scopes.clone()
        } else {
            Vec::new()
        };
        let allow_benchmark = effective_domains
            .iter()
            .any(|d| d == "benchmark" || d == "*")
            || effective_scopes
                .iter()
                .any(|s| s == "liveui" || s == "benchmark");

        let mut upserted_rules = Vec::new();
        let mut deactivated_rule_ids = Vec::new();
        for (index, rule) in self.rules.iter().enumerate() {
            if rule.revision <= since_revision {
                continue;
            }
            if !self.matches_view(
                index,
                &effective_project,
                &effective_scopes,
                &effective_domains,
                manifest.is_some(),
                allow_benchmark,
            ) {
                continue;
            }
            if rule.is_active(now) {
                upserted_rules.push((**rule).clone());
            } else {
                deactivated_rule_ids.push(rule.id.clone());
            }
        }
        let has_changes = !upserted_rules.is_empty() || !deactivated_rule_ids.is_empty();
        DeltaSummary {
            since_revision,
            current_revision: self.revision,
            has_changes,
            upserted_rules,
            deactivated_rule_ids,
        }
    }

    pub fn recall(&self, request: &Recall) -> Memory {
        self.recall_at(request, Utc::now())
    }

    pub fn recall_at(&self, request: &Recall, now: DateTime<Utc>) -> Memory {
        let manifest = request
            .client_id
            .as_deref()
            .and_then(|id| self.resolve_client(id));
        let effective_project = request
            .project
            .clone()
            .or_else(|| manifest.as_ref().and_then(|m| m.project.clone()));
        let effective_domains = if !request.domains.is_empty() {
            normalize_list(&request.domains)
        } else if let Some(m) = &manifest {
            m.domains.clone()
        } else {
            Vec::new()
        };
        let effective_scopes = if !request.scopes.is_empty() {
            request.scopes.clone()
        } else if let Some(m) = &manifest {
            m.scopes.clone()
        } else {
            Vec::new()
        };
        let allow_benchmark = effective_domains
            .iter()
            .any(|d| d == "benchmark" || d == "*")
            || effective_scopes
                .iter()
                .any(|s| s == "liveui" || s == "benchmark");
        let has_manifest = manifest.is_some();

        let eligible = |index: usize| {
            self.rules[index].is_active(now)
                && self.matches_view(
                    index,
                    &effective_project,
                    &effective_scopes,
                    &effective_domains,
                    has_manifest,
                    allow_benchmark,
                )
        };

        let due_indices: Vec<usize> = self
            .timed
            .iter()
            .copied()
            .filter(|&i| self.rules[i].is_due(now) && eligible(i))
            .collect();

        let mut ranking = Vec::new();
        if request.query.trim().is_empty() {
            ranking.extend(
                self.scoped
                    .iter()
                    .copied()
                    .filter(|&i| {
                        !self.rules[i].is_scheduled(now)
                            && !due_indices.contains(&i)
                            && eligible(i)
                    })
                    .map(|i| (i, 0.0)),
            );
        } else {
            let mut scores = HashMap::<usize, f32>::new();
            let mut terms = tokens(&request.query);
            terms.sort_unstable();
            terms.dedup();
            for token in terms {
                for &(i, weight) in self.postings.get(&token).into_iter().flatten() {
                    if !due_indices.contains(&i) && eligible(i) {
                        *scores.entry(i).or_default() += weight;
                    }
                }
            }
            let related_scope = effective_scopes
                .iter()
                .filter_map(|scope| self.by_scope.get(scope))
                .flatten();
            let related_project = effective_project
                .as_ref()
                .and_then(|project| self.by_project.get(project))
                .into_iter()
                .flatten()
                .filter(|&&index| self.rules[index].scope != "global");
            for &index in related_scope.chain(related_project) {
                if !self.rules[index].is_scheduled(now)
                    && !due_indices.contains(&index)
                    && eligible(index)
                {
                    scores.entry(index).or_default();
                }
            }
            ranking.extend(scores);
        }
        for (index, score) in &mut ranking {
            let rule = &self.rules[*index];
            let age_hours = (now - rule.updated_at).num_hours().max(0) as f32;
            *score += 0.2 / (1.0 + age_hours / 168.0);
            if rule.project.is_some() {
                *score += 1.0;
            }
            if effective_scopes.contains(&rule.scope) {
                *score += 0.5;
            }
        }
        ranking.sort_unstable_by(|(i, a), (j, b)| b.total_cmp(a).then(i.cmp(j)));

        let format_timed_line = |rule: &Rule, prefix: &str| {
            let date = rule
                .remind_at
                .map(|dt| dt.format("%Y-%m-%d").to_string())
                .unwrap_or_default();
            match rule
                .condition
                .as_deref()
                .filter(|condition| !condition.is_empty())
            {
                Some(condition) => {
                    format!("- [{prefix} {date}, {}] {} ({condition})\n", rule.scope, rule.text)
                }
                None => format!("- [{prefix} {date}, {}] {}\n", rule.scope, rule.text),
            }
        };

        let mut rules = Vec::new();
        let mut context = String::new();
        let mut remaining = request.max_chars;
        let mut truncated = false;
        let ordered = due_indices
            .iter()
            .copied()
            .chain(
                self.globals
                    .iter()
                    .copied()
                    .filter(|&i| {
                        !self.rules[i].is_scheduled(now)
                            && !due_indices.contains(&i)
                            && eligible(i)
                    }),
            )
            .chain(ranking.into_iter().map(|(i, _)| i));

        for i in ordered {
            let rule = &self.rules[i];
            let owned_line;
            let (line_str, count) = if rule.is_due(now) {
                owned_line = format_timed_line(rule, "due");
                let c = owned_line.chars().count();
                (owned_line.as_str(), c)
            } else if rule.is_scheduled(now) {
                owned_line = format_timed_line(rule, "scheduled");
                let c = owned_line.chars().count();
                (owned_line.as_str(), c)
            } else {
                let (line, c) = &self.lines[i];
                (line.as_str(), *c)
            };
            if count > remaining {
                truncated = true;
                continue;
            }
            remaining -= count;
            context.push_str(line_str);
            rules.push(Arc::clone(rule));
        }
        let delta = request
            .since_rev
            .map(|since| self.delta_for(request, since, now));
        Memory {
            revision: self.revision,
            rules,
            context,
            truncated,
            protocol_version: PROTOCOL_VERSION,
            client_id: manifest
                .as_ref()
                .map(|m| m.client_id.clone())
                .or_else(|| request.client_id.clone()),
            effective_domains,
            manifest_revision: manifest.as_ref().map(|m| m.manifest_revision),
            delta,
        }
    }
}

pub(crate) fn tokens(text: &str) -> Vec<String> {
    fn flush(word: &mut String, out: &mut Vec<String>) {
        if word.chars().nth(1).is_some() {
            out.push(std::mem::take(word));
        } else {
            word.clear();
        }
    }
    let mut result = Vec::new();
    let mut word = String::new();
    let mut previous = None;
    for c in text.chars() {
        if matches!(c, '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{323af}')
        {
            flush(&mut word, &mut result);
            if let Some(last) = previous {
                result.push([last, c].into_iter().collect());
            }
            previous = Some(c);
        } else {
            previous = None;
            if c.is_alphanumeric() {
                word.extend(c.to_lowercase());
            } else {
                flush(&mut word, &mut result);
            }
        }
    }
    flush(&mut word, &mut result);
    result
}
