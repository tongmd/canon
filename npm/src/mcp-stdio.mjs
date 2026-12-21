import { CanonClient, MCP_PROTOCOL_VERSION, PACKAGE_VERSION } from "./index.mjs";

export const MCP_TOOLS = [
  {
    name: "canon_recall",
    description:
      "Recall relevant active memories and due time-capsule reminders aligned to the calling client, domains, scopes, and project.",
    inputSchema: {
      type: "object",
      properties: {
        client_id: {
          type: "string",
          description:
            "Client identifier (e.g. openclaw, ulemi, claude, codex, cursor, antigravity) for manifest-aligned filtering.",
        },
        domains: {
          type: "array",
          items: { type: "string" },
          description: "Optional explicit domain filter overriding client manifest defaults.",
        },
        scopes: { type: "array", items: { type: "string" } },
        project: { type: "string" },
        query: { type: "string" },
        since_rev: { type: "integer", minimum: 0 },
        max_chars: { type: "integer", minimum: 0, default: 12000 },
      },
    },
  },
  {
    name: "canon_ingest",
    description:
      "Record a durable preference, schedule a prospective time-capsule reminder, or remove a specific rule with domain alignment and stable retry semantics.",
    inputSchema: {
      type: "object",
      required: ["scope"],
      properties: {
        client_id: { type: "string" },
        domains: { type: "array", items: { type: "string" } },
        scope: { type: "string" },
        text: { type: "string" },
        rule_id: { type: "string" },
        project: { type: "string" },
        evidence: { type: "string" },
        idempotency_key: { type: "string" },
        agent_id: { type: "string" },
        condition: { type: "string" },
        remind_at: {
          type: "string",
          description:
            "Optional ISO-8601 date-time, YYYY-MM-DD, or +365d/+24h offset when a future reminder becomes due across active aligned agents.",
        },
        expires_at: { type: "string", format: "date-time" },
        priority: { type: "integer" },
        delete: { type: "boolean" },
      },
    },
  },
  {
    name: "canon_align",
    description:
      "Handshake a client manifest or dry-run a candidate preference against Canon's domain taxonomy, client permissions, and existing rules.",
    inputSchema: {
      type: "object",
      properties: {
        handshake: {
          type: "boolean",
          description:
            "Set true to register/update this client's manifest and receive aligned contract + delta.",
        },
        client_id: { type: "string" },
        display_name: { type: "string" },
        kind: { type: "string", enum: ["app", "personal-agent", "coding-agent"] },
        app: { type: "string" },
        project: { type: "string" },
        domains: { type: "array", items: { type: "string" } },
        scopes: { type: "array", items: { type: "string" } },
        writable_domains: { type: "array", items: { type: "string" } },
        writable_scopes: { type: "array", items: { type: "string" } },
        since_rev: { type: "integer", minimum: 0 },
        scope: { type: "string" },
        text: { type: "string" },
        condition: { type: "string" },
      },
    },
  },
  {
    name: "canon_revert",
    description: "Write a compensating commit for a prior merge or event.",
    inputSchema: {
      type: "object",
      properties: {
        commit_id: { type: "string" },
        event_id: { type: "string" },
        idempotency_key: { type: "string" },
        reason: { type: "string" },
      },
    },
  },
  {
    name: "canon_status",
    description:
      "Read Canon protocol version, domain catalog, registered clients, revision, active rule count, agents, and recent conflicts.",
    inputSchema: { type: "object", properties: {} },
  },
];

function rpcError(id, code, message) {
  return { jsonrpc: "2.0", id: id ?? null, error: { code, message } };
}

export async function callMcpTool(client, toolName, rawArgs = {}, defaults = {}) {
  if (!rawArgs || typeof rawArgs !== "object" || Array.isArray(rawArgs)) {
    throw new Error("Tool arguments must be an object");
  }
  const args = { ...rawArgs };
  if (!args.client_id && defaults.clientId) {
    args.client_id = defaults.clientId;
  }

  switch (toolName) {
    case "canon_recall": {
      const memory = await client.recall(args);
      return memory.context ?? "";
    }
    case "canon_ingest": {
      if (!args.agent_id) {
        args.agent_id = args.client_id || defaults.clientId || "mcp";
      }
      const receipt = await client.ingest(args);
      return JSON.stringify(receipt);
    }
    case "canon_align": {
      if (args.handshake === true) {
        const res = await client.handshake(args);
        return JSON.stringify(res);
      }
      if (typeof args.text === "string" && args.text.trim()) {
        const res = await client.align(args);
        return JSON.stringify(res);
      }
      const res = await client.protocol();
      return JSON.stringify(res);
    }
    case "canon_revert": {
      const receipt = await client.revert(args);
      return JSON.stringify(receipt);
    }
    case "canon_status": {
      const res = await client.status();
      return JSON.stringify(res);
    }
    default:
      throw new Error(`Unknown Canon tool: ${toolName}`);
  }
}

