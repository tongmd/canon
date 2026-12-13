<p align="center">
  <img src="assets/canon-banner.png" alt="Canon · 知我 — One Personal Memory for Every AI Agent" width="100%" />
</p>

<h1 align="center">Canon · 知我</h1>

<p align="center">
  <strong>One authoritative personal memory hub for all your AI agents.</strong><br/>
  Single-writer group commits in Rust · Lock-free microsecond recall · Embedded Personal Dashboard · Native Antigravity Plugin &amp; MCP
</p>

<p align="center">
  <a href="https://canon.stonezhang.com"><img src="https://img.shields.io/badge/Live_Demo-canon.stonezhang.com-F59E0B?style=flat-square" alt="Live Demo" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-6366F1?style=flat-square" alt="MIT License" /></a>
  <img src="https://img.shields.io/badge/Rust-Single_Binary-131926?style=flat-square&logo=rust" alt="Rust" />
  <img src="https://img.shields.io/badge/MCP-Stdio_%2B_Streamable_HTTP-10B981?style=flat-square" alt="MCP" />
  <a href="README.zh-CN.md"><img src="https://img.shields.io/badge/文档-简体中文-0B0F17?style=flat-square" alt="简体中文" /></a>
</p>

---

## Why Canon?

When 20+ coding, research, and desktop agents write to local files or SQLite concurrently, optimistic locks (`409` retries), merge trees, and split-brain caches collapse under contention.

**Canon flattens the merge hierarchy to 1:**

- **Agents only submit idempotent events** — never negotiate locks, revisions, or file diffs.
- **One centralized Rust single-writer per owner** drains bounded queues in **group-commit batches (up to 256 events / SQLite WAL transaction)**, deduplicates by `idempotency_key`, merges similar preferences, flags contradictions, and publishes an immutable compiled snapshot atomically via **`ArcSwap`**.
- **Readers never block writers (and writers never block readers)** — lock-free in-memory recall across English tokens and Chinese bigrams in microseconds.
- **Consumer Personal Dashboard embedded in the binary** — inspect **My Canon**, audit the **Merge Feed**, one-click **Revert**, manage **Connected Agents**, export JSON/Markdown, or stress-test **32 concurrent agents** live.

