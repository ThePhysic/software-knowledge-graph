//! Poll local Git refs. The latest published source checkpoint survives process restarts.
use anyhow::{Context, Result, ensure};
use graph_domain::{Event, valid_scope};
use graph_pipeline::Store;
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{sync::Semaphore, task::JoinSet};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    sources: Vec<Source>,
    #[serde(default = "default_reconciliation_interval")]
    reconcile_every_seconds: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    repo: PathBuf,
    tenant: String,
    scope: String,
    #[serde(default = "default_revision")]
    revision: String,
}

fn default_revision() -> String {
    String::from("HEAD")
}

fn default_reconciliation_interval() -> u64 {
    3600
}

fn read_config(path: &Path) -> Result<Config> {
    let mut data = Vec::new();
    std::fs::File::open(path)?
        .take(65537)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= 65536, "watch configuration exceeds 64 KiB");
    let mut config: Config =
        serde_json::from_slice(&data).context("invalid watch configuration")?;
    ensure!(
        (1..=128).contains(&config.sources.len()),
        "configure 1 to 128 watched sources"
    );
    ensure!(
        (1..=604800).contains(&config.reconcile_every_seconds),
        "reconciliation interval must be 1 second to 7 days"
    );
    let mut assigned = BTreeSet::new();
    for src in &mut config.sources {
        ensure!(
            valid_scope(&src.scope) && valid_scope(&src.tenant),
            "invalid tenant or scope in watch configuration"
        );
        ensure!(
            assigned.insert((src.tenant.clone(), src.scope.clone())),
            "duplicate watched tenant and scope"
        );
        ensure!(
            !src.revision.is_empty()
                && src.revision.len() <= 1024
                && !src.revision.chars().any(char::is_control),
            "invalid watched revision"
        );
        ensure!(!src.repo.as_os_str().is_empty(), "empty repository path");
        if src.repo.is_relative() {
            src.repo = path.parent().unwrap_or(Path::new(".")).join(&src.repo);
        }
    }
    Ok(config)
}

struct Update {
    version: u64,
    rebuild: bool,
}

fn plan(current: &[Event], sha: &str, reconcile_due: bool) -> Result<Option<Update>> {
    let marker = current.iter().find(|e| e.partition == "sync:git");
    let checkpoint = marker.map_or(0, |e| e.version);
    let git_versions = current.iter().filter(|e| e.partition.starts_with("git:"));
    let highest = git_versions
        .map(|e| e.version)
        .max()
        .unwrap_or(0)
        .max(checkpoint);
    let incomplete = ["git:history", "git:cargo"].iter().any(|part| {
        !current
            .iter()
            .any(|e| e.partition == *part && e.version == checkpoint)
    });
    let partial = highest > checkpoint || incomplete;
    let known = marker
        .and_then(|e| e.nodes.first())
        .and_then(|n| n.properties.get("commit"));
    if !partial && !reconcile_due && known.is_some_and(|s| s == sha) {
        return Ok(None);
    }
    Ok(Some(Update {
        version: highest
            .checked_add(1)
            .context("source generation exhausted")?,
        rebuild: reconcile_due || partial || known.is_none(),
    }))
}

async fn poll(store: &Store, source: &Source, reconcile_due: bool) -> Result<bool> {
    let repo = source.repo.clone();
    let revision = source.revision.clone();
    let sha =
        tokio::task::spawn_blocking(move || graph_connectors::resolve_commit(&repo, &revision))
            .await
            .context("source reader interrupted")?
            .context("source ref unavailable")?;
    let current = store
        .current(&source.tenant, std::slice::from_ref(&source.scope))
        .await
        .context("cannot read published source checkpoint")?;
    let Some(update) = plan(&current, &sha, reconcile_due)? else {
        return Ok(false);
    };
    let result = super::sync::git(
        source.repo.clone(),
        source.tenant.clone(),
        source.scope.clone(),
        sha,
        update.version,
        update.rebuild,
    )
    .await;
    result.context("source synchronization failed")?;
    tracing::info!(tenant=%source.tenant,scope=%source.scope,version=update.version,reconciled=update.rebuild,"source synchronized");
    Ok(update.rebuild)
}

async fn run_source(
    source: Source,
    store: Store,
    concurrency: Arc<Semaphore>,
    interval: Duration,
    reconcile: Duration,
) -> Result<()> {
    let mut last_rebuild: Option<Instant> = None;
    loop {
        let permit = concurrency.acquire().await?;
        let due = last_rebuild.is_none_or(|time| time.elapsed() >= reconcile);
        match poll(&store, &source, due).await {
            Ok(true) => last_rebuild = Some(Instant::now()),
            Ok(false) => {}
            // Log only our outer operation classification. Underlying errors can carry source data.
            Err(error) => {
                tracing::warn!(tenant=%source.tenant,scope=%source.scope,stage=%error,"retrying source on next poll")
            }
        }
        drop(permit);
        tokio::time::sleep(interval).await;
    }
}

async fn shutdown() -> Result<()> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            result=tokio::signal::ctrl_c()=>result?,
            _=terminate.recv()=>{},
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await?;
    Ok(())
}

