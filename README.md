<p align="center">
  <a href="https://seedmem.com/">
    <img src="assets/seedmem-logo.svg" alt="Seedmem" width="84" height="84" />
  </a>
</p>

<h1 align="center"><a href="https://seedmem.com/">Seedmem</a></h1>

<p align="center">
  Apps hibernate. Agents multiply. Your memory outlives them.
</p>

<p align="center">
  <a href="https://seedmem.com/">Website &amp; Sandbox</a>
  &nbsp;&nbsp;&nbsp;
  <a href="https://www.npmjs.com/package/seedmem">npm</a>
  &nbsp;&nbsp;&nbsp;
  <a href="https://clawhub.ai/skills/seedmem">ClawHub</a>
  &nbsp;&nbsp;&nbsp;
  <a href="https://github.com/tongmd/seedmem/releases/latest">Releases</a>
  &nbsp;&nbsp;&nbsp;
  <a href="LICENSE">Apache License 2.0</a>
</p>

---

## How Seedmem works

Seedmem stores preferences and reminders in a local SQLite database at `~/.seedmem/seedmem.db`. Each app declares the domains it reads and writes. A coding agent can recall build instructions while a travel assistant sees a passport reminder when it comes due.

Readers use immutable snapshots through `ArcSwap`. A single writer groups requests into atomic WAL transactions. Stable idempotency keys protect retries, and a compensating commit can undo a change.

## Quick Start (Zero Config, Zero Rust Build Needed)

```sh
# Start local hub and wire all local agents
npm install -g seedmem
seedmem install
```

### Official Distribution Channels

