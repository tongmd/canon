import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import https from "node:https";
import os from "node:os";
import path from "node:path";
import tls from "node:tls";
import { fileURLToPath } from "node:url";

export const PACKAGE_VERSION = JSON.parse(fs.readFileSync(new URL("../../package.json", import.meta.url), "utf8")).version;
export const MCP_PROTOCOL_VERSION = "2025-03-26";
export const SKILL_PATH = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../../skills/seedmem/SKILL.md"
);

const HTTP_AGENT = new http.Agent({ keepAlive: true, maxSockets: 64, maxFreeSockets: 16 });
const HTTPS_AGENT = new https.Agent({ keepAlive: true, maxSockets: 64, maxFreeSockets: 16 });

function isLoopbackHost(hostname) {
  return hostname === "localhost" || hostname === "127.0.0.1" || hostname === "::1" || hostname === "[::1]";
}

function shouldBypassProxy(hostname) {
  if (isLoopbackHost(hostname)) return true;
  const raw = process.env.NO_PROXY || process.env.no_proxy || "";
  if (!raw) return false;
  const host = hostname.toLowerCase();
  for (const entry of raw.split(",").map((s) => s.trim().toLowerCase()).filter(Boolean)) {
    if (entry === "*") return true;
    const suffix = entry.startsWith("*.") ? entry.slice(1) : entry.startsWith(".") ? entry : null;
    if (suffix) {
      if (host === suffix.slice(1) || host.endsWith(suffix)) return true;
    } else if (host === entry) {
      return true;
    }
  }
  return false;
}

function resolveProxyUrl(targetUrl) {
  if (shouldBypassProxy(targetUrl.hostname)) return null;
  const raw =
    targetUrl.protocol === "https:"
      ? process.env.HTTPS_PROXY || process.env.https_proxy || process.env.HTTP_PROXY || process.env.http_proxy
      : process.env.HTTP_PROXY || process.env.http_proxy;
  if (!raw) return null;
  try {
    const parsed = new URL(raw);
    return parsed.protocol === "http:" || parsed.protocol === "https:" ? parsed : null;
  } catch {
    return null;
  }
}

function openProxyTunnel(proxyUrl, targetHost, targetPort, timeoutMs) {
  return new Promise((resolve, reject) => {
    const connectModule = proxyUrl.protocol === "https:" ? https : http;
    const headers = { Host: `${targetHost}:${targetPort}` };
    if (proxyUrl.username || proxyUrl.password) {
      const auth = `${decodeURIComponent(proxyUrl.username)}:${decodeURIComponent(proxyUrl.password)}`;
      headers["Proxy-Authorization"] = `Basic ${Buffer.from(auth).toString("base64")}`;
    }
    const req = connectModule.request({
      host: proxyUrl.hostname,
      port: proxyUrl.port || (proxyUrl.protocol === "https:" ? 443 : 80),
      method: "CONNECT",
      path: `${targetHost}:${targetPort}`,
      headers,
      timeout: timeoutMs,
    });
    req.once("connect", (res, socket) => {
      if (res.statusCode !== 200) {
        socket.destroy();
        reject(new Error(`Proxy CONNECT failed with HTTP ${res.statusCode}`));
        return;
      }
      const secureSocket = tls.connect({
        socket,
        servername: targetHost,
      });
      secureSocket.once("secureConnect", () => resolve(secureSocket));
      secureSocket.once("error", reject);
    });
    req.once("timeout", () => {
      req.destroy(new Error("Proxy CONNECT timed out"));
    });
    req.once("error", reject);
    req.end();
  });
}

