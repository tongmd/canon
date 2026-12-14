<p align="center">
  <img src="assets/canon-banner.png" alt="Canon — One Personal Memory for Every AI Agent" width="100%" />
</p>

<h1 align="center">Canon</h1>

<p align="center">
  <strong>One authoritative personal memory hub for all your AI agents and personal apps.</strong><br/>
  Single-writer group commits in Rust | Protocol v2 Domain Alignment | Lock-free microsecond recall | npm SDK, Stdio MCP &amp; Universal Skill
</p>

<p align="center">
  <a href="https://canon.stonezhang.com"><img src="https://img.shields.io/badge/Product_Homepage_%26_Demo-canon.stonezhang.com-F59E0B?style=flat-square" alt="Product Homepage and Live Sandbox" /></a>
  <a href="https://www.npmjs.com/package/canon-memory"><img src="https://img.shields.io/npm/v/canon-memory?style=flat-square&amp;color=CB3837&amp;logo=npm" alt="npm canon-memory" /></a>
  <a href="https://clawhub.ai/skills/canon-memory"><img src="https://img.shields.io/badge/ClawHub-canon--memory-818CF8?style=flat-square" alt="ClawHub canon-memory" /></a>
  <a href="https://github.com/tongmd/canon/releases/latest"><img src="https://img.shields.io/github/v/release/tongmd/canon?style=flat-square&amp;color=10B981" alt="GitHub Release" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-6366F1?style=flat-square" alt="MIT License" /></a>
</p>

---

## Why Canon?

When 20+ coding agents, personal assistants, and web applications share personal memory concurrently, scattered Markdown files and optimistic locks (`409` retries) collapse into lock storms, split-brain state, and cross-domain context pollution.

**Canon flattens the merge hierarchy to 1 and isolates context by negotiated domain manifests:**

