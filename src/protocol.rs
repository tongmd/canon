use crate::model::{Error, Result, Rule, validate_label};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

pub const PROTOCOL_VERSION: u32 = 2;
pub const PROTOCOL_EDITION: &str = "2026-12";

fn default_protocol_version() -> u32 {
    PROTOCOL_VERSION
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum ClientKind {
    App,
    PersonalAgent,
    #[default]
    CodingAgent,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct DomainSpec {
    pub id: String,
    pub title: String,
    pub description: String,
    pub default_audiences: Vec<ClientKind>,
}

pub fn domain_catalog() -> Vec<DomainSpec> {
    use ClientKind::{App, CodingAgent, PersonalAgent};
    vec![
        DomainSpec {
            id: "all".into(),
            title: "Universal".into(),
            description: "Cross-surface identity, language, and formatting rules shared by every app and agent.".into(),
            default_audiences: vec![App, PersonalAgent, CodingAgent],
        },
        DomainSpec {
            id: "ui-taste".into(),
            title: "UI & Visual Taste".into(),
            description: "Visual layout, typography, color mood, mobile legibility, content-first hierarchy, and punctuation hygiene.".into(),
            default_audiences: vec![App, PersonalAgent, CodingAgent],
        },
        DomainSpec {
            id: "personal-apps".into(),
            title: "Personal Micro-Apps".into(),
            description: "Everyday personal app behavior in Ulemi: local persistence across reopen, concise controls, and no fabricated sample data.".into(),
            default_audiences: vec![App],
        },
        DomainSpec {
            id: "personal-life".into(),
            title: "Personal Life & Assistants".into(),
            description: "Daily habits, dining/travel/reading tastes, schedules, and personal assistant identities (Betty in Muse, Rock in Dots).".into(),
            default_audiences: vec![PersonalAgent, CodingAgent],
        },
        DomainSpec {
            id: "communication".into(),
            title: "Tone & Communication".into(),
            description: "Natural human/researcher phrasing, messaging voice, outreach tone, and avoidance of robotic AI-speak.".into(),
            default_audiences: vec![App, PersonalAgent, CodingAgent],
        },
        DomainSpec {
            id: "writing".into(),
            title: "Long-Form & Wiki Writing".into(),
            description: "Academic manuscripts, slide decks, Overleaf workflows, and TongLab Wiki editorial conventions.".into(),
            default_audiences: vec![PersonalAgent, CodingAgent],
        },
        DomainSpec {
            id: "coding".into(),
            title: "Software Engineering".into(),
            description: "High-concurrency architecture, Git auto-commit/push, repository documentation hygiene, and coding-agent harness rules.".into(),
            default_audiences: vec![CodingAgent],
        },
        DomainSpec {
            id: "ops".into(),
            title: "Infrastructure & Machine Ops".into(),
            description: "SSH targets, proxy routing (127.0.0.1:7890 & NO_PROXY), Mac storage safety, session backup, and public domain routing.".into(),
            default_audiences: vec![CodingAgent],
        },
        DomainSpec {
            id: "research".into(),
            title: "Academic Research & Publishing".into(),
            description: "arXiv categories, paper project homepages, Presentation video embeds, benchmark standards, and embargoed manuscripts.".into(),
            default_audiences: vec![CodingAgent],
        },
        DomainSpec {
            id: "benchmark".into(),
            title: "Benchmark Fixtures".into(),
            description: "Isolated evaluation task fixtures (such as historical LiveUI/AppWorld cases); never exposed to production apps or personal agents.".into(),
            default_audiences: vec![],
        },
    ]
}

pub fn is_known_domain(domain: &str) -> bool {
    matches!(
        domain,
        "all"
            | "ui-taste"
            | "personal-apps"
            | "personal-life"
            | "communication"
            | "writing"
            | "coding"
            | "ops"
            | "research"
            | "benchmark"
    )
}

pub fn normalize_list(items: impl IntoIterator<Item = impl AsRef<str>>) -> Vec<String> {
    let mut out = BTreeSet::new();
    for item in items {
        let trimmed = item.as_ref().trim().to_ascii_lowercase();
        if !trimmed.is_empty() {
            out.insert(trimmed);
        }
    }
    out.into_iter().collect()
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ClientManifest {
    pub client_id: String,
    pub display_name: String,
    pub kind: ClientKind,
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub domains: Vec<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub writable_domains: Vec<String>,
    #[serde(default)]
    pub writable_scopes: Vec<String>,
    #[serde(default = "default_protocol_version")]
    pub protocol_version: u32,
    #[serde(default)]
    pub manifest_revision: u64,
    #[serde(default = "Utc::now")]
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub last_seen_revision: u64,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

impl ClientManifest {
    pub fn validate(&self) -> Result<()> {
        validate_label("client_id", &self.client_id, 128)?;
        validate_label("display_name", &self.display_name, 200)?;
        if let Some(app) = &self.app {
            validate_label("app", app, 128)?;
        }
        if let Some(project) = &self.project {
            validate_label("project", project, 200)?;
        }
        for domain in self.domains.iter().chain(&self.writable_domains) {
            if domain != "*" {
                validate_label("domain", domain, 64)?;
            }
        }
        for scope in self.scopes.iter().chain(&self.writable_scopes) {
            if scope != "*" {
                validate_label("scope", scope, 100)?;
            }
        }
        if self.domains.len() > 32
            || self.scopes.len() > 32
            || self.writable_domains.len() > 32
            || self.writable_scopes.len() > 32
            || self.capabilities.len() > 32
        {
            return Err(Error::Invalid(
                "Manifest lists may contain at most 32 items each".into(),
            ));
        }
        Ok(())
    }

    pub fn can_write_scope(&self, scope: &str, project: Option<&str>) -> bool {
        if self.writable_scopes.iter().any(|item| item == "*") {
            return true;
        }
        if !self.writable_scopes.iter().any(|item| item == scope) {
            return false;
        }
        if let Some(bound_project) = &self.project
            && scope == "project"
            && project.is_some_and(|candidate| candidate != bound_project)
        {
            return false;
        }
        true
    }

    pub fn can_write_domain(&self, domain: &str) -> bool {
        self.writable_domains
            .iter()
            .any(|item| item == "*" || item == domain)
    }

    pub fn subscribes_domain(&self, domain: &str) -> bool {
        domain == "all"
            || self
                .domains
                .iter()
                .any(|item| item == "*" || item == domain)
    }
}

pub fn preset_manifests() -> Vec<ClientManifest> {
    let now = Utc::now();
    let coding_domains = vec![
        "all".into(),
        "coding".into(),
        "communication".into(),
        "ops".into(),
        "personal-life".into(),
        "research".into(),
        "ui-taste".into(),
        "writing".into(),
    ];
    let capabilities = vec![
        "domain-filter".into(),
        "delta-sync".into(),
        "negotiated-ingest".into(),
    ];
    vec![
        ClientManifest {
            client_id: "ulemi".into(),
            display_name: "Ulemi Personal App Workspace".into(),
            kind: ClientKind::App,
            app: Some("Ulemi".into()),
            project: Some("ulemi".into()),
            domains: vec!["all".into(), "personal-apps".into(), "ui-taste".into()],
            scopes: vec!["project".into(), "ulemi".into()],
            writable_domains: vec!["personal-apps".into(), "ui-taste".into()],
            writable_scopes: vec!["project".into(), "ulemi".into()],
            protocol_version: PROTOCOL_VERSION,
            manifest_revision: 1,
            updated_at: now,
            last_seen_revision: 0,
            capabilities: capabilities.clone(),
        },
        ClientManifest {
            client_id: "betty".into(),
            display_name: "Betty (Personal Agent in Muse)".into(),
            kind: ClientKind::PersonalAgent,
            app: Some("Muse".into()),
            project: Some("muse".into()),
            domains: vec![
                "all".into(),
                "communication".into(),
                "personal-life".into(),
                "ui-taste".into(),
                "writing".into(),
            ],
            scopes: vec![
                "betty".into(),
                "life".into(),
                "muse".into(),
                "project".into(),
                "writing".into(),
            ],
            writable_domains: vec![
                "communication".into(),
                "personal-life".into(),
                "writing".into(),
            ],
            writable_scopes: vec![
                "betty".into(),
                "global".into(),
                "life".into(),
                "muse".into(),
                "project".into(),
                "writing".into(),
            ],
            protocol_version: PROTOCOL_VERSION,
            manifest_revision: 1,
            updated_at: now,
            last_seen_revision: 0,
            capabilities: capabilities.clone(),
        },
        ClientManifest {
            client_id: "biubiu".into(),
            display_name: "Biubiu (Personal Agent in 小豆)".into(),
            kind: ClientKind::PersonalAgent,
            app: Some("小豆".into()),
            project: Some("xiaodou".into()),
            domains: vec![
                "all".into(),
                "communication".into(),
                "personal-life".into(),
                "writing".into(),
            ],
            scopes: vec![
                "biubiu".into(),
                "life".into(),
                "project".into(),
                "writing".into(),
                "xiaodou".into(),
            ],
            writable_domains: vec![
                "communication".into(),
                "personal-life".into(),
                "writing".into(),
            ],
            writable_scopes: vec![
                "biubiu".into(),
                "global".into(),
                "life".into(),
                "project".into(),
                "writing".into(),
                "xiaodou".into(),
            ],
            protocol_version: PROTOCOL_VERSION,
            manifest_revision: 1,
            updated_at: now,
            last_seen_revision: 0,
            capabilities: capabilities.clone(),
        },
        ClientManifest {
            client_id: "rock".into(),
            display_name: "Rock (Personal Agent in Dots)".into(),
            kind: ClientKind::PersonalAgent,
            app: Some("Dots".into()),
            project: Some("dots".into()),
            domains: vec![
                "all".into(),
                "communication".into(),
                "personal-life".into(),
                "research".into(),
                "writing".into(),
            ],
            scopes: vec![
                "dots".into(),
                "life".into(),
                "project".into(),
                "research".into(),
                "rock".into(),
                "writing".into(),
            ],
            writable_domains: vec![
                "communication".into(),
                "personal-life".into(),
                "writing".into(),
            ],
            writable_scopes: vec![
                "dots".into(),
                "global".into(),
                "life".into(),
                "project".into(),
                "rock".into(),
                "writing".into(),
            ],
            protocol_version: PROTOCOL_VERSION,
            manifest_revision: 1,
            updated_at: now,
            last_seen_revision: 0,
            capabilities: capabilities.clone(),
        },
        ClientManifest {
            client_id: "openclaw".into(),
            display_name: "OpenClaw Personal Agent Gateway".into(),
            kind: ClientKind::PersonalAgent,
            app: Some("OpenClaw".into()),
            project: None,
            domains: vec![
                "all".into(),
                "communication".into(),
                "ops".into(),
                "personal-life".into(),
                "writing".into(),
            ],
            scopes: vec!["life".into(), "openclaw".into(), "writing".into()],
            writable_domains: vec![
                "communication".into(),
                "ops".into(),
                "personal-life".into(),
                "writing".into(),
            ],
            writable_scopes: vec![
                "global".into(),
                "life".into(),
                "openclaw".into(),
                "writing".into(),
            ],
            protocol_version: PROTOCOL_VERSION,
            manifest_revision: 1,
            updated_at: now,
            last_seen_revision: 0,
            capabilities: capabilities.clone(),
        },
        ClientManifest {
            client_id: "shui".into(),
            display_name: "Shui Collaborative Workspace".into(),
            kind: ClientKind::App,
            app: Some("Shui".into()),
            project: Some("shui".into()),
            domains: vec![
                "all".into(),
                "communication".into(),
                "research".into(),
                "ui-taste".into(),
                "writing".into(),
            ],
            scopes: vec![
                "project".into(),
                "research".into(),
                "shui".into(),
                "writing".into(),
            ],
            writable_domains: vec!["communication".into(), "ui-taste".into(), "writing".into()],
            writable_scopes: vec!["project".into(), "shui".into(), "writing".into()],
            protocol_version: PROTOCOL_VERSION,
            manifest_revision: 1,
            updated_at: now,
            last_seen_revision: 0,
            capabilities: capabilities.clone(),
        },
        ClientManifest {
            client_id: "eidos".into(),
            display_name: "Eidos Research Environment".into(),
            kind: ClientKind::App,
            app: Some("Eidos".into()),
            project: Some("eidos".into()),
            domains: vec![
                "all".into(),
                "research".into(),
                "ui-taste".into(),
                "writing".into(),
            ],
            scopes: vec![
                "eidos".into(),
                "project".into(),
                "research".into(),
                "writing".into(),
            ],
            writable_domains: vec!["research".into(), "ui-taste".into(), "writing".into()],
            writable_scopes: vec!["eidos".into(), "project".into(), "research".into()],
            protocol_version: PROTOCOL_VERSION,
            manifest_revision: 1,
            updated_at: now,
            last_seen_revision: 0,
            capabilities: capabilities.clone(),
        },
        coding_preset(
            "antigravity",
            "Antigravity (Gemini)",
            &coding_domains,
            &capabilities,
            now,
        ),
        coding_preset("codex", "OpenAI Codex", &coding_domains, &capabilities, now),
        coding_preset("claude", "Claude Code", &coding_domains, &capabilities, now),
        coding_preset(
            "dsh",
            "DeepSeek Harness (dsh)",
            &coding_domains,
            &capabilities,
            now,
        ),
        coding_preset("opencode", "OpenCode", &coding_domains, &capabilities, now),
        coding_preset("qwen", "Qwen Code", &coding_domains, &capabilities, now),
    ]
}

fn coding_preset(
    id: &str,
    name: &str,
    domains: &[String],
    capabilities: &[String],
    now: DateTime<Utc>,
) -> ClientManifest {
    ClientManifest {
        client_id: id.into(),
        display_name: name.into(),
        kind: ClientKind::CodingAgent,
        app: None,
        project: None,
        domains: domains.to_vec(),
        scopes: Vec::new(),
        writable_domains: vec!["*".into()],
        writable_scopes: vec!["*".into()],
        protocol_version: PROTOCOL_VERSION,
        manifest_revision: 1,
        updated_at: now,
        last_seen_revision: 0,
        capabilities: capabilities.to_vec(),
    }
}

pub fn preset_manifest(client_id: &str) -> Option<ClientManifest> {
    let key = client_id.trim().to_ascii_lowercase();
    let normalized = match key.as_str() {
        "muse" => "betty",
        "xiaodou" | "小豆" => "biubiu",
        "dots" | "rock-web" => "rock",
        "agy" | "gemini" | "antigravity-main" | "antigravity-gemini" => "antigravity",
        other => other,
    };
    preset_manifests()
        .into_iter()
        .find(|manifest| manifest.client_id == normalized)
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct HandshakeRequest {
    pub client_id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub kind: Option<ClientKind>,
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub domains: Option<Vec<String>>,
    #[serde(default)]
    pub scopes: Option<Vec<String>>,
    #[serde(default)]
    pub writable_domains: Option<Vec<String>>,
    #[serde(default)]
    pub writable_scopes: Option<Vec<String>>,
    #[serde(default)]
    pub protocol_version: Option<u32>,
    #[serde(default)]
    pub since_rev: Option<u64>,
    #[serde(default)]
    pub capabilities: Option<Vec<String>>,
}

impl HandshakeRequest {
    pub fn resolve(
        self,
        existing: Option<&ClientManifest>,
        current_revision: u64,
        now: DateTime<Utc>,
    ) -> Result<(ClientManifest, Vec<String>)> {
        let client_id = self.client_id.trim().to_ascii_lowercase();
        validate_label("client_id", &client_id, 128)?;
        let base = existing
            .cloned()
            .or_else(|| preset_manifest(&client_id))
            .unwrap_or_else(|| ClientManifest {
                client_id: client_id.clone(),
                display_name: client_id.clone(),
                kind: ClientKind::App,
                app: None,
                project: None,
                domains: vec!["all".into(), "communication".into(), "ui-taste".into()],
                scopes: vec!["project".into(), client_id.clone()],
                writable_domains: vec!["communication".into(), "ui-taste".into()],
                writable_scopes: vec!["project".into(), client_id.clone()],
                protocol_version: PROTOCOL_VERSION,
                manifest_revision: 0,
                updated_at: now,
                last_seen_revision: 0,
                capabilities: vec![
                    "domain-filter".into(),
                    "delta-sync".into(),
                    "negotiated-ingest".into(),
                ],
            });
        let mut notes = Vec::new();
        if let Some(version) = self.protocol_version
            && version < PROTOCOL_VERSION
        {
            notes.push(format!(
                "Client spoke protocol v{version}; Canon upgraded alignment contract to v{PROTOCOL_VERSION} ({PROTOCOL_EDITION})."
            ));
        }
        let domains = self
            .domains
            .map(normalize_list)
            .unwrap_or_else(|| base.domains.clone());
        for domain in &domains {
            if domain != "*" && !is_known_domain(domain) {
                notes.push(format!(
                    "Custom domain '{domain}' accepted; canonical domains are listed in available_domains."
                ));
            }
        }
        let scopes = self
            .scopes
            .map(normalize_list)
            .unwrap_or_else(|| base.scopes.clone());
        let writable_domains = self
            .writable_domains
            .map(normalize_list)
            .unwrap_or_else(|| base.writable_domains.clone());
        let writable_scopes = self
            .writable_scopes
            .map(normalize_list)
            .unwrap_or_else(|| base.writable_scopes.clone());
        let capabilities = self
            .capabilities
            .map(normalize_list)
            .unwrap_or_else(|| base.capabilities.clone());

        let mut manifest = ClientManifest {
            client_id,
            display_name: self.display_name.unwrap_or(base.display_name),
            kind: self.kind.unwrap_or(base.kind),
            app: self.app.or(base.app),
            project: self.project.or(base.project),
            domains,
            scopes,
            writable_domains,
            writable_scopes,
            protocol_version: PROTOCOL_VERSION,
            manifest_revision: existing.map_or(1, |prev| prev.manifest_revision + 1),
            updated_at: now,
            last_seen_revision: current_revision,
            capabilities,
        };
        if let Some(prev) = existing {
            let unchanged = prev.display_name == manifest.display_name
                && prev.kind == manifest.kind
                && prev.app == manifest.app
                && prev.project == manifest.project
                && prev.domains == manifest.domains
                && prev.scopes == manifest.scopes
                && prev.writable_domains == manifest.writable_domains
                && prev.writable_scopes == manifest.writable_scopes
                && prev.capabilities == manifest.capabilities;
            if unchanged {
                manifest.manifest_revision = prev.manifest_revision;
            }
        }
        manifest.validate()?;
        Ok((manifest, notes))
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DeltaSummary {
    pub since_revision: u64,
    pub current_revision: u64,
    pub has_changes: bool,
    pub upserted_rules: Vec<Rule>,
    pub deactivated_rule_ids: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HandshakeResponse {
    pub protocol_version: u32,
    pub protocol_edition: String,
    pub revision: u64,
    pub manifest: ClientManifest,
    pub available_domains: Vec<DomainSpec>,
    pub aligned_rule_count: usize,
    pub delta: Option<DeltaSummary>,
    pub protocol_notes: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ProtocolDescriptor {
    pub protocol_version: u32,
    pub protocol_edition: String,
    pub revision: u64,
    pub available_domains: Vec<DomainSpec>,
    pub registered_clients: Vec<ClientManifest>,
    pub preset_client_ids: Vec<String>,
    pub endpoints: Value,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct AlignRequest {
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub domains: Vec<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub condition: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AlignResult {
    pub protocol_version: u32,
    pub allowed: bool,
    pub client_id: Option<String>,
    pub recommended_scope: String,
    pub recommended_project: Option<String>,
    pub effective_domains: Vec<String>,
    pub inferred_domains: Vec<String>,
    pub matching_rule_id: Option<String>,
    pub conflicts: Vec<String>,
    pub notes: Vec<String>,
}

pub fn infer_domains(
    scope: &str,
    project: Option<&str>,
    text: &str,
    condition: Option<&str>,
    manifest: Option<&ClientManifest>,
) -> Vec<String> {
    let scope_lc = scope.trim().to_ascii_lowercase();
    let proj_lc = project.unwrap_or_default().trim().to_ascii_lowercase();
    let combined = format!(
        "{}\n{}\n{}",
        text.to_lowercase(),
        condition.unwrap_or_default().to_lowercase(),
        proj_lc
    );

    if scope_lc == "liveui"
        || proj_lc.starts_with("liveui-")
        || combined.contains("liveui演示")
        || combined.contains("liveuiagent.ai")
        || combined.contains("appworld simple_note")
    {
        return vec!["benchmark".into()];
    }

    let mut out = BTreeSet::new();

    let is_agent_workflow = combined.contains("codex")
        || combined.contains("antigravity")
        || combined.contains("claude code")
        || combined.contains("coding agent");

    if scope_lc == "ulemi"
        || (proj_lc == "ulemi"
            && !is_agent_workflow
            && !combined.contains("rust 实现")
            && !combined.contains("离线模型"))
    {
        out.insert("personal-apps".into());
        out.insert("ui-taste".into());
    }
    if matches!(
        scope_lc.as_str(),
        "muse" | "betty" | "dots" | "rock" | "life"
    ) {
        out.insert("personal-life".into());
    }
    if scope_lc == "coding" {
        out.insert("coding".into());
    }
    if scope_lc == "research" {
        out.insert("research".into());
    }
    if scope_lc == "writing" {
        out.insert("writing".into());
    }

    let has_any = |terms: &[&str]| terms.iter().any(|term| combined.contains(term));

    if has_any(&[
        "ssh ",
        "127.0.0.1:7890",
        "no_proxy",
        "http_proxy",
        "代理",
        "直连",
        "mac 空间",
        "clean mac",
        "session 会话记录",
        "google drive",
        "kiti",
        "campus-talent.alibaba.com",
        "cfff.fudan.edu.cn",
        "ulemi.stonezhang.com",
        "app.ulemi.stonezhang.com",
        "shui.stonezhang.com",
        "ulemii.com",
    ]) {
        out.insert("ops".into());
    }

    if has_any(&[
        "高并发",
        "无锁",
        "单写者",
        "git commit",
        "git push",
        "markdown 文件",
        "readme.md",
        "coding agent harness",
        "danger-full-access",
        "免审批",
        "antigravity cli",
        "sqlite",
        "rust",
        "codex 实施",
        "外包给 codex",
    ]) {
        out.insert("coding".into());
    }

    if has_any(&[
        "arxiv",
        "cs.ai",
        "论文",
        "预印本",
        "cvpr",
        "iclr",
        "benchmark",
        "unified circuits",
        "infiniteworld",
        "tongworld",
        "analoggenesis",
        "analogrsi",
        "activersi",
        "personal-agent market",
        "presentation",
        "研究讲解",
        "实验结果",
    ]) {
        out.insert("research".into());
    }

    if has_any(&[
        "tonglab wiki",
        "词条",
        "overleaf",
        "related work",
        "ppt每页",
        "中文写作",
        "数学定义",
        "审稿人",
    ]) {
        out.insert("writing".into());
    }

    if has_any(&[
        "betty", "rock", "muse", "dots", "饮食", "旅行", "健康", "日常",
    ]) {
        out.insert("personal-life".into());
    }

    if !is_agent_workflow
        && has_any(&[
            "中点「·」",
            "中点",
            "页面排版",
            "配色",
            "字体",
            "ui 风格",
            "favicon",
            "标签页图标",
            "mobile",
        ])
    {
        out.insert("ui-taste".into());
    }

    if !is_agent_workflow && has_any(&["ai 腔", "p = xxx", "自然流畅", "称呼助手"]) {
        out.insert("communication".into());
    }

    if is_agent_workflow {
        out.insert("coding".into());
    }

    // Specifically ensure paper-website-only rules don't pollute everyday micro-apps
    // unless they truly apply to all UIs (such as avoiding middle-dot '·' or robotic 'p =' phrasing).
    if out.is_empty()
        && let Some(client) = manifest
    {
        for domain in &client.writable_domains {
            if domain != "*" {
                out.insert(domain.clone());
            }
        }
        if out.is_empty() {
            for domain in &client.domains {
                if domain != "*" && domain != "all" {
                    out.insert(domain.clone());
                }
            }
        }
    }

    if out.is_empty() {
        out.insert("all".into());
    }

    out.into_iter().collect()
}

pub fn infer_rule_domains(rule: &Rule) -> Vec<String> {
    if !rule.domains.is_empty() {
        return normalize_list(&rule.domains);
    }
    if let Some(list) = rule.attributes.get("domains").and_then(Value::as_array) {
        let extracted: Vec<String> = list
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let normalized = normalize_list(extracted);
        if !normalized.is_empty() {
            return normalized;
        }
    }
    infer_domains(
        &rule.scope,
        rule.project.as_deref(),
        &rule.text,
        rule.condition.as_deref(),
        preset_manifest(&rule.agent_id).as_ref(),
    )
}
