mod triggers;
use crate::{
    consolidator::{MatchIndex, consolidate},
    model::{
        Agent, Change, Error, IngestEvent, Kind, MergeCommit, Receipt, RecordedEvent, Result,
        Revert, Rule, check_memory_text, validate_label,
    },
    protocol::{
        AlignRequest, AlignResult, ClientManifest, DomainSpec, HandshakeRequest, HandshakeResponse,
        PROTOCOL_EDITION, PROTOCOL_VERSION, ProtocolDescriptor, domain_catalog, preset_manifest,
        preset_manifests,
    },
    search::{CompiledSnapshot, Memory, Recall},
    storage,
};
use anyhow::Context;
use arc_swap::{ArcSwap, Guard};
use chrono::{DateTime, Utc};
use dashmap::{DashMap, mapref::entry::Entry};
use fs2::FileExt;
use rusqlite::{Connection, TransactionBehavior};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

pub use storage::Durability;

const GROUP_SIZE: usize = 256;
const QUEUE_SIZE: usize = 4096;

fn internal(error: impl std::fmt::Display) -> Error {
    Error::Internal(error.to_string())
}

#[derive(Clone)]
pub struct Engine(Arc<Registry>);

struct Registry {
    db: PathBuf,
    durability: Durability,
    lock: Arc<File>,
    users: DashMap<String, Arc<UserActorHandle>>,
    // Stop checkpointing after the registry drops and joins its owner writers.
    checkpointer: storage::Checkpointer,
    triggers: Arc<triggers::Executor>,
}

