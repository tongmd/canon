import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { PassThrough } from "node:stream";
import test from "node:test";
import { SeedmemClient, SKILL_PATH, deriveIdempotencyKey, parseTimeInput } from "../src/index.mjs";
import { installSeedmemIntegrations } from "../src/installer.mjs";
import { handleRawPayload, runMcpStdioServer } from "../src/mcp-stdio.mjs";

function startMockSeedmemServer() {
  let revision = 0;
  const rules = [];
  const seenKeys = new Map();
  const clients = new Map();

  const server = http.createServer((req, res) => {
    const url = new URL(req.url, "http://127.0.0.1");
    const auth = req.headers.authorization;
    if (url.pathname !== "/health" && auth !== "Bearer test-secret") {
      res.writeHead(401, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ error: "unauthorized" }));
      return;
    }

    const chunks = [];
    req.on("data", (c) => chunks.push(c));
    req.on("end", () => {
      const raw = Buffer.concat(chunks).toString("utf8");
      const body = raw ? JSON.parse(raw) : {};
      res.setHeader("Content-Type", "application/json");

      if (req.method === "GET" && url.pathname === "/health") {
        res.end(JSON.stringify({ status: "ok", service: "seedmem", protocol_version: 2 }));
        return;
      }
      if (req.method === "GET" && url.pathname === "/v1/protocol") {
        res.end(
          JSON.stringify({
            protocol_version: 2,
            revision,
            available_domains: [{ id: "all" }, { id: "communication" }, { id: "personal-life" }],
          })
        );
        return;
      }
      if (req.method === "POST" && url.pathname === "/v1/handshake") {
        const cid = body.client_id || "agent";
        const manifest = {
          client_id: cid,
          kind: body.kind || "personal-agent",
          domains: body.domains || ["all", "communication", "personal-life"],
          manifest_revision: (clients.get(cid)?.manifest_revision || 0) + 1,
        };
        clients.set(cid, manifest);
        res.end(JSON.stringify({ protocol_version: 2, revision, manifest }));
        return;
      }
      if (req.method === "POST" && url.pathname === "/v1/align") {
        res.end(
          JSON.stringify({
            allowed: true,
            effective_domains: body.domains || ["communication"],
            conflicts: [],
          })
        );
        return;
      }
      if (req.method === "POST" && url.pathname === "/v1/events/batch") {
        const receipts = (body.events || []).map((ev) => {
          if (seenKeys.has(ev.idempotency_key)) {
            return { ...seenKeys.get(ev.idempotency_key), status: "already_processed" };
          }
          revision += 1;
          const rule = {
            id: `rule-${revision}`,
            scope: ev.scope || "global",
            domains: ev.domains || ["all"],
            text: ev.text || "",
            remind_at: ev.remind_at || null,
            revision,
          };
          rules.push(rule);
          const receipt = {
            revision,
            status: "merged",
            rule_id: rule.id,
            commit_id: `commit-${revision}`,
            effective_domains: rule.domains,
          };
          seenKeys.set(ev.idempotency_key, receipt);
          return receipt;
        });
        res.end(JSON.stringify({ revision, receipts }));
        return;
      }
      if (req.method === "POST" && url.pathname === "/v1/events") {
        if (seenKeys.has(body.idempotency_key)) {
          res.end(JSON.stringify({ ...seenKeys.get(body.idempotency_key), status: "duplicate" }));
          return;
        }
        revision += 1;
        const rule = {
          id: `rule-${revision}`,
          scope: body.scope || "global",
          domains: body.domains || ["all"],
          text: body.text || "",
          remind_at: body.remind_at || null,
          revision,
        };
        rules.push(rule);
        const receipt = {
          revision,
          status: "merged",
          rule_id: rule.id,
          commit_id: `commit-${revision}`,
          effective_domains: rule.domains,
        };
        seenKeys.set(body.idempotency_key, receipt);
        res.end(JSON.stringify(receipt));
        return;
      }
      if (req.method === "GET" && url.pathname === "/v1/memory") {
        const cid = url.searchParams.get("client_id") || undefined;
        const allowedDomains = cid && clients.has(cid) ? new Set(clients.get(cid).domains) : null;
        const matched = rules.filter(
          (r) => !allowedDomains || r.domains.some((d) => allowedDomains.has(d))
        );
        res.end(
          JSON.stringify({
            revision,
            rules: matched,
            context: matched.map((r) => `- [${r.scope}] ${r.text}`).join("\n"),
            truncated: false,
            protocol_version: 2,
            client_id: cid,
          })
        );
        return;
      }
      if (req.method === "POST" && url.pathname === "/mcp") {
        res.end(
          JSON.stringify({
            jsonrpc: "2.0",
            id: body.id || 1,
            result: {
              content: [
                {
                  type: "text",
                  text: JSON.stringify({
                    protocol_version: 2,
                    revision,
                    active_rule_count: rules.length,
                  }),
                },
              ],
            },
          })
        );
        return;
      }
      res.writeHead(404);
      res.end(JSON.stringify({ error: "not found" }));
    });
  });

  return new Promise((resolve) => {
    server.listen(0, "127.0.0.1", () => {
      const addr = server.address();
      resolve({
        server,
        url: `http://127.0.0.1:${addr.port}`,
        close: () => new Promise((r) => server.close(r)),
      });
    });
  });
}