export async function dispatchRpcMessage(client, message, defaults = {}) {
  if (!message || typeof message !== "object" || Array.isArray(message)) {
    return rpcError(null, -32600, "Invalid Request");
  }
  const hasId = Object.prototype.hasOwnProperty.call(message, "id");
  const id = message.id;
  if (
    message.jsonrpc !== "2.0" ||
    (hasId && typeof id !== "string" && typeof id !== "number" && id !== null)
  ) {
    return rpcError(null, -32600, "Invalid Request");
  }
  const method = message.method;
  if (typeof method !== "string") {
    if (hasId && (message.result !== undefined) !== (message.error !== undefined)) {
      return null;
    }
    return rpcError(null, -32600, "Invalid Request");
  }
  if (!hasId) {
    // Notification (e.g. notifications/initialized)
    return null;
  }

  switch (method) {
    case "initialize": {
      if (!message?.params?.protocolVersion) {
        return rpcError(id, -32602, "Initialize requires protocolVersion");
      }
      if (defaults.clientId && defaults.autoHandshake !== false) {
        client
          .handshake({
            client_id: defaults.clientId,
            ...(defaults.domains?.length ? { domains: defaults.domains } : {}),
            ...(defaults.kind ? { kind: defaults.kind } : {}),
          })
          .catch(() => {});
      }
      return {
        jsonrpc: "2.0",
        id,
        result: {
          protocolVersion: MCP_PROTOCOL_VERSION,
          capabilities: { tools: {} },
          serverInfo: { name: "canon-memory", version: PACKAGE_VERSION },
          instructions:
            "Recall applicable Canon rules with canon_recall before work. Use canon_align to handshake or verify domain boundaries. Record durable preferences only with user authorization.",
        },
      };
    }
    case "tools/list":
      return { jsonrpc: "2.0", id, result: { tools: MCP_TOOLS } };
    case "ping":
      return { jsonrpc: "2.0", id, result: {} };
    case "tools/call": {
      const name = message?.params?.name;
      if (typeof name !== "string") {
        return rpcError(id, -32602, "Tool name is required");
      }
      if (!MCP_TOOLS.some((t) => t.name === name)) {
        return rpcError(id, -32602, "Unknown Canon tool");
      }
      try {
        const text = await callMcpTool(client, name, message?.params?.arguments || {}, defaults);
        return {
          jsonrpc: "2.0",
          id,
          result: { content: [{ type: "text", text }] },
        };
      } catch (err) {
        return {
          jsonrpc: "2.0",
          id,
          result: {
            content: [{ type: "text", text: err instanceof Error ? err.message : String(err) }],
            isError: true,
          },
        };
      }
    }
    default:
      return rpcError(id, -32601, "Method not found");
  }
}

export async function handleRawPayload(client, rawText, defaults = {}) {
  let parsed;
  try {
    parsed = JSON.parse(rawText);
  } catch {
    return rpcError(null, -32700, "Parse error");
  }
  if (Array.isArray(parsed)) {
    if (parsed.length === 0) return rpcError(null, -32600, "Invalid Request");
    const replies = (
      await Promise.all(parsed.map((item) => dispatchRpcMessage(client, item, defaults)))
    ).filter(Boolean);
    return replies.length ? replies : null;
  }
  return dispatchRpcMessage(client, parsed, defaults);
}

export async function runMcpStdioServer(options = {}) {
  const client = options.client || new CanonClient(options);
  const defaults = {
    clientId: options.clientId || client.clientId,
    domains: options.domains,
    kind: options.kind,
    autoHandshake: options.autoHandshake !== false,
  };

  const input = options.stdin || process.stdin;
  const output = options.stdout || process.stdout;
  let buffer = Buffer.alloc(0);
  let useContentLength = false;

  const writeReply = (reply) => {
    if (!reply) return;
    const json = JSON.stringify(reply);
    if (useContentLength) {
      const byteLen = Buffer.byteLength(json, "utf8");
      output.write(`Content-Length: ${byteLen}\r\n\r\n${json}`);
    } else {
      output.write(`${json}\n`);
    }
  };

  input.on("data", (chunk) => {
    buffer = Buffer.concat([buffer, Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)]);
    drainBuffer();
  });

  let processing = Promise.resolve();
  function enqueuePayload(rawText) {
    processing = processing
      .then(() => handleRawPayload(client, rawText, defaults))
      .then(writeReply)
      .catch((err) => {
        writeReply(rpcError(null, -32603, err instanceof Error ? err.message : String(err)));
      });
  }

  function drainBuffer() {
    while (buffer.length > 0) {
      const headerMatch = buffer
        .subarray(0, Math.min(buffer.length, 128))
        .toString("ascii")
        .match(/^Content-Length:\s*(\d+)\r?\n/i);
      if (headerMatch) {
        useContentLength = true;
        const sepIdxCrLf = buffer.indexOf("\r\n\r\n");
        const sepIdxLf = buffer.indexOf("\n\n");
        let bodyStart = -1;
        if (sepIdxCrLf !== -1 && (sepIdxLf === -1 || sepIdxCrLf <= sepIdxLf)) {
          bodyStart = sepIdxCrLf + 4;
        } else if (sepIdxLf !== -1) {
          bodyStart = sepIdxLf + 2;
        }
        if (bodyStart === -1) return;
        const bodyLen = Number(headerMatch[1]);
        if (buffer.length < bodyStart + bodyLen) return;
        const payload = buffer.subarray(bodyStart, bodyStart + bodyLen).toString("utf8");
        buffer = buffer.subarray(bodyStart + bodyLen);
        enqueuePayload(payload);
        continue;
      }

      const nlIdx = buffer.indexOf(0x0a);
      if (nlIdx === -1) return;
      const line = buffer.subarray(0, nlIdx).toString("utf8").trim();
      buffer = buffer.subarray(nlIdx + 1);
      if (!line) continue;
      enqueuePayload(line);
    }
  }

  return new Promise((resolve) => {
    input.on("end", () => {
      processing.finally(resolve);
    });
  });
}