- **Idempotent event ingestion** — clients never fight over locks or diffs; one centralized Rust single-writer per owner drains bounded queues in **SQLite WAL group-commit batches (up to 256 events/tx)**, deduplicates retries, merges similar rules, flags contradictions, and swaps an immutable **`ArcSwap`** snapshot.
- **Protocol v2 Client Manifest Handshake &amp; Domain Alignment** — every app or assistant declares its `client_id`, `domains` (`all`, `ui-taste`, `personal-apps`, `personal-life`, `communication`, `writing`, `coding`, `ops`, `research`, `benchmark`), and `writable_domains` so product UIs never recall dev/benchmark noise and assistants stay within their write boundaries.
- **Lock-free microsecond recall** — readers never block writers (and writers never block readers), backed by an in-memory bilingual inverted index (English tokens + Chinese bigrams).
- **Interactive Product Sandbox &amp; Embedded Dashboard** — inspect **My Canon**, audit the **Merge Feed**, one-click **Revert**, manage **Connected Agents**, export JSON/Markdown, or stress-test **32 concurrent agents** live at **[canon.stonezhang.com](https://canon.stonezhang.com)**.

## Install via npm, ClawHub, or Agent Skill (Zero Rust Build Needed)

### 1. Official Distribution Channels

| Channel | Link | Command |
| --- | --- | --- |
| **npm CLI / MCP / SDK** | [npmjs.com/package/canon-memory](https://www.npmjs.com/package/canon-memory) | `npx -y canon-memory install --targets all` |
| **ClawHub** (OpenClaw) | [clawhub.ai/skills/canon-memory](https://clawhub.ai/skills/canon-memory) | `clawhub install canon-memory` |
| **Agent Skills CLI** | [skills/canon-memory/SKILL.md](skills/canon-memory/SKILL.md) | `npx skills add tongmd/canon` |
| **Claude Code Marketplace** | [github.com/tongmd/canon](https://github.com/tongmd/canon) | `/plugin marketplace add tongmd/canon` then `/plugin install canon-memory@tongmd-canon` |
| **Prebuilt Binaries** | [GitHub Releases](https://github.com/tongmd/canon/releases/latest) | `npx -y canon-memory serve` |

### 2. npm CLI, Stdio MCP Bridge &amp; One-Command Agent Setup (`canon-memory`)

```sh
# Wire OpenClaw, Claude Code, Codex, Antigravity, Cursor, OpenCode, or Qwen to a local or remote Canon hub
CANON_TOKEN="<token>" npx -y canon-memory install \
  --url http://127.0.0.1:19510 \
  --owner default \
  --client-id openclaw \
  --targets openclaw,claude,codex,antigravity,cursor

# Run zero-dependency Protocol v2 Stdio MCP server in any MCP host (local or remote HTTPS)
CANON_URL="https://canon.example.com" \
CANON_OWNER="default" \
CANON_TOKEN="<token>" \
npx -y canon-memory mcp --client-id personal-assistant

# Handshake, recall, dry-run domain alignment, or ingest from any machine
npx -y canon-memory handshake --client-id daily-assistant --kind personal-agent --domains all,personal-life,communication
npx -y canon-memory recall --client-id daily-assistant --query "schedule"
npx -y canon-memory align --client-id daily-assistant --text "Prefer morning trains for intercity trips under four hours."
npx -y canon-memory ingest --client-id daily-assistant --domains personal-life \
  --condition "when planning same-day travel" \
  "Prefer morning trains for intercity trips under four hours."
```

### 3. JavaScript / TypeScript SDK (`canon-memory`)

```ts
import { CanonClient } from "canon-memory";

const canon = new CanonClient({
  url: process.env.CANON_URL ?? "http://127.0.0.1:19510",
  owner: "default",
  token: process.env.CANON_TOKEN,
  clientId: "notes-app",
});

await canon.handshake({
  kind: "app",
  domains: ["all", "personal-apps", "ui-taste"],
  writableDomains: ["personal-apps", "ui-taste"],
});

const memory = await canon.recall({ project: "notes-app", query: "layout" });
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

Open **<http://127.0.0.1:19510>** to launch your local Personal Dashboard (`~/.canon/token` is generated automatically on first launch).

## Performance (`canon bench`)

Measured with `cargo run --release -- bench` (64 concurrent writers x 100 events + 64 concurrent readers x 500 domain-filtered recalls against WAL-backed SQLite on Apple Silicon):

| Metric | Result |
| --- | --- |
| **Read throughput** | **405,547 ops/s** |
| **Read latency (p50 / p99)** | **6 µs / 34 µs** |
| **Write throughput (durable WAL)** | **12,711 ops/s** |
| **Lost writes / 409 lock storms / cross-domain leaks** | **0 / 0 / 0** |

## Protocol v2 HTTP &amp; Dual MCP Endpoints

| Route | Purpose |
| --- | --- |
| `GET /`, `GET /health` | Embedded Personal Dashboard and live health/protocol metrics |
| `GET /v1/protocol`, `GET /v1/clients` | Protocol version, 10-domain catalog, and registered client manifests |
| `POST /v1/handshake`, `PUT /v1/clients/{id}/manifest` | Negotiate a client's domain/scope contract (`openclaw`, `codex`, `claude`, `antigravity`, custom apps, ...) and optional delta sync |
| `POST /v1/align`, `GET /v1/sync` | Dry-run rule domain classification, write-boundary checks &amp; lock-free delta sync |
| `POST /v1/events`, `POST /v1/events/batch` | Ingest single or batched idempotent events with domain alignment and manifest write guardrails |
| `GET /v1/memory` | Lock-free domain- and client-aligned recall (`owner`, `client_id`, `domains`, `scopes`, `project`, `since_rev`, `query`, `max_chars`) |
| `GET /v1/rules`, `DELETE /v1/rules/{rule_id}` | List rules (with effective `domains`) and soft-delete a rule |
| `GET /v1/merges`, `POST /v1/revert` | Audit merge commits and emit compensating revert commits |
| `GET /v1/agents`, `GET /v1/export` | Connected agent telemetry and full JSON / Markdown export |
| `POST /mcp` | Stateless Streamable HTTP MCP (`2025-03-26`, `canon_recall`, `canon_ingest`, `canon_align`, `canon_revert`, `canon_status`) |

## License

[MIT](LICENSE)