pub async fn watch(config: PathBuf, interval_seconds: u64) -> Result<()> {
    ensure!(
        (1..=86400).contains(&interval_seconds),
        "poll interval must be 1 second to 1 day"
    );
    let config = read_config(&config)?;
    let interval = Duration::from_secs(interval_seconds);
    let reconcile = Duration::from_secs(config.reconcile_every_seconds);
    let store = Store::from_env()?;
    let concurrency = Arc::new(Semaphore::new(4));
    let mut sources = JoinSet::new();
    for source in config.sources {
        sources.spawn(run_source(
            source,
            store.clone(),
            concurrency.clone(),
            interval,
            reconcile,
        ));
    }
    tokio::select! {
        result=shutdown()=>result?,
        completed=sources.join_next()=>{
            let finished = completed.context("no watched sources")?;
            finished.context("source poller interrupted")??;
        }
    }
    sources.shutdown().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use graph_domain::{Node, NodeKind, id};
    fn generation(partition: &str, version: u64) -> Event {
        Event {
            schema_version: 1,
            tenant: "t".into(),
            scope: "s".into(),
            partition: partition.into(),
            version,
            event_id: "test".into(),
            occurred_at: "2026-01-01T00:00:00Z".into(),
            edges: vec![],
            nodes: vec![Node {
                id: id("s", NodeKind::Branch, "sync:git"),
                kind: NodeKind::Branch,
                label: "".into(),
                properties: [("commit".into(), "current".into())].into(),
            }],
        }
    }

    #[test]
    fn compare_checkpoint_advances_past_interrupted_writer() {
        let mut view = vec![
            generation("sync:git", 5),
            generation("git:history", 5),
            generation("git:cargo", 5),
            generation("gitlab:activity", 999),
        ];
        assert!(plan(&view, "current", false).unwrap().is_none());
        let change = plan(&view, "new", false).unwrap().unwrap();
        assert_eq!((change.version, change.rebuild), (6, false));
        assert!(plan(&view, "current", true).unwrap().unwrap().rebuild);
        view[1].version = 6;
        let recover = plan(&view, "current", false).unwrap().unwrap();
        assert_eq!((recover.version, recover.rebuild), (7, true));
        view[1].version = 4;
        let recover = plan(&view, "current", false).unwrap().unwrap();
        assert_eq!((recover.version, recover.rebuild), (6, true));
    }

    #[tokio::test]
    #[ignore = "requires real ClickHouse, JetStream and an indexing worker"]
    async fn live_watcher_tracks_ref_and_recovers_after_restart() -> Result<()> {
        use std::{fs, process::Command, time::SystemTime};
        let temp = tempfile::tempdir()?;
        let repo = temp.path().join("repo");
        let conf = temp.path().join("sources.json");
        let tenant = format!(
            "watch-test-{}",
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)?
                .as_nanos()
        );
        fs::write(
            &conf,
            serde_json::to_vec(&serde_json::json!({
                "sources":[{"repo":"repo","scope":"cargo","tenant":tenant}],"reconcile_every_seconds":3600
            }))?,
        )?;
        let git = |args: &[&str]| -> Result<String> {
            let out = Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args([
                    "-c",
                    "user.name=Watcher test",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()?;
            ensure!(out.status.success(), "test Git operation failed");
            Ok(String::from_utf8(out.stdout)?.trim().into())
        };
        async fn wait(store: &Store, tenant: &str, sha: &str) -> Result<u64> {
            tokio::time::timeout(Duration::from_secs(60), async {
                loop {
                    let view = store.current(tenant, &["cargo".to_string()]).await?;
                    if let Some(cursor) = view.iter().find(|e| {
                        e.partition == "sync:git"
                            && e.nodes
                                .iter()
                                .any(|n| n.properties.get("commit").is_some_and(|v| v == sha))
                    }) {
                        return Ok(cursor.version);
                    }
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
            })
            .await
            .context("watcher did not publish expected Git revision")?
        }
        let store = Store::from_env()?;
        let watcher = tokio::spawn(watch(conf.clone(), 1));
        tokio::time::sleep(Duration::from_millis(150)).await;
        fs::create_dir(&repo)?;
        git(&["init", "-q"])?;
        fs::write(
            repo.join("Cargo.toml"),
            "[package]\nname='watched'\nversion='0.1.0'\n",
        )?;
        git(&["add", "Cargo.toml"])?;
        git(&["commit", "-qm", "seed"])?;
        let first = wait(&store, &tenant, &git(&["rev-parse", "HEAD"])?).await?;
        git(&["commit", "--allow-empty", "-qm", "second"])?;
        let second = wait(&store, &tenant, &git(&["rev-parse", "HEAD"])?).await?;
        ensure!(
            second > first,
            "unchanged Cargo tree must still advance Git checkpoint"
        );
        watcher.abort();
        let _ = watcher.await;
        git(&["commit", "--allow-empty", "-qm", "missed commit"])?;
        fs::write(
            repo.join("Cargo.toml"),
            "[package]\nname='watched'\nversion='1.0.0'\n",
        )?;
        git(&["commit", "-qam", "update manifest"])?;
        let watcher = tokio::spawn(watch(conf, 1));
        let third = wait(&store, &tenant, &git(&["rev-parse", "HEAD"])?).await?;
        ensure!(third > second, "restart must advance durable checkpoint");
        let view = store.current(&tenant, &["cargo".into()]).await?;
        let restored = graph_domain::Graph::from_events(view)?;
        let component = &restored.nodes[&graph_connectors::component_id("cargo", "Cargo.toml")];
        assert_eq!(component.properties["version"], "1.0.0");
        assert_eq!(
            restored
                .nodes
                .values()
                .filter(|n| n.kind == NodeKind::Commit)
                .count(),
            4
        );
        watcher.abort();
        let _ = watcher.await;
        println!(
            "observed checkpoints {first}, {second}, {third}; recovered four commits after restart"
        );
        Ok(())
    }
}