Try the interactive browser dashboard (with live 32-agent Concurrency Lab) at **[canon.stonezhang.com](https://canon.stonezhang.com)**.

## Performance (`canon bench`)

Measured with `cargo run --release -- bench` (64 concurrent writers × 100 events + 64 concurrent readers × 500 recalls against a WAL-backed SQLite store on Apple Silicon):

| Metric | Result |
| --- | --- |
| **Read throughput** | **339,617 ops/s** |
| **Read latency (p50 / p95 / p99)** | **11 µs / 39 µs / 52 µs** |
| **Write throughput (durable WAL)** | **12,711 ops/s** (6,400 events in 0.504 s) |
| **Write latency (p50 / p95 / p99)** | **4.59 ms / 9.42 ms / 13.28 ms** |
| **Group commits** | **167 batches** (max batch 64 / 256) |
| **Lost writes / 409 lock storms / corruption** | **0 / 0 / 0** (exact monotonic revision + SQLite integrity verified) |

Reproduce on your own machine:

```sh
cargo run --release -- bench
```

## Quickstart

```sh
cargo install --locked --path .
canon serve
```

Open **<http://127.0.0.1:19510>** to launch your Personal Dashboard.

- On first launch, Canon generates a bearer token at `~/.canon/token`. Paste it into the dashboard’s **Connection** control.
- Pass `--token-file PATH` or `CANON_TOKEN` to reuse an existing secret, or `canon serve --no-auth` for a disposable local session.

### CLI Examples

```sh
canon ingest --url http://127.0.0.1:19510 --scope coding \
  --idempotency-key example/coding/tests \
  --text "Run the affected tests before finishing."

canon recall --url http://127.0.0.1:19510 --scopes coding --query "tests"
canon history --url http://127.0.0.1:19510
canon revert --url http://127.0.0.1:19510 --commit-id COMMIT_ID
canon export --url http://127.0.0.1:19510 --format markdown --output canon-export.md
```

HTTP clients accept `CANON_URL`, `CANON_OWNER`, and `CANON_TOKEN` / `CANON_TOKEN_FILE`. At the default loopback URL (`http://127.0.0.1:19510`), CLI commands automatically read `~/.canon/token`.

## One-Command Agent Integration

```sh
# Install native Antigravity plugin + Claude Code + Codex + OpenCode + Qwen
canon install --targets all

# Optional: configure Antigravity with native Streamable HTTP MCP + auth variable
canon install --targets antigravity --remote-mcp --remote-auth

# Custom port & shared token file (e.g. drop-in replacement for RecallOS)
canon install --url http://127.0.0.1:19504 --owner default --token-file ~/.canon/token --targets all
```

`canon install` backs up modified files under `~/.canon/backups/`, preserves unrelated settings, and is strictly idempotent.

| Agent / Client | Integration Installed |
| --- | --- |
| **Antigravity** | Native plugin in `~/.gemini/config/plugins/canon/` (`plugin.json`, `mcp_config.json`, `hooks.json` for `PreInvocation` & `SessionStart`, `rules/AGENTS.md`, `skills/canon-memory/SKILL.md`, SVG logo) |
| **Claude Code** | Stdio MCP in `~/.claude.json`, `UserPromptSubmit` hook in `~/.claude/settings.json`, skill |
| **Codex** | `[mcp_servers.canon]` in `~/.codex/config.toml`, `UserPromptSubmit` hook in `~/.codex/hooks.json`, skill |
| **DeepSeek Harness (`dsh`)** | Native Cordis `canon-context` system-prompt plugin + `@deepseek-ai/dsh-mcp-client` Stdio MCP injected into profile `cordis.patch.yml` (plus reusable `~/.canon/integrations/dsh/canon.patch.yml` overlay) |
| **OpenCode** | Local MCP entry + `~/.config/opencode/plugins/canon.js` prompt hook |
| **Qwen** | MCP entry in `~/.qwen/settings.json` |
| **Cursor** | Copy-ready Streamable HTTP MCP snippet in the dashboard |
| **LiveUI / RecallOS clients** | Drop-in `POST /v1/memory` gateway (`snapshot`, `recall`, `apply`, `revert`, `history`) |

Hooks infer scopes from both English and Chinese prompts, walk parent directories for `.canon.json` or `.recallos.json` (`{"project": "..."}`), and fail open cleanly if the daemon is stopped.

## API & Dual MCP Transports

| Route | Purpose |
| --- | --- |
| `GET /`, `GET /health` | Embedded Personal Dashboard and live health/metrics |
| `GET /v1/protocol`, `GET /v1/clients` | Self-describing protocol version, canonical domain catalog, and registered client manifests |
| `POST /v1/handshake`, `PUT /v1/clients/{id}/manifest` | Negotiate a client's domain/scope alignment contract (`ulemi`, `betty`, `rock`, `shui`, `codex`, `antigravity`, ...) and fetch delta since `since_rev` |
| `POST /v1/align`, `GET /v1/sync` | Dry-run rule domain classification & write-boundary checks; lock-free client-aligned delta sync |
| `POST /v1/events`, `POST /v1/events/batch` | Ingest single or batched idempotent events with domain alignment and manifest write guardrails |
| `GET /v1/memory` | Lock-free domain- and client-aligned recall (`owner`, `client_id`, `domains`, `scopes`, `project`, `since_rev`, `query`, `max_chars`) |
| `GET /v1/rules`, `DELETE /v1/rules/{rule_id}` | List rules (with effective `domains`) and soft-delete a rule |
| `GET /v1/merges`, `POST /v1/revert` | Audit merge commits and emit compensating revert commits |
| `GET /v1/agents`, `GET /v1/export` | Connected agent telemetry and full JSON / Markdown export |
| `POST /v1/memory` | Legacy RecallOS compatible RPC (`snapshot`/`recall`/`apply`/`revert`/`history`) |
| `POST /mcp` | Stateless Streamable HTTP MCP (`2025-03-26`, optional `?owner=...`) |

Run `canon mcp --url http://127.0.0.1:19510` (proxy) or `canon mcp --db ~/.canon/canon.db` (direct) for Stdio MCP. Both transports expose `canon_recall`, `canon_ingest`, `canon_align`, `canon_revert`, and `canon_status`.

## Migrating from RecallOS

```sh
canon migrate-recallos --from ~/.personalmemoryos --db ~/.canon/canon.db --owner default
```

- Imports all active rules and preserves historical events as audit observations.
- Never modifies `~/.personalmemoryos` (leaves your legacy files intact as a read-only archive).
- Safe to run multiple times (idempotent deduplication).

## Development & Verification

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo run --release -- bench
```

## License

[MIT](LICENSE)
