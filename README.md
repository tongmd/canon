<p align="center">
  <a href="https://canon.ulemii.com/">
    <img src="assets/canon-logo.svg" alt="Canon" width="84" height="84" />
  </a>
</p>

<h1 align="center"><a href="https://canon.ulemii.com/">Canon</a></h1>

<p align="center">
  Apps hibernate. Agents multiply. Your memory outlives them.
</p>

<p align="center">
  <a href="https://canon.ulemii.com/">Website &amp; Sandbox</a>
  &nbsp;&nbsp;&nbsp;
  <a href="https://www.npmjs.com/package/canon-memory">npm</a>
  &nbsp;&nbsp;&nbsp;
  <a href="https://clawhub.ai/skills/canon-memory">ClawHub</a>
  &nbsp;&nbsp;&nbsp;
  <a href="https://github.com/tongmd/canon/releases/latest">Releases</a>
  &nbsp;&nbsp;&nbsp;
  <a href="LICENSE">MIT + NO CLAUDE</a>
</p>

---

## Why Canon?

As ephemeral mini-apps and specialized coding agents multiply, personal memory breaks along three fault lines:

1. **Siloed apps die with their schedule** — leave a note for next year inside a travel or health mini-app you rarely open, and a siloed database never gets a chance to wake you.
2. **Flat shared vector pools cross-pollinate noise** — dump 30 apps and agents into one vector store or shared Markdown file, and benchmark fixtures leak into product UIs while personal errands clutter coding prompts.
3. **Cold-start emptiness kills adoption** — nobody wants to configure a server and token just to stare at `0 memories` for two weeks.

**Canon solves all three as one permissioned, auditable Rust memory ledger:**

- **Day-1 Cold-Start Harvest (`npx -y canon-memory install`)** — automatically starts a local background hub, scans your existing `CLAUDE.md`, `AGENTS.md`, and Cursor rules locally (excluding secrets and tokens), deduplicates habits into canonical domains, and wires Claude Code, Codex, Cursor, Antigravity, and OpenClaw in one command.
- **Prospective Time Capsules (`--remind-at +365d`)** — any app or script can entrust a future reminder to Canon and go dormant. Future capsules stay quiet for 364 days (zero prompt bloat) and surface automatically as `[due]` at the top of whichever aligned daily assistant you actively use when the date arrives.
- **Client Manifest Domain Firewall** — every client handshakes explicit read and write boundaries across 10 canonical domains (`all`, `ui-taste`, `personal-apps`, `personal-life`, `communication`, `writing`, `coding`, `ops`, `research`, `benchmark`), guaranteeing zero cross-domain context leaks.
- **Single-Writer WAL Group Commits & Git-Style Revert** — one Rust writer per owner drains up to 256 idempotent events per SQLite WAL transaction, flags contradictory stances explicitly, swaps an immutable `ArcSwap` snapshot for lock-free microsecond recall, and reverts any unwanted merge in one click.

## Quick Start (Zero Config, Zero Rust Build Needed)

```sh
# Start local hub, harvest scattered CLAUDE.md / AGENTS.md / Cursor rules, and wire all local agents
npx -y canon-memory install
```

### Official Distribution Channels

