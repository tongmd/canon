# Canon · 知我 — Open-Source Launch Kit

- **GitHub**: https://github.com/tongmd/canon
- **Live Interactive Demo**: https://canon.stonezhang.com
- **Key Verified Metrics** (`cargo run --release -- bench`, 64 writers + 64 readers, WAL-backed SQLite):
  - **339,617 read ops/s** (p50 **11 µs**, p95 **39 µs**, p99 **52 µs**)
  - **12,711 durable write ops/s** (6,400 writes in 0.504 s across 167 group-commit batches)
  - **0 lost writes · 0 `409` lock storms · exact monotonic revision · 0 data corruption**

---

## 1. Hacker News (`Show HN`)

**Title** (79 chars):
`Show HN: Canon – High-concurrency Rust memory hub for AI agents (339k reads/s)`

**URL**:
`https://github.com/tongmd/canon`

**First Comment**:
```
Hi HN! I built Canon (https://github.com/tongmd/canon) after running into a real bottleneck with multi-agent personal memory.

Earlier I built a Markdown + optimistic-lock memory store (RecallOS). It worked fine for 1–2 CLI agents, but the moment you run dozens of concurrent coding, research, and desktop agents, client-side optimistic locking (`409` retries), local caches, and multi-level merge trees turn into lock storms and split-brain state.

Canon flattens the merge hierarchy to 1:
- Agents only submit idempotent events (`idempotency_key`), never negotiate locks or file diffs.
- A single centralized Rust writer per owner drains bounded queues into SQLite WAL group-commit batches (up to 256 events/tx), deduplicates retries, merges similar preferences, flags contradictions, and atomically publishes a compiled snapshot via `ArcSwap`.
- Reads are completely lock-free against an in-memory inverted index (English tokens + Chinese bigrams).

On Apple Silicon (`cargo run --release -- bench`, 64 concurrent writers + 64 concurrent readers against real WAL-backed SQLite):
- Reads: 339,617 ops/s (p50 11 µs, p99 52 µs)
- Durable writes: 12,711 ops/s (6,400 events in 0.504 s across 167 group-commit batches)
- 0 lost writes, 0 `409` lock storms, 0 integrity errors

Everything ships in a single Rust binary:
- Embedded consumer Personal Dashboard (My Canon, Merge Feed, one-click Revert, Connected Agents, JSON/Markdown export, plus a 32-agent Concurrency Lab)
- Live interactive browser demo (no install needed): https://canon.stonezhang.com
- Dual MCP transports (Stdio + Streamable HTTP `2025-03-26`)
- One-command installer for Antigravity (native plugin), Claude Code, Codex, OpenCode, and Qwen

MIT licensed. Would love feedback on the single-writer group-commit architecture and conflict consolidation heuristics!
```

---

## 2. X / Twitter Thread (EN)

**Tweet 1 (Attach `assets/canon-banner.png`)**:
```
When 20+ AI agents share your personal memory, optimistic locks & local Markdown files collapse into 409 retry storms.

Meet Canon — an open-source, high-concurrency personal memory hub written in Rust, with an embedded consumer dashboard.

⚡ 339k reads/s (52 µs p99)
🔥 12.7k durable WAL writes/s
🚫 Zero 409 lock storms

Live demo: https://canon.stonezhang.com
GitHub: https://github.com/tongmd/canon
```

**Tweet 2**:
```
The core idea: flatten the merge hierarchy to 1.

Agents never fight over locks or diffs. They just fire idempotent events.

One centralized Rust writer per user group-commits up to 256 events per SQLite WAL tx, merges duplicates, flags contradictions, and swaps an immutable `ArcSwap` snapshot for lock-free reads.
```

**Tweet 3**:
```
One binary. Every agent connected in one command:

`canon install --targets all`

✅ Antigravity (native plugin: hooks + MCP + skill + rules)
✅ Claude Code
✅ Codex
✅ OpenCode & Qwen
✅ Streamable HTTP MCP (Cursor / remote agents)

MIT licensed. Try the 32-agent Concurrency Lab right in your browser: https://canon.stonezhang.com
```

---

## 3. Reddit (`r/rust`, `r/LocalLLaMA`, `r/ClaudeAI`)

**Title (`r/rust`)**:
`Canon: Single-writer group-commit personal memory engine for AI agents in Rust (339k lock-free reads/s, 12.7k WAL writes/s)`

**Title (`r/LocalLLaMA` / `r/ClaudeAI`)**:
`I open-sourced Canon: a blazing-fast Rust personal memory hub + dashboard that syncs across Claude Code, Codex, Antigravity, OpenCode, and Cursor`

