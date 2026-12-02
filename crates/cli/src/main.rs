mod sync;
mod watch;
use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use graph_domain::{Event, Graph};
use graph_pipeline::{Publisher, Store};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    version,
    about = "Index and query a distributed software knowledge graph"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Initialize storage using operator credentials.
    Init,
    /// Consume normalized events and publish graph observations.
    Worker,
    /// Poll Git references, publish changed revisions and periodically reconcile.
    Watch {
        config: PathBuf,
        #[arg(long, default_value_t = 30)]
        interval_seconds: u64,
    },
    /// Serve REST, MCP and the graph explorer.
    Serve,
    /// Publish one normalized event (or an array) from a trusted connector.
    Publish {
        file: PathBuf,
        #[arg(long)]
        wait: bool,
    },
    /// Read a Git commit and publish a checkpoint after its graph is visible.
    SyncGit {
        #[arg(long)]
        repo: PathBuf,
        #[arg(long)]
        tenant: String,
        #[arg(long)]
        scope: String,
        #[arg(long, default_value = "HEAD")]
        revision: String,
        #[arg(long)]
        version: u64,
        #[arg(long)]
        reconcile: bool,
    },
    /// Synchronize GitLab merge requests and pipeline metadata.
    SyncGitlab {
        #[arg(long, default_value = "https://gitlab.com")]
        base_url: String,
        #[arg(long)]
        project_id: u64,
        #[arg(long)]
        tenant: String,
        #[arg(long)]
        scope: String,
        #[arg(long)]
        version: u64,
    },
    /// Issue an authenticated graph query. Set GRAPH_TOKEN in the client environment.
    Query {
        json: String,
        #[arg(long, default_value = "http://127.0.0.1:8080")]
        url: String,
    },
    /// Inspect consumer lag, redelivery and quarantine counts (operator only).
    Status,
    /// Republish a retained stream or quarantine entry by its absolute sequence.
    Replay {
        sequence: u64,
        #[arg(long)]
        quarantined: bool,
    },
    /// Export logical contents for operator reconciliation and rebuild comparison.
    Export {
        #[arg(long)]
        tenant: String,
        #[arg(long, value_delimiter = ',', required = true)]
        scopes: Vec<String>,
    },
}
#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let service = match cli.command {
        Command::Worker => "skg-worker",
        Command::Serve => "skg-query",
        _ => "skg-cli",
    };
    let provider = graph_telemetry::init(service)?;
    let result = run(cli.command).await;
    if let Some(p) = provider {
        let _ = p.shutdown();
    }
    result
}
#[tracing::instrument(name = "skg.command", skip_all)]
async fn run(command: Command) -> Result<()> {
    let out = match command {
        Command::Init => {
            Store::from_env()?.init().await?;
            return Ok(());
        }
        Command::Serve => return graph_http::serve().await,
        Command::Worker => return graph_pipeline::worker().await,
        Command::Status => serde_json::to_value(graph_pipeline::operator_status().await?)?,
        Command::Replay {
            sequence,
            quarantined,
        } => {
            serde_json::json!({"stream_sequence":graph_pipeline::replay(sequence,quarantined).await?})
        }
        Command::Export { tenant, scopes } => serde_json::to_value(Graph::from_events(
            Store::from_env()?.current(&tenant, &scopes).await?,
        )?)?,
        Command::Publish { file, wait } => {
            let input: serde_json::Value = serde_json::from_slice(&sync::read_json(&file)?)?;
            let events: Vec<Event> = if input.is_array() {
                serde_json::from_value(input)?
            } else {
                vec![serde_json::from_value(input)?]
            };
            for e in &events {
                graph_pipeline::validate_for_publish(e)?;
            }
            let publisher = Publisher::connect().await?;
            let store = wait.then(Store::from_env).transpose()?;
            let mut seq = vec![];
            for e in &events {
                seq.push(publisher.publish(e).await?);
                if let Some(store) = &store {
                    sync::wait_visible(store, std::slice::from_ref(e)).await?;
                }
            }
            serde_json::json!({"stream_sequences":seq})
        }
        Command::Watch {
            config,
            interval_seconds,
        } => return watch::watch(config, interval_seconds).await,
        Command::SyncGit {
            repo,
            tenant,
            scope,
            revision,
            version,
            reconcile,
        } => sync::git(repo, tenant, scope, revision, version, reconcile).await?,
        Command::SyncGitlab {
            base_url,
            project_id,
            tenant,
            scope,
            version,
        } => {
            let token = std::env::var("GITLAB_TOKEN").ok().filter(|t| !t.is_empty());
            let events = graph_connectors::gitlab_events(
                &base_url,
                project_id,
                &tenant,
                &scope,
                token.as_deref(),
                version,
            )
            .await?;
            for event in &events {
                graph_pipeline::validate_for_publish(event)?;
            }
            let publisher = Publisher::connect().await?;
            for e in &events {
                publisher.publish(e).await?;
            }
            sync::wait_visible(&Store::from_env()?, &events).await?;
            serde_json::json!({"published":events.len(),"generation":version})
        }
        Command::Query { json, url } => {
            let body: graph_query::Query = serde_json::from_str(&json)?;
            body.validate()?;
            let token = std::env::var("GRAPH_TOKEN").context("set GRAPH_TOKEN")?;
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(20))
                .redirect(reqwest::redirect::Policy::none())
                .build()?;
            let res = client
                .post(format!("{}/v1/graph/query", url.trim_end_matches('/')))
                .bearer_auth(token)
                .json(&body)
                .send()
                .await?;
            ensure!(
                res.status().is_success(),
                "query returned HTTP {}",
                res.status()
            );
            res.json().await?
        }
    };
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}
