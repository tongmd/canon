<p align="center">
  <img src="assets/canon-banner.png" alt="Canon — One Personal Memory for Every AI Agent" width="100%" />
</p>

<h1 align="center">Canon</h1>

<p align="center">
  <strong>One authoritative personal memory hub for all your AI agents and personal apps.</strong><br/>
  Single-writer group commits in Rust | Protocol v2 Domain Alignment | Lock-free microsecond recall | npm SDK, Stdio MCP &amp; Universal Skill
</p>

<p align="center">
  <a href="https://canon.stonezhang.com"><img src="https://img.shields.io/badge/Live_Demo-canon.stonezhang.com-F59E0B?style=flat-square" alt="Live Demo" /></a>
  <a href="https://www.npmjs.com/package/canon-memory"><img src="https://img.shields.io/npm/v/canon-memory?style=flat-square&color=CB3837&logo=npm" alt="npm canon-memory" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-6366F1?style=flat-square" alt="MIT License" /></a>
  <img src="https://img.shields.io/badge/Rust-Single_Binary-131926?style=flat-square&logo=rust" alt="Rust" />
  <img src="https://img.shields.io/badge/MCP-Stdio_%2B_Streamable_HTTP-10B981?style=flat-square" alt="MCP" />
</p>

---

## Why Canon?

When 20+ coding agents, personal assistants (Muse/Betty, Xiaodou/Biubiu, Dots/Rock, OpenClaw), and personal apps (Ulemi, Shui, Eidos) share personal memory concurrently, local Markdown files and optimistic locks (`409` retries) collapse into lock storms, split-brain state, and cross-domain context pollution.

**Canon flattens the merge hierarchy to 1 and isolates context by negotiated domain manifests:**