pub struct UserActorHandle {
    ontology: Arc<ArcSwap<triggers::Snapshot>>,
    tx: mpsc::Sender<Command>,
    snapshot: Arc<ArcSwap<CompiledSnapshot>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

enum Command {
    Ontology(Box<dyn FnOnce(&mut Actor) + Send>),
    Ingest(IngestEvent, Instant, oneshot::Sender<Result<Receipt>>),
    Revert(Revert, Instant, oneshot::Sender<Result<Receipt>>),
    Handshake(HandshakeRequest, oneshot::Sender<Result<HandshakeResponse>>),
}

#[derive(Serialize)]
pub struct Export {
    pub owner: String,
    pub revision: u64,
    pub rules: Vec<Arc<Rule>>,
    pub commits: Vec<MergeCommit>,
}

impl Export {
    pub fn markdown(&self) -> String {
        use std::fmt::Write;
        let mut out = format!(
            "# Seedmem memory\n\nOwner **{}** · Revision **{}**\n",
            self.owner, self.revision
        );
        for rule in &self.rules {
            let state = if rule.is_active(Utc::now()) {
                ""
            } else {
                " · inactive"
            };
            let project = rule
                .project
                .as_ref()
                .map(|p| format!(" / {p}"))
                .unwrap_or_default();
            let _ = write!(
                out,
                "\n## {} · {}{}{}\n\n{}\n\nAgent **{}** · Revision {} · Priority {}\n",
                rule.id,
                rule.scope,
                project,
                state,
                rule.text,
                rule.agent_id,
                rule.revision,
                rule.priority
            );
            if let Some(condition) = &rule.condition {
                let _ = writeln!(out, "\nCondition — {condition}");
            }
            if let Some(expires) = rule.expires_at {
                let _ = writeln!(out, "\nExpires — {expires}");
            }
            if !rule.evidence.is_empty() {
                let _ = writeln!(out, "\nEvidence — {}", rule.evidence);
            }
            if !rule.attributes.is_empty() {
                markdown_json(&mut out, "Attributes", &rule.attributes);
            }
        }
        out.push_str("\n# Merge history\n");
        for commit in &self.commits {
            let _ = writeln!(
                out,
                "\n## Revision {} · {}\n\n{} · {} · {} event(s) · {}",
                commit.revision,
                commit.status,
                commit.commit_id,
                commit.created_at,
                commit.event_count,
                commit.agent_ids.join(", ")
            );
            for note in &commit.conflict_notes {
                let _ = writeln!(out, "- {note}");
            }
            markdown_json(&mut out, "Commit details", commit);
        }
        out
    }
}

fn markdown_json(out: &mut String, title: &str, data: &impl Serialize) {
    use std::fmt::Write;
    if let Ok(json) = serde_json::to_string_pretty(data) {
        let _ = writeln!(out, "\n{title}\n\n```json\n{json}\n```");
    }
}

impl Engine {
    pub fn open(path: impl AsRef<Path>, durability: Durability) -> anyhow::Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent)?;
        }
        let mut file_options = OpenOptions::new();
        file_options
            .read(true)
            .write(true)
            .create(true)
            .truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            file_options.mode(0o600);
        }
        file_options.open(path)?;
        let db_path = path.canonicalize()?;
        // Keep the process lock separate from SQLite's platform-specific file locks.
        let mut lock_path = db_path.as_os_str().to_owned();
        lock_path.push(".seedmem-lock");
        let process_lock = file_options.open(lock_path)?;
        FileExt::try_lock_exclusive(&process_lock).map_err(|error| anyhow::anyhow!(
            "Cannot acquire the Seedmem database writer lock for {}. Use --url when a server owns this database ({error})",path.display()
        ))?;
        let db = storage::connect(&db_path, durability).context("Open Seedmem SQLite database")?;
        storage::initialize(&db).context("Initialize Seedmem SQLite schema")?;
        let owners = storage::owners(&db)?;
        let lock = Arc::new(process_lock);
        let checkpointer = storage::Checkpointer::start(db, Arc::clone(&lock))?;
        let engine = Self(Arc::new(Registry {
            db: db_path,
            durability,
            lock,
            users: DashMap::new(),
            checkpointer,
            triggers: Arc::new(triggers::Executor::new()?),
        }));
        for (owner, revision) in owners {
            engine
                .0
                .users
                .insert(owner.clone(), engine.start_actor(owner, revision)?);
        }
        Ok(engine)
    }

    fn start_actor(&self, owner: String, revision: u64) -> anyhow::Result<Arc<UserActorHandle>> {
        let db = storage::connect(&self.0.db, self.0.durability)?;
        let (tx, rx) = mpsc::channel(QUEUE_SIZE);
        let triggers = triggers::State::load(&db, &owner, tx.downgrade(), self.0.triggers.clone())?;
        let ontology = triggers.snapshot.clone();
        let mut actor = Actor::load(
            db,
            owner,
            revision,
            Arc::clone(&self.0.checkpointer.dirty),
            triggers,
        )?;
        let snapshot = Arc::new(ArcSwap::from_pointee(actor.compile()));
        let published = Arc::clone(&snapshot);
        let lock = Arc::clone(&self.0.lock);
        let worker = std::thread::Builder::new()
            .name("seedmem-writer".into())
            .spawn(move || {
                let _lock = lock;
                actor.resume_runs();
                actor.run(rx, &published);
                drop(actor);
            })?;
        Ok(Arc::new(UserActorHandle {
            ontology,
            tx,
            snapshot,
            worker: Some(worker),
        }))
    }

    pub fn owner_count(&self) -> usize {
        self.0.users.len()
    }

    pub fn user(&self, owner: &str) -> Result<Arc<UserActorHandle>> {
        validate_label("owner", owner, 200)?;
        if let Some(handle) = self.0.users.get(owner) {
            return Ok(Arc::clone(handle.value()));
        }
        Ok(match self.0.users.entry(owner.to_owned()) {
            Entry::Occupied(entry) => Arc::clone(entry.get()),
            Entry::Vacant(entry) => {
                let handle = self.start_actor(owner.into(), 0).map_err(internal)?;
                entry.insert(Arc::clone(&handle));
                handle
            }
        })
    }

    pub fn snapshot(&self, owner: &str) -> Result<Arc<CompiledSnapshot>> {
        validate_label("owner", owner, 200)?;
        Ok(self
            .0
            .users
            .get(owner)
            .map(|entry| entry.snapshot.load_full())
            .unwrap_or_else(|| Arc::new(CompiledSnapshot::new(0, [], Vec::new(), Vec::new()))))
    }

    pub fn recall_local(path: &Path, owner: &str, request: &Recall) -> anyhow::Result<Memory> {
        validate_label("owner", owner, 200)?;
        if !path.is_file() {
            return Ok(CompiledSnapshot::new(0, [], Vec::new(), Vec::new()).recall(request));
        }
        let mut db = storage::reader(path)?;
        let tx = db.transaction()?;
        let revision = storage::owners(&tx)?
            .into_iter()
            .find(|(name, _)| name == owner)
            .map_or(0, |(_, revision)| revision);
        let clients: BTreeMap<_, _> = storage::clients(&tx, owner)?.into_iter().collect();
        Ok(CompiledSnapshot::with_clients(
            revision,
            storage::rules(&tx, owner)?.into_values(),
            Vec::new(),
            clients,
            Vec::new(),
        )
        .recall(request))
    }

    pub fn recall(&self, owner: &str, request: &Recall) -> Result<Memory> {
        validate_label("owner", owner, 200)?;
        if let Some(user) = self
            .0
            .users
            .get(owner)
            .map(|entry| Arc::clone(entry.value()))
        {
            return Ok(user.recall(request));
        }
        Ok(CompiledSnapshot::new(0, [], Vec::new(), Vec::new()).recall(request))
    }

    pub fn protocol(&self, owner: &str) -> Result<ProtocolDescriptor> {
        let snapshot = self.snapshot(owner)?;
        let registered_clients = snapshot.clients.values().map(|c| (**c).clone()).collect();
        let preset_client_ids = preset_manifests()
            .into_iter()
            .map(|m| m.client_id)
            .collect();
        let available_domains: Vec<DomainSpec> = domain_catalog();
        Ok(ProtocolDescriptor {
            protocol_version: PROTOCOL_VERSION,
            protocol_edition: PROTOCOL_EDITION.into(),
            revision: snapshot.revision,
            available_domains,
            registered_clients,
            preset_client_ids,
            endpoints: serde_json::json!({
                "protocol": "GET /v1/protocol",
                "handshake": "POST /v1/handshake",
                "client_manifest": "PUT /v1/clients/{client_id}/manifest",
                "clients": "GET /v1/clients",
                "memory": "GET /v1/memory?client_id=...&since_rev=...",
                "sync": "GET /v1/sync?client_id=...&since_rev=...",
                "align": "POST /v1/align",
                "events": "POST /v1/events",
                "mcp": "POST /mcp"
            }),
        })
    }

    pub fn align(&self, owner: &str, request: &AlignRequest) -> Result<AlignResult> {
        check_memory_text(&request.text)?;
        if let Some(condition) = &request.condition {
            check_memory_text(condition)?;
        }
        if let Some(cid) = &request.client_id {
            validate_label("client_id", cid, 128)?;
        }
        if let Some(scope) = &request.scope {
            validate_label("scope", scope, 100)?;
        }
        if let Some(project) = &request.project {
            validate_label("project", project, 200)?;
        }
        for domain in &request.domains {
            validate_label("domain", domain, 64)?;
        }
        Ok(self.snapshot(owner)?.align(request))
    }

    pub async fn handshake(
        &self,
        owner: &str,
        request: HandshakeRequest,
    ) -> Result<HandshakeResponse> {
        validate_label("client_id", &request.client_id, 128)?;
        let user = self.user(owner)?;
        let (tx, rx) = oneshot::channel();
        user.tx
            .send(Command::Handshake(request, tx))
            .await
            .map_err(internal)?;
        rx.await.map_err(internal)?
    }

    pub async fn ingest(&self, owner: &str, event: IngestEvent) -> Result<Receipt> {
        event.validate()?;
        self.user(owner)?.ingest(event).await
    }

    pub async fn ingest_batch(
        &self,
        owner: &str,
        events: Vec<IngestEvent>,
    ) -> Result<Vec<Receipt>> {
        for event in &events {
            event.validate()?;
        }
        let user = self.user(owner)?;
        user.ingest_batch(events).await
    }

    pub async fn revert(&self, owner: &str, request: Revert) -> Result<Receipt> {
        request.validate()?;
        let user = self.user(owner)?;
        let (tx, rx) = oneshot::channel();
        user.tx
            .send(Command::Revert(request, Instant::now(), tx))
            .await
            .map_err(internal)?;
        rx.await.map_err(internal)?
    }

    pub async fn history(
        &self,
        owner: &str,
        before: Option<u64>,
        limit: usize,
    ) -> Result<Vec<MergeCommit>> {
        validate_label("owner", owner, 200)?;
        let (path, owner) = (self.0.db.clone(), owner.to_string());
        tokio::task::spawn_blocking(move || {
            storage::history(
                &storage::reader(&path)?,
                &owner,
                before.unwrap_or(u64::MAX),
                limit.min(1000) as i64,
                true,
            )
        })
        .await
        .map_err(internal)?
        .map_err(internal)
    }

    pub async fn export(&self, owner: &str) -> Result<Export> {
        validate_label("owner", owner, 200)?;
        let (path, owner) = (self.0.db.clone(), owner.to_string());
        tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
            let mut db = storage::reader(&path)?;
            let tx = db.transaction()?;
            let revision = tx
                .query_row(
                    "SELECT revision FROM owners WHERE owner=?1",
                    [&owner],
                    |r| r.get(0),
                )
                .or_else(|err| match err {
                    rusqlite::Error::QueryReturnedNoRows => Ok(0),
                    _ => Err(err),
                })?;
            let mut rules: Vec<_> = storage::rules(&tx, &owner)?.into_values().collect();
            rules.sort_unstable_by(|a, b| a.scope.cmp(&b.scope).then(a.id.cmp(&b.id)));
            let commits = storage::history(&tx, &owner, u64::MAX, -1, true)?;
            Ok(Export {
                owner,
                revision,
                rules,
                commits,
            })
        })
        .await
        .map_err(internal)?
        .map_err(internal)
    }
}

