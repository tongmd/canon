use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use clap::{Parser, Subcommand, ValueEnum};
use seedmem::{
    bench,
    client::{self, Access},
    engine::{Durability, Engine},
    hook, install, mcp,
    model::{IngestEvent, Kind, Revert, validate_label},
    protocol::{AlignRequest, ClientKind, HandshakeRequest},
    search::{DEFAULT_MAX_CHARS, Recall},
    server,
};
use std::{
    io::{self, Write},
    net::IpAddr,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Parser)]
#[command(version, about = "Seedmem — Personal memory for your agents")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Manage canonical entities and pointer triggers.
    Ontology {
        #[command(flatten)]
        access: Access,
        #[command(subcommand)]
        command: Ontology,
    },
    /// Run the dashboard, HTTP API, and Streamable HTTP MCP.
    Serve(Serve),
    /// Run newline-delimited Stdio MCP.
    Mcp(Access),
    /// Recall relevant memory for an agent lifecycle hook.
    Hook {
        #[command(flatten)]
        access: Access,
        #[arg(long, value_enum)]
        format: hook::Format,
    },
    /// Store a password in the local macOS Keychain, separate from memory.
    #[command(subcommand)]
    Password(seedmem::password::Command),
    /// Install Seedmem integration files into agent configuration directories.
    Install {
        #[arg(long,default_value_os_t = client::home())]
        home: PathBuf,
        #[arg(long, default_value = "http://127.0.0.1:19510")]
        url: String,
        #[arg(long, default_value = "default")]
        owner: String,
        #[arg(long, default_value = "all")]
        targets: String,
        #[arg(long)]
        remote_mcp: bool,
        #[arg(long, requires = "remote_mcp")]
        remote_auth: bool,
        #[arg(long)]
        token_file: Option<PathBuf>,
    },
    /// Exercise concurrent reads and group commits against a temporary WAL database.
    Bench(bench::Options),
    /// Retrieve scoped and domain-aligned standard memories.
    Recall {
        #[command(flatten)]
        access: Access,
        #[arg(long)]
        client_id: Option<String>,
        #[arg(long, value_delimiter = ',')]
        domains: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        scopes: Vec<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        since_rev: Option<u64>,
        #[arg(long)]
        query: Option<String>,
        #[arg(value_name = "QUERY", conflicts_with = "query")]
        positional_query: Option<String>,
        #[arg(long,default_value_t = DEFAULT_MAX_CHARS)]
        max_chars: usize,
        #[arg(long)]
        json: bool,
    },
    /// Inspect Seedmem protocol version, standard domain catalog, and registered client manifests.
    Protocol {
        #[command(flatten)]
        access: Access,
    },
    /// Register or update a client's alignment manifest and return negotiated contract + delta.
    Handshake {
        #[command(flatten)]
        access: Access,
        #[arg(long)]
        client_id: String,
        #[arg(long)]
        display_name: Option<String>,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        app: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, value_delimiter = ',')]
        domains: Option<Vec<String>>,
        #[arg(long, value_delimiter = ',')]
        scopes: Option<Vec<String>>,
        #[arg(long, value_delimiter = ',')]
        writable_domains: Option<Vec<String>>,
        #[arg(long, value_delimiter = ',')]
        writable_scopes: Option<Vec<String>>,
        #[arg(long)]
        since_rev: Option<u64>,
    },
    /// Dry-run a candidate rule against Seedmem's domain taxonomy and client manifest boundaries.
    Align {
        #[command(flatten)]
        access: Access,
        #[arg(long)]
        client_id: Option<String>,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, value_delimiter = ',')]
        domains: Vec<String>,
        #[arg(long)]
        condition: Option<String>,
        #[arg(long)]
        text: Option<String>,
        #[arg(value_name = "TEXT", conflicts_with = "text")]
        positional_text: Option<String>,
    },
    /// Record a new rule, observation, or soft deletion.
    Ingest {
        #[command(flatten)]
        access: Access,
        #[arg(long)]
        client_id: Option<String>,
        #[arg(long, value_delimiter = ',')]
        domains: Vec<String>,
        #[arg(long, default_value = "global")]
        scope: String,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        rule_id: Option<String>,
        #[arg(long)]
        text: Option<String>,
        #[arg(value_name = "TEXT", conflicts_with = "text")]
        positional_text: Option<String>,
        #[arg(long, default_value = "cli")]
        agent_id: String,
        #[arg(long)]
        idempotency_key: Option<String>,
        #[arg(long, default_value = "")]
        evidence: String,
        #[arg(long)]
        condition: Option<String>,
        #[arg(long, value_parser = parse_time_arg)]
        remind_at: Option<DateTime<Utc>>,
        #[arg(long, value_parser = parse_time_arg)]
        expires_at: Option<DateTime<Utc>>,
        #[arg(long, default_value_t = 0)]
        priority: i32,
        #[arg(long, value_enum, default_value = "upsert")]
        kind: Kind,
        #[arg(long)]
        delete: bool,
    },
    /// Undo a commit or a single event through a compensating commit.
    Revert {
        #[command(flatten)]
        access: Access,
        #[arg(long)]
        commit_id: Option<String>,
        #[arg(value_name = "COMMIT_ID", conflicts_with = "commit_id")]
        positional_commit_id: Option<String>,
        #[arg(long)]
        event_id: Option<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
        #[arg(long)]
        reason: Option<String>,
    },
    /// Show recent merge commits with their events.
    History {
        #[command(flatten)]
        access: Access,
        #[arg(long, default_value_t = 30)]
        limit: usize,
    },
    /// Export standard memory and its complete merge history.
    Export {
        #[command(flatten)]
        access: Access,
        #[arg(long, value_enum, default_value = "markdown")]
        format: ExportFormat,
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
}