| Channel | Link | Command |
| --- | --- | --- |
| **npm Zero-Config CLI & MCP** | [npmjs.com/package/canon-memory](https://www.npmjs.com/package/canon-memory) | `npx -y canon-memory install` |
| **ClawHub** (OpenClaw) | [clawhub.ai/skills/canon-memory](https://clawhub.ai/skills/canon-memory) | `clawhub install canon-memory` |
| **Agent Skills CLI** | [skills/canon-memory/SKILL.md](skills/canon-memory/SKILL.md) | `npx skills add tongmd/canon` |
| **Claude Code Marketplace** | [github.com/tongmd/canon](https://github.com/tongmd/canon) | `/plugin marketplace add tongmd/canon` then `/plugin install canon-memory@tongmd-canon` |
| **Prebuilt Binaries** | [GitHub Releases](https://github.com/tongmd/canon/releases/latest) | `npx -y canon-memory serve` |

### Common CLI Workflows

```sh
# Preview or re-run local rule harvesting from CLAUDE.md, AGENTS.md, and .cursorrules
npx -y canon-memory harvest --dry-run
npx -y canon-memory harvest

# Entrust a 1-year time capsule from any script or rarely opened app
npx -y canon-memory ingest \
  --client-id trip-mini-app \
  --scope life \
  --domains personal-life \
  --remind-at +365d \
  "Renew passport six months before winter conference travel."

# Recall domain-aligned standing rules and due time capsules
npx -y canon-memory recall --client-id openclaw --query "morning agenda"

# Connect local agents to a self-hosted remote HTTPS Canon hub
CANON_TOKEN="<token>" npx -y canon-memory install \
  --url https://canon.example.com \
  --owner default \
  --targets openclaw,claude,codex,antigravity,cursor
```

### JavaScript / TypeScript SDK (`canon-memory`)

```ts
import { CanonClient } from "canon-memory";

const canon = new CanonClient({
  url: process.env.CANON_URL ?? "http://127.0.0.1:19510",
  owner: "default",
  token: process.env.CANON_TOKEN,
  clientId: "trip-mini-app",
});

await canon.handshake({
  kind: "app",
  domains: ["all", "personal-apps", "personal-life"],
  writableDomains: ["personal-apps", "personal-life"],
});

await canon.ingest({
  scope: "life",
  domains: ["personal-life"],
  remindAt: "+365d",
  text: "Renew passport six months before winter conference travel.",
});
```

### Sign in with GitHub as a Fairhand contributor

Once a project owner approves your membership, run `npx fairhand@latest login` and then `npx fairhand@latest canon`. Use the printed `CANON_URL`, `CANON_OWNER` and `CANON_TOKEN_FILE` settings for this client only. For remote MCP, use the printed MCP endpoint with the file contents as a bearer token. Keep that token private. The workspace belongs to your GitHub numeric ID across all joined projects. Signing out of Fairhand revokes that session's Canon access.

## Run or Build the Native Rust Server

```sh
# Launch via SHA-256 verified prebuilt binary downloader
npx -y canon-memory serve --host 127.0.0.1 --port 19510

# Or build from source with Cargo
cargo install --locked --path .
canon serve
```

Open **<http://127.0.0.1:19510>** to inspect your local workspace (`~/.canon/token` is generated automatically with `0600` permissions on first launch).

## Performance (`canon bench`)

Measured with `cargo run --release -- bench` (64 concurrent writers x 100 events + 64 concurrent readers x 500 domain-filtered recalls against WAL-backed SQLite on Apple Silicon):

| Metric | Result |
| --- | --- |
| **Read throughput** | **405,547 recalls/s** |
| **Read latency (median / p99)** | **6 µs / 34 µs** |
| **Write throughput (durable WAL)** | **12,711 events/s** |
| **Lost writes / lock storms / cross-domain leaks** | **0 / 0 / 0** |

## HTTP & Dual MCP Endpoints

| Route | Purpose |
| --- | --- |
| `GET /`, `GET /health` | Embedded Workspace UI and live health metrics |
| `GET /v1/protocol`, `GET /v1/clients` | 10-domain catalog and registered client manifests |
| `POST /v1/handshake`, `PUT /v1/clients/{id}/manifest` | Negotiate a client's read/write domain contract and optional delta sync |
| `POST /v1/align`, `GET /v1/sync` | Dry-run domain classification, write-boundary checks, and lock-free delta sync |
| `POST /v1/events`, `POST /v1/events/batch` | Ingest single or batched idempotent preferences and `remind_at` time capsules |
| `GET /v1/memory` | Lock-free domain-aligned recall (`owner`, `client_id`, `domains`, `scopes`, `project`, `since_rev`, `query`, `max_chars`) |
| `GET /v1/rules`, `DELETE /v1/rules/{rule_id}` | List rules and soft-delete a rule |
| `GET /v1/merges`, `POST /v1/revert` | Audit merge commits and emit compensating revert commits |
| `GET /v1/agents`, `GET /v1/export` | Connected agent telemetry and full JSON / Markdown export |
| `POST /mcp` | Stateless Streamable HTTP MCP (`canon_recall`, `canon_ingest`, `canon_align`, `canon_revert`, `canon_status`) |

## License

[MIT + NO CLAUDE](LICENSE)

## npm releases

For a significant update, raise the stable version in `package.json` on `main`. GitHub Actions tests the package before publishing through npm trusted publishing. Ordinary commits keep the existing version. To retry, run `npm-publish.yml` from `main` with **publish** checked. An existing npm version is never overwritten.
