use crate::{
    engine::Engine,
    model::{IngestEvent, Kind},
    protocol::HandshakeRequest,
    search::Recall,
};
use anyhow::{Result, ensure};
use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{sync::Barrier, task::JoinSet};

#[derive(Clone, Copy, clap::Args)]
pub struct Options {
    #[arg(long, default_value_t = 64)]
    pub writers: usize,
    #[arg(long, default_value_t = 64)]
    pub readers: usize,
    #[arg(long, default_value_t = 100)]
    pub events_per_writer: usize,
    #[arg(long, default_value_t = 500)]
    pub reads_per_reader: usize,
}

#[derive(Debug)]
pub struct Report {
    pub events: usize,
    pub reads: usize,
    pub commits: usize,
    pub largest_batch: usize,
    pub wall: Duration,
    pub write_rate: f64,
    pub read_rate: f64,
    pub write_latency: [u64; 3],
    pub read_latency: [u64; 3],
}

enum Sample {
    Writer(Vec<u64>, usize, Duration),
    Reader(Vec<u64>, Duration),
}

fn percentiles(samples: &mut [u64]) -> [u64; 3] {
    samples.sort_unstable();
    [50, 95, 99].map(|p| {
        samples
            .get((samples.len() * p).div_ceil(100).saturating_sub(1))
            .copied()
            .unwrap_or(0)
    })
}

fn event(writer: usize, index: usize) -> IngestEvent {
    let (scope, domains, prefix) = match writer % 4 {
        0 => ("coding", vec!["coding".into()], "SQLite WAL benchmark"),
        1 => (
            "global",
            vec!["ui-taste".into(), "personal-apps".into()],
            "SQLite WAL UI layout benchmark",
        ),
        2 => (
            "global",
            vec!["personal-life".into()],
            "SQLite WAL personal agent benchmark",
        ),
        _ => (
            "liveui",
            vec!["benchmark".into()],
            "SQLite WAL LiveUI演示756 fixture",
        ),
    };
    IngestEvent {
        idempotency_key: format!("bench/{writer}/{index}"),
        agent_id: format!("agent-{writer}"),
        scope: scope.into(),
        domains,
        rule_id: Some(format!("bench-{writer}")),
        kind: Kind::Upsert,
        text: format!("{prefix} agent {writer} sample {index}"),
        ..Default::default()
    }
}