impl Drop for UserActorHandle {
    fn drop(&mut self) {
        let (closed, _receiver) = mpsc::channel(1);
        drop(std::mem::replace(&mut self.tx, closed));
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl UserActorHandle {
    pub fn snapshot(&self) -> Guard<Arc<CompiledSnapshot>> {
        self.snapshot.load()
    }

    pub fn recall(&self, request: &Recall) -> Memory {
        self.snapshot.load().recall(request)
    }

    async fn ingest(&self, event: IngestEvent) -> Result<Receipt> {
        let started = Instant::now();
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Command::Ingest(event, started, tx))
            .await
            .map_err(internal)?;
        rx.await.map_err(internal)?
    }

    async fn ingest_batch(&self, events: Vec<IngestEvent>) -> Result<Vec<Receipt>> {
        let mut pending = Vec::with_capacity(events.len());
        let started = Instant::now();
        // Reserve the whole chunk before publishing it to minimize queue fragmentation.
        let mut events = events.into_iter();
        while events.len() > 0 {
            let size = events.len().min(GROUP_SIZE);
            let permits = self.tx.reserve_many(size).await.map_err(internal)?;
            for (permit, event) in permits.zip(events.by_ref().take(size)) {
                let (tx, rx) = oneshot::channel();
                permit.send(Command::Ingest(event, started, tx));
                pending.push(rx);
            }
        }
        let mut results = Vec::with_capacity(pending.len());
        for rx in pending {
            results.push(rx.await.map_err(internal)??);
        }
        Ok(results)
    }
}

struct Actor {
    triggers: triggers::State,
    owner: String,
    db: Connection,
    rules: HashMap<String, Arc<Rule>>,
    clients: BTreeMap<String, Arc<ClientManifest>>,
    revision: u64,
    index: MatchIndex,
    seen: HashSet<String>,
    receipts: HashMap<String, Receipt>,
    agents: HashMap<String, Agent>,
    recent_conflicts: Vec<String>,
    dirty_wal: Arc<AtomicBool>,
}

type Job = (IngestEvent, Instant, oneshot::Sender<Result<Receipt>>);

impl Actor {
    fn load(
        db: Connection,
        owner: String,
        revision: u64,
        dirty_wal: Arc<AtomicBool>,
        triggers: triggers::State,
    ) -> anyhow::Result<Self> {
        let rules = storage::rules(&db, &owner)?;
        let clients: BTreeMap<_, _> = storage::clients(&db, &owner)?.into_iter().collect();
        let mut index = MatchIndex::default();
        for rule in rules.values() {
            index.update(None, Some(rule));
        }
        let events = storage::all_events(&db, &owner)?;
        let recent_conflicts = storage::recent_conflicts(&db, &owner)?;
        let mut actor = Self {
            owner,
            db,
            rules,
            clients,
            revision,
            index,
            seen: HashSet::new(),
            receipts: HashMap::new(),
            agents: HashMap::new(),
            recent_conflicts,
            dirty_wal,
            triggers,
        };
        for record in &events {
            actor.track(record, Utc::now());
        }
        // Historical event timestamps are reconstructed from their associated commit.
        for commit in storage::history(&actor.db, &actor.owner, u64::MAX, -1, false)?
            .iter()
            .rev()
        {
            for id in &commit.agent_ids {
                if let Some(agent) = actor.agents.get_mut(id) {
                    agent.last_seen = commit.created_at;
                }
            }
        }
        Ok(actor)
    }

