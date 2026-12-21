import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

const SECRET_RE =
  /(sk-[a-zA-Z0-9_-]{16,}|gh[pousr]_[a-zA-Z0-9]{20,}|AIza[0-9A-Za-z_-]{20,}|Bearer\s+[A-Za-z0-9._-]{12,}|\b(?:api[_-]?key|secret|password|passwd|private[_-]?key|access[_-]?token)\s*[:=]\s*\S+)/i;

const CANON_BOILERPLATE_RE =
  /\b(canon_recall|canon_ingest|canon_align|canon_revert|canon_status|canon-memory)\b/i;

export function inferHarvestDomains(text, heading = "") {
  const hay = `${heading} ${text}`.toLowerCase();
  const domains = new Set();

  if (
    /#[0-9a-f]{3,8}\b|\b(css|ui|ux|font|typography|color|palette|hex|border|borders|borderless|shadow|shadows|gradient|gradients|layout|icon|icons|svg|responsive|dark mode|light mode|pill|padding|margin|canvas)\b|配色|排版|字体|圆角|边框|无边框|阴影|渐变|视觉|审美|图标|留白|画布/.test(
      hay
    )
  ) {
    domains.add("ui-taste");
  }
  if (
    /\b(test|commit|git|branch|pr|pull request|lint|format|typescript|rust|python|npm|pnpm|yarn|cargo|build|compile|refactor|sql|database|concurrency|async|lock|api|sdk)\b|代码|测试|提交|编译|构建|并发|函数|仓库/.test(
      hay
    )
  ) {
    domains.add("coding");
  }
  if (
    /\b(ssh|deploy|docker|systemd|launchagent|proxy|port|server|nginx|cloudflare|wrangler|backup|cron|env)\b|服务器|部署|代理|备份|端口|域名/.test(
      hay
    )
  ) {
    domains.add("ops");
  }
  if (
    /\b(arxiv|paper|benchmark|experiment|citation|latex|overleaf|dataset|hypothesis|ablation|theorem)\b|论文|实验|投稿|评测|文献/.test(
      hay
    )
  ) {
    domains.add("research");
  }
  if (
    /\b(prose|tone|concise|brief|summary|blog|article|essay|headline|copy|markdown|documentation|doc)\b|写作|文案|简洁|文章|博客|标题|措辞/.test(
      hay
    )
  ) {
    domains.add("writing");
  }
  if (
    /\b(flight|train|travel|calendar|alarm|schedule|remind|trip|hotel|health|diet|morning|evening)\b|高铁|航班|出差|行程|提醒|闹钟|日常|生活/.test(
      hay
    )
  ) {
    domains.add("personal-life");
  }
  if (
    /\b(email|message|reply|slack|telegram|wechat|feishu|contact|follow-up|meeting)\b|邮件|消息|回复|飞书|微信|沟通/.test(
      hay
    )
  ) {
    domains.add("communication");
  }

  if (domains.size === 0) {
    domains.add("coding");
  }
  return [...domains];
}

export function extractRulesFromMarkdown(rawContent, sourceLabel = "") {
  const lines = String(rawContent || "").replace(/\r\n/g, "\n").split("\n");
  const extracted = [];
  let inCodeFence = false;
  let inFrontmatter = false;
  let inCanonSection = false;
  let currentHeading = "";

  for (let idx = 0; idx < lines.length; idx += 1) {
    const raw = lines[idx];
    const trimmed = raw.trim();

    if (idx === 0 && trimmed === "---") {
      inFrontmatter = true;
      continue;
    }
    if (inFrontmatter) {
      if (trimmed === "---") inFrontmatter = false;
      continue;
    }
    if (trimmed.startsWith("```") || trimmed.startsWith("~~~")) {
      inCodeFence = !inCodeFence;
      continue;
    }
    if (inCodeFence || !trimmed) continue;

    const headingMatch = trimmed.match(/^(#{1,4})\s+(.+)$/);
    if (headingMatch) {
      currentHeading = headingMatch[2].trim();
      inCanonSection = /^canon(\s+memory)?$/i.test(currentHeading);
      continue;
    }
    if (inCanonSection) continue;

    const bulletMatch = trimmed.match(/^(?:[-*]|\d+\.)\s+(.+)$/);
    if (!bulletMatch) continue;

    let body = bulletMatch[1]
      .replace(/\*\*([^*]+)\*\*/g, "$1")
      .replace(/\s+/g, " ")
      .trim();

    if (body.length < 14 || body.length > 520) continue;
    if (/^https?:\/\/\S+$/i.test(body)) continue;
    if (/^\[[^\]]+\]\([^)]+\)$/.test(body)) continue;
    if (CANON_BOILERPLATE_RE.test(body)) continue;
    if (SECRET_RE.test(body)) continue;

    extracted.push({
      text: body,
      condition: currentHeading && !/^(rules?|instructions?|guidelines?|preferences?)$/i.test(currentHeading)
        ? `When working on ${currentHeading}`
        : undefined,
      domains: inferHarvestDomains(body, currentHeading),
      evidence: sourceLabel ? `Harvested from ${sourceLabel}` : "Harvested from local agent rules",
    });
  }

  return extracted;
}

