#!/usr/bin/env node
import fs from "node:fs";
import { SeedmemClient, PACKAGE_VERSION, SKILL_PATH } from "../npm/src/index.mjs";
import { INSTALL_TARGETS, installSeedmemIntegrations } from "../npm/src/installer.mjs";
import { runMcpStdioServer } from "../npm/src/mcp-stdio.mjs";
import { execNativeSeedmem } from "../npm/src/native.mjs";

function parseArgs(argv) {
  const flags = {};
  const positionals = [];
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (!arg.startsWith("--")) {
      if (arg === "-h") flags.help = true;
      else if (arg === "-V") flags.version = true;
      else positionals.push(arg);
      continue;
    }
    const eqIdx = arg.indexOf("=");
    if (eqIdx !== -1) {
      flags[arg.slice(2, eqIdx)] = arg.slice(eqIdx + 1);
      continue;
    }
    const key = arg.slice(2);
    const booleanFlags = new Set([
      "help",
      "version",
      "json",
      "delete",
      "no-bootstrap",
      "remote-mcp",
      "remote-auth",
      "no-handshake",
    ]);
    if (booleanFlags.has(key)) {
      flags[key] = true;
      continue;
    }
    const next = argv[i + 1];
    if (next !== undefined && !next.startsWith("--")) {
      flags[key] = next;
      i += 1;
    } else {
      flags[key] = true;
    }
  }
  return { flags, positionals };
}

function splitCsv(val) {
  if (!val || typeof val !== "string") return undefined;
  const items = val
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
  return items.length ? items : undefined;
}

function printHelp() {
  process.stdout.write(`seedmem v${PACKAGE_VERSION}
High-concurrency personal memory hub client, Stdio MCP server & agent skill installer

Usage:
  seedmem <command> [options]

Commands:
  install        Zero-config setup: start local hub, wire (${INSTALL_TARGETS.join(", ")})
  mcp            Run Stdio MCP server (seedmem_recall, seedmem_ingest, seedmem_align, seedmem_revert, seedmem_status)
  handshake      Register or update a client's domain alignment manifest
  recall         Recall domain-aligned preferences and due time-capsule reminders
  align          Dry-run rule domain classification, write boundaries & conflict checks
  ingest         Record a durable preference or future reminder (--remind-at +365d / YYYY-MM-DD)
  sync           Fetch incremental delta rules since --since-rev <n>
  status         Inspect protocol state, domain catalog, revision & registered clients
  history        List recent merge commits
  revert         Emit a compensating revert commit for --commit-id <uuid>
  export         Export full memory as markdown or json
  skill-path     Print local filesystem path to bundled skills/seedmem/SKILL.md
  password       Save or check a local macOS Keychain item (save | status)
  ontology       Manage canonical entities, bindings, and trigger runs
  serve | bench  Launch native Rust Seedmem single-writer server or 64x64 concurrency benchmark

Common Options:
  --url <URL>                Seedmem server URL [env: SEEDMEM_URL, default: http://127.0.0.1:19510]
  --owner <OWNER>            Memory owner namespace [env: SEEDMEM_OWNER, default: default]
  --token <TOKEN>            Bearer token [env: SEEDMEM_TOKEN]
  --token-file <PATH>        Bearer token file [env: SEEDMEM_TOKEN_FILE, default: ~/.seedmem/token]
  --client-id <ID>           Client manifest ID (e.g. openclaw, codex, claude, antigravity, notes-app)
  --domains <d1,d2,...>      Comma-separated standard domains
  --json                     Print full JSON response
`);
}