test("bundled SKILL.md exists and has valid frontmatter", () => {
  assert.ok(fs.existsSync(SKILL_PATH));
  const content = fs.readFileSync(SKILL_PATH, "utf8");
  assert.match(content, /^---\nname: seedmem\n/);
  assert.match(content, /seedmem_align/);
  assert.match(content, /seedmem_recall/);
  assert.match(content, /seedmem_ingest/);
});

test("SeedmemClient handshake, domain filtering, idempotent retries & 32x concurrent stress", async () => {
  const mock = await startMockSeedmemServer();
  try {
    const assistant = new SeedmemClient({
      url: mock.url,
      owner: "alice",
      token: "test-secret",
      clientId: "assistant-daily",
    });

    const hs = await assistant.handshake({
      kind: "personal-agent",
      domains: ["all", "personal-life", "communication"],
    });
    assert.equal(hs.manifest.client_id, "assistant-daily");

    const key = deriveIdempotencyKey({
      clientId: "assistant-daily",
      scope: "global",
      domains: ["personal-life"],
      text: "Prefer GitHub workflows for team collaboration.",
    });
    const r1 = await assistant.ingest({
      scope: "global",
      domains: ["personal-life"],
      text: "Prefer GitHub workflows for team collaboration.",
      idempotencyKey: key,
    });
    const r2 = await assistant.ingest({
      scope: "global",
      domains: ["personal-life"],
      text: "Prefer GitHub workflows for team collaboration.",
      idempotencyKey: key,
    });
    assert.equal(r1.status, "merged");
    assert.equal(r2.status, "duplicate");
    assert.equal(r1.revision, r2.revision);

    // Benchmark noise in 'benchmark' domain must NOT leak to assistant-daily
    await assistant.ingest({
      scope: "global",
      domains: ["benchmark"],
      text: "Synthetic benchmark fixture 999",
    });

    // 32 concurrent writers + 32 concurrent readers
    await Promise.all([
      ...Array.from({ length: 32 }, (_, idx) =>
        assistant.ingest({
          scope: "global",
          domains: ["communication"],
          text: `Concurrent social rule ${idx}`,
        })
      ),
      ...Array.from({ length: 32 }, () => assistant.recall({ query: "GitHub" })),
    ]);

    const mem = await assistant.recall();
    assert.equal(mem.rules.length, 33);
    assert.ok(!mem.context.includes("Synthetic benchmark fixture 999"));
  } finally {
    await mock.close();
  }
});

test("Stdio MCP server supports newline JSON-RPC and Content-Length framing", async () => {
  const mock = await startMockSeedmemServer();
  try {
    const stdin = new PassThrough();
    const stdout = new PassThrough();
    const outChunks = [];
    stdout.on("data", (c) => outChunks.push(c));

    const serverPromise = runMcpStdioServer({
      url: mock.url,
      owner: "alice",
      token: "test-secret",
      clientId: "social-agent",
      domains: ["all", "communication"],
      stdin,
      stdout,
    });

    stdin.write(
      `${JSON.stringify({
        jsonrpc: "2.0",
        id: 1,
        method: "initialize",
        params: { protocolVersion: "2025-03-26" },
      })}\n`
    );
    stdin.write(
      `${JSON.stringify({
        jsonrpc: "2.0",
        id: 2,
        method: "tools/list",
        params: {},
      })}\n`
    );
    stdin.write(
      `${JSON.stringify({
        jsonrpc: "2.0",
        id: 3,
        method: "tools/call",
        params: {
          name: "seedmem_ingest",
          arguments: {
            scope: "global",
            domains: ["communication"],
            text: "Keep collaborator follow-ups concise and timely.",
          },
        },
      })}\n`
    );
    stdin.write(
      `${JSON.stringify({
        jsonrpc: "2.0",
        id: 4,
        method: "tools/call",
        params: { name: "seedmem_recall", arguments: {} },
      })}\n`
    );
    stdin.end();
    await serverPromise;

    const lines = Buffer.concat(outChunks)
      .toString("utf8")
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l));
    assert.equal(lines.length, 4);
    assert.equal(lines[0].result.serverInfo.name, "seedmem");
    assert.equal(lines[1].result.tools.length, process.platform === "darwin" ? 10 : 9);
    assert.match(lines[3].result.content[0].text, /Keep collaborator follow-ups concise/);
  } finally {
    await mock.close();
  }
});

