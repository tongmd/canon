use super::*;
use crate::ontology::*;
use futures::{StreamExt, stream};
use serde_json::json;
use std::collections::VecDeque;

// A separate runtime also supports recovery when Engine::open is called outside Tokio.
pub(super) struct Executor {
    runtime: Option<tokio::runtime::Runtime>,
    dispatcher: Arc<Dispatcher>,
}
impl Executor {
    pub fn new() -> anyhow::Result<Self> {
        let dispatcher = Arc::new(Dispatcher::new()?);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("seedmem-trigger")
            .enable_all()
            .build()?;
        Ok(Self {
            runtime: Some(runtime),
            dispatcher,
        })
    }
}
impl Drop for Executor {
    fn drop(&mut self) {
        // The owner may be dropped inside an async context.
        let runtime = self.runtime.take().unwrap();
        let _ = std::thread::spawn(move || drop(runtime)).join();
    }
}
#[derive(Default, Clone)]
pub(super) struct Snapshot {
    entities: BTreeMap<String, Arc<Entity>>,
    bindings: BTreeMap<String, Arc<Binding>>,
    revision: u64,
}
impl Snapshot {
    fn entity(&self, id: &str) -> Result<&Entity> {
        self.entities
            .get(id)
            .map(Arc::as_ref)
            .filter(|e| e.active)
            .ok_or_else(|| Error::Missing("Unknown entity".into()))
    }
}
type Pending = oneshot::Receiver<Result<TriggerRun>>;
pub(super) struct State {
    pub snapshot: Arc<ArcSwap<Snapshot>>,
    executor: Arc<Executor>,
    writer: mpsc::WeakSender<Command>,
    // Only the head of each FIFO may be scheduled. Mutex acquisition alone
    // cannot guarantee commit order across independently spawned tasks.
    queues: HashMap<String, VecDeque<String>>,
    waiters: HashMap<String, Vec<oneshot::Sender<Result<TriggerRun>>>>,
}
impl State {
    pub fn load(
        db: &Connection,
        owner: &str,
        writer: mpsc::WeakSender<Command>,
        executor: Arc<Executor>,
    ) -> anyhow::Result<Self> {
        let mut s = Snapshot::default();
        for e in storage::ontology_entities(db, owner)? {
            s.revision = s.revision.max(e.revision);
            s.entities.insert(e.id.clone(), Arc::new(e));
        }
        for b in storage::ontology_bindings(db, owner)? {
            s.bindings.insert(b.id.clone(), Arc::new(b));
        }
        let mut queues: HashMap<String, VecDeque<String>> = HashMap::new();
        for (binding, id) in storage::pending(db, owner)? {
            queues.entry(binding).or_default().push_back(id);
        }
        Ok(Self {
            snapshot: Arc::new(ArcSwap::from_pointee(s)),
            executor,
            writer,
            queues,
            waiters: HashMap::new(),
        })
    }
    fn subscribe(&mut self, id: String) -> Pending {
        let (tx, rx) = oneshot::channel();
        self.waiters.entry(id).or_default().push(tx);
        rx
    }
}
fn enqueue(
    tx: &rusqlite::Transaction,
    owner: &str,
    b: &Binding,
    before: Option<&Entity>,
    after: &Entity,
    changed: &[String],
    sync: bool,
) -> anyhow::Result<String> {
    let run_id = Uuid::new_v4().to_string();
    let key = crate::model::hash(
        &json!([
            owner,
            b.id,
            after.id,
            after.version,
            sync.then_some(&run_id)
        ])
        .to_string(),
    );
    let run = TriggerRun {
        run_id: run_id.clone(),
        idempotency_key: key,
        entity_id: after.id.clone(),
        entity_version: after.version,
        binding_id: b.id.clone(),
        driver: b.driver,
        mode: b.mode,
        changed_fields: changed.to_vec(),
        status: RunStatus::Queued,
        summary: String::new(),
        output: serde_json::Value::Null,
        created_at: Utc::now(),
        finished_at: None,
    };
    let event = Event {
        run_id: run_id.clone(),
        entity_id: after.id.clone(),
        entity_version: after.version,
        changed_fields: changed.to_vec(),
        before: before.cloned(),
        after: after.clone(),
        binding: b.clone(),
    };
    storage::enqueue(tx, owner, &run, &event)?;
    Ok(run_id)
}
impl Actor {
    pub(super) fn resume_runs(&mut self) {
        for b in self.triggers.queues.keys().cloned().collect::<Vec<_>>() {
            self.dispatch(&b);
        }
    }
    fn schedule(&mut self, jobs: Vec<(String, String)>) -> Vec<Pending> {
        self.dirty_wal.store(true, Ordering::Release);
        jobs.into_iter()
            .map(|(binding, id)| {
                let rx = self.triggers.subscribe(id.clone());
                let queue = self.triggers.queues.entry(binding.clone()).or_default();
                queue.push_back(id);
                if queue.len() == 1 {
                    self.dispatch(&binding);
                }
                rx
            })
            .collect()
    }
    fn fail_queue(&mut self, binding: &str, error: anyhow::Error) {
        eprintln!("Seedmem outbox persistence failed: {error}");
        for id in &self.triggers.queues[binding] {
            for waiter in self.triggers.waiters.remove(id).unwrap_or_default() {
                let _ = waiter.send(Err(internal(&error)));
            }
        }
    }
    fn dispatch(&mut self, binding: &str) {
        let id = &self.triggers.queues[binding][0];
        let result = storage::load_run(&self.db, &self.owner, id).and_then(|(mut run, event)| {
            run.status = RunStatus::Running;
            storage::update_run(&self.db, &self.owner, &run)?;
            Ok((run, event))
        });
        let (run, event) = match result {
            Ok(pair) => pair,
            Err(err) => return self.fail_queue(binding, err),
        };
        let owner = self.owner.clone();
        let writer = self.triggers.writer.clone();
        let dispatcher = self.triggers.executor.dispatcher.clone();
        self.triggers
            .executor
            .runtime
            .as_ref()
            .unwrap()
            .spawn(async move {
                let run = dispatcher.execute(&owner, event, run).await;
                if let Some(tx) = writer.upgrade() {
                    let _ = tx
                        .send(Command::Ontology(Box::new(move |a| a.finish_run(run))))
                        .await;
                }
            });
    }
    fn finish_run(&mut self, run: TriggerRun) {
        let b = &run.binding_id;
        if let Err(e) = storage::update_run(&self.db, &self.owner, &run) {
            return self.fail_queue(b, e);
        }
        self.dirty_wal.store(true, Ordering::Release);
        for waiter in self
            .triggers
            .waiters
            .remove(&run.run_id)
            .unwrap_or_default()
        {
            let _ = waiter.send(Ok(run.clone()));
        }
        let queue = self.triggers.queues.get_mut(b).unwrap();
        queue.pop_front();
        if queue.is_empty() {
            self.triggers.queues.remove(b);
        } else {
            self.dispatch(b);
        }
    }
    fn mutate(&mut self, mut entity: Entity) -> Result<(EntityReceipt, Vec<Pending>)> {
        entity.validate()?;
        let mut snapshot = (*self.triggers.snapshot.load_full()).clone();
        let before = snapshot.entities.get(&entity.id).map(Arc::as_ref);
        let changed = entity.changes(before);
        let mut jobs = vec![];
        if changed.is_empty() {
            entity = before.unwrap().clone();
        } else {
            entity.version = before.map_or(1, |e| e.version + 1);
            snapshot.revision += 1;
            entity.revision = snapshot.revision;
            entity.updated_at = Utc::now();
            let tx = self
                .db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(internal)?;
            storage::put_entity(&tx, &self.owner, &entity).map_err(internal)?;
            for b in snapshot
                .bindings
                .values()
                .filter(|b| b.entity_id == entity.id && b.enabled && b.mode != TriggerMode::Manual)
            {
                if b.watch_fields.is_empty() || b.watch_fields.iter().any(|k| changed.contains(k)) {
                    let id = enqueue(&tx, &self.owner, b, before, &entity, &changed, false)
                        .map_err(internal)?;
                    jobs.push((b.id.clone(), id));
                }
            }
            tx.commit().map_err(internal)?;
            snapshot
                .entities
                .insert(entity.id.clone(), Arc::new(entity.clone()));
            self.triggers.snapshot.store(Arc::new(snapshot));
        }
        Ok((
            EntityReceipt {
                revision: entity.revision,
                entity,
                changed_fields: changed,
                runs: vec![],
            },
            self.schedule(jobs),
        ))
    }
    fn sync_bindings(&mut self, id: Option<String>) -> Result<Vec<Pending>> {
        let snapshot = self.triggers.snapshot.load_full();
        if let Some(id) = &id {
            snapshot.entity(id)?;
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(internal)?;
        let mut jobs = vec![];
        for b in snapshot
            .bindings
            .values()
            .filter(|b| b.enabled && id.as_ref().is_none_or(|i| i == &b.entity_id))
        {
            if let Ok(e) = snapshot.entity(&b.entity_id) {
                let run = enqueue(&tx, &self.owner, b, Some(e), e, &[], true).map_err(internal)?;
                jobs.push((b.id.clone(), run));
            }
        }
        tx.commit().map_err(internal)?;
        Ok(self.schedule(jobs))
    }
}
async fn collect(pending: Vec<Pending>) -> Result<Vec<TriggerRun>> {
    let mut runs = vec![];
    for rx in pending {
        runs.push(rx.await.map_err(internal)??);
    }
    Ok(runs)
}
impl Engine {
    async fn write_ontology<T: Send + 'static>(
        &self,
        owner: &str,
        f: impl FnOnce(&mut Actor) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let user = self.user(owner)?;
        let (tx, rx) = oneshot::channel();
        user.tx
            .send(Command::Ontology(Box::new(move |actor| {
                let _ = tx.send(f(actor));
            })))
            .await
            .map_err(internal)?;
        rx.await.map_err(internal)?
    }
    async fn change_entity(
        &self,
        owner: &str,
        make: impl FnOnce(&Snapshot) -> Result<Entity> + Send + 'static,
    ) -> Result<EntityReceipt> {
        let (mut receipt, pending) = self
            .write_ontology(owner, move |a| {
                let entity = make(&a.triggers.snapshot.load())?;
                a.mutate(entity)
            })
            .await?;
        receipt.runs = collect(pending).await?;
        Ok(receipt)
    }
    pub async fn upsert_entity(&self, owner: &str, entity: Entity) -> Result<EntityReceipt> {
        self.change_entity(owner, move |_| Ok(entity)).await
    }
    pub async fn patch_entity_fields(
        &self,
        owner: &str,
        id: &str,
        fields: Fields,
    ) -> Result<EntityReceipt> {
        let id = id.to_owned();
        self.change_entity(owner, move |s| {
            let mut e = s.entity(&id)?.clone();
            e.fields.extend(fields);
            Ok(e)
        })
        .await
    }
    pub async fn delete_entity(&self, owner: &str, id: &str) -> Result<EntityReceipt> {
        let id = id.to_owned();
        self.change_entity(owner, move |s| {
            let mut e = s.entity(&id)?.clone();
            e.active = false;
            Ok(e)
        })
        .await
    }
    pub fn get_entity(&self, owner: &str, id: &str) -> Result<Entity> {
        self.user(owner)?.ontology.load().entity(id).cloned()
    }
    pub fn list_entities(&self, owner: &str) -> Result<Vec<Entity>> {
        Ok(self
            .user(owner)?
            .ontology
            .load()
            .entities
            .values()
            .filter(|e| e.active)
            .map(|e| (**e).clone())
            .collect())
    }
    pub async fn upsert_binding(&self, owner: &str, mut b: Binding) -> Result<Binding> {
        b.validate()?;
        self.write_ontology(owner, move |a| {
            let mut s = (*a.triggers.snapshot.load_full()).clone();
            s.entity(&b.entity_id)?;
            b.updated_at = Utc::now();
            storage::put_binding(&a.db, &a.owner, &b).map_err(internal)?;
            a.dirty_wal.store(true, Ordering::Release);
            s.bindings.insert(b.id.clone(), Arc::new(b.clone()));
            a.triggers.snapshot.store(Arc::new(s));
            Ok(b)
        })
        .await
    }
    pub fn list_bindings(&self, owner: &str, id: Option<&str>) -> Result<Vec<Binding>> {
        Ok(self
            .user(owner)?
            .ontology
            .load()
            .bindings
            .values()
            .filter(|b| id.is_none_or(|i| i == b.entity_id))
            .map(|b| (**b).clone())
            .collect())
    }
    pub async fn delete_binding(&self, owner: &str, id: &str) -> Result<Binding> {
        let id = id.to_string();
        self.write_ontology(owner, move |a| {
            let mut s = (*a.triggers.snapshot.load_full()).clone();
            let b = s
                .bindings
                .remove(&id)
                .ok_or_else(|| Error::Missing("Unknown binding".into()))?;
            a.db.execute(
                "DELETE FROM ontology_bindings WHERE owner=?1 AND binding_id=?2",
                [&a.owner, &id],
            )
            .map_err(internal)?;
            a.dirty_wal.store(true, Ordering::Release);
            a.triggers.snapshot.store(Arc::new(s));
            Ok((*b).clone())
        })
        .await
    }
    pub async fn wait_for_runs(&self, owner: &str) -> Result<Vec<TriggerRun>> {
        let pending = self
            .write_ontology(owner, |a| {
                let ids = a
                    .triggers
                    .queues
                    .values()
                    .flatten()
                    .cloned()
                    .collect::<Vec<_>>();
                Ok(ids.into_iter().map(|id| a.triggers.subscribe(id)).collect())
            })
            .await?;
        collect(pending).await
    }
    pub async fn list_trigger_runs(
        &self,
        owner: &str,
        id: Option<&str>,
    ) -> Result<Vec<TriggerRun>> {
        validate_label("owner", owner, 200)?;
        let path = self.0.db.clone();
        let owner = owner.to_owned();
        let id = id.map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            storage::ontology_runs(&storage::reader(&path)?, &owner, id.as_deref())
        })
        .await
        .map_err(internal)?
        .map_err(internal)
    }
    pub async fn sync_ontology(&self, owner: &str, id: Option<&str>) -> Result<Vec<TriggerRun>> {
        let id = id.map(str::to_owned);
        collect(
            self.write_ontology(owner, move |a| a.sync_bindings(id))
                .await?,
        )
        .await
    }
    pub async fn verify_ontology(&self, owner: &str, id: Option<&str>) -> Result<Vec<VerifyItem>> {
        let s = self.user(owner)?.ontology.load_full();
        if let Some(id) = id {
            s.entity(id)?;
        }
        let dispatcher = &self.0.triggers.dispatcher;
        let jobs = s
            .bindings
            .values()
            .filter(|b| b.enabled && id.is_none_or(|i| i == b.entity_id))
            .filter_map(|b| {
                Some(dispatcher.verify((**b).clone(), s.entity(&b.entity_id).ok()?.clone()))
            })
            .collect::<Vec<_>>();
        Ok(stream::iter(jobs).buffered(16).collect().await)
    }
}
