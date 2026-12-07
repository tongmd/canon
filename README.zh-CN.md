<p align="center">
  <img src="assets/canon-banner.png" alt="Canon · 知我 — 为所有 AI 智能体打造的统一高并发个人记忆中心" width="100%" />
</p>

<h1 align="center">Canon · 知我</h1>

<p align="center">
  <strong>给所有 AI 智能体准备的统一、权威、极速个人记忆中心。</strong><br/>
  Rust 单写入者批量提交引擎 · 微秒级无锁召回 · 内置消费级个人面板 · Antigravity 原生插件 &amp; 双模 MCP
</p>

<p align="center">
  <a href="https://canon.stonezhang.com"><img src="https://img.shields.io/badge/在线体验-canon.stonezhang.com-F59E0B?style=flat-square" alt="在线体验" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/协议-MIT-6366F1?style=flat-square" alt="MIT License" /></a>
  <img src="https://img.shields.io/badge/Rust-单二进制文件-131926?style=flat-square&logo=rust" alt="Rust" />
  <img src="https://img.shields.io/badge/MCP-Stdio_%2B_Streamable_HTTP-10B981?style=flat-square" alt="MCP" />
  <a href="README.md"><img src="https://img.shields.io/badge/Docs-English-0B0F17?style=flat-square" alt="English" /></a>
</p>

---

## 为什么做 Canon？

当你的电脑和云端同时运行几十个编程、研究与桌面 Agent 时，传统的本地文件锁、乐观锁（`409` 冲突重试风暴）和多层合并树会在高并发下迅速崩溃。

**Canon 把记忆合并层级压平为 1：**

- **Agent 只提交幂等事件，不碰锁与版本号** —— 客户端无需协商文件 diff 或重试乐观锁。
- **按用户隔离的 Rust 单写入者 + 组提交（Group Commit）** —— 每批最多将 256 条并发事件合并进一次 SQLite WAL 事务，自动完成 `idempotency_key` 幂等去重、语义规则归并、冲突标红，再通过 **`ArcSwap`** 原子发布最新只读快照。
- **读写完全无锁隔离** —— 读请求直接命中内存倒排索引（同时支持英文分词与中文双字切词），写入高峰期依然保持微秒级响应。
- **单文件内置消费级个人面板** —— 随时查看 **我的 Canon**、审计 **合并动态**、一键 **撤销**、管理 **已连接 Agent**、导出 JSON / Markdown，并内置 **32 并发 Agent 压测实验室**。