test("Universal installer configures all targets non-destructively with backups", async () => {
  const mock = await startMockSeedmemServer();
  const tmpHome = fs.mkdtempSync(path.join(os.tmpdir(), "seedmem-npm-install-"));
  try {
    fs.writeFileSync(
      path.join(tmpHome, ".claude.json"),
      JSON.stringify({ existingKey: true, mcpServers: { other: { command: "echo" } } }, null, 2)
    );
    const report = await installSeedmemIntegrations({
      homeDir: tmpHome,
      url: mock.url,
      owner: "alice",
      token: "test-secret",
      clientId: "openclaw",
      targets: "all",
    });

    assert.equal(report.targets.length, 7);
    assert.ok(report.backup);
    const client = new SeedmemClient({ url: mock.url, owner: "alice", token: "test-secret" });
    // Time-capsule remind_at shorthand parsing & ingestion
    const isoFuture = parseTimeInput("+365d");
    assert.ok(Date.parse(isoFuture) > Date.now() + 360 * 86400_000);
    assert.equal(parseTimeInput("2027-12-20"), "2027-12-20T09:00:00Z");
    const reminderReceipt = await client.ingest({
      scope: "life",
      domains: ["personal-life"],
      text: "Renew passport before winter travel.",
      remindAt: "+365d",
    });
    assert.equal(reminderReceipt.status, "merged");
    assert.ok(fs.existsSync(path.join(tmpHome, ".openclaw/skills/seedmem/SKILL.md")));
    assert.ok(fs.existsSync(path.join(tmpHome, ".claude/skills/seedmem/SKILL.md")));
    assert.ok(fs.existsSync(path.join(tmpHome, ".codex/skills/seedmem/SKILL.md")));
    assert.ok(
      fs.existsSync(path.join(tmpHome, ".gemini/config/plugins/seedmem/skills/seedmem/SKILL.md"))
    );
    assert.ok(fs.existsSync(path.join(tmpHome, ".cursor/skills/seedmem/SKILL.md")));

    const claudeCfg = JSON.parse(fs.readFileSync(path.join(tmpHome, ".claude.json"), "utf8"));
    assert.equal(claudeCfg.existingKey, true);
    assert.ok(claudeCfg.mcpServers.other);
    assert.equal(claudeCfg.mcpServers.seedmem.command, "npx");

    // CLI binary smoke check
    const cliOut = await new Promise((resolve, reject) => {
      const child = spawn(
        process.execPath,
        [
          path.resolve("bin/seedmem.mjs"),
          "protocol",
          "--url",
          mock.url,
          "--owner",
          "alice",
          "--token",
          "test-secret",
        ],
        { stdio: ["ignore", "pipe", "pipe"] }
      );
      let out = "";
      child.stdout.on("data", (c) => {
        out += c.toString("utf8");
      });
      child.on("error", reject);
      child.on("close", (code) => {
        if (code !== 0) reject(new Error(`CLI exited ${code}`));
        else resolve(JSON.parse(out));
      });
    });
    assert.equal(cliOut.protocol_version, 2);
  } finally {
    fs.rmSync(tmpHome, { recursive: true, force: true });
    await mock.close();
  }
});

test("Fairhand GitHub accounts never inherit personal Seedmem credentials", () => {
  for (const origin of ["https://fairhand.dev", "https://fairhand.wyndlab.com", "https://fairhand.ulemii.com"]) {
    const options = { url: `${origin}/api/github/suite/seedmem`, tokenFile: process.platform === "win32" ? "NUL" : "/dev/null" };
    assert.throws(() => new SeedmemClient(options), /fairhand seedmem/);
  }
});

test("Keychain accepts only standalone local calls with two non-secret labels", async () => {
  const calls = [];
  const local = { dialog: (...labels) => calls.push(labels) };
  const request = (args) => ({
    jsonrpc: "2.0", id: 1, method: "tools/call",
    params: { name: "seedmem_password_save", arguments: args },
  });
  const send = (body, options) => handleRawPayload({}, JSON.stringify(body), options);
  const labels = { service: "example.org", account: "demo" };
  assert.ok((await send(request(labels))).error);
  assert.ok((await send([request(labels)], local))[0].error);
  for (const args of [{ ...labels, password: "synthetic" }, { ...labels, account: "--help" }]) {
    const result = await send(request(args), local);
    assert.ok(result.error);
    assert.ok(!JSON.stringify(result).includes("synthetic"));
  }
  assert.ok((await send(request(labels), local)).result);
  assert.deepEqual(calls, [["example.org", "demo"]]);
});

test("ordinary memory rejects password assignments before constructing a request", async () => {
  const client = new SeedmemClient({ url: "https://seedmem.example", token: "test" });
  client.buildUrl = () => assert.fail("unexpected network request");
  for (const query of ["password=synthetic", "密码：synthetic", "/seedmem-password service user"]) {
    await assert.rejects(client.recall({ query }), /local Keychain dialog/);
  }
  await assert.rejects(client.ingest({ scope: "global", text: "password is synthetic" }), /local Keychain dialog/);
  await assert.rejects(client.request("POST", "/", { body: [{ db_password: "synthetic" }] }), /Password fields/);
});