    fn compile(&self) -> CompiledSnapshot {
        CompiledSnapshot::with_clients(
            self.revision,
            self.rules.values().cloned(),
            self.agents.values().cloned().collect(),
            self.clients.clone(),
            self.recent_conflicts.clone(),
        )
    }

    fn resolve_manifest(&self, client_id: &str) -> Option<ClientManifest> {
        let key = client_id.trim().to_ascii_lowercase();
        self.clients
            .get(&key)
            .map(|c| (**c).clone())
            .or_else(|| preset_manifest(&key))
    }

    fn validate_client_write(&self, event: &IngestEvent) -> Result<Option<ClientManifest>> {
        let Some(client_id) = &event.client_id else {
            return Ok(preset_manifest(&event.agent_id));
        };
        let Some(manifest) = self.resolve_manifest(client_id) else {
            return Ok(None);
        };
        if !manifest.can_write_scope(&event.scope, event.project.as_deref()) {
            return Err(Error::Invalid(format!(
                "Client '{}' cannot write scope '{}' (allowed scopes: {})",
                manifest.client_id,
                event.scope,
                manifest.writable_scopes.join(", ")
            )));
        }
        if !event.domains.is_empty()
            && let Some(bad) = event.domains.iter().find(|d| !manifest.can_write_domain(d))
        {
            return Err(Error::Invalid(format!(
                "Client '{}' cannot write domain '{}' (allowed domains: {})",
                manifest.client_id,
                bad,
                manifest.writable_domains.join(", ")
            )));
        }
        if event.kind == Kind::Delete
            && let Some(rule_id) = &event.rule_id
            && let Some(existing) = self.rules.get(rule_id)
            && !manifest.can_write_scope(&existing.scope, existing.project.as_deref())
        {
            return Err(Error::Invalid(format!(
                "Client '{}' cannot delete rule '{}' in scope '{}'",
                manifest.client_id, rule_id, existing.scope
            )));
        }
        Ok(Some(manifest))
    }