立即在线体验交互式个人面板（含 32 并发实验室）：**[canon.stonezhang.com](https://canon.stonezhang.com)**

## 实测性能（`canon bench`）

在 Apple Silicon 上运行 `cargo run --release -- bench`（64 并发写协程 × 100 事件 + 64 并发读协程 × 500 召回，真实持久化 SQLite WAL 落盘）：

| 指标 | 实测结果 |
| --- | --- |
| **并发读吞吐** | **339,617 ops/s** |
| **读延迟（p50 / p95 / p99）** | **11 µs / 39 µs / 52 µs** |
| **持久化写吞吐（SQLite WAL）** | **12,711 ops/s**（6,400 事件仅耗时 0.504 秒） |
| **写延迟（p50 / p95 / p99）** | **4.59 ms / 9.42 ms / 13.28 ms** |
| **组提交批次数** | **167 批**（最大单批 64 / 256） |
| **丢写 / 409 锁风暴 / 数据损坏** | **0 / 0 / 0**（单调递增版本与 SQLite 完整性校验全部通过） |

在本地一键复现：

```sh
cargo run --release -- bench
```

## 快速启动

```sh
cargo install --locked --path .
canon serve
```

浏览器打开 **<http://127.0.0.1:19510>** 即可进入个人面板。

- 首次启动会自动在 `~/.canon/token` 生成安全令牌，在面板左下角「连接」中粘贴即可。
- 可通过 `--token-file PATH` 或 `CANON_TOKEN` 复用已有令牌，临时本地体验可用 `canon serve --no-auth`。

### 命令行示例

```sh
canon ingest --url http://127.0.0.1:19510 --scope coding \
  --idempotency-key example/coding/tests \
  --text "完成修改前先运行受影响的测试。"

canon recall --url http://127.0.0.1:19510 --scopes coding --query "测试"
canon history --url http://127.0.0.1:19510
canon revert --url http://127.0.0.1:19510 --commit-id COMMIT_ID
canon export --url http://127.0.0.1:19510 --format markdown --output canon-export.md
```

## 一键接入全平台智能体

```sh
# 一键安装 Antigravity 原生插件 + Claude Code + Codex + OpenCode + Qwen
canon install --targets all

# 可选：为 Antigravity 启用原生 Streamable HTTP MCP 与鉴权变量
canon install --targets antigravity --remote-mcp --remote-auth

# 指定自定义端口和令牌文件（如无缝替换旧版 RecallOS）
canon install --url http://127.0.0.1:19504 --owner default --token-file ~/.canon/token --targets all
```

安装器修改前会自动备份原文件至 `~/.canon/backups/`，保留其他无关配置，且完全幂等。

| 智能体 / 客户端 | 接入方式 |
| --- | --- |
| **Antigravity** | `~/.gemini/config/plugins/canon/` 完整原生插件（`plugin.json`、`mcp_config.json`、`PreInvocation` + `SessionStart` 钩子、规则、技能与 SVG 图标） |
| **Claude Code** | `~/.claude.json` Stdio MCP、`~/.claude/settings.json` `UserPromptSubmit` 钩子与技能 |
| **Codex** | `~/.codex/config.toml` MCP、`~/.codex/hooks.json` 提示词钩子与技能 |
| **DeepSeek Harness (`dsh`)** | 原生 Cordis `canon-context` 系统提示词上下文插件 + `@deepseek-ai/dsh-mcp-client` Stdio MCP，自动写入各 profile 的 `cordis.patch.yml`（同时生成独立 `--patch` 覆层文件） |
| **OpenCode** | 本地 MCP 与 `~/.config/opencode/plugins/canon.js` 提示词插件 |
| **Qwen** | 自动注入已有 `~/.qwen/settings.json` |
| **Cursor** | 面板内一键复制 Streamable HTTP MCP 配置 |
| **LiveUI / RecallOS 客户端** | 原生兼容 `POST /v1/memory` 五种 RPC 操作，零代码改动无缝切换 |

钩子可根据中英文提示词自动推断作用域，向上查找 `.canon.json` / `.recallos.json` 识别项目，服务未启动时静默降级不阻塞对话。

## API 与双模 MCP

| 路由 | 用途 |
| --- | --- |
| `GET /`、`GET /health` | 内置个人面板与健康状态 |
| `POST /v1/events`、`POST /v1/events/batch` | 单条与批量幂等事件写入 |
| `GET /v1/memory` | 无锁作用域检索（`owner`、`scopes`、`project`、`query`、`max_chars`） |
| `GET /v1/rules`、`DELETE /v1/rules/{rule_id}` | 规则列表与软删除 |
| `GET /v1/merges`、`POST /v1/revert` | 合并历史审计与补偿撤销提交 |
| `GET /v1/agents`、`GET /v1/export` | 智能体活跃度与 Markdown / JSON 导出 |
| `POST /v1/memory` | 兼容 RecallOS 网关 RPC（`snapshot`/`recall`/`apply`/`revert`/`history`） |
| `POST /mcp` | 无状态 Streamable HTTP MCP（协议 `2025-03-26`，支持 `?owner=...`） |

Stdio MCP 可通过 `canon mcp --url http://127.0.0.1:19510` 或 `canon mcp --db ~/.canon/canon.db` 运行，均提供 `canon_recall`、`canon_ingest`、`canon_revert`、`canon_status` 四个工具。

## 从 RecallOS 无损迁移

```sh
canon migrate-recallos --from ~/.personalmemoryos --db ~/.canon/canon.db --owner default
```

- 无损导入所有生效规则，并将历史事件完整归档为观察记录。
- 绝不修改 `~/.personalmemoryos` 原目录，保留只读归档备份。
- 支持幂等重跑，已导入记录自动跳过。

## 开发与校验

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo run --release -- bench
```

## 开源协议

[MIT](LICENSE)
