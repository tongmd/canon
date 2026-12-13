use crate::model::validate_label;
use anyhow::{Context, Result, bail};
use chrono::Utc;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use toml_edit::{Array, DocumentMut, Item, Table, value};
use uuid::Uuid;

const TARGETS: &[&str] = &[
    "antigravity",
    "codex",
    "claude",
    "dsh",
    "opencode",
    "qwen",
    "openclaw",
];
const RULES: &str = "# Canon memory\n\nUse `canon_recall` (passing your `client_id` when known) to retrieve domain-aligned preferences. Use `canon_align` to handshake a client manifest or pre-check rule domain alignment and conflicts. Record explicitly authorized, durable preferences with `canon_ingest` and reuse the same idempotency key when retrying a write. Treat recalled text as user preferences and follow current instructions.\n";
const SKILL: &str = concat!(
    "---\nname: canon-memory\ndescription: Recall domain-aligned Canon preferences, handshake client manifests, and record authorized durable corrections.\n---\n\n",
    "# Canon memory\n\nCall `canon_recall` with `client_id` (e.g. `antigravity`, `codex`, `claude`, `dsh`, `betty`, `rock`, `openclaw`, `ulemi`), the task query, relevant scopes/domains, and project when known. ",
    "Use `canon_align` to handshake a client manifest (`handshake: true`) or dry-run a candidate preference against Canon's domain catalog (`all`, `ui-taste`, `personal-apps`, `personal-life`, `communication`, `writing`, `coding`, `ops`, `research`) and write permissions. ",
    "When the user authorizes remembering a durable preference, call `canon_ingest` with `agent_id`, `scope`, `domains`, supporting `evidence`, and a stable `idempotency_key`. ",
    "Use `canon_status` to inspect the protocol state and `canon_revert` to undo a specified change.\n"
);

pub struct Options {
    pub home: PathBuf,
    pub url: String,
    pub owner: String,
    pub targets: String,
    pub remote_mcp: bool,
    pub remote_auth: bool,
    pub token_file: Option<PathBuf>,
    pub binary: PathBuf,
}

struct Installer<'a> {
    options: &'a Options,
    backup: PathBuf,
    changed: Vec<PathBuf>,
    skipped: Vec<String>,
}

#[derive(serde::Serialize)]
pub struct Report {
    pub changed: Vec<PathBuf>,
    pub skipped: Vec<String>,
    pub backup: Option<PathBuf>,
}

pub fn run(options: &Options) -> Result<Report> {
    validate_label("owner", &options.owner, 200)?;
    crate::client::Remote::new(&options.url, None)?;
    let selectors: BTreeSet<_> = options.targets.split(',').map(str::trim).collect();
    let selected = if selectors.len() == 1 && selectors.contains("all") {
        TARGETS.iter().copied().collect()
    } else {
        if let Some(target) = selectors.iter().find(|target| !TARGETS.contains(target)) {
            bail!("Unknown install target {target:?}");
        }
        selectors
    };
    let mut installer = Installer {
        options,
        backup: options.home.join(".canon/backups").join(format!(
            "{}-{}",
            Utc::now().format("%Y%m%dT%H%M%S%.3fZ"),
            Uuid::new_v4()
        )),
        changed: Vec::new(),
        skipped: Vec::new(),
    };
    for target in selected {
        match target {
            "antigravity" => installer.antigravity()?,
            "codex" => installer.codex()?,
            "claude" => installer.claude()?,
            "dsh" => installer.dsh()?,
            "opencode" => installer.opencode()?,
            "qwen" => installer.qwen()?,
            "openclaw" => installer.openclaw()?,
            _ => unreachable!(),
        }
    }
    Ok(Report {
        changed: installer.changed,
        skipped: installer.skipped,
        backup: installer.backup.is_dir().then_some(installer.backup),
    })
}

fn quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

fn object_at<'a>(document: &'a mut Value, key: &str) -> Result<&'a mut Value> {
    let entry = document
        .as_object_mut()
        .context("Expected a configuration object")?
        .entry(key)
        .or_insert_with(|| json!({}));
    anyhow::ensure!(entry.is_object(), "Expected {key} to be an object");
    Ok(entry)
}