    fn track(&mut self, record: &RecordedEvent, now: DateTime<Utc>) {
        self.seen.insert(record.event.idempotency_key.clone());
        self.receipts
            .insert(record.event.idempotency_key.clone(), record.receipt.clone());
        let agent = self
            .agents
            .entry(record.event.agent_id.clone())
            .or_insert_with(|| Agent {
                agent_id: record.event.agent_id.clone(),
                last_seen: now,
                event_count: 0,
                last_revision: 0,
            });
        agent.event_count += 1;
        agent.last_seen = now;
        agent.last_revision = record.receipt.revision;
    }

    fn run(&mut self, mut rx: mpsc::Receiver<Command>, snapshot: &ArcSwap<CompiledSnapshot>) {
        let mut next = None;
        while let Some(command) = next.take().or_else(|| rx.blocking_recv()) {
            match command {
                Command::Ontology(job) => job(self),
                Command::Ingest(event, start, reply) => {
                    let mut jobs = vec![(event, start, reply)];
                    while jobs.len() < GROUP_SIZE {
                        match rx.try_recv() {
                            Ok(Command::Ingest(event, start, reply)) => {
                                jobs.push((event, start, reply))
                            }
                            Ok(command) => {
                                next = Some(command);
                                break;
                            }
                            Err(_) => break,
                        }
                    }
                    self.ingest_group(jobs, snapshot);
                }
                Command::Revert(request, start, reply) => {
                    let result = self.revert(request, start, snapshot);
                    let _ = reply.send(result);
                }
                Command::Handshake(request, reply) => {
                    let result = self.handshake(request, snapshot);
                    let _ = reply.send(result);
                }
            }
        }
    }