**Body**:
```
I got tired of re-explaining my preferences across Claude Code, Codex, Antigravity, OpenCode, and desktop agents — and when I tried syncing Markdown files across many concurrent agents, optimistic locks caused constant 409 retry storms.

So I built **Canon** in Rust (MIT licensed):
- **Architecture**: Per-owner bounded MPSC queue → single writer doing group-commit SQLite WAL batches (up to 256 events/tx) → deterministic merge & contradiction detection → atomic `ArcSwap` snapshot publication for lock-free reads.
- **Verified Benchmarks** (`cargo run --release -- bench`, 64 writers + 64 readers):
  - **339,617 reads/s** (11 µs p50, 52 µs p99)
  - **12,711 durable writes/s** (0 lost writes, 0 `409` lock storms)
- **Consumer Personal Dashboard** embedded directly into the binary: browse/edit your rules, audit the Merge Feed, one-click Revert, export Markdown/JSON, and stress-test 32 concurrent agents in the Concurrency Lab.
- **One-command setup**: `canon install --targets all` installs the native Antigravity plugin, Claude Code, Codex, OpenCode, and Qwen integrations, plus Streamable HTTP MCP (`/mcp`) for Cursor and remote agents.

- GitHub: https://github.com/tongmd/canon
- Interactive browser demo (no install): https://canon.stonezhang.com
```

---

## 4. V2EX / Linux.do（中文社区发帖）

**标题**:
`开源了 Canon · 知我：用 Rust 写的高并发跨端 AI Agent 个人记忆中心（33.9 万次/秒无锁读，内置个人面板）`

**正文**:
```
最近同时跑 Antigravity、Claude Code、Codex、OpenCode 和桌面 Agent 时，发现以前基于本地 Markdown + 乐观锁的记忆方案一到高并发就炸：各种 409 冲突重试、多层 merge 漂移、不同端记忆割裂。

所以用 Rust 从零重写并开源了 **Canon · 知我**：一个把合并层级压平为 1 的集中式个人记忆中心，单二进制文件同时包含高并发引擎、消费级个人面板、HTTP API 和双模 MCP。

核心设计：
1. **单写入者 + 组提交（Group Commit）**：Agent 只发幂等事件，不碰锁和版本号。服务端单写入者每批最多合并 256 条并发事件进一次 SQLite WAL 事务，自动幂等去重、归并同类规则、标出冲突。
2. **ArcSwap 无锁快照读**：写完原子切换内存只读快照，内置中英文双语倒排索引（支持中文 bigram）。
3. **实测性能**（Apple Silicon，64 并发写 + 64 并发读，真实 WAL 落盘 `cargo run --release -- bench`）：
   - 读吞吐：**339,617 ops/s**（p50 **11 µs**，p99 **52 µs**）
   - 写吞吐：**12,711 ops/s**（6,400 条事件 0.504 秒落盘，0 丢写，0 次 409 锁风暴）
4. **一条命令接入全平台**：`canon install --targets all` 自动安装 Antigravity 原生插件、Claude Code、Codex、OpenCode、Qwen，同时支持 Streamable HTTP MCP（Cursor / 远程 Agent）。
5. **开箱即用的个人面板**：随时查看「我的 Canon」、审计「合并动态」、一键「撤销」、导出 Markdown/JSON，还带了一个 **32 并发 Agent 压测实验室**。

- 在线交互演示（免安装，可直接跑 32 并发实验室）：https://canon.stonezhang.com
- GitHub 开源地址（MIT 协议）：https://github.com/tongmd/canon

欢迎大家试用、提 Issue 或 Star！
```

---

## 5. 知乎 / 小红书（中文图文长评/卡片）

**标题**:
`我用 Rust 开源了一个跨端 AI 个人记忆中心 Canon：让 Antigravity、Claude Code、Codex 共享同一个“大脑”`

**配图**:
1. `assets/canon-banner.png`（封面图）
2. `https://canon.stonezhang.com` 个人面板截图（中文模式 + 32 并发实验室）

**正文要点**:
- **痛点**：现在每个人手里都有好几个 AI（Antigravity、Claude Code、Codex、Cursor、OpenCode），每次换一个工具都要重新告诉它“回答简洁点”“用中文”“改完跑测试”。以前存本地文件，Agent 一多就会撞锁丢数据。
- **解法**：**Canon · 知我** 用 Rust 单文件引擎把所有 Agent 的记忆统一集中归并——写端用单写入者组提交（零 409 冲突），读端用 ArcSwap 内存快照做到 **33.9 万次/秒、52 微秒 p99** 的无锁召回。
- **消费级面板**：告别翻散落的配置文件！打开网页就能像管理歌单一样管理自己的 AI 记忆，看到每个 Agent 改了什么，不满意一键撤销，随时导出完整 Markdown/JSON。
- **体验地址**：https://canon.stonezhang.com ｜ GitHub 搜 `tongmd/canon`（MIT 开源免费）