- **Idempotent event ingestion** — clients never fight over locks or diffs; one centralized Rust single-writer per owner drains bounded queues in **SQLite WAL group-commit batches (up to 256 events/tx)**, deduplicates retries, merges similar rules, flags contradictions, and swaps an immutable **`ArcSwap`** snapshot.
- **Protocol v2 Client Manifest Handshake & Domain Alignment** — every app or assistant declares its `client_id`, `domains` (`all`, `ui-taste`, `personal-apps`, `personal-life`, `communication`, `writing`, `coding`, `ops`, `research`, `benchmark`), and `writable_domains` so product UIs never recall dev/benchmark noise and assistants stay within their write boundaries.
- **Lock-free microsecond recall** — readers never block writers (and writers never block readers), backed by an in-memory bilingual inverted index (English tokens + Chinese bigrams).
- **Embedded Personal Dashboard** — inspect **My Canon**, audit the **Merge Feed**, one-click **Revert**, manage **Connected Agents**, export JSON/Markdown, or stress-test **32 concurrent agents** live at **[canon.stonezhang.com](https://canon.stonezhang.com)**.

## Install via npm or Agent Skill (Zero Rust Build Needed)

### 1. Universal Agent Skill &amp; Plugin (`SKILL.md`)

| Distribution | Command |
| --- | --- |
| **Agent Skills CLI** (Claude Code, Codex, Cursor, Antigravity, OpenCode, Windsurf) | `npx skills add tongmd/canon` |
| **Claude Code Plugin Marketplace** | `/plugin marketplace add tongmd/canon` then `/plugin install canon-memory@tongmd-canon` |
| **ClawHub** (OpenClaw) | `clawhub install canon-memory` |
| **npm CLI / MCP / SDK** | `npx -y canon-memory install --targets all` |

The canonical skill specification lives at [`skills/canon-memory/SKILL.md`](skills/canon-memory/SKILL.md).

### 2. npm CLI, Stdio MCP Bridge & One-Command Agent Setup (`canon-memory`)

```sh
# Wire OpenClaw, Claude Code, Codex, Antigravity, Cursor, OpenCode, or Qwen to a remote/local Canon hub
CANON_TOKEN="<token>" npx -y canon-memory install \
  --url https://api.canon.stonezhang.com \
  --owner default \
  --client-id openclaw \
  --targets openclaw,claude,codex,antigravity,cursor

# Run zero-dependency Protocol v2 Stdio MCP server in any MCP host
CANON_URL="https://api.canon.stonezhang.com" \
CANON_OWNER="default" \
CANON_TOKEN="<token>" \
npx -y canon-memory mcp --client-id betty

# Handshake, recall, dry-run domain alignment, or ingest from any machine
npx -y canon-memory handshake --client-id biubiu --kind personal-agent --domains all,personal-life,communication
npx -y canon-memory recall --client-id biubiu --query "schedule"
npx -y canon-memory align --client-id biubiu --text "Use GitHub for Biubiu collaboration workflows."
npx -y canon-memory ingest --client-id biubiu --domains personal-life,communication \
  --condition "when collaborating with Biubiu" \
  "Use GitHub for Biubiu collaboration workflows."
```

### 3. JavaScript / TypeScript SDK (`canon-memory`)

```ts
import { CanonClient } from "canon-memory";

const canon = new CanonClient({
  url: process.env.CANON_URL ?? "https://api.canon.stonezhang.com",
  owner: "default",
  token: process.env.CANON_TOKEN,
  clientId: "ulemi",
});

await canon.handshake({
  kind: "app",
  domains: ["all", "personal-apps", "ui-taste"],
  writableDomains: ["personal-apps", "ui-taste"],
});

const memory = await canon.recall({ project: "ulemi", query: "layout" });
console.log(memory.context);
```

## Run the Authoritative Rust Server

```sh
# Launch via prebuilt binary downloader (downloads & SHA-256 verifies GitHub Release binary)
npx -y canon-memory serve --host 127.0.0.1 --port 19510

# Or build from source with Cargo
cargo install --locked --path .
canon serve
```

Open **<http://127.0.0.1:19510>** to launch your Personal Dashboard (`~/.canon/token` is generated automatically on first launch).

## Performance (`canon bench`)

Measured with `cargo run --release -- bench` (64 concurrent writers x 100 events + 64 concurrent readers x 500 domain-filtered recalls against WAL-backed SQLite on Apple Silicon):

| Metric | Result |
| --- | --- |
| **Read throughput** | **405,547 ops/s** |
| **Read latency (p50 / p99)** | **6 µs / 34 µs** |
| **Write throughput (durable WAL)** | **12,711 ops/s** |
| **Lost writes / 409 lock storms / cross-domain leaks** | **0 / 0 / 0** |

## Protocol v2 HTTP & Dual MCP Endpoints

| Route | Purpose |
| --- | --- |
| `GET /`, `GET /health` | Embedded Personal Dashboard and live health/protocol metrics |
| `GET /v1/protocol`, `GET /v1/clients` | Protocol version, 10-domain catalog, and registered client manifests |
| `POST /v1/handshake`, `PUT /v1/clients/{id}/manifest` | Negotiate a client's domain/scope contract (`ulemi`, `betty`, `biubiu`, `rock`, `openclaw`, `codex`, `antigravity`, ...) and optional delta sync |
| `POST /v1/align`, `GET /v1/sync` | Dry-run rule domain classification, write-boundary checks & lock-free delta sync |
| `POST /v1/events`, `POST /v1/events/batch` | Ingest single or batched idempotent events with domain alignment and manifest write guardrails |
| `GET /v1/memory` | Lock-free domain- and client-aligned recall (`owner`, `client_id`, `domains`, `scopes`, `project`, `since_rev`, `query`, `max_chars`) |
| `GET /v1/rules`, `DELETE /v1/rules/{rule_id}` | List rules (with effective `domains`) and soft-delete a rule |
| `GET /v1/merges`, `POST /v1/revert` | Audit merge commits and emit compensating revert commits |
| `GET /v1/agents`, `GET /v1/export` | Connected agent telemetry and full JSON / Markdown export |
| `POST /mcp` | Stateless Streamable HTTP MCP (`2025-03-26`, `canon_recall`, `canon_ingest`, `canon_align`, `canon_revert`, `canon_status`) |

## License

[MIT](LICENSE)