    fn handshake(
        &mut self,
        request: HandshakeRequest,
        snapshot: &ArcSwap<CompiledSnapshot>,
    ) -> Result<HandshakeResponse> {
        let now = Utc::now();
        let since_rev = request.since_rev;
        let key = request.client_id.trim().to_ascii_lowercase();
        let existing = self.clients.get(&key).map(Arc::as_ref);
        let (manifest, protocol_notes) = request.resolve(existing, self.revision, now)?;
        storage::put_client(&self.db, &self.owner, &manifest).map_err(internal)?;
        self.dirty_wal.store(true, Ordering::Release);
        self.clients
            .insert(manifest.client_id.clone(), Arc::new(manifest.clone()));
        let compiled = Arc::new(self.compile());
        snapshot.store(Arc::clone(&compiled));
        let query = Recall {
            client_id: Some(manifest.client_id.clone()),
            max_chars: usize::MAX,
            ..Default::default()
        };
        let aligned_rule_count = compiled.recall(&query).rules.len();
        let delta = since_rev.map(|since| compiled.delta_for(&query, since, now));
        Ok(HandshakeResponse {
            protocol_version: PROTOCOL_VERSION,
            protocol_edition: PROTOCOL_EDITION.into(),
            revision: self.revision,
            manifest,
            available_domains: domain_catalog(),
            aligned_rule_count,
            delta,
            protocol_notes,
        })
    }

    fn ingest_group(&mut self, jobs: Vec<Job>, snapshot: &ArcSwap<CompiledSnapshot>) {
        let now = Utc::now();
        let mut group = Group::new(self.revision + 1, now, "merge");
        let mut positions = HashMap::<String, usize>::new();
        let mut responses = Vec::with_capacity(jobs.len());
        let mut response = Vec::with_capacity(jobs.len());
        for (event, start, reply) in jobs {
            let receipt = if self.seen.contains(&event.idempotency_key) {
                Response::Duplicate(self.receipts[&event.idempotency_key].clone())
            } else if let Some(&position) = positions.get(&event.idempotency_key) {
                Response::Pending(position, true)
            } else {
                match self.validate_client_write(&event) {
                    Err(err) => Response::Rejected(err),
                    Ok(manifest) => {
                        let mut item = consolidate(
                            &event,
                            &self.rules,
                            &self.index,
                            &group.staged,
                            manifest.as_ref(),
                            group.revision,
                            now,
                        );
                        if let Some(ref m) = manifest
                            && !item.effective_domains.is_empty()
                            && event.domains.is_empty()
                        {
                            let constrained: Vec<String> = item
                                .effective_domains
                                .iter()
                                .filter(|d| m.can_write_domain(d))
                                .cloned()
                                .collect();
                            if !constrained.is_empty() && constrained != item.effective_domains {
                                item.effective_domains = constrained.clone();
                                if let Some(change) = item.changes.last_mut()
                                    && let Some(after) = &mut change.after
                                {
                                    after.domains = constrained;
                                }
                                item.alignment_notes.push(format!(
                                    "Constrained rule domains to client '{}' contract.",
                                    m.client_id
                                ));
                            }
                        }
                        let position = group.events.len();
                        positions.insert(event.idempotency_key.clone(), position);
                        group.add(
                            event,
                            item.rule_id,
                            item.changes,
                            item.conflicts,
                            item.effective_domains,
                            item.alignment_notes,
                        );
                        Response::Pending(position, false)
                    }
                }
            };
            response.push(receipt);
            responses.push((start, reply));
        }
        let committed = group.events.is_empty()
            || self
                .commit(&mut group, snapshot)
                .map_err(|error| eprintln!("Seedmem commit failed: {error:#}"))
                .is_ok();
        for ((start, reply), status) in responses.into_iter().zip(response) {
            let result = match status {
                Response::Duplicate(receipt) => Ok((receipt, true)),
                Response::Rejected(error) => Err(error),
                Response::Pending(index, duplicate) if committed => {
                    Ok((group.events[index].receipt.clone(), duplicate))
                }
                Response::Pending(..) => {
                    Err(Error::Internal("Could not commit Seedmem events".into()))
                }
            }
            .map(|(mut receipt, duplicate)| {
                if duplicate {
                    receipt.status = "already_processed".into();
                }
                receipt.latency_us = elapsed_us(start);
                receipt
            });
            let _ = reply.send(result);
        }
    }