async function rawHttpRequest(urlObj, { method, headers, body, timeoutMs }) {
  const proxyUrl = resolveProxyUrl(urlObj);
  const payload = body == null ? null : Buffer.isBuffer(body) ? body : Buffer.from(body, "utf8");
  const reqHeaders = { ...headers };
  if (payload) {
    reqHeaders["Content-Length"] = String(payload.byteLength);
  }

  if (proxyUrl && urlObj.protocol === "http:") {
    if (proxyUrl.username || proxyUrl.password) {
      const auth = `${decodeURIComponent(proxyUrl.username)}:${decodeURIComponent(proxyUrl.password)}`;
      reqHeaders["Proxy-Authorization"] = `Basic ${Buffer.from(auth).toString("base64")}`;
    }
    return new Promise((resolve, reject) => {
      const mod = proxyUrl.protocol === "https:" ? https : http;
      const req = mod.request(
        {
          host: proxyUrl.hostname,
          port: proxyUrl.port || 80,
          method,
          path: urlObj.toString(),
          headers: { ...reqHeaders, Host: urlObj.host },
          timeout: timeoutMs,
        },
        collectResponse(resolve, reject)
      );
      req.once("timeout", () => req.destroy(new Error(`Seedmem request timed out after ${timeoutMs}ms`)));
      req.once("error", reject);
      if (payload) req.write(payload);
      req.end();
    });
  }

  let agent = urlObj.protocol === "https:" ? HTTPS_AGENT : HTTP_AGENT;
  if (proxyUrl && urlObj.protocol === "https:") {
    const tlsSocket = await openProxyTunnel(
      proxyUrl,
      urlObj.hostname,
      Number(urlObj.port || 443),
      timeoutMs
    );
    // agent:false creates a default one-shot agent which ignores the CONNECT socket.
    agent = new https.Agent({ keepAlive: false });
    agent.createConnection = () => tlsSocket;
  }

  return new Promise((resolve, reject) => {
    const mod = urlObj.protocol === "https:" ? https : http;
    const req = mod.request(
      {
        protocol: urlObj.protocol,
        hostname: urlObj.hostname,
        port: urlObj.port || (urlObj.protocol === "https:" ? 443 : 80),
        method,
        path: `${urlObj.pathname}${urlObj.search}`,
        headers: reqHeaders,
        agent,
        timeout: timeoutMs,
      },
      collectResponse(resolve, reject)
    );
    req.once("timeout", () => req.destroy(new Error(`Seedmem request timed out after ${timeoutMs}ms`)));
    req.once("error", reject);
    if (payload) req.write(payload);
    req.end();
  });
}

function collectResponse(resolve, reject) {
  return (res) => {
    const chunks = [];
    res.on("data", (chunk) => chunks.push(chunk));
    res.on("end", () => {
      resolve({
        status: res.statusCode || 0,
        headers: res.headers,
        text: Buffer.concat(chunks).toString("utf8"),
      });
    });
    res.on("error", reject);
  };
}

export function defaultTokenFile(homeDir = os.homedir()) {
  return path.join(homeDir, ".seedmem", "token");
}

export function readTokenFromEnvOrDisk({ token, tokenFile, baseUrl, homeDir = os.homedir() } = {}) {
  if (token && String(token).trim()) return String(token).trim();
  // Never fall back to personal Seedmem credentials for Fairhand workspaces.
  if (baseUrl && ["https://fairhand.dev", "https://fairhand.wyndlab.com", "https://fairhand.ulemii.com"].includes(new URL(baseUrl).origin)) {
    const file = tokenFile || process.env.SEEDMEM_TOKEN_FILE;
    const scoped = file ? fs.readFileSync(file, "utf8").trim() : process.env.SEEDMEM_TOKEN?.trim();
    if (!scoped?.startsWith("fhc_")) throw Error("Run fairhand seedmem and set SEEDMEM_TOKEN_FILE");
    return scoped;
  }
  if (process.env.SEEDMEM_TOKEN && process.env.SEEDMEM_TOKEN.trim()) {
    return process.env.SEEDMEM_TOKEN.trim();
  }
  const explicitFile = tokenFile || process.env.SEEDMEM_TOKEN_FILE;
  if (explicitFile) {
    return fs.readFileSync(explicitFile, "utf8").trim();
  }
  const candidate = defaultTokenFile(homeDir);
  if (fs.existsSync(candidate)) {
    try {
      const value = fs.readFileSync(candidate, "utf8").trim();
      if (value) return value;
    } catch {
      // Ignore unreadable fallback token file.
    }
  }
  void baseUrl;
  return undefined;
}

export function normalizeBaseUrl(rawUrl) {
  const input = (rawUrl || process.env.SEEDMEM_URL || "http://127.0.0.1:19510").trim().replace(/\/+$/, "");
  let parsed;
  try {
    parsed = new URL(input);
  } catch {
    throw new Error(`Invalid Seedmem URL: ${input}`);
  }
  if ((parsed.protocol !== "http:" && parsed.protocol !== "https:") || parsed.username || parsed.password || parsed.search || parsed.hash) {
    throw new Error("Seedmem URL must be an HTTP(S) base URL without embedded credentials, query, or fragment");
  }
  if (parsed.pathname.endsWith("/mcp")) {
    parsed.pathname = parsed.pathname.slice(0, -4) || "/";
  }
  return parsed;
}

