---
name: seedmem
description: Connect any AI agent or personal assistant to Seedmem's personal memory hub with client manifest handshake, domain-aligned recall, prospective time-capsule reminders (remind_at), conflict dry-runs, and idempotent durable updates. Use when recalling user preferences or due reminders, handshaking an app or agent manifest (such as openclaw, codex, claude, cursor, antigravity, or custom apps), scheduling long-horizon reminders across dormant apps, recording user-authorized durable rules, or installing Seedmem MCP and skills on a machine.
homepage: https://seedmem.com
metadata:
  author: tongmd
---

# Seedmem Memory

Seedmem is a single-writer, lock-free personal memory hub shared across your coding agents, personal assistants, and applications. Every client handshakes a **Client Manifest** declaring which memory domains it reads and writes, recalls domain-filtered snapshots and matured time-capsule reminders in microseconds, and submits idempotent events.

- **Product Homepage & Interactive Sandbox**: <https://seedmem.com>
- **GitHub Repository & Releases**: <https://github.com/tongmd/seedmem>
- **npm Package (`seedmem`)**: <https://www.npmjs.com/package/seedmem>
- **ClawHub Skill (`seedmem`)**: <https://clawhub.ai/skills/seedmem>

## Zero-Config Setup

On any machine with Node.js `>= 18.18`:

```bash
# Auto-start local hub and wire all local agents
npm install -g seedmem
seedmem install

# Or wire local agents to a remote HTTPS Seedmem hub
SEEDMEM_TOKEN="<token>" npx -y seedmem install \
  --url https://api.seedmem.com \
  --owner default \
  --targets openclaw,claude,codex,antigravity,cursor
```

## Standard Domains

Align reads and writes to Seedmem's 10 standard domains so apps and assistants never receive irrelevant benchmark, ops, or code noise:

| Domain | Scope & Audience |
| --- | --- |
| `all` | Universal identity, naming, language, and cross-surface invariants |
| `ui-taste` | Visual layout, typography, palette, presentation, and aesthetic taste |
| `personal-apps` | Product rules and user workflows for personal software and web apps |
| `personal-life` | Daily routines, schedules, travel, reminders, and personal errands |
| `communication` | Messaging, social apps, contacts, collaborator follow-ups, and assistant roles |
| `writing` | Prose style, wiki conventions, academic writing, and publicity copy |
| `coding` | Software architecture, high-concurrency invariants, git/test workflows, and agent harnesses |
| `ops` | Servers, proxies, deployment endpoints, credentials boundaries, and backup policies |
| `research` | Scientific methodology, benchmarks, paper websites, and submission rules |
| `benchmark` | Isolated evaluation fixtures (never recalled by production apps or assistants unless requested) |

## Core Agent Workflow

### 1. Handshake Your Client Manifest
Declare `client_id`, `kind` (`personal-agent` | `coding-agent` | `app`), `domains`, and `writable_domains`:
- **MCP**: Call `seedmem_align` with `{"handshake": true, "client_id": "<your-id>", "kind": "personal-agent", "domains": ["all", "personal-life", "communication", "writing"], "writable_domains": ["personal-life", "communication", "writing"]}`.
- **CLI**: `npx -y seedmem handshake --client-id <your-id> --kind personal-agent --domains all,personal-life,communication`

### 2. Recall Standing Rules & Due Time Capsules Before Acting
- **MCP**: Call `seedmem_recall` passing `client_id`, `query`, and optional `project` or `since_rev`.
- **CLI**: `npx -y seedmem recall --client-id <your-id> --query "<task keywords>"`

Any time-capsule reminder whose `remind_at` timestamp has arrived surfaces automatically at the top of `context` (`- [due YYYY-MM-DD, <scope>] ...`) for domain-aligned assistants.

### 3. Ingest Authorized Preferences or Future Time Capsules
Record a rule only when the user states a durable preference, correction, or future reminder (never dump ephemeral chat logs or secrets):
- **Standing Preference**: Call `seedmem_ingest` with `client_id`, `agent_id`, `scope`, `domains`, `text`, `condition`, and deterministic `idempotency_key`.
- **Prospective Time Capsule**: Pass `remind_at` (ISO-8601 timestamp, `YYYY-MM-DD`, or `+365d` / `+30d` / `+24h` in CLI/SDK) when the user wants to be reminded weeks or a year later across whichever active assistant they are using at that future date.

### 4. Ontology & Pointer Triggers
When multiple files, websites, GitHub repos, or workflow scripts mirror the same underlying entity (such as a project, package, paper, or organization), store the canonical truth once as an **Entity** and bind each target surface as a **Pointer**:
- **MCP**: Use `seedmem_ontology_upsert` to create/update an entity, `seedmem_ontology_bind` to bind `file_block`, `json_patch`, `github_repo`, `webhook`, or `command` workflows (confirming target paths and commands with the user first), `seedmem_ontology_get` to inspect entities, and `seedmem_ontology_triggers` to check runs, verify drift, or sync.
- **CLI**: `seedmem ontology entity set <entity_id> key=value ...` mutates the canonical entity once and automatically propagates changes to all enabled bound surfaces; `seedmem ontology verify` checks drift across pointers and `seedmem ontology sync` reconciles them.

### 5. Audit & Revert
- Inspect current revision, active rule count, domain catalog, and conflict notes via `seedmem_status`.
- Undo an unwanted merge cleanly via `seedmem_revert` (`--commit-id <uuid>`).

## Local passwords on macOS

Only when the current user explicitly requests a save, call `seedmem_password_save` over local stdio with just `service` and `account`. If unavailable, run `seedmem password save <service> <account>`. The user enters the value in the hidden macOS dialog. Never request the password in chat, include it in arguments, or store it in memory. Do not repeat a hook save or retry a cancelled dialog. Use `seedmem password status <service> <account>` to check presence. Direct the user to Keychain Access for updates.