function listCursorRuleFiles(dirPath) {
  if (!fs.existsSync(dirPath)) return [];
  try {
    return fs
      .readdirSync(dirPath, { withFileTypes: true })
      .filter((entry) => entry.isFile() && /\.(md|mdc)$/i.test(entry.name))
      .map((entry) => path.join(dirPath, entry.name));
  } catch {
    return [];
  }
}

export function discoverRuleFiles({ homeDir, workspaceDir } = {}) {
  const candidates = [];
  if (homeDir) {
    const home = path.resolve(homeDir);
    const homeFiles = [
      [".claude/CLAUDE.md", "~/.claude/CLAUDE.md"],
      [".codex/AGENTS.md", "~/.codex/AGENTS.md"],
      [".codex/instructions.md", "~/.codex/instructions.md"],
      [".gemini/GEMINI.md", "~/.gemini/GEMINI.md"],
      [".cursorrules", "~/.cursorrules"],
    ];
    for (const [rel, label] of homeFiles) {
      const full = path.join(home, rel);
      if (fs.existsSync(full) && fs.statSync(full).isFile()) {
        candidates.push({ filePath: full, label, scope: "global", project: undefined });
      }
    }
    for (const full of listCursorRuleFiles(path.join(home, ".cursor", "rules"))) {
      candidates.push({
        filePath: full,
        label: `~/.cursor/rules/${path.basename(full)}`,
        scope: "global",
        project: undefined,
      });
    }
  }

  if (workspaceDir) {
    const ws = path.resolve(workspaceDir);
    const homeResolved = homeDir ? path.resolve(homeDir) : null;
    if (!homeResolved || ws !== homeResolved) {
      const projectName = path.basename(ws).replace(/[^a-zA-Z0-9._-]/g, "-").slice(0, 80) || undefined;
      const wsFiles = [
        "CLAUDE.md",
        "AGENTS.md",
        ".cursorrules",
        ".github/copilot-instructions.md",
      ];
      for (const rel of wsFiles) {
        const full = path.join(ws, rel);
        if (fs.existsSync(full) && fs.statSync(full).isFile()) {
          candidates.push({
            filePath: full,
            label: `${projectName ? `${projectName}/` : ""}${rel}`,
            scope: projectName ? "project" : "global",
            project: projectName,
          });
        }
      }
      for (const full of listCursorRuleFiles(path.join(ws, ".cursor", "rules"))) {
        candidates.push({
          filePath: full,
          label: `${projectName ? `${projectName}/` : ""}.cursor/rules/${path.basename(full)}`,
          scope: projectName ? "project" : "global",
          project: projectName,
        });
      }
    }
  }

  return candidates;
}

export async function harvestLocalRules({
  client,
  homeDir,
  workspaceDir,
  dryRun = false,
  maxRules = 64,
} = {}) {
  const sources = discoverRuleFiles({ homeDir, workspaceDir });
  const seenNormalized = new Set();
  const events = [];

  for (const src of sources) {
    let raw = "";
    try {
      raw = fs.readFileSync(src.filePath, "utf8");
    } catch {
      continue;
    }
    const items = extractRulesFromMarkdown(raw, src.label);
    for (const item of items) {
      const normKey = `${src.scope}:${src.project || ""}:${item.text.toLowerCase()}`;
      if (seenNormalized.has(normKey)) continue;
      seenNormalized.add(normKey);

      const digest = crypto.createHash("sha256").update(normKey).digest("hex").slice(0, 28);
      events.push({
        idempotency_key: `harvest/${digest}`,
        agent_id: "canon-harvest",
        scope: src.scope,
        ...(src.project ? { project: src.project } : {}),
        domains: item.domains,
        text: item.text,
        ...(item.condition ? { condition: item.condition } : {}),
        evidence: item.evidence,
      });
      if (events.length >= maxRules) break;
    }
    if (events.length >= maxRules) break;
  }

  const domainCounts = {};
  for (const ev of events) {
    for (const d of ev.domains) {
      domainCounts[d] = (domainCounts[d] || 0) + 1;
    }
  }

  if (dryRun || !client || events.length === 0) {
    return {
      scanned_files: sources.map((s) => s.label),
      discovered: events.length,
      merged: 0,
      duplicates: 0,
      conflicts: 0,
      domains: domainCounts,
      ...(dryRun ? { preview: events } : {}),
    };
  }

  const batchReply = await client.ingestBatch(events);
  const receipts = Array.isArray(batchReply?.receipts) ? batchReply.receipts : [];
  let merged = 0;
  let duplicates = 0;
  let conflicts = 0;
  for (const r of receipts) {
    if (r.status === "already_processed" || r.status === "duplicate") duplicates += 1;
    else if (r.status === "merged_with_conflict") {
      merged += 1;
      conflicts += 1;
    } else if (r.status === "merged") {
      merged += 1;
    }
  }

  return {
    scanned_files: sources.map((s) => s.label),
    discovered: events.length,
    merged,
    duplicates,
    conflicts,
    domains: domainCounts,
    revision: batchReply?.revision,
  };
}