    fn revert(
        &mut self,
        request: Revert,
        start: Instant,
        snapshot: &ArcSwap<CompiledSnapshot>,
    ) -> Result<Receipt> {
        if let Some(key) = &request.request_id
            && let Some(receipt) = self.receipts.get(key)
        {
            if receipt.status != "reverted" {
                return Err(Error::Invalid(
                    "request_id already refers to a different operation".into(),
                ));
            }
            let mut receipt = receipt.clone();
            receipt.status = "already_processed".into();
            receipt.latency_us = elapsed_us(start);
            return Ok(receipt);
        }
        let (target, changes) = if let Some(commit_id) = request.commit_id {
            let commit = storage::commit(&self.db, &self.owner, &commit_id)
                .map_err(internal)?
                .ok_or_else(|| Error::Missing("Merge commit was not found".into()))?;
            let changes = commit
                .rule_ids
                .into_iter()
                .zip(commit.before_json)
                .zip(commit.after_json)
                .map(|((rule_id, before), after)| Change {
                    rule_id,
                    before,
                    after,
                })
                .collect::<Vec<_>>();
            (commit_id, changes)
        } else {
            let by_id = request.event_id.is_some();
            let key = request
                .event_id
                .or(request.idempotency_key)
                .unwrap_or_default();
            let event = storage::event(&self.db, &self.owner, &key, by_id)
                .map_err(internal)?
                .ok_or_else(|| Error::Missing("Event was not found".into()))?;
            (event.event_id, event.changes)
        };
        if changes.is_empty() {
            return Err(Error::Invalid(
                "This target has no rule changes to revert".into(),
            ));
        }
        let mut group = Group::new(self.revision + 1, Utc::now(), "revert");
        group.target = Some(target);
        group.reason = request.reason;
        let mut inverse = Vec::with_capacity(changes.len());
        for change in changes {
            let current = self.rules.get(&change.rule_id).map(Arc::as_ref);
            let matches = match (current, change.after.as_ref()) {
                (Some(current), Some(after)) => {
                    let mut expected = after.clone();
                    expected.revision = current.revision;
                    &expected == current
                }
                (None, None) => true,
                _ => false,
            };
            if !matches {
                return Err(Error::Stale(format!(
                    "Rule {} changed after the target. Revert the newer change first.",
                    change.rule_id
                )));
            }
            let after = change.before.map(|mut rule| {
                rule.revision = group.revision;
                rule
            });
            inverse.push(Change {
                rule_id: change.rule_id,
                before: current.cloned(),
                after,
            });
        }
        let event = IngestEvent {
            idempotency_key: request
                .request_id
                .unwrap_or_else(|| format!("seedmem/revert/{}", Uuid::new_v4())),
            agent_id: "seedmem-revert".into(),
            kind: Kind::Revert,
            scope: "global".into(),
            evidence: group.reason.clone().unwrap_or_default(),
            ..Default::default()
        };
        let rule_id = (inverse.len() == 1).then(|| inverse[0].rule_id.clone());
        group.add(event, rule_id, inverse, Vec::new(), Vec::new(), Vec::new());
        self.commit(&mut group, snapshot).map_err(internal)?;
        let mut receipt = group.events[0].receipt.clone();
        receipt.latency_us = elapsed_us(start);
        Ok(receipt)
    }

