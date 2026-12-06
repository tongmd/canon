use crate::model::{Agent, Rule};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::Arc};

pub const DEFAULT_MAX_CHARS: usize = 12_000;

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
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Memory {
    pub revision: u64,
    pub rules: Vec<Arc<Rule>>,
    pub context: String,
    pub truncated: bool,
}

pub struct CompiledSnapshot {
    pub revision: u64,
    pub rules: Vec<Arc<Rule>>,
    pub agents: Vec<Agent>,
    pub recent_conflicts: Vec<String>,
    globals: Vec<usize>,
    scoped: Vec<usize>,
    postings: HashMap<String, Vec<(usize, f32)>>,
    by_scope: HashMap<String, Vec<usize>>,
    by_project: HashMap<String, Vec<usize>>,
    lines: Vec<(String, usize)>,
}

impl CompiledSnapshot {
    pub fn new(
        revision: u64,
        rules: impl IntoIterator<Item = Arc<Rule>>,
        mut agents: Vec<Agent>,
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
        let mut globals = Vec::new();
        let mut scoped = Vec::new();
        let mut terms = Vec::new();
        let mut total_terms = 0;
        let mut by_scope = HashMap::<String, Vec<usize>>::new();
        let mut by_project = HashMap::<String, Vec<usize>>::new();
        for (index, rule) in rules.iter().enumerate().filter(|(_, rule)| rule.active) {
            if rule.scope == "global" {
                globals.push(index);
            } else {
                scoped.push(index);
                by_scope.entry(rule.scope.clone()).or_default().push(index);
                if let Some(project) = &rule.project {
                    by_project.entry(project.clone()).or_default().push(index);
                }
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
        let average = (total_terms as f32 / scoped.len().max(1) as f32).max(1.0);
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
            let idf = ((scoped.len() as f32 - df + 0.5) / (df + 0.5)).ln_1p();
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
            recent_conflicts,
            globals,
            scoped,
            postings,
            by_scope,
            by_project,
            lines,
        }
    }

    pub fn recall(&self, request: &Recall) -> Memory {
        let now = Utc::now();
        let mut ranking = Vec::new();
        let eligible = |index: usize| {
            let rule = &self.rules[index];
            rule.is_active(now)
                && (rule.scope == "global"
                    || request.scopes.is_empty()
                    || request.scopes.contains(&rule.scope))
                && (rule.project.is_none() || rule.project == request.project)
        };
        if request.query.trim().is_empty() {
            ranking.extend(
                self.scoped
                    .iter()
                    .copied()
                    .filter(|&i| eligible(i))
                    .map(|i| (i, 0.0)),
            );
        } else {
            let mut scores = HashMap::<usize, f32>::new();
            let mut terms = tokens(&request.query);
            terms.sort_unstable();
            terms.dedup();
            for token in terms {
                for &(i, weight) in self.postings.get(&token).into_iter().flatten() {
                    if eligible(i) {
                        *scores.entry(i).or_default() += weight;
                    }
                }
            }
            let related_scope = request
                .scopes
                .iter()
                .filter_map(|scope| self.by_scope.get(scope))
                .flatten();
            let related_project = request
                .project
                .as_ref()
                .and_then(|project| self.by_project.get(project))
                .into_iter()
                .flatten();
            for &index in related_scope.chain(related_project) {
                if eligible(index) {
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
            if request.scopes.contains(&rule.scope) {
                *score += 0.5;
            }
        }
        ranking.sort_unstable_by(|(i, a), (j, b)| b.total_cmp(a).then(i.cmp(j)));

        let mut rules = Vec::new();
        let mut context = String::new();
        let mut remaining = request.max_chars;
        let mut truncated = false;
        for i in self
            .globals
            .iter()
            .copied()
            .filter(|&i| eligible(i))
            .chain(ranking.into_iter().map(|(i, _)| i))
        {
            let (line, count) = &self.lines[i];
            if *count > remaining {
                truncated = true;
                continue;
            }
            remaining -= count;
            context.push_str(line);
            rules.push(Arc::clone(&self.rules[i]));
        }
        Memory {
            revision: self.revision,
            rules,
            context,
            truncated,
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