#[derive(clap::Args)]
struct Serve {
    #[arg(long, default_value = "127.0.0.1")]
    host: IpAddr,
    #[arg(long, default_value_t = 19510)]
    port: u16,
    #[arg(long,default_value_os_t = client::default_db())]
    db: PathBuf,
    #[arg(long,env = "SEEDMEM_TOKEN",conflicts_with_all = ["token_file","no_auth"],hide_env_values = true)]
    token: Option<String>,
    #[arg(long, env = "SEEDMEM_TOKEN_FILE", conflicts_with = "no_auth")]
    token_file: Option<PathBuf>,
    #[arg(long)]
    no_auth: bool,
    #[arg(long, default_value = "default")]
    default_owner: String,
    #[arg(long, value_enum, default_value = "normal")]
    durability: Durability,
}

#[derive(Clone, Copy, ValueEnum)]
enum ExportFormat {
    #[value(alias = "md")]
    Markdown,
    Json,
}

fn parse_time_arg(raw: &str) -> std::result::Result<DateTime<Utc>, String> {
    let trimmed = raw.trim();
    if let Ok(dt) = trimmed.parse::<DateTime<Utc>>() {
        return Ok(dt);
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
        && let Some(naive) = date.and_hms_opt(9, 0, 0)
    {
        return Ok(naive.and_utc());
    }
    if let Some(rest) = trimmed.strip_prefix('+')
        && rest.len() >= 2
    {
        let (num_str, unit) = rest.split_at(rest.len() - 1);
        if let Ok(amount) = num_str.parse::<i64>()
            && amount > 0
        {
            let delta = match unit {
                "h" | "H" => Some(chrono::Duration::hours(amount)),
                "d" | "D" => Some(chrono::Duration::days(amount)),
                "w" | "W" => Some(chrono::Duration::weeks(amount)),
                "y" | "Y" => Some(chrono::Duration::days(amount * 365)),
                _ => None,
            };
            if let Some(delta) = delta {
                return Ok(Utc::now() + delta);
            }
        }
    }
    Err(format!(
        "Invalid timestamp {trimmed:?}; use RFC3339, YYYY-MM-DD, or +365d / +24h"
    ))
}

fn print_json(data: impl serde::Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(&data)?);
    Ok(())
}

fn token_file(path: &Path) -> Result<String> {
    let mut token = read_token(path);
    if token
        .as_ref()
        .err()
        .and_then(|e| e.downcast_ref::<io::Error>())
        .is_some_and(|error| error.kind() == io::ErrorKind::NotFound)
    {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)?;
        }
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        writeln!(
            file,
            "{}{}",
            Uuid::new_v4().simple(),
            Uuid::new_v4().simple()
        )?;
        file.as_file().sync_all()?;
        match file.persist_noclobber(path) {
            Ok(_) => (),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error.into()),
        }
        token = read_token(path);
    }
    token
}

fn read_token(path: &Path) -> Result<String> {
    Ok(std::fs::read_to_string(path)?.trim().into())
}

