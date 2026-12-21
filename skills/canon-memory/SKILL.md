---
name: canon-memory
description: Connect any AI agent or personal assistant to Canon's personal memory hub with client manifest handshake, domain-aligned recall, prospective time-capsule reminders (remind_at), local rule harvesting, conflict dry-runs, and idempotent durable updates. Use when recalling user preferences or due reminders, handshaking an app or agent manifest (such as openclaw, codex, claude, cursor, antigravity, or custom apps), scheduling long-horizon reminders across dormant apps, recording user-authorized durable rules, or installing Canon MCP and skills on a machine.
homepage: https://canon.stonezhang.com
metadata:
  author: tongmd
---

# Canon Memory

Canon is a single-writer, lock-free personal memory hub shared across your coding agents, personal assistants, and applications. Every client handshakes a **Client Manifest** declaring which memory domains it reads and writes, recalls domain-filtered snapshots and matured time-capsule reminders in microseconds, and submits idempotent events.

- **Product Homepage & Interactive Sandbox**: <https://canon.stonezhang.com>
- **GitHub Repository & Releases**: <https://github.com/tongmd/canon>
- **npm Package (`canon-memory`)**: <https://www.npmjs.com/package/canon-memory>
- **ClawHub Skill (`canon-memory`)**: <https://clawhub.ai/skills/canon-memory>

## Zero-Config Setup

On any machine with Node.js `>= 18.18`:

```bash
# Auto-start local hub, harvest scattered CLAUDE.md / AGENTS.md / Cursor rules, and wire all local agents
npx -y canon-memory install

# Or wire local agents to a remote HTTPS Canon hub
CANON_TOKEN="<token>" npx -y canon-memory install \
  --url https://canon.example.com \
  --owner default \
  --targets openclaw,claude,codex,antigravity,cursor
```

## Canonical Domains

Align reads and writes to Canon's 10 canonical domains so apps and assistants never receive irrelevant benchmark, ops, or code noise:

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
- **MCP**: Call `canon_align` with `{"handshake": true, "client_id": "<your-id>", "kind": "personal-agent", "domains": ["all", "personal-life", "communication", "writing"], "writable_domains": ["personal-life", "communication", "writing"]}`.
- **CLI**: `npx -y canon-memory handshake --client-id <your-id> --kind personal-agent --domains all,personal-life,communication`

### 2. Recall Standing Rules & Due Time Capsules Before Acting
- **MCP**: Call `canon_recall` passing `client_id`, `query`, and optional `project` or `since_rev`.
- **CLI**: `npx -y canon-memory recall --client-id <your-id> --query "<task keywords>"`

Any time-capsule reminder whose `remind_at` timestamp has arrived surfaces automatically at the top of `context` (`- [due YYYY-MM-DD, <scope>] ...`) for domain-aligned assistants.

### 3. Ingest Authorized Preferences or Future Time Capsules
Record a rule only when the user states a durable preference, correction, or future reminder (never dump ephemeral chat logs or secrets):
- **Standing Preference**: Call `canon_ingest` with `client_id`, `agent_id`, `scope`, `domains`, `text`, `condition`, and deterministic `idempotency_key`.
- **Prospective Time Capsule**: Pass `remind_at` (ISO-8601 timestamp, `YYYY-MM-DD`, or `+365d` / `+30d` / `+24h` in CLI/SDK) when the user wants to be reminded weeks or a year later across whichever active assistant they are using at that future date.

### 4. Audit & Revert
- Inspect current revision, active rule count, domain catalog, and conflict notes via `canon_status`.
- Undo an unwanted merge cleanly via `canon_revert` (`--commit-id <uuid>`).
