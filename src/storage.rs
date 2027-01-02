use crate::{
    model::{MergeCommit, RecordedEvent, Rule},
    protocol::ClientManifest,
};
use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags, Transaction, params};
use serde::de::DeserializeOwned;
use std::{
    collections::HashMap,
    fs::File,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

#[derive(Clone, Copy, Debug, Default, clap::ValueEnum)]
pub enum Durability {
    #[default]
    Normal,
    Full,
}

pub fn connect(path: &Path, durability: Durability) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_secs(15))?;
    db.execute_batch(match durability {
        Durability::Normal => "PRAGMA synchronous=NORMAL;",
        Durability::Full => "PRAGMA synchronous=FULL;",
    })?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA wal_autocheckpoint=0; PRAGMA temp_store=MEMORY; PRAGMA mmap_size=268435456; PRAGMA cache_size=-64000;")?;
    Ok(db)
}

pub fn initialize(db: &Connection) -> Result<()> {
    db.execute_batch(
        "PRAGMA journal_mode=WAL;
         CREATE TABLE IF NOT EXISTS owners (owner TEXT PRIMARY KEY, revision INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS ontology_entities (
             owner TEXT NOT NULL REFERENCES owners(owner), entity_id TEXT NOT NULL, kind TEXT NOT NULL,
             active INTEGER NOT NULL, version INTEGER NOT NULL, data TEXT NOT NULL,
             PRIMARY KEY(owner,entity_id)
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS ontology_bindings (
             owner TEXT NOT NULL REFERENCES owners(owner), binding_id TEXT NOT NULL,
             entity_id TEXT NOT NULL, enabled INTEGER NOT NULL, data TEXT NOT NULL,
             PRIMARY KEY(owner,binding_id)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS ontology_targets ON ontology_bindings(owner,entity_id,enabled);
         CREATE TABLE IF NOT EXISTS ontology_runs (
             owner TEXT NOT NULL REFERENCES owners(owner), run_id TEXT NOT NULL, entity_id TEXT NOT NULL,
             binding_id TEXT NOT NULL, status TEXT NOT NULL, idempotency_key TEXT NOT NULL,
             created_at TEXT NOT NULL, data TEXT NOT NULL, sequence INTEGER NOT NULL, event TEXT,
             PRIMARY KEY(owner,run_id), UNIQUE(owner,idempotency_key), UNIQUE(owner,sequence)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS ontology_pending ON ontology_runs(owner,binding_id,sequence) WHERE event IS NOT NULL;
         CREATE TABLE IF NOT EXISTS rules (
             owner TEXT NOT NULL REFERENCES owners(owner), rule_id TEXT NOT NULL,
             scope TEXT NOT NULL, project TEXT, active INTEGER NOT NULL, data TEXT NOT NULL,
             PRIMARY KEY(owner, rule_id)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS rules_scope ON rules(owner,scope,project,active);
         CREATE TABLE IF NOT EXISTS merge_commits (
             owner TEXT NOT NULL REFERENCES owners(owner), revision INTEGER NOT NULL, commit_id TEXT NOT NULL,
             kind TEXT NOT NULL, event_count INTEGER NOT NULL, agent_ids TEXT NOT NULL, conflict_notes TEXT NOT NULL,
             before_json TEXT NOT NULL, after_json TEXT NOT NULL, data TEXT NOT NULL,
             PRIMARY KEY(owner, revision), UNIQUE(owner,commit_id)
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS events (
             owner TEXT NOT NULL, idempotency_key TEXT NOT NULL, event_id TEXT NOT NULL, revision INTEGER NOT NULL,
             ordinal INTEGER NOT NULL, agent_id TEXT NOT NULL, data TEXT NOT NULL,
             PRIMARY KEY(owner,revision,ordinal), UNIQUE(owner,idempotency_key), UNIQUE(owner,event_id),
             FOREIGN KEY(owner,revision) REFERENCES merge_commits(owner,revision)
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS clients (
             owner TEXT NOT NULL, client_id TEXT NOT NULL, data TEXT NOT NULL,
             PRIMARY KEY(owner, client_id)
         ) WITHOUT ROWID;",
    )?;
    Ok(())
}

pub struct Checkpointer {
    pub dirty: Arc<AtomicBool>,
    shutdown: mpsc::Sender<()>,
    worker: Option<JoinHandle<()>>,
}

impl Checkpointer {
    pub fn start(db: Connection, process_lock: Arc<File>) -> Result<Self> {
        let dirty = Arc::new(AtomicBool::new(false));
        let pending = Arc::clone(&dirty);
        let (shutdown, stopped) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("seedmem-checkpoint".into())
            .spawn(move || {
                let _lock = process_lock;
                loop {
                    let shutdown = !matches!(
                        stopped.recv_timeout(Duration::from_millis(250)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    );
                    if pending.swap(false, Ordering::AcqRel) {
                        match db.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
                            Ok((row.get::<_, i64>(1)?, row.get::<_, i64>(2)?))
                        }) {
                            Ok((log, done)) if log > done => pending.store(true, Ordering::Release),
                            Ok(_) => {}
                            Err(error) => {
                                pending.store(true, Ordering::Release);
                                eprintln!("Seedmem WAL checkpoint: {error}");
                            }
                        }
                    }
                    if shutdown {
                        break;
                    }
                }
                drop(db);
            })?;
        Ok(Self {
            dirty,
            shutdown,
            worker: Some(worker),
        })
    }
}

impl Drop for Checkpointer {
    fn drop(&mut self) {
        let _ = self.shutdown.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub fn reader(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_secs(15))?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA temp_store=MEMORY; PRAGMA mmap_size=268435456; PRAGMA cache_size=-64000;")?;
    Ok(db)
}

pub fn owners(db: &Connection) -> Result<Vec<(String, u64)>> {
    let mut stmt = db.prepare(
        "SELECT owner, revision FROM owners
         UNION
         SELECT DISTINCT owner, 0 FROM clients WHERE owner NOT IN (SELECT owner FROM owners)",
    )?;
    Ok(stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

fn list<T: DeserializeOwned>(
    db: &Connection,
    sql: &str,
    args: impl rusqlite::Params,
) -> Result<Vec<T>> {
    let mut stmt = db.prepare_cached(sql)?;
    stmt.query_map(args, |row| row.get::<_, String>(0))?
        .map(|row| Ok(serde_json::from_str(&row?)?))
        .collect()
}

pub fn rules(db: &Connection, owner: &str) -> Result<HashMap<String, Arc<Rule>>> {
    Ok(
        list::<Rule>(db, "SELECT data FROM rules WHERE owner=?1", [owner])?
            .into_iter()
            .map(|rule| (rule.id.clone(), Arc::new(rule)))
            .collect(),
    )
}

pub fn clients(db: &Connection, owner: &str) -> Result<HashMap<String, Arc<ClientManifest>>> {
    Ok(
        list::<ClientManifest>(db, "SELECT data FROM clients WHERE owner=?1", [owner])?
            .into_iter()
            .map(|manifest| (manifest.client_id.clone(), Arc::new(manifest)))
            .collect(),
    )
}

pub fn put_client(db: &Connection, owner: &str, manifest: &ClientManifest) -> Result<()> {
    db.prepare_cached(
        "INSERT INTO clients VALUES(?1,?2,?3)
         ON CONFLICT(owner,client_id) DO UPDATE SET data=excluded.data",
    )?
    .execute(params![
        owner,
        manifest.client_id,
        serde_json::to_string(manifest)?
    ])?;
    Ok(())
}

pub fn put_rule(
    tx: &Transaction<'_>,
    owner: &str,
    rule_id: &str,
    rule: Option<&Rule>,
) -> Result<()> {
    if let Some(rule) = rule {
        tx.prepare_cached("INSERT INTO rules VALUES(?1,?2,?3,?4,?5,?6)
         ON CONFLICT(owner,rule_id) DO UPDATE SET scope=excluded.scope,project=excluded.project,active=excluded.active,data=excluded.data")?
            .execute(params![owner, rule_id, rule.scope, rule.project, rule.active, serde_json::to_string(rule)?])?;
    } else {
        tx.prepare_cached("DELETE FROM rules WHERE owner=?1 AND rule_id=?2")?
            .execute(params![owner, rule_id])?;
    }
    Ok(())
}

pub fn put_commit(
    tx: &Transaction<'_>,
    owner: &str,
    commit: &MergeCommit,
    events: &[RecordedEvent],
) -> Result<()> {
    tx.prepare_cached("INSERT INTO owners VALUES(?1,?2) ON CONFLICT(owner) DO UPDATE SET revision=excluded.revision")?
        .execute(params![owner, commit.revision])?;
    tx.prepare_cached("INSERT INTO merge_commits VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)")?
        .execute(params![
            owner,
            commit.revision,
            commit.commit_id,
            commit.kind,
            commit.event_count,
            serde_json::to_string(&commit.agent_ids)?,
            serde_json::to_string(&commit.conflict_notes)?,
            serde_json::to_string(&commit.before_json)?,
            serde_json::to_string(&commit.after_json)?,
            serde_json::to_string(commit)?
        ])?;
    let mut stmt = tx.prepare_cached("INSERT INTO events VALUES(?1,?2,?3,?4,?5,?6,?7)")?;
    for (ordinal, event) in events.iter().enumerate() {
        stmt.execute(params![
            owner,
            event.event.idempotency_key,
            event.event_id,
            commit.revision,
            ordinal,
            event.event.agent_id,
            serde_json::to_string(event)?
        ])?;
    }
    Ok(())
}

pub fn all_events(db: &Connection, owner: &str) -> Result<Vec<RecordedEvent>> {
    list(
        db,
        "SELECT data FROM events WHERE owner=?1 ORDER BY revision, ordinal",
        [owner],
    )
}

pub fn commit(db: &Connection, owner: &str, commit_id: &str) -> Result<Option<MergeCommit>> {
    Ok(list(
        db,
        "SELECT data FROM merge_commits WHERE owner=?1 AND commit_id=?2",
        params![owner, commit_id],
    )?
    .pop())
}

pub fn event(
    db: &Connection,
    owner: &str,
    key: &str,
    by_id: bool,
) -> Result<Option<RecordedEvent>> {
    let sql = if by_id {
        "SELECT data FROM events WHERE owner=?1 AND event_id=?2"
    } else {
        "SELECT data FROM events WHERE owner=?1 AND idempotency_key=?2"
    };
    Ok(list(db, sql, params![owner, key])?.pop())
}

pub fn history(
    db: &Connection,
    owner: &str,
    before: u64,
    limit: i64,
    include_events: bool,
) -> Result<Vec<MergeCommit>> {
    let mut commits = list::<MergeCommit>(
        db,
        "SELECT data FROM merge_commits WHERE owner=?1 AND revision < ?2 ORDER BY revision DESC LIMIT ?3",
        params![owner, before.min(i64::MAX as u64), limit],
    )?;
    if include_events {
        for commit in &mut commits {
            commit.events = list(
                db,
                "SELECT data FROM events WHERE owner=?1 AND revision=?2 ORDER BY ordinal",
                params![owner, commit.revision],
            )
            .context("load commit events")?;
        }
    }
    Ok(commits)
}

pub fn recent_conflicts(db: &Connection, owner: &str) -> Result<Vec<String>> {
    let commits: Vec<Vec<String>> = list(
        db,
        "SELECT conflict_notes FROM merge_commits WHERE owner=?1 AND conflict_notes!='[]' ORDER BY revision DESC LIMIT 16",
        [owner],
    )?;
    Ok(commits.into_iter().flatten().take(16).collect())
}

use crate::ontology::{Binding, Entity, Event, TriggerRun};

pub fn ontology_entities(db: &Connection, owner: &str) -> Result<Vec<Entity>> {
    list(
        db,
        "SELECT data FROM ontology_entities WHERE owner=?1",
        [owner],
    )
}
pub fn ontology_bindings(db: &Connection, owner: &str) -> Result<Vec<Binding>> {
    list(
        db,
        "SELECT data FROM ontology_bindings WHERE owner=?1",
        [owner],
    )
}
pub fn ontology_runs(db: &Connection, owner: &str, id: Option<&str>) -> Result<Vec<TriggerRun>> {
    list(
        db,
        "SELECT data FROM ontology_runs WHERE owner=?1 AND (?2 IS NULL OR entity_id=?2) ORDER BY sequence DESC",
        params![owner, id],
    )
}
pub fn put_entity(tx: &Transaction, owner: &str, e: &Entity) -> Result<()> {
    tx.execute("INSERT OR IGNORE INTO owners VALUES(?1,0)", [owner])?;
    tx.execute(
        "INSERT OR REPLACE INTO ontology_entities VALUES (?1,?2,?3,?4,?5,?6)",
        params![
            owner,
            e.id,
            e.kind,
            e.active,
            e.version,
            serde_json::to_string(e)?
        ],
    )?;
    Ok(())
}
pub fn put_binding(db: &Connection, owner: &str, b: &Binding) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO ontology_bindings VALUES (?1,?2,?3,?4,?5)",
        params![
            owner,
            b.id,
            b.entity_id,
            b.enabled,
            serde_json::to_string(b)?
        ],
    )?;
    Ok(())
}
pub fn enqueue(tx: &Transaction, owner: &str, r: &TriggerRun, event: &Event) -> Result<()> {
    tx.prepare_cached(
        "INSERT INTO ontology_runs VALUES (?1,?2,?3,?4,'queued',?5,?6,?7,
 (SELECT COALESCE(MAX(sequence),0)+1 FROM ontology_runs WHERE owner=?1),?8)",
    )?
    .execute(params![
        owner,
        r.run_id,
        r.entity_id,
        r.binding_id,
        r.idempotency_key,
        r.created_at.to_rfc3339(),
        serde_json::to_string(r)?,
        serde_json::to_string(event)?
    ])?;
    Ok(())
}
pub fn pending(db: &Connection, owner: &str) -> Result<Vec<(String, String)>> {
    let mut stmt=db.prepare("SELECT binding_id,run_id FROM ontology_runs WHERE owner=?1 AND event IS NOT NULL ORDER BY sequence")?;
    Ok(stmt
        .query_map([owner], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}
pub fn load_run(db: &Connection, owner: &str, id: &str) -> Result<(TriggerRun, Event)> {
    let (data, event): (String, String) = db.query_row(
        "SELECT data,event FROM ontology_runs WHERE owner=?1 AND run_id=?2",
        params![owner, id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok((serde_json::from_str(&data)?, serde_json::from_str(&event)?))
}
pub fn update_run(db: &Connection, owner: &str, r: &TriggerRun) -> Result<()> {
    db.prepare_cached("UPDATE ontology_runs SET status=?3,data=?4,event=CASE WHEN ?5 THEN NULL ELSE event END WHERE owner=?1 AND run_id=?2")?.execute(params![owner,r.run_id,serde_json::to_value(r.status)?.as_str(),serde_json::to_string(r)?,r.finished_at.is_some()])?;
    Ok(())
}