async fn serve(options: Serve) -> Result<()> {
    validate_label("default_owner", &options.default_owner, 200)?;
    let token = if options.no_auth {
        None
    } else if let Some(token) = options.token {
        Some(token)
    } else if let Some(path) = options.token_file {
        Some(read_token(&path).with_context(|| format!("Read token file {}", path.display()))?)
    } else {
        let path = if options.db == client::default_db() {
            client::default_token_file()
        } else {
            let mut path = options.db.as_os_str().to_owned();
            path.push(".token");
            PathBuf::from(path)
        };
        let token =
            token_file(&path).with_context(|| format!("Prepare token file {}", path.display()))?;
        eprintln!("Seedmem bearer token file: {}", path.display());
        Some(token)
    };
    if token.as_ref().is_some_and(|value| {
        value.trim().is_empty() || reqwest::header::HeaderValue::from_str(value).is_err()
    }) {
        bail!("Provide a nonempty bearer token without invalid HTTP header characters");
    }
    let engine = Engine::open(&options.db, options.durability)?;
    let listener = tokio::net::TcpListener::bind((options.host, options.port)).await?;
    eprintln!("Seedmem listening at http://{}", listener.local_addr()?);
    axum::serve(
        listener,
        server::router(engine, options.default_owner, token),
    )
    .with_graceful_shutdown(shutdown())
    .await?;
    Ok(())
}

async fn shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = terminate.recv() => {} }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<()> {
    let cli = Cli::try_parse().unwrap_or_else(|error| {
        // Clap normally quotes unexpected arguments. Never echo a misplaced value.
        if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("password"))
            && error.use_stderr()
        {
            eprintln!("Use seedmem password <save|status> <service> <account>. Never pass the password as an argument.");
            std::process::exit(2);
        }
        error.exit()
    });
    match cli.command {
        Command::Ontology { access, command } => command.run(access).await?,
        Command::Serve(options) => serve(options).await?,
        Command::Mcp(access) => mcp::stdio(access.client()?, access.owner).await?,
        Command::Hook { access, format } => hook::run(format, &access).await,
        Command::Password(command) => command.run()?,
        Command::Install {
            home,
            url,
            owner,
            targets,
            remote_mcp,
            remote_auth,
            token_file,
        } => print_json(install::run(&install::Options {
            home,
            url,
            owner,
            targets,
            remote_mcp,
            remote_auth,
            token_file,
            binary: std::env::current_exe()?,
        })?)?,
        Command::Bench(options) => bench::run(options).await?.print(),
        Command::Recall {
            access,
            client_id,
            domains,
            scopes,
            project,
            since_rev,
            query,
            positional_query,
            max_chars,
            json,
        } => {
            let memory = access
                .recall(&Recall {
                    scopes,
                    project,
                    query: query.or(positional_query).unwrap_or_default(),
                    max_chars,
                    client_id,
                    domains,
                    since_rev,
                })
                .await?;
            if json {
                print_json(memory)?;
            } else {
                print!("{}", memory.context);
            }
        }
        Command::Protocol { access } => {
            print_json(access.client()?.protocol(&access.owner).await?)?;
        }
        Command::Handshake {
            access,
            client_id,
            display_name,
            kind,
            app,
            project,
            domains,
            scopes,
            writable_domains,
            writable_scopes,
            since_rev,
        } => {
            let parsed_kind = match kind.as_deref() {
                None => None,
                Some("app") => Some(ClientKind::App),
                Some("personal-agent") => Some(ClientKind::PersonalAgent),
                Some("coding-agent") => Some(ClientKind::CodingAgent),
                Some(other) => {
                    bail!("Invalid kind {other:?}; use app, personal-agent, or coding-agent")
                }
            };
            print_json(
                access
                    .client()?
                    .handshake(
                        &access.owner,
                        HandshakeRequest {
                            client_id,
                            display_name,
                            kind: parsed_kind,
                            app,
                            project,
                            domains,
                            scopes,
                            writable_domains,
                            writable_scopes,
                            protocol_version: None,
                            since_rev,
                            capabilities: None,
                        },
                    )
                    .await?,
            )?;
        }
        Command::Align {
            access,
            client_id,
            scope,
            project,
            domains,
            condition,
            text,
            positional_text,
        } => {
            print_json(
                access
                    .client()?
                    .align(
                        &access.owner,
                        &AlignRequest {
                            client_id,
                            scope,
                            project,
                            domains,
                            text: text.or(positional_text).unwrap_or_default(),
                            condition,
                        },
                    )
                    .await?,
            )?;
        }
        Command::Ingest {
            access,
            client_id,
            domains,
            scope,
            project,
            rule_id,
            text,
            positional_text,
            agent_id,
            idempotency_key,
            evidence,
            condition,
            remind_at,
            expires_at,
            priority,
            kind,
            delete,
        } => {
            let event = IngestEvent {
                idempotency_key: idempotency_key.unwrap_or_else(|| Uuid::new_v4().to_string()),
                agent_id,
                scope,
                project,
                rule_id,
                kind: if delete { Kind::Delete } else { kind },
                text: text.or(positional_text).unwrap_or_default(),
                evidence,
                condition,
                remind_at,
                expires_at,
                priority,
                client_id,
                domains,
                ..Default::default()
            };
            event.validate()?;
            print_json(access.client()?.ingest(&access.owner, event).await?)?;
        }
        Command::Revert {
            access,
            commit_id,
            positional_commit_id,
            event_id,
            idempotency_key,
            reason,
        } => {
            let request = Revert {
                commit_id: commit_id.or(positional_commit_id),
                event_id,
                idempotency_key,
                reason,
                request_id: None,
            };
            request.validate()?;
            print_json(access.client()?.revert(&access.owner, request).await?)?;
        }
        Command::History { access, limit } => {
            print_json(access.client()?.history(&access.owner, limit).await?)?
        }
        Command::Export {
            access,
            format,
            output,
        } => {
            let document = access
                .client()?
                .export(&access.owner, matches!(format, ExportFormat::Markdown))
                .await?;
            if let Some(path) = output {
                std::fs::write(path, document)?;
            } else {
                println!("{document}");
            }
        }
    }
    Ok(())
}