async function main() {
  const rawArgs = process.argv.slice(2);
  const { flags, positionals } = parseArgs(rawArgs);

  if (flags.version) {
    process.stdout.write(`${PACKAGE_VERSION}\n`);
    return 0;
  }
  const cmd = positionals[0];
  if (!cmd || flags.help) {
    printHelp();
    return 0;
  }

  if (cmd === "password" && (rawArgs.length !== 4 || !["save", "status"].includes(rawArgs[1]))) {
    throw new Error("Use seedmem password <save|status> <service> <account>. Never pass the password as an argument.");
  }
  if (cmd === "ontology" || cmd === "serve" || cmd === "bench" || cmd === "password") {
    return execNativeSeedmem(rawArgs);
  }

  if (cmd === "skill-path") {
    process.stdout.write(`${SKILL_PATH}\n`);
    return 0;
  }

  if (cmd === "mcp") {
    await runMcpStdioServer({
      url: flags.url,
      owner: flags.owner,
      token: flags.token,
      tokenFile: flags["token-file"],
      clientId: flags["client-id"],
      domains: splitCsv(flags.domains),
      kind: flags.kind,
      autoHandshake: !flags["no-handshake"],
    });
    return 0;
  }

  if (cmd === "install") {
    const autoBootstrap = !flags["no-bootstrap"] && !flags.url && !process.env.SEEDMEM_URL;
    const report = await installSeedmemIntegrations({
      url: flags.url,
      owner: flags.owner,
      token: flags.token,
      tokenFile: flags["token-file"],
      clientId: flags["client-id"],
      domains: splitCsv(flags.domains),
      kind: flags.kind,
      targets: typeof flags.targets === "string" ? flags.targets : "all",
      remoteMcp: Boolean(flags["remote-mcp"]),
      remoteAuth: Boolean(flags["remote-auth"]),
      handshake: !flags["no-handshake"],
      bootstrap: autoBootstrap,
      homeDir: typeof flags.home === "string" ? flags.home : undefined,
    });
    process.stdout.write(`${JSON.stringify(report, null, 2)}\n`);
    return 0;
  }

  const client = new SeedmemClient({
    url: flags.url,
    owner: flags.owner,
    token: flags.token,
    tokenFile: flags["token-file"],
    clientId: flags["client-id"],
  });

  switch (cmd) {
    case "health": {
      const res = await client.health();
      process.stdout.write(`${JSON.stringify(res, null, 2)}\n`);
      return 0;
    }
    case "protocol": {
      const res = await client.protocol();
      process.stdout.write(`${JSON.stringify(res, null, 2)}\n`);
      return 0;
    }
    case "clients": {
      const res = await client.clients();
      process.stdout.write(`${JSON.stringify(res, null, 2)}\n`);
      return 0;
    }
    case "handshake": {
      const res = await client.handshake({
        client_id: flags["client-id"],
        display_name: flags["display-name"],
        kind: flags.kind,
        app: flags.app,
        project: flags.project,
        domains: splitCsv(flags.domains),
        scopes: splitCsv(flags.scopes),
        writable_domains: splitCsv(flags["writable-domains"]),
        writable_scopes: splitCsv(flags["writable-scopes"]),
        since_rev: flags["since-rev"] !== undefined ? Number(flags["since-rev"]) : undefined,
      });
      process.stdout.write(`${JSON.stringify(res, null, 2)}\n`);
      return 0;
    }
    case "recall": {
      const res = await client.recall({
        client_id: flags["client-id"],
        domains: splitCsv(flags.domains),
        scopes: splitCsv(flags.scopes),
        project: flags.project,
        query: flags.query ?? positionals.slice(1).join(" "),
        since_rev: flags["since-rev"] !== undefined ? Number(flags["since-rev"]) : undefined,
        max_chars: flags["max-chars"] !== undefined ? Number(flags["max-chars"]) : 12000,
      });
      if (flags.json) {
        process.stdout.write(`${JSON.stringify(res, null, 2)}\n`);
      } else if (res.context) {
        process.stdout.write(`${res.context.trimEnd()}\n`);
      }
      return 0;
    }
    case "sync": {
      const res = await client.sync({
        client_id: flags["client-id"],
        domains: splitCsv(flags.domains),
        project: flags.project,
        since_rev: flags["since-rev"] !== undefined ? Number(flags["since-rev"]) : 0,
      });
      process.stdout.write(`${JSON.stringify(res, null, 2)}\n`);
      return 0;
    }
    case "align": {
      const text = flags.text ?? positionals.slice(1).join(" ");
      const res = await client.align({
        client_id: flags["client-id"],
        scope: flags.scope || "global",
        project: flags.project,
        domains: splitCsv(flags.domains),
        text,
        condition: flags.condition || flags.when,
      });
      process.stdout.write(`${JSON.stringify(res, null, 2)}\n`);
      return 0;
    }
    case "ingest": {
      const text = flags.text ?? positionals.slice(1).join(" ");
      const res = await client.ingest({
        client_id: flags["client-id"],
        agent_id: flags["agent-id"],
        scope: flags.scope || "global",
        domains: splitCsv(flags.domains),
        project: flags.project,
        rule_id: flags["rule-id"],
        text: text || undefined,
        condition: flags.condition || flags.when,
        remind_at: flags["remind-at"],
        expires_at: flags["expires-at"],
        evidence: flags.evidence ?? "",
        idempotency_key: flags["idempotency-key"],
        priority: flags.priority !== undefined ? Number(flags.priority) : undefined,
        delete: Boolean(flags.delete),
      });
      process.stdout.write(`${JSON.stringify(res, null, 2)}\n`);
      return 0;
    }
    case "revert": {
      const res = await client.revert({
        commit_id: flags["commit-id"],
        event_id: flags["event-id"],
        idempotency_key: flags["idempotency-key"],
        reason: flags.reason,
        agent_id: flags["agent-id"],
      });
      process.stdout.write(`${JSON.stringify(res, null, 2)}\n`);
      return 0;
    }
    case "history": {
      const res = await client.history(flags.limit !== undefined ? Number(flags.limit) : 50);
      process.stdout.write(`${JSON.stringify(res, null, 2)}\n`);
      return 0;
    }
    case "export": {
      const format = flags.format || "markdown";
      const out = await client.export(format);
      if (typeof flags.output === "string") {
        fs.writeFileSync(flags.output, out, "utf8");
      } else {
        process.stdout.write(out.endsWith("\n") ? out : `${out}\n`);
      }
      return 0;
    }
    case "status": {
      const res = await client.status();
      process.stdout.write(`${JSON.stringify(res, null, 2)}\n`);
      return 0;
    }
    default:
      process.stderr.write(`Unknown command "${cmd}". Run 'seedmem --help'.\n`);
      return 2;
  }
}

main()
  .then((code) => {
    process.exitCode = code;
  })
  .catch((err) => {
    process.stderr.write(`Error: ${err instanceof Error ? err.message : String(err)}\n`);
    process.exitCode = 1;
  });