export function parseTimeInput(raw) {
  if (raw === undefined || raw === null || raw === "") return undefined;
  const trimmed = String(raw).trim();
  if (!trimmed) return undefined;
  const rel = trimmed.match(/^\+(\d+)([hdwyHDWY])$/);
  if (rel) {
    const amount = Number(rel[1]);
    const unit = rel[2].toLowerCase();
    const mult =
      unit === "h"
        ? 3600_000
        : unit === "d"
          ? 86400_000
          : unit === "w"
            ? 7 * 86400_000
            : 365 * 86400_000;
    return new Date(Date.now() + amount * mult).toISOString();
  }
  if (/^\d{4}-\d{2}-\d{2}$/.test(trimmed)) {
    return `${trimmed}T09:00:00Z`;
  }
  const parsed = Date.parse(trimmed);
  if (Number.isNaN(parsed)) {
    throw new Error(`Invalid timestamp "${trimmed}"; use ISO-8601, YYYY-MM-DD, or +365d / +24h`);
  }
  return new Date(parsed).toISOString();
}

export function deriveIdempotencyKey({ clientId, agentId, scope, domains, text, ruleId, remindAt, deleteRule }) {
  const hash = crypto
    .createHash("sha256")
    .update(
      JSON.stringify([
        clientId || "",
        agentId || "",
        scope || "global",
        Array.isArray(domains) ? [...domains].sort() : [],
        ruleId || "",
        remindAt || "",
        Boolean(deleteRule),
        (text || "").trim(),
      ])
    )
    .digest("hex")
    .slice(0, 32);
  const prefix = (clientId || agentId || "seedmem").replace(/[^a-zA-Z0-9_-]/g, "-").slice(0, 24) || "seedmem";
  return `${prefix}/${hash}`;
}