pub async fn run(options: Options) -> Result<Report> {
    let Options {
        writers,
        readers,
        events_per_writer,
        reads_per_reader,
    } = options;
    ensure!(
        (1..=1024).contains(&writers) && (1..=1024).contains(&readers),
        "Use 1–1024 writers and readers"
    );
    ensure!(
        (1..=100_000).contains(&events_per_writer) && (1..=100_000).contains(&reads_per_reader),
        "Use 1–100,000 operations per worker"
    );
    ensure!(
        writers * events_per_writer <= 1_000_000 && readers * reads_per_reader <= 10_000_000,
        "Benchmark total is too large"
    );

    let folder = tempfile::tempdir()?;
    let path = folder.path().join("bench.db");
    let engine = Engine::open(&path, Default::default())?;
    let owner = "benchmark";
    for client_id in ["ulemi", "betty", "rock", "codex"] {
        engine
            .handshake(
                owner,
                HandshakeRequest {
                    client_id: client_id.into(),
                    ..Default::default()
                },
            )
            .await?;
    }
    let handle = engine.user(owner)?;
    let ready = Arc::new(Barrier::new(writers + readers + 1));
    let requests: Vec<Arc<Recall>> = vec![
        Arc::new(Recall {
            client_id: Some("codex".into()),
            scopes: vec!["coding".into()],
            query: "SQLite WAL".into(),
            max_chars: 1024,
            ..Default::default()
        }),
        Arc::new(Recall {
            client_id: Some("ulemi".into()),
            query: "SQLite WAL".into(),
            max_chars: 1024,
            ..Default::default()
        }),
        Arc::new(Recall {
            client_id: Some("betty".into()),
            query: "SQLite WAL".into(),
            max_chars: 1024,
            ..Default::default()
        }),
        Arc::new(Recall {
            client_id: Some("rock".into()),
            query: "SQLite WAL".into(),
            max_chars: 1024,
            ..Default::default()
        }),
    ];
    let mut tasks = JoinSet::<Result<Sample>>::new();
    for writer in 0..writers {
        let engine = engine.clone();
        let ready = Arc::clone(&ready);
        tasks.spawn(async move {
            ready.wait().await;
            let start = Instant::now();
            let mut latencies = Vec::with_capacity(events_per_writer);
            let mut previous = 0;
            for index in 0..events_per_writer {
                let receipt = engine.ingest(owner, event(writer, index)).await?;
                ensure!(
                    receipt.status == "merged" && receipt.revision > previous,
                    "Unexpected writer receipt"
                );
                previous = receipt.revision;
                latencies.push(receipt.latency_us);
            }
            Ok(Sample::Writer(
                latencies,
                events_per_writer,
                start.elapsed(),
            ))
        });
    }
    for reader_idx in 0..readers {
        let (ready, user, request) = (
            Arc::clone(&ready),
            Arc::clone(&handle),
            Arc::clone(&requests[reader_idx % requests.len()]),
        );
        tasks.spawn(async move {
            ready.wait().await;
            let start = Instant::now();
            let mut latencies = Vec::with_capacity(reads_per_reader);
            let mut previous = 0;
            for _ in 0..reads_per_reader {
                let read_start = Instant::now();
                let memory = user.recall(&request);
                latencies.push(read_start.elapsed().as_micros() as u64);
                let no_domain_leak = memory.rules.iter().all(|rule| {
                    let doms = rule.effective_domains();
                    !doms.iter().any(|d| d == "benchmark")
                        && (request.client_id.as_deref() != Some("ulemi")
                            || doms.iter().any(|d| {
                                matches!(
                                    d.as_str(),
                                    "all" | "ui-taste" | "personal-apps" | "communication"
                                )
                            }))
                });
                ensure!(
                    memory.revision >= previous
                        && memory
                            .rules
                            .iter()
                            .all(|rule| rule.revision <= memory.revision)
                        && memory.context.chars().count() <= request.max_chars
                        && no_domain_leak,
                    "Reader observed an inconsistent snapshot or domain leak"
                );
                previous = memory.revision;
                tokio::task::yield_now().await;
            }
            Ok(Sample::Reader(latencies, start.elapsed()))
        });
    }
    let started = Instant::now();
    ready.wait().await;
    let mut events = 0;
    let mut writes = Vec::new();
    let mut reads = Vec::new();
    let mut write_time = Duration::ZERO;
    let mut read_time = Duration::ZERO;
    while let Some(result) = tasks.join_next().await {
        match result?? {
            Sample::Writer(latencies, count, time) => {
                writes.extend(latencies);
                events += count;
                write_time = write_time.max(time);
            }
            Sample::Reader(latencies, time) => {
                reads.extend(latencies);
                read_time = read_time.max(time);
            }
        }
    }
    let wall = started.elapsed();
    let export = engine.export(owner).await?;
    ensure!(
        events == writers * events_per_writer && reads.len() == readers * reads_per_reader,
        "Operation count diverged"
    );
    ensure!(
        export.revision == export.commits.len() as u64
            && handle.snapshot().revision == export.revision,
        "Revision diverged"
    );
    let mut keys = HashSet::with_capacity(events);
    let mut largest_batch = 0;
    for (index, commit) in export.commits.iter().rev().enumerate() {
        ensure!(
            commit.revision == index as u64 + 1
                && commit.event_count == commit.events.len()
                && (1..=256).contains(&commit.event_count),
            "Invalid revision or batch size"
        );
        largest_batch = largest_batch.max(commit.event_count);
        for record in &commit.events {
            ensure!(
                record.receipt.revision == commit.revision
                    && record.receipt.commit_id == commit.commit_id
                    && keys.insert(record.event.idempotency_key.clone()),
                "Invalid event or duplicate key"
            );
        }
    }
    for writer in 0..writers {
        ensure!(
            (0..events_per_writer).all(|index| keys.contains(&format!("bench/{writer}/{index}"))),
            "Lost writer events"
        );
        ensure!(
            export
                .rules
                .iter()
                .any(|rule| rule.id == format!("bench-{writer}")
                    && rule.text == event(writer, events_per_writer - 1).text),
            "Missing final rule"
        );
    }
    let revision = export.revision;
    drop(handle);
    drop(engine);
    let reopened = Engine::open(&path, Default::default())?;
    let reopened_snapshot = reopened.snapshot(owner)?;
    let mut persisted = reopened_snapshot.rules.clone();
    persisted.sort_unstable_by(|a, b| a.scope.cmp(&b.scope).then(a.id.cmp(&b.id)));
    ensure!(
        reopened_snapshot.revision == revision && persisted == export.rules,
        "Reload diverged from committed state"
    );
    ensure!(
        reopened.ingest(owner, event(0, 0)).await?.status == "already_processed"
            && reopened.snapshot(owner)?.revision == revision,
        "Retry mutated durable state"
    );
    let db = rusqlite::Connection::open(&path)?;
    let integrity: String = db.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    ensure!(
        integrity == "ok",
        "SQLite integrity check failed: {integrity}"
    );
    Ok(Report {
        events,
        reads: reads.len(),
        commits: export.commits.len(),
        largest_batch,
        wall,
        write_rate: events as f64 / write_time.as_secs_f64(),
        read_rate: reads.len() as f64 / read_time.as_secs_f64(),
        write_latency: percentiles(&mut writes),
        read_latency: percentiles(&mut reads),
    })
}

impl Report {
    pub fn print(&self) {
        println!("Seedmem WAL group-commit benchmark");
        println!(
            "{} events · {} reads · {:.3} s wall time",
            self.events,
            self.reads,
            self.wall.as_secs_f64()
        );
        println!(
            "{} commits · largest batch {} of 256",
            self.commits, self.largest_batch
        );
        println!(
            "{:.0} write ops/s · {:.0} read ops/s",
            self.write_rate, self.read_rate
        );
        println!("Latency (µs)       p50       p95       p99");
        println!(
            "Writes       {:>9} {:>9} {:>9}",
            self.write_latency[0], self.write_latency[1], self.write_latency[2]
        );
        println!(
            "Reads        {:>9} {:>9} {:>9}",
            self.read_latency[0], self.read_latency[1], self.read_latency[2]
        );
        println!(
            "Verified 0 lost writes · 0 409 lock storms · exact monotonic revision · 0 data corruption"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
    async fn stress_64_writers_and_64_readers() {
        let report = run(Options {
            writers: 64,
            readers: 64,
            events_per_writer: 40,
            reads_per_reader: 120,
        })
        .await
        .unwrap();
        assert_eq!((report.events, report.reads), (2560, 7680));
        assert!(report.largest_batch > 1);
    }
}