    fn commit(
        &mut self,
        group: &mut Group,
        snapshot: &ArcSwap<CompiledSnapshot>,
    ) -> anyhow::Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut commit = group.describe();
        commit.latency_us = elapsed_us(group.started);
        for record in &mut group.events {
            record.receipt.latency_us = commit.latency_us;
        }
        storage::put_commit(&tx, &self.owner, &commit, &group.events)?;
        for (id, rule) in &group.staged {
            storage::put_rule(&tx, &self.owner, id, rule.as_deref())?;
        }
        tx.commit()?;
        self.dirty_wal.store(true, Ordering::Release);

        for (id, rule) in group.staged.drain() {
            self.index
                .update(self.rules.get(&id).map(Arc::as_ref), rule.as_deref());
            if let Some(rule) = rule {
                self.rules.insert(id, rule);
            } else {
                self.rules.remove(&id);
            }
        }
        self.revision = group.revision;
        for event in &group.events {
            self.track(event, group.now);
        }
        if !commit.conflict_notes.is_empty() {
            self.recent_conflicts.splice(..0, commit.conflict_notes);
            self.recent_conflicts.truncate(16);
        }
        snapshot.store(Arc::new(self.compile()));
        Ok(())
    }
}

enum Response {
    Duplicate(Receipt),
    Pending(usize, bool),
    Rejected(Error),
}

fn elapsed_us(start: Instant) -> u64 {
    start.elapsed().as_micros().min(u64::MAX as u128) as u64
}

struct Group {
    revision: u64,
    id: String,
    kind: &'static str,
    now: DateTime<Utc>,
    started: Instant,
    target: Option<String>,
    reason: Option<String>,
    staged: HashMap<String, Option<Arc<Rule>>>,
    changes: BTreeMap<String, (Option<Rule>, Option<Rule>)>,
    events: Vec<RecordedEvent>,
}

impl Group {
    fn new(revision: u64, now: DateTime<Utc>, kind: &'static str) -> Self {
        Self {
            revision,
            id: Uuid::new_v4().to_string(),
            kind,
            now,
            started: Instant::now(),
            target: None,
            reason: None,
            staged: HashMap::new(),
            changes: BTreeMap::new(),
            events: Vec::new(),
        }
    }

    fn add(
        &mut self,
        event: IngestEvent,
        rule_id: Option<String>,
        changes: Vec<Change>,
        conflicts: Vec<String>,
        effective_domains: Vec<String>,
        alignment_notes: Vec<String>,
    ) {
        for change in &changes {
            self.staged
                .insert(change.rule_id.clone(), change.after.clone().map(Arc::new));
            self.changes
                .entry(change.rule_id.clone())
                .and_modify(|pair| pair.1 = change.after.clone())
                .or_insert_with(|| (change.before.clone(), change.after.clone()));
        }
        let event_id = Uuid::new_v4().to_string();
        let receipt = Receipt {
            revision: self.revision,
            status: merge_status(self.kind, &conflicts).into(),
            rule_id,
            commit_id: self.id.clone(),
            event_id: event_id.clone(),
            conflict_notes: conflicts,
            latency_us: 0,
            effective_domains,
            alignment_notes,
        };
        self.events.push(RecordedEvent {
            event_id,
            event,
            changes,
            receipt,
        });
    }

    fn describe(&self) -> MergeCommit {
        let agent_ids = self
            .events
            .iter()
            .map(|e| e.event.agent_id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let conflict_notes: Vec<_> = self
            .events
            .iter()
            .flat_map(|e| e.receipt.conflict_notes.iter().cloned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let (before_json, after_json) = self.changes.values().cloned().unzip();
        MergeCommit {
            commit_id: self.id.clone(),
            revision: self.revision,
            kind: self.kind.into(),
            status: merge_status(self.kind, &conflict_notes).into(),
            created_at: self.now,
            event_count: self.events.len(),
            agent_ids,
            conflict_notes,
            before_json,
            after_json,
            rule_ids: self.changes.keys().cloned().collect(),
            latency_us: 0,
            target: self.target.clone(),
            reason: self.reason.clone(),
            events: Vec::new(),
        }
    }
}

fn merge_status(kind: &str, conflicts: &[String]) -> &'static str {
    if kind == "revert" {
        "reverted"
    } else if conflicts.is_empty() {
        "merged"
    } else {
        "merged_with_conflict"
    }
}