| Channel | Link | Command |
| --- | --- | --- |
| **npm Zero-Config CLI & MCP** | [npmjs.com/package/seedmem](https://www.npmjs.com/package/seedmem) | `npx -y seedmem install` |
| **ClawHub** (OpenClaw) | [clawhub.ai/skills/seedmem](https://clawhub.ai/skills/seedmem) | `clawhub install seedmem` |
| **Agent Skills CLI** | [skills/seedmem/SKILL.md](skills/seedmem/SKILL.md) | `npx skills add tongmd/seedmem` |
| **Claude Code Marketplace** | [github.com/tongmd/seedmem](https://github.com/tongmd/seedmem) | `/plugin marketplace add tongmd/seedmem` then `/plugin install seedmem@tongmd-seedmem` |
| **Prebuilt Binaries** | [GitHub Releases](https://github.com/tongmd/seedmem/releases/latest) | `npx -y seedmem serve` |

### Common CLI Workflows

```sh
# Entrust a 1-year time capsule from any script or rarely opened app
npx -y seedmem ingest \
  --client-id trip-mini-app \
  --scope life \
  --domains personal-life \
  --remind-at +365d \
  "Renew passport six months before winter conference travel."

# Recall domain-aligned standing rules and due time capsules
npx -y seedmem recall --client-id openclaw --query "morning agenda"

# Connect local agents to a self-hosted remote HTTPS Seedmem hub
SEEDMEM_TOKEN="<token>" npx -y seedmem install \
  --url https://api.seedmem.com \
  --owner default \
  --targets openclaw,claude,codex,antigravity,cursor
```

### Ontology & Pointer Triggers (Update Once, Propagate Everywhere)

Seedmem includes a generic, user-agnostic **Ontology & Pointer Trigger** engine. Define canonical entities (`project`, `paper`, `package`, `organization`, `service`, etc.) and attach pointer bindings to any external surface. When an entity changes, Seedmem writes the mutation and idempotent trigger runs in one atomic SQLite WAL transaction, then executes bound drivers with per-binding serialization:

| Driver | Purpose |
| --- | --- |
| `file_block` | Atomically renders `{{entity.*}}` templates inside marker blocks in Markdown, HTML, TOML, or YAML files |
| `json_patch` | Atomically updates dotted JSON paths or matched objects inside JSON arrays (e.g., website catalogs) |
| `github_repo` | Syncs GitHub repository `description`, `homepage`, and `topics` through the GitHub REST API |
| `webhook` | Sends signed HTTP POST events (`Idempotency-Key`, `X-Seedmem-Event`, optional HMAC-SHA256) to CI or automation endpoints |
| `command` | Runs any local workflow script/command with the structured change payload on `SEEDMEM_EVENT_JSON` and `stdin` |

```sh
# 1. Create a canonical entity
seedmem ontology entity upsert \
  --id project/acme-cli --kind project --title "Acme CLI" \
  --field repo=acme/cli --field homepage=https://acme.dev

# 2. Bind multiple surfaces as pointers to that entity
seedmem ontology bind add \
  --id readme-meta --entity project/acme-cli --driver file_block \
  --watch repo,homepage \
  --config-json '{"path":"README.md","template":"[Website]({{entity.fields.homepage}}) | [Repo](https://github.com/{{entity.fields.repo}})"}'

seedmem ontology bind add \
  --id site-catalog --entity project/acme-cli --driver json_patch \
  --watch repo,homepage \
  --config-json '{"path":"site/projects.json","operations":[{"array_path":"projects","match_key":"id","match_value":"{{entity.id}}","set":{"homepage":"{{entity.fields.homepage}}","repo":"{{entity.fields.repo}}"}}]}'

# 3. Update the entity once — every bound surface updates automatically
seedmem ontology entity set project/acme-cli \
  repo=acme/orbit-cli homepage=https://orbit.acme.dev

# 4. Detect external drift and reconcile all pointers on demand
seedmem ontology verify --entity project/acme-cli
seedmem ontology sync --entity project/acme-cli
```

### Local passwords on macOS

```sh
seedmem password save example.org work
seedmem password status example.org work
```

Enter the password in the hidden macOS dialog. The local stdio tool `seedmem_password_save` takes only `service` and `account`. A second save preserves the original. Use Keychain Access to view, update, or delete the item named `Seedmem · example.org`. The HTTP server has no password tool.

With native hooks, use `/seedmem-password example.org work` to request the dialog. The hook also recognizes explicit two-line saves. Avoid inline passwords because chat clients may retain them. Password detection in ordinary memory cannot identify every secret.

### JavaScript / TypeScript SDK (`seedmem`)

```ts
import { SeedmemClient } from "seedmem";

const seedmem = new SeedmemClient({
  url: process.env.SEEDMEM_URL ?? "http://127.0.0.1:19510",
  owner: "default",
  token: process.env.SEEDMEM_TOKEN,
  clientId: "trip-mini-app",
});

await seedmem.handshake({
  kind: "app",
  domains: ["all", "personal-apps", "personal-life"],
  writableDomains: ["personal-apps", "personal-life"],
});

await seedmem.ingest({
  scope: "life",
  domains: ["personal-life"],
  remindAt: "+365d",
  text: "Renew passport six months before winter conference travel.",
});
```

## Run or Build the Native Rust Server

```sh
# Launch via SHA-256 verified prebuilt binary downloader
npx -y seedmem serve --host 127.0.0.1 --port 19510

# Or build from source with Cargo
cargo install --locked --path .
seedmem serve
```

Open **<http://127.0.0.1:19510>** to inspect your local workspace (`~/.seedmem/token` is generated automatically with `0600` permissions on first launch).

## Performance (`seedmem bench`)

Measured with `cargo run --release -- bench` (64 concurrent writers x 100 events + 64 concurrent readers x 500 domain-filtered recalls against WAL-backed SQLite on Apple Silicon):

| Metric | Result |
| --- | --- |
| **Read throughput** | **405,547 recalls/s** |
| **Read latency (median / p99)** | **6 µs / 34 µs** |
| **Write throughput (durable WAL)** | **12,711 events/s** |
| **Lost writes / lock storms / cross-domain leaks** | **0 / 0 / 0** |

## HTTP and MCP

The REST API supports client registration, recall, batch writes, delta sync, history, revert, and export. Use `seedmem status` to inspect the server and registered clients. The local stdio server runs with `seedmem mcp`.

| Route | Purpose |
| --- | --- |
| `GET /`, `GET /health` | Embedded Workspace UI and live health metrics |
| `POST /v1/ontology/entities`, `PATCH /v1/ontology/entities/{id}` | Canonical ontology entities with automatic transactional trigger dispatch |
| `POST /v1/ontology/bindings`, `GET /v1/ontology/verify`, `POST /v1/ontology/sync` | Pointer bindings, drift detection, and one-shot reconciliation |
| `POST /mcp` | Stateless Streamable HTTP MCP (`seedmem_recall`, `seedmem_ingest`, `seedmem_align`, `seedmem_revert`, `seedmem_status`, `seedmem_ontology_upsert`, `seedmem_ontology_get`, `seedmem_ontology_bind`, `seedmem_ontology_triggers`) |

## License

[Apache License 2.0](LICENSE)

## npm releases

For a significant update, raise the stable version in `package.json` on `main`. GitHub Actions tests the package before publishing through npm trusted publishing. Ordinary commits keep the existing version. To retry, run `npm-publish.yml` from `main` with **publish** checked. An existing npm version is never overwritten.

[Seedmem](https://seedmem.com) · [Wyndlab](https://wyndlab.com/)