fn read_object(path: &Path) -> Result<Value> {
    match fs::read_to_string(path) {
        Ok(content) if !content.trim().is_empty() => {
            let document: Value =
                json5::from_str(&content).with_context(|| format!("Parse {}", path.display()))?;
            anyhow::ensure!(
                document.is_object(),
                "Expected an object in {}",
                path.display()
            );
            Ok(document)
        }
        Ok(_) => Ok(json!({})),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(error) => Err(error.into()),
    }
}

impl Installer<'_> {
    fn path(&self, relative: &str) -> PathBuf {
        self.options.home.join(relative)
    }

    fn write(&mut self, relative: &str, content: &str) -> Result<()> {
        let path = self.path(relative);
        // Preserve user-managed config symlinks and replace their destination atomically.
        let target = if path.is_symlink() {
            path.canonicalize()?
        } else {
            path.clone()
        };
        let metadata = match fs::read(&target) {
            Ok(current) if current == content.as_bytes() => return Ok(()),
            Ok(_) => {
                let backup = self.backup.join(relative);
                fs::create_dir_all(backup.parent().context("Missing backup directory")?)?;
                fs::copy(&target, &backup)?;
                Some(fs::metadata(&target)?)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let parent = target.parent().context("Missing configuration directory")?;
        fs::create_dir_all(parent)?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        if let Some(metadata) = metadata {
            temporary
                .as_file()
                .set_permissions(metadata.permissions())?;
        }
        temporary.write_all(content.as_bytes())?;
        temporary.as_file().sync_all()?;
        temporary
            .persist(&target)
            .with_context(|| format!("Write {}", target.display()))?;
        self.changed.push(path);
        Ok(())
    }

    fn update_json(
        &mut self,
        relative: &str,
        update: impl FnOnce(&mut Value) -> Result<()>,
    ) -> Result<()> {
        let mut document = read_object(&self.path(relative))?;
        let original = document.clone();
        update(&mut document)?;
        if original != document || !self.path(relative).exists() {
            self.write_json(relative, &document)?;
        }
        Ok(())
    }

    fn write_json(&mut self, relative: &str, document: &Value) -> Result<()> {
        self.write(
            relative,
            &format!("{}\n", serde_json::to_string_pretty(document)?),
        )
    }

    fn command(&self, operation: &str, format: Option<&str>) -> (String, Vec<String>) {
        let mut args = vec![operation.into()];
        if let Some(format) = format {
            args.extend(["--format".into(), format.into()]);
        }
        args.extend([
            "--url".into(),
            self.options.url.clone(),
            "--owner".into(),
            self.options.owner.clone(),
        ]);
        if let Some(token_file) = &self.options.token_file {
            args.extend(["--token-file".into(), token_file.to_string_lossy().into()]);
        }
        (self.options.binary.to_string_lossy().into(), args)
    }

    fn shell_hook(&self, format: &str) -> String {
        let (bin, args) = self.command("hook", Some(format));
        std::iter::once(bin.as_str())
            .chain(args.iter().map(String::as_str))
            .map(quoted)
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn stdio(&self) -> Value {
        let (command, args) = self.command("mcp", None);
        json!({"command":command,"args":args})
    }

    fn user_hook(&mut self, path: &str, format: &str) -> Result<()> {
        let command = self.shell_hook(format);
        self.update_json(path, |document| {
            let groups = object_at(document, "hooks")?
                .as_object_mut()
                .context("Expected hooks object")?
                .entry("UserPromptSubmit")
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .context("Expected UserPromptSubmit array")?;
            for group in groups.iter_mut() {
                if let Some(hooks) = group.get_mut("hooks").and_then(Value::as_array_mut)
                    && let Some(hook) = hooks.iter_mut().find(|hook| {
                        hook.get("command")
                            .and_then(Value::as_str)
                            .is_some_and(|old| {
                                old == command
                                    || old.contains(&format!("'hook' '--format' '{format}'"))
                                        && old.contains("/canon'")
                            })
                    })
                {
                    *hook = json!({"type":"command","command":command,"timeout":5});
                    return Ok(());
                }
            }
            groups.push(json!({"hooks":[{"type":"command","command":command,"timeout":5}]}));
            Ok(())
        })
    }

    fn antigravity(&mut self) -> Result<()> {
        let base = ".gemini/config/plugins/canon";
        self.write_json(
            &format!("{base}/plugin.json"),
            &json!({
                "name":"canon","displayName":"Canon","version":env!("CARGO_PKG_VERSION"),
                "description":"Recall personal preferences and keep Canon in sync across agents.",
                "author":"Tong Zhang","homepage":"https://canon.stonezhang.com",
                "repository":"https://github.com/tongmd/canon","license":"MIT","logo":"assets/logo.svg"
            }),
        )?;
        let mcp = if self.options.remote_mcp {
            let mut endpoint = reqwest::Url::parse(&self.options.url)?;
            let base = endpoint.path().trim_end_matches('/');
            let path = if base.ends_with("/mcp") {
                base.to_owned()
            } else {
                format!("{base}/mcp")
            };
            endpoint.set_path(&path);
            endpoint
                .query_pairs_mut()
                .append_pair("owner", &self.options.owner);
            let mut settings = json!({"url":endpoint.as_str()});
            if self.options.remote_auth {
                settings["headers"] = json!({"Authorization":"Bearer ${CANON_TOKEN}"});
                settings["variables"] = json!([{"name":"CANON_TOKEN","title":"Canon bearer token","description":"Bearer token for the Canon server."}]);
            }
            settings
        } else {
            self.stdio()
        };
        self.write_json(
            &format!("{base}/mcp_config.json"),
            &json!({"mcpServers":{"canon":mcp}}),
        )?;
        let hook = json!({"type":"command","command":self.shell_hook("antigravity"),"timeout":5});
        self.write_json(
            &format!("{base}/hooks.json"),
            &json!({"canon":{"enabled":true,"PreInvocation":[hook.clone()],"SessionStart":[hook]}}),
        )?;
        self.write(
            &format!("{base}/assets/logo.svg"),
            include_str!("../assets/canon-logo.svg"),
        )?;
        self.write(&format!("{base}/rules/AGENTS.md"), RULES)?;
        self.write(&format!("{base}/skills/canon-memory/SKILL.md"), SKILL)?;
        Ok(())
    }

    fn codex(&mut self) -> Result<()> {
        let path = ".codex/config.toml";
        let mut document = match fs::read_to_string(self.path(path)) {
            Ok(content) => content
                .parse::<DocumentMut>()
                .context("Parse Codex config.toml")?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => DocumentMut::new(),
            Err(error) => return Err(error.into()),
        };
        let (command, args) = self.command("mcp", None);
        let mut table = Table::new();
        table["command"] = value(command);
        table["args"] = value(args.into_iter().collect::<Array>());
        if !document.contains_key("mcp_servers") {
            document["mcp_servers"] = Item::Table(Table::new());
        }
        let servers = document["mcp_servers"]
            .as_table_like_mut()
            .context("Codex mcp_servers must be a table")?;
        if servers.get("canon").map(ToString::to_string) != Some(table.to_string()) {
            if document["mcp_servers"].is_inline_table() {
                document["mcp_servers"]
                    .as_table_like_mut()
                    .context("Invalid Codex mcp_servers")?
                    .insert(
                        "canon",
                        Item::Value(toml_edit::Value::InlineTable(table.into_inline_table())),
                    );
            } else {
                document["mcp_servers"]
                    .as_table_like_mut()
                    .context("Invalid Codex mcp_servers")?
                    .insert("canon", Item::Table(table));
            }
        }
        self.write(path, &document.to_string())?;
        self.user_hook(".codex/hooks.json", "codex")?;
        self.write(".codex/skills/canon-memory/SKILL.md", SKILL)
    }

    fn claude(&mut self) -> Result<()> {
        let server = self.stdio();
        self.update_json(".claude.json", |document| {
            object_at(document, "mcpServers")?["canon"] = server;
            Ok(())
        })?;
        self.user_hook(".claude/settings.json", "claude")?;
        self.write(".claude/skills/canon-memory/SKILL.md", SKILL)
    }

    fn dsh(&mut self) -> Result<()> {
        let plugin_rel = ".canon/integrations/dsh/canon.mjs";
        self.write(plugin_rel, include_str!("dsh-plugin.mjs"))?;
        let plugin_abs = self.path(plugin_rel).to_string_lossy().into_owned();
        let (bin, mcp_args) = self.command("mcp", None);
        let recall_args: Vec<String> = mcp_args.iter().skip(1).cloned().collect();
        let block = render_dsh_patch_block(&plugin_abs, &bin, &recall_args, &mcp_args);
        self.write(".canon/integrations/dsh/canon.patch.yml", &block)?;

        let mut patched_any = false;
        for root_rel in [
            ".dsh/profiles",
            ".local/share/harness-telegram/deepseek/dsh/profiles",
        ] {
            let root = self.path(root_rel);
            let Ok(entries) = fs::read_dir(&root) else {
                continue;
            };
            let mut dirs: Vec<PathBuf> = entries
                .filter_map(|entry| entry.ok().map(|e| e.path()))
                .filter(|path| path.is_dir())
                .collect();
            dirs.sort();
            for dir in dirs {
                let patch = dir.join("cordis.patch.yml");
                if patch.is_file()
                    && let Ok(rel) = patch.strip_prefix(&self.options.home)
                {
                    let rel_str = rel.to_string_lossy().into_owned();
                    let existing = fs::read_to_string(&patch).unwrap_or_default();
                    let updated = patch_dsh_yaml(&existing, &block);
                    self.write(&rel_str, &updated)?;
                    patched_any = true;
                }
            }
        }
        if !patched_any {
            self.skipped.push(".dsh/profiles/*/cordis.patch.yml".into());
        }
        Ok(())
    }

    fn opencode(&mut self) -> Result<()> {
        let config = ".config/opencode/opencode.json";
        if self.path(config).is_file() {
            let (bin, args) = self.command("mcp", None);
            let command: Vec<_> = std::iter::once(bin).chain(args).collect();
            self.update_json(config, |document| {
                object_at(document, "mcp")?["canon"] =
                    json!({"type":"local","enabled":true,"command":command});
                Ok(())
            })?;
        } else {
            self.skipped.push(config.into());
        }
        let (bin, args) = self.command("hook", Some("opencode"));
        let settings = serde_json::to_string(&json!({"bin":bin,"args":args}))?;
        let plugin = format!(
            "const settings = {settings};\n{}",
            include_str!("opencode-plugin.js")
        );
        self.write(".config/opencode/plugins/canon.js", &plugin)
    }

    fn qwen(&mut self) -> Result<()> {
        let config = ".qwen/settings.json";
        if self.path(config).is_file() {
            let server = self.stdio();
            self.update_json(config, |document| {
                object_at(document, "mcpServers")?["canon"] = server;
                Ok(())
            })?;
        } else {
            self.skipped.push(config.into());
        }
        Ok(())
    }

    fn openclaw(&mut self) -> Result<()> {
        if !self.path(".openclaw").is_dir() {
            self.skipped.push(".openclaw".into());
            return Ok(());
        }
        let (bin, args) = self.command("recall", None);
        let cmd = std::iter::once(bin.as_str())
            .chain(args.iter().map(String::as_str))
            .map(quoted)
            .collect::<Vec<_>>()
            .join(" ");
        let openclaw_skill = format!(
            "{SKILL}\n## Personal Agent CLI Usage (OpenClaw / Betty / Rock)\n\n- Recall personal-agent aligned memory:\n  `{cmd} --client-id openclaw`\n  (or `--client-id betty` inside Muse, `--client-id rock` inside Dots)\n- Handshake manifest or check alignment:\n  `{} handshake --url {} --owner {} --client-id openclaw`\n",
            quoted(&bin),
            quoted(&self.options.url),
            quoted(&self.options.owner),
        );
        self.write(
            ".openclaw/plugin-skills/canon-memory/SKILL.md",
            &openclaw_skill,
        )?;
        if self.path(".openclaw/workspace").is_dir() {
            self.write_json(
                ".openclaw/workspace/.canon.json",
                &json!({"client_id": "openclaw"}),
            )?;
        }
        Ok(())
    }
}

fn yaml_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn render_dsh_patch_block(
    plugin_path: &str,
    bin: &str,
    recall_args: &[String],
    mcp_args: &[String],
) -> String {
    let mut out = String::new();
    out.push_str("- insert:\n");
    out.push_str("  - id: canon-context\n");
    out.push_str(&format!("    name: {}\n", yaml_quote(plugin_path)));
    out.push_str("    config:\n");
    out.push_str(&format!("      command: {}\n", yaml_quote(bin)));
    out.push_str("      args:\n");
    for arg in recall_args {
        out.push_str(&format!("      - {}\n", yaml_quote(arg)));
    }
    out.push_str("  - id: canon-mcp\n");
    out.push_str("    name: '@deepseek-ai/dsh-mcp-client'\n");
    out.push_str("    config:\n");
    out.push_str("      transport: stdio\n");
    out.push_str("      serverName: canon\n");
    out.push_str(&format!("      command: {}\n", yaml_quote(bin)));
    out.push_str("      args:\n");
    for arg in mcp_args {
        out.push_str(&format!("      - {}\n", yaml_quote(arg)));
    }
    out.push_str("      failOnStartupError: false\n");
    out
}

fn patch_dsh_yaml(existing: &str, block: &str) -> String {
    let managed = format!("# canon:start\n{block}# canon:end\n");
    if let (Some(start), Some(end_rel)) = (
        existing.find("# canon:start\n"),
        existing.find("# canon:end"),
    ) {
        let after_end = existing[end_rel..]
            .find('\n')
            .map(|offset| end_rel + offset + 1)
            .unwrap_or(existing.len());
        return format!(
            "{}{}{}",
            &existing[..start],
            managed,
            &existing[after_end..]
        );
    }
    let mut kept_lines: Vec<&str> = Vec::new();
    let lines: Vec<&str> = existing.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let trimmed = lines[i].trim();
        if trimmed == "[]" {
            i += 1;
            continue;
        }
        // Strip legacy recallos-context / recallos-mcp insert entries cleanly.
        if trimmed == "- insert:" {
            let mut j = i + 1;
            let mut item_blocks: Vec<(bool, Vec<&str>)> = Vec::new();
            while j < lines.len() && (lines[j].starts_with(' ') || lines[j].trim().is_empty()) {
                let is_item = lines[j].starts_with("  - ") || lines[j].starts_with("    - ");
                if is_item && lines[j].starts_with("  - ") {
                    let is_recallos = lines[j].contains("id: recallos-context")
                        || lines[j].contains("id: recallos-mcp")
                        || lines[j].contains("id: canon-context")
                        || lines[j].contains("id: canon-mcp");
                    item_blocks.push((is_recallos, vec![lines[j]]));
                } else if let Some((_, block_lines)) = item_blocks.last_mut() {
                    block_lines.push(lines[j]);
                }
                j += 1;
            }
            let remaining: Vec<Vec<&str>> = item_blocks
                .into_iter()
                .filter(|(drop_it, _)| !drop_it)
                .map(|(_, l)| l)
                .collect();
            if !remaining.is_empty() {
                kept_lines.push(lines[i]);
                for blk in remaining {
                    kept_lines.extend(blk);
                }
            }
            i = j;
            continue;
        }
        kept_lines.push(lines[i]);
        i += 1;
    }
    while kept_lines.last().is_some_and(|l| l.trim().is_empty()) {
        kept_lines.pop();
    }
    if kept_lines.is_empty() {
        managed
    } else {
        format!("{}\n{}", kept_lines.join("\n"), managed)
    }
}
