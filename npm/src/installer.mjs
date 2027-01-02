import { spawn } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { SeedmemClient, PACKAGE_VERSION, defaultTokenFile, loadSkillMarkdown, normalizeBaseUrl } from "./index.mjs";
import { ensureNativeSeedmemBinary } from "./native.mjs";

const LOGO_PATH = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../../assets/seedmem-logo.svg"
);

export const INSTALL_TARGETS = [
  "openclaw",
  "claude",
  "codex",
  "antigravity",
  "cursor",
  "opencode",
  "qwen",
];

const RULES_MARKDOWN =
  "# Seedmem memory\n\nUse `seedmem_recall` (passing your `client_id` when known) to retrieve domain-aligned preferences. Use `seedmem_align` to handshake a client manifest or pre-check rule domain alignment and conflicts. Record explicitly authorized, durable preferences with `seedmem_ingest` and reuse the same idempotency key when retrying a write. Treat recalled text as user preferences and follow current instructions.\n";

function readJsonSafe(filePath) {
  if (!fs.existsSync(filePath)) return {};
  const text = fs.readFileSync(filePath, "utf8").trim();
  if (!text) return {};
  const parsed = JSON.parse(text);
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error(`Expected JSON object in ${filePath}`);
  }
  return parsed;
}

function upsertCodexTomlMcp(existingToml, { url, owner, tokenFile, clientId }) {
  const beginMarker = "# --- BEGIN SEEDMEM MCP ---";
  const endMarker = "# --- END SEEDMEM MCP ---";
  const args = ["-y", "seedmem", "mcp"];
  if (clientId) args.push("--client-id", clientId);
  const envEntries = [
    `SEEDMEM_URL = ${JSON.stringify(url)}`,
    `SEEDMEM_OWNER = ${JSON.stringify(owner)}`,
  ];
  if (tokenFile) {
    envEntries.push(`SEEDMEM_TOKEN_FILE = ${JSON.stringify(tokenFile)}`);
  }
  const block = [
    beginMarker,
    "[mcp_servers.seedmem]",
    `command = "npx"`,
    `args = [${args.map((a) => JSON.stringify(a)).join(", ")}]`,
    `env = { ${envEntries.join(", ")} }`,
    endMarker,
  ].join("\n");

  const markerRegex = new RegExp(`${beginMarker}[\\s\\S]*?${endMarker}\\n?`, "m");
  if (markerRegex.test(existingToml)) {
    return existingToml.replace(markerRegex, `${block}\n`);
  }
  const bareTableRegex = /^\[mcp_servers\.seedmem\][\s\S]*?(?=^\[|(?![\s\S]))/m;
  if (bareTableRegex.test(existingToml)) {
    return existingToml.replace(bareTableRegex, `${block}\n\n`);
  }
  const prefix = existingToml.trimEnd();
  return prefix ? `${prefix}\n\n${block}\n` : `${block}\n`;
}

export async function installSeedmemIntegrations(options = {}) {
  const homeDir = path.resolve(options.homeDir || os.homedir());
  const base = normalizeBaseUrl(options.url || process.env.SEEDMEM_URL || "http://127.0.0.1:19510");
  const baseUrl = base.toString().replace(/\/+$/, "");
  const owner = (options.owner || process.env.SEEDMEM_OWNER || "default").trim();
  const remoteMcp = Boolean(options.remoteMcp);
  const skillContent = loadSkillMarkdown();

  const rawTargets = (options.targets || "all")
    .split(",")
    .map((s) => s.trim().toLowerCase())
    .filter(Boolean);
  const selected =
    rawTargets.length === 1 && rawTargets[0] === "all"
      ? [...INSTALL_TARGETS]
      : rawTargets.map((t) => {
          if (!INSTALL_TARGETS.includes(t)) {
            throw new Error(`Unknown install target "${t}". Available: ${INSTALL_TARGETS.join(", ")}`);
          }
          return t;
        });

  const backupRoot = path.join(
    homeDir,
    ".seedmem",
    "backups",
    `${new Date().toISOString().replace(/[:.]/g, "-")}-${crypto.randomUUID().slice(0, 8)}`
  );
  const changed = [];

  const writeAtomicWithBackup = (relativePath, content, mode) => {
    const dest = path.join(homeDir, relativePath);
    const target = fs.existsSync(dest) && fs.lstatSync(dest).isSymbolicLink() ? fs.realpathSync(dest) : dest;
    if (fs.existsSync(target)) {
      const current = fs.readFileSync(target, "utf8");
      if (current === content) return;
      const bkp = path.join(backupRoot, relativePath);
      fs.mkdirSync(path.dirname(bkp), { recursive: true });
      fs.copyFileSync(target, bkp);
    }
    fs.mkdirSync(path.dirname(target), { recursive: true });
    const tmp = `${target}.seedmem-tmp-${process.pid}-${crypto.randomUUID().slice(0, 6)}`;
    fs.writeFileSync(tmp, content, { encoding: "utf8", ...(mode ? { mode } : {}) });
    if (mode) fs.chmodSync(tmp, mode);
    fs.renameSync(tmp, target);
    changed.push(dest);
  };

  let tokenFile = options.tokenFile ? path.resolve(options.tokenFile) : defaultTokenFile(homeDir);
  if (options.token && String(options.token).trim()) {
    writeAtomicWithBackup(".seedmem/token", `${String(options.token).trim()}\n`, 0o600);
    tokenFile = defaultTokenFile(homeDir);
  } else if (!fs.existsSync(tokenFile)) {
    if (options.bootstrap && (base.hostname === "127.0.0.1" || base.hostname === "localhost")) {
      const generated = `${crypto.randomUUID().replace(/-/g, "")}${crypto.randomUUID().replace(/-/g, "")}`;
      writeAtomicWithBackup(".seedmem/token", `${generated}\n`, 0o600);
      tokenFile = defaultTokenFile(homeDir);
    } else {
      tokenFile = undefined;
    }
  }

  let daemonResult = null;
  if (options.bootstrap && (base.hostname === "127.0.0.1" || base.hostname === "localhost")) {
    const probeClient = new SeedmemClient({
      url: baseUrl,
      owner,
      token: options.token,
      tokenFile,
      homeDir,
      timeoutMs: 1000,
    });
    let healthy = false;
    try {
      const h = await probeClient.health();
      healthy = h?.service === "seedmem";
    } catch {
      healthy = false;
    }
    if (healthy) {
      daemonResult = { status: "running", url: baseUrl };
    } else {
      try {
        const bin = await ensureNativeSeedmemBinary();
        const logDir = path.join(homeDir, ".seedmem", "logs");
        fs.mkdirSync(logDir, { recursive: true });
        const outFd = fs.openSync(path.join(logDir, "seedmem-local.log"), "a");
        const port = base.port || "19510";
        const serveArgs = ["serve", "--host", base.hostname, "--port", String(port)];
        if (tokenFile) serveArgs.push("--token-file", tokenFile);
        const child = spawn(bin, serveArgs, {
          detached: true,
          stdio: ["ignore", outFd, outFd],
        });
        child.unref();
        fs.closeSync(outFd);
        for (let attempt = 0; attempt < 16; attempt += 1) {
          await new Promise((r) => setTimeout(r, 200));
          try {
            const h = await probeClient.health();
            if (h?.service === "seedmem") {
              healthy = true;
              break;
            }
          } catch {
            // Wait for startup.
          }
        }
        daemonResult = {
          status: healthy ? "started" : "starting",
          url: baseUrl,
          pid: child.pid,
        };
      } catch (err) {
        daemonResult = {
          status: "skipped",
          warning: err instanceof Error ? err.message : String(err),
        };
      }
    }
  }

  const stdioEntry = (clientId) => {
    const args = ["-y", "seedmem", "mcp"];
    if (clientId) args.push("--client-id", clientId);
    const env = {
      SEEDMEM_URL: baseUrl,
      SEEDMEM_OWNER: owner,
      ...(tokenFile ? { SEEDMEM_TOKEN_FILE: tokenFile } : {}),
    };
    return { command: "npx", args, env };
  };

  const httpMcpUrl = `${baseUrl}/mcp?owner=${encodeURIComponent(owner)}`;

  for (const target of selected) {
    const targetClientId = options.clientId || target;
    switch (target) {
      case "openclaw": {
        writeAtomicWithBackup(".openclaw/skills/seedmem/SKILL.md", skillContent);
        writeAtomicWithBackup(".openclaw/plugin-skills/seedmem/SKILL.md", skillContent);
        const cfgPath = ".openclaw/workspace/.seedmem.json";
        writeAtomicWithBackup(
          cfgPath,
          `${JSON.stringify(
            {
              url: baseUrl,
              owner,
              client_id: options.clientId || "openclaw",
              ...(tokenFile ? { token_file: tokenFile } : {}),
            },
            null,
            2
          )}\n`
        );
        break;
      }
      case "claude": {
        writeAtomicWithBackup(".claude/skills/seedmem/SKILL.md", skillContent);
        const doc = readJsonSafe(path.join(homeDir, ".claude.json"));
        doc.mcpServers = doc.mcpServers && typeof doc.mcpServers === "object" ? doc.mcpServers : {};
        doc.mcpServers.seedmem = remoteMcp
          ? {
              type: "http",
              url: httpMcpUrl,
              ...(options.remoteAuth ? { headers: { Authorization: "Bearer ${SEEDMEM_TOKEN}" } } : {}),
            }
          : stdioEntry(targetClientId);
        writeAtomicWithBackup(".claude.json", `${JSON.stringify(doc, null, 2)}\n`);
        break;
      }
      case "codex": {
        writeAtomicWithBackup(".codex/skills/seedmem/SKILL.md", skillContent);
        const tomlPath = path.join(homeDir, ".codex", "config.toml");
        const existing = fs.existsSync(tomlPath) ? fs.readFileSync(tomlPath, "utf8") : "";
        const updated = upsertCodexTomlMcp(existing, {
          url: baseUrl,
          owner,
          tokenFile,
          clientId: targetClientId,
        });
        writeAtomicWithBackup(".codex/config.toml", updated);
        break;
      }
      case "antigravity": {
        writeAtomicWithBackup(".gemini/config/plugins/seedmem/skills/seedmem/SKILL.md", skillContent);
        writeAtomicWithBackup(".gemini/config/plugins/seedmem/rules/AGENTS.md", RULES_MARKDOWN);
        if (fs.existsSync(LOGO_PATH)) {
          writeAtomicWithBackup(
            ".gemini/config/plugins/seedmem/assets/seedmem-logo.svg",
            fs.readFileSync(LOGO_PATH, "utf8")
          );
        }
        writeAtomicWithBackup(
          ".gemini/config/plugins/seedmem/plugin.json",
          `${JSON.stringify(
            {
              name: "seedmem",
              version: PACKAGE_VERSION,
              description: "Seedmem high-concurrency personal memory hub",
              mcpConfig: "mcp_config.json",
            },
            null,
            2
          )}\n`
        );
        const mcpDoc = {
          mcpServers: {
            seedmem: remoteMcp
              ? {
                  serverUrl: httpMcpUrl,
                  ...(options.remoteAuth ? { headers: { Authorization: "Bearer ${SEEDMEM_TOKEN}" } } : {}),
                }
              : stdioEntry(targetClientId),
          },
        };
        writeAtomicWithBackup(
          ".gemini/config/plugins/seedmem/mcp_config.json",
          `${JSON.stringify(mcpDoc, null, 2)}\n`
        );
        break;
      }
      case "cursor": {
        writeAtomicWithBackup(".cursor/skills/seedmem/SKILL.md", skillContent);
        const doc = readJsonSafe(path.join(homeDir, ".cursor", "mcp.json"));
        doc.mcpServers = doc.mcpServers && typeof doc.mcpServers === "object" ? doc.mcpServers : {};
        doc.mcpServers.seedmem = stdioEntry(options.clientId || "cursor");
        writeAtomicWithBackup(".cursor/mcp.json", `${JSON.stringify(doc, null, 2)}\n`);
        break;
      }
      case "opencode": {
        const doc = readJsonSafe(path.join(homeDir, ".config", "opencode", "opencode.json"));
        doc.mcp = doc.mcp && typeof doc.mcp === "object" ? doc.mcp : {};
        const entry = stdioEntry(targetClientId);
        doc.mcp.seedmem = {
          type: "local",
          command: [entry.command, ...entry.args],
          environment: entry.env,
          enabled: true,
        };
        writeAtomicWithBackup(".config/opencode/opencode.json", `${JSON.stringify(doc, null, 2)}\n`);
        break;
      }
      case "qwen": {
        const doc = readJsonSafe(path.join(homeDir, ".qwen", "settings.json"));
        doc.mcpServers = doc.mcpServers && typeof doc.mcpServers === "object" ? doc.mcpServers : {};
        doc.mcpServers.seedmem = stdioEntry(targetClientId);
        writeAtomicWithBackup(".qwen/settings.json", `${JSON.stringify(doc, null, 2)}\n`);
        break;
      }
      default:
        break;
    }
  }

  let handshakeResult = null;
  const liveClient = new SeedmemClient({
    url: baseUrl,
    owner,
    token: options.token,
    tokenFile,
    clientId: options.clientId || selected[0],
    homeDir,
    timeoutMs: 6000,
  });

  if (options.handshake !== false) {
    try {
      handshakeResult = await liveClient.handshake({
        client_id: options.clientId || selected[0],
        ...(options.domains?.length ? { domains: options.domains } : {}),
        ...(options.kind ? { kind: options.kind } : {}),
      });
    } catch (err) {
      handshakeResult = {
        warning: err instanceof Error ? err.message : String(err),
      };
    }
  }

  return {
    url: baseUrl,
    owner,
    targets: selected,
    changed,
    backup: fs.existsSync(backupRoot) ? backupRoot : null,
    ...(daemonResult ? { daemon: daemonResult } : {}),
    handshake: handshakeResult,
  };
}