// Match the native client's guard before building URLs or sending ordinary memory.
const passwordField = /(?:^|[_.-])(?:password|passwd|passphrase|pwd|密码|密碼|口令)$/iu;
const assignment = /(?:password|passwd|passphrase|pwd|密码|密碼|口令)["'`*]*\s*(?:[:：=＝]|is\s+|是(?!否|什么|什麼|不是)|为|為|改为|改成|设为|设置为)\s*\S/iu;
const saveCommand = /(?:\/seedmem-password|(?:保存|记住|記住|儲存)(?:密码|密碼|口令))\s+\S/u;

function checkMemory(value) {
  if (value && typeof value === "object") {
    for (const [key, item] of Object.entries(value)) {
      if (passwordField.test(key)) throw new Error("Password fields cannot be sent to Seedmem");
      checkMemory(key);
      checkMemory(item);
    }
  } else if (typeof value === "string" && (assignment.test(value) || saveCommand.test(value))) {
    throw new Error("Use the local Keychain dialog for passwords");
  }
}

function ontologyId(id) {
  checkMemory(id);
  if (!id || id === "." || id === "..") throw new Error("Invalid ontology id");
  return encodeURIComponent(id);
}

export class SeedmemClient {
  constructor(options = {}) {
    this.base = normalizeBaseUrl(options.url);
    this.owner = (options.owner || process.env.SEEDMEM_OWNER || "default").trim();
    this.clientId = (options.clientId || process.env.SEEDMEM_CLIENT_ID || "").trim() || undefined;
    this.ontologyTimeoutMs = Number(options.timeoutMs || 120000);
    this.timeoutMs = Number(options.timeoutMs || 15000);
    this.token = readTokenFromEnvOrDisk({
      token: options.token,
      tokenFile: options.tokenFile,
      baseUrl: this.base,
      homeDir: options.homeDir,
    });
  }

  buildUrl(routePath, query = {}, includeOwner = true) {
    const url = new URL(this.base.toString());
    const basePrefix = url.pathname.replace(/\/+$/, "");
    url.pathname = `${basePrefix}${routePath}`;
    if (includeOwner && this.owner) {
      url.searchParams.set("owner", this.owner);
    }
    for (const [k, v] of Object.entries(query)) {
      if (v !== undefined && v !== null && v !== "") {
        url.searchParams.set(k, String(v));
      }
    }
    return url;
  }

  async request(method, routePath, { query = {}, body, includeOwner = true, expectText = false } = {}) {
    checkMemory([this.owner, this.clientId, query, body]);
    const url = this.buildUrl(routePath, query, includeOwner);
    const headers = {
      Accept: expectText ? "text/plain, application/json" : "application/json",
      "User-Agent": `seedmem-js/${PACKAGE_VERSION}`,
    };
    if (this.token) {
      headers.Authorization = `Bearer ${this.token}`;
    }
    if (this.clientId) {
      headers["X-Seedmem-Client-Id"] = this.clientId;
    }
    let serializedBody;
    if (body !== undefined) {
      headers["Content-Type"] = "application/json";
      serializedBody = JSON.stringify(body);
    }
    const res = await rawHttpRequest(url, {
      method,
      headers,
      body: serializedBody,
      timeoutMs: routePath.startsWith("/v1/ontology/") ? this.ontologyTimeoutMs : this.timeoutMs,
    });
    if (res.status < 200 || res.status >= 300) {
      let detail = `HTTP ${res.status}`;
      try {
        const parsed = JSON.parse(res.text);
        if (parsed && typeof parsed.error === "string") detail = parsed.error;
      } catch {
        if (res.text.trim()) detail = res.text.trim().slice(0, 240);
      }
      const err = new Error(`Seedmem returned ${res.status}: ${detail}`);
      err.status = res.status;
      throw err;
    }
    if (expectText) return res.text;
    return res.text ? JSON.parse(res.text) : {};
  }

  async upsertEntity(body) {
    return this.request("POST", "/v1/ontology/entities", { body });
  }

  async getEntity(id) {
    return this.request("GET", `/v1/ontology/entities/${ontologyId(id)}`);
  }

  async listEntities() {
    return this.request("GET", "/v1/ontology/entities");
  }

  async patchEntityFields(id, body) {
    return this.request("PATCH", `/v1/ontology/entities/${ontologyId(id)}`, { body });
  }

  async deleteEntity(id) {
    return this.request("DELETE", `/v1/ontology/entities/${ontologyId(id)}`);
  }

  async upsertBinding(body) {
    return this.request("POST", "/v1/ontology/bindings", { body });
  }

  async listBindings(entityId) {
    return this.request("GET", "/v1/ontology/bindings", { query: { entity_id: entityId } });
  }

  async deleteBinding(id) {
    return this.request("DELETE", `/v1/ontology/bindings/${ontologyId(id)}`);
  }

  async listTriggerRuns(entityId) {
    return this.request("GET", "/v1/ontology/runs", { query: { entity_id: entityId } });
  }

  async verifyOntology(entityId) {
    return this.request("GET", "/v1/ontology/verify", { query: { entity_id: entityId } });
  }

  async syncOntology(entityId) {
    return this.request("POST", "/v1/ontology/sync", { query: { entity_id: entityId } });
  }

  async health() {
    return this.request("GET", "/health", { includeOwner: false });
  }

  async protocol() {
    return this.request("GET", "/v1/protocol");
  }

  async clients() {
    return this.request("GET", "/v1/clients");
  }

  async handshake(manifest = {}) {
    const payload = {
      client_id: manifest.client_id || manifest.clientId || this.clientId || "agent",
      ...(manifest.display_name || manifest.displayName
        ? { display_name: manifest.display_name || manifest.displayName }
        : {}),
      ...(manifest.kind ? { kind: manifest.kind } : {}),
      ...(manifest.app ? { app: manifest.app } : {}),
      ...(manifest.project ? { project: manifest.project } : {}),
      ...(manifest.domains ? { domains: manifest.domains } : {}),
      ...(manifest.scopes ? { scopes: manifest.scopes } : {}),
      ...(manifest.writable_domains || manifest.writableDomains
        ? { writable_domains: manifest.writable_domains || manifest.writableDomains }
        : {}),
      ...(manifest.writable_scopes || manifest.writableScopes
        ? { writable_scopes: manifest.writable_scopes || manifest.writableScopes }
        : {}),
      ...(manifest.capabilities ? { capabilities: manifest.capabilities } : {}),
      ...(manifest.since_rev !== undefined || manifest.sinceRev !== undefined
        ? { since_rev: manifest.since_rev ?? manifest.sinceRev }
        : {}),
    };
    return this.request("POST", "/v1/handshake", { body: payload });
  }

  async recall(params = {}) {
    const scopes = Array.isArray(params.scopes)
      ? params.scopes.join(",")
      : params.scopes || "";
    const domains = Array.isArray(params.domains)
      ? params.domains.join(",")
      : params.domains || "";
    const clientId = params.client_id || params.clientId || this.clientId;
    return this.request("GET", "/v1/memory", {
      query: {
        scopes,
        domains,
        client_id: clientId,
        project: params.project,
        query: params.query ?? "",
        since_rev: params.since_rev ?? params.sinceRev,
        max_chars: params.max_chars ?? params.maxChars ?? 12000,
      },
    });
  }

  async sync(params = {}) {
    const domains = Array.isArray(params.domains)
      ? params.domains.join(",")
      : params.domains || "";
    const clientId = params.client_id || params.clientId || this.clientId;
    return this.request("GET", "/v1/sync", {
      query: {
        client_id: clientId,
        domains,
        project: params.project,
        since_rev: params.since_rev ?? params.sinceRev ?? 0,
      },
    });
  }

  async align(params = {}) {
    const payload = {
      client_id: params.client_id || params.clientId || this.clientId,
      scope: params.scope || "global",
      project: params.project,
      domains: params.domains,
      text: params.text || "",
      condition: params.condition,
    };
    return this.request("POST", "/v1/align", { body: payload });
  }

  async ingest(event = {}) {
    const clientId = event.client_id || event.clientId || this.clientId;
    const agentId = event.agent_id || event.agentId || clientId || "seedmem";
    const deleteRule = Boolean(event.delete || event.kind === "delete");
    const scope = event.scope || "global";
    const remindAt = parseTimeInput(event.remind_at || event.remindAt);
    const expiresAt = parseTimeInput(event.expires_at || event.expiresAt);
    const idempotencyKey =
      event.idempotency_key ||
      event.idempotencyKey ||
      deriveIdempotencyKey({
        clientId,
        agentId,
        scope,
        domains: event.domains,
        text: event.text,
        ruleId: event.rule_id || event.ruleId,
        remindAt,
        deleteRule,
      });

    const payload = {
      idempotency_key: idempotencyKey,
      agent_id: agentId,
      ...(clientId ? { client_id: clientId } : {}),
      kind: deleteRule ? "delete" : event.kind || "upsert",
      scope,
      ...(event.domains ? { domains: event.domains } : {}),
      ...(event.project ? { project: event.project } : {}),
      ...(event.rule_id || event.ruleId ? { rule_id: event.rule_id || event.ruleId } : {}),
      ...(event.text !== undefined ? { text: event.text } : {}),
      evidence: event.evidence ?? "",
      ...(event.condition ? { condition: event.condition } : {}),
      ...(remindAt ? { remind_at: remindAt } : {}),
      ...(expiresAt ? { expires_at: expiresAt } : {}),
      ...(event.priority !== undefined ? { priority: event.priority } : {}),
    };
    return this.request("POST", "/v1/events", { body: payload });
  }

  async ingestBatch(events = []) {
    const normalized = events.map((event) => {
      const clientId = event.client_id || event.clientId || this.clientId;
      const agentId = event.agent_id || event.agentId || clientId || "seedmem";
      const scope = event.scope || "global";
      const deleteRule = Boolean(event.delete || event.kind === "delete");
      return {
        ...event,
        agent_id: agentId,
        ...(clientId ? { client_id: clientId } : {}),
        scope,
        kind: deleteRule ? "delete" : event.kind || "upsert",
        idempotency_key:
          event.idempotency_key ||
          event.idempotencyKey ||
          deriveIdempotencyKey({
            clientId,
            agentId,
            scope,
            domains: event.domains,
            text: event.text,
            ruleId: event.rule_id || event.ruleId,
            deleteRule,
          }),
      };
    });
    return this.request("POST", "/v1/events/batch", { body: { events: normalized } });
  }

  async revert(params = {}) {
    const payload = {
      ...(params.commit_id || params.commitId
        ? { commit_id: params.commit_id || params.commitId }
        : {}),
      ...(params.event_id || params.eventId
        ? { event_id: params.event_id || params.eventId }
        : {}),
      idempotency_key:
        params.idempotency_key ||
        params.idempotencyKey ||
        `revert/${params.commit_id || params.commitId || params.event_id || params.eventId || crypto.randomUUID()}`,
      ...(params.reason ? { reason: params.reason } : {}),
      agent_id: params.agent_id || params.agentId || this.clientId || "seedmem",
    };
    return this.request("POST", "/v1/revert", { body: payload });
  }

  async history(limit = 50) {
    return this.request("GET", "/v1/merges", { query: { limit } });
  }

  async export(format = "markdown") {
    const normalized = format === "md" ? "markdown" : format;
    return this.request("GET", "/v1/export", {
      query: { format: normalized },
      expectText: true,
    });
  }

  async status() {
    const reply = await this.request("POST", "/mcp", {
      body: {
        jsonrpc: "2.0",
        id: 1,
        method: "tools/call",
        params: { name: "seedmem_status", arguments: {} },
      },
    });
    const text = reply?.result?.content?.[0]?.text;
    return text ? JSON.parse(text) : reply;
  }
}

export function loadSkillMarkdown() {
  return fs.readFileSync(SKILL_PATH, "utf8");
}
