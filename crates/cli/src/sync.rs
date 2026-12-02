//! A checkpoint is another durable partition, published after all inputs become query-visible.
use anyhow::{Context, Result, bail, ensure};
use graph_domain::{EdgeKind, Event, Node, NodeKind, id};
use graph_pipeline::{Publisher, Store};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

pub async fn wait_visible(store: &Store, events: &[Event]) -> Result<()> {
    if events.is_empty() {
        return Ok(());
    }
    let until = Instant::now() + Duration::from_secs(75);
    loop {
        let view = match store
            .current(&events[0].tenant, std::slice::from_ref(&events[0].scope))
            .await
        {
            Ok(view) => view,
            // A higher authoritative publication may still be replacing a conflicted
            // partition, or storage may be reconnecting. Never checkpoint a failed read.
            Err(error) if Instant::now() >= until => {
                return Err(error.context("waiting for a readable publication"));
            }
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(250)).await;
                continue;
            }
        };
        let mut complete = true;
        for e in events {
            let seen = view.iter().find(|v| v.partition == e.partition);
            if let Some(current) = seen {
                ensure!(
                    current.version <= e.version,
                    "synchronization superseded by a later source version"
                );
                if current.version == e.version {
                    ensure!(current == e, "distinct publication at requested version");
                    continue;
                }
            }
            complete = false;
        }
        if complete {
            return Ok(());
        }
        ensure!(
            Instant::now() < until,
            "timed out waiting for graph publication; retry the same source generation"
        );
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

#[tracing::instrument(skip_all, fields(source.version=version))]
pub async fn git(
    repo: PathBuf,
    tenant: String,
    scope: String,
    revision: String,
    version: u64,
    reconcile: bool,
) -> Result<serde_json::Value> {
    ensure!(version > 0, "provide a positive source generation");
    let store = Store::from_env()?;
    let cursor_partition = "sync:git";
    let mut previous = None;
    let mut baseline = Vec::new();
    if !reconcile {
        let current = store.current(&tenant, std::slice::from_ref(&scope)).await?;
        if let Some(cursor) = current.iter().find(|e| e.partition == cursor_partition) {
            ensure!(
                version >= cursor.version,
                "source generation precedes published checkpoint"
            );
            // Rebuild a partially published generation. Equal generations require a source
            // comparison too, so a conflicting payload cannot become a successful no-op.
            let partitions: Vec<_> = current
                .iter()
                .filter(|e| matches!(e.partition.as_str(), "git:cargo" | "git:history"))
                .cloned()
                .collect();
            if version > cursor.version
                && partitions.len() == 2
                && partitions.iter().all(|e| e.version == cursor.version)
            {
                previous = cursor
                    .nodes
                    .first()
                    .and_then(|n| n.properties.get("commit"))
                    .cloned();
                baseline = partitions;
            }
        }
    }
    let (t, s) = (tenant.clone(), scope.clone());
    let mut events = tokio::task::spawn_blocking(move || {
        graph_connectors::git_events(&repo, &t, &s, &revision, previous.as_deref(), version)
    })
    .await??;
    let extracted = events.len();
    // Fence every partition, even when Git proves its tree is unchanged. A delayed
    // lower generation must never splice an older dependency tree into this head.
    for snapshot in baseline {
        if !events.iter().any(|e| e.partition == snapshot.partition) {
            let observed_at = events
                .first()
                .map_or_else(|| snapshot.occurred_at.clone(), |e| e.occurred_at.clone());
            events.push(graph_connectors::advance_snapshot(
                snapshot,
                version,
                &observed_at,
            )?);
        }
    }
    let history = events
        .iter()
        .find(|e| e.partition == "git:history")
        .context("missing history partition")?;
    let head = history
        .edges
        .iter()
        .find(|e| {
            e.kind == EdgeKind::References && e.from == graph_connectors::repository_id(&scope)
        })
        .context("missing source revision")?;
    let commit = head.evidence.revision.clone();
    let marker = Event {
        schema_version: 1,
        tenant,
        scope: scope.clone(),
        partition: cursor_partition.into(),
        version,
        event_id: format!("git-sync-{version}-{commit}"),
        occurred_at: history.occurred_at.clone(),
        nodes: vec![Node {
            id: id(&scope, NodeKind::Branch, "sync:git"),
            kind: NodeKind::Branch,
            label: "Indexed Git revision".into(),
            properties: [("commit".into(), commit.clone())].into(),
        }],
        edges: vec![],
    };
    // Catch a permanent transport rejection before an earlier partition from this
    // generation becomes visible. Delivery failures still recover through the checkpoint.
    for event in events.iter().chain(std::iter::once(&marker)) {
        graph_pipeline::validate_for_publish(event)?;
    }
    let publisher = Publisher::connect().await?;
    for event in &events {
        publisher.publish(event).await?;
    }
    wait_visible(&store, &events).await?;
    publisher.publish(&marker).await?;
    wait_visible(&store, &[marker]).await?;
    Ok(
        serde_json::json!({"extracted_partitions":extracted,"published_partitions":events.len(),"generation":version,"commit":commit}),
    )
}

pub fn read_json(path: &std::path::Path) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut buf = Vec::new();
    std::fs::File::open(path)?
        .take(8 * 1024 * 1024 + 1)
        .read_to_end(&mut buf)?;
    if buf.len() > 8 * 1024 * 1024 {
        bail!("input exceeds 8 MiB")
    }
    Ok(buf)
}