#[derive(Subcommand)]
enum Ontology {
    #[command(subcommand)]
    Entity(EntityCommand),
    #[command(subcommand)]
    Bind(BindingCommand),
    Runs {
        entity_id: Option<String>,
    },
    Verify {
        entity_id: Option<String>,
    },
    Sync {
        entity_id: Option<String>,
    },
}
#[derive(Subcommand)]
enum EntityCommand {
    /// Replace an entity with a JSON object.
    Upsert {
        json: String,
    },
    /// Merge top-level fields. Values may be JSON or plain text.
    Set {
        id: String,
        #[arg(required = true)]
        assignments: Vec<String>,
    },
    Get {
        id: String,
    },
    List,
    Delete {
        id: String,
    },
}
#[derive(Subcommand)]
enum BindingCommand {
    /// Add or replace a binding with a JSON object.
    Add {
        json: String,
    },
    List {
        entity_id: Option<String>,
    },
    Delete {
        id: String,
    },
}
impl Ontology {
    async fn run(self, access: Access) -> Result<()> {
        let client = access.client()?;
        let owner = &access.owner;
        match self {
            Self::Entity(cmd) => match cmd {
                EntityCommand::Upsert { json } => print_json(
                    client
                        .upsert_entity(owner, serde_json::from_str(&json)?)
                        .await?,
                ),
                EntityCommand::Get { id } => print_json(client.get_entity(owner, &id).await?),
                EntityCommand::List => print_json(client.list_entities(owner).await?),
                EntityCommand::Delete { id } => print_json(client.delete_entity(owner, &id).await?),
                EntityCommand::Set { id, assignments } => {
                    let mut fields = serde_json::Map::new();
                    for pair in assignments {
                        let (key, value) = pair
                            .split_once('=')
                            .filter(|(key, _)| !key.is_empty())
                            .context("Expected key=value")?;
                        fields.insert(
                            key.into(),
                            serde_json::from_str(value).unwrap_or_else(|_| value.into()),
                        );
                    }
                    print_json(client.patch_entity_fields(owner, &id, fields).await?)
                }
            },
            Self::Bind(cmd) => match cmd {
                BindingCommand::Add { json } => print_json(
                    client
                        .upsert_binding(owner, serde_json::from_str(&json)?)
                        .await?,
                ),
                BindingCommand::List { entity_id } => {
                    print_json(client.list_bindings(owner, entity_id.as_deref()).await?)
                }
                BindingCommand::Delete { id } => {
                    print_json(client.delete_binding(owner, &id).await?)
                }
            },
            Self::Runs { entity_id } => print_json(
                client
                    .list_trigger_runs(owner, entity_id.as_deref())
                    .await?,
            ),
            Self::Verify { entity_id } => {
                print_json(client.verify_ontology(owner, entity_id.as_deref()).await?)
            }
            Self::Sync { entity_id } => {
                print_json(client.sync_ontology(owner, entity_id.as_deref()).await?)
            }
        }
    }
}
