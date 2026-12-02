//! Run on the dedicated broker and database in docs/performance-storage.md.
use anyhow::{Result, ensure};
use futures_util::{StreamExt, stream};
use graph_domain::{Edge, EdgeKind, Event, Evidence, Graph, Method, Node, NodeKind, id};
use graph_pipeline::{Publisher, Store, operator_status, worker};
use serde_json::json;
use std::{
    env,
    time::{Duration, Instant},
};

fn scope(i: usize) -> String {
    format!("repo-{}", i % 4)
}

fn entity(i: usize, kind: NodeKind) -> String {
    id(&scope(i), kind, &format!("unit-{i}"))
}

fn snapshot(tenant: &str, i: usize, size: usize, version: u64) -> Event {
    let evidence = Evidence {
        source: "benchmark-generator".into(),
        revision: format!("source-{version}"),
        locator: format!("services/{i}/manifest.json"),
        method: Method::Derived,
        simulated: true,
    };
    let kinds = [
        NodeKind::Component,
        NodeKind::PackageVersion,
        NodeKind::Pipeline,
        NodeKind::Artifact,
        NodeKind::Deployment,
    ];
    let nodes = kinds
        .into_iter()
        .map(|kind| Node {
            id: entity(i, kind),
            kind,
            label: format!("{} {i}", kind.as_str()),
            properties: [("revision".into(), version.to_string())].into(),
        })
        .collect();
    let edge = |from, to, kind| Edge {
        from,
        to,
        kind,
        evidence: evidence.clone(),
    };
    // A high-degree shared package plus a ring through component -> package -> next component.
    let edges = vec![
        edge(
            entity(i, NodeKind::Component),
            entity(i, NodeKind::PackageVersion),
            EdgeKind::Contains,
        ),
        edge(
            entity(i, NodeKind::Component),
            entity(0, NodeKind::PackageVersion),
            EdgeKind::DependsOn,
        ),
        edge(
            entity(i, NodeKind::PackageVersion),
            entity((i + 1) % size, NodeKind::Component),
            EdgeKind::DependsOn,
        ),
        edge(
            entity(i, NodeKind::Pipeline),
            entity(i, NodeKind::Component),
            EdgeKind::Tests,
        ),
        edge(
            entity(i, NodeKind::Pipeline),
            entity(i, NodeKind::Artifact),
            EdgeKind::Builds,
        ),
        edge(
            entity(i, NodeKind::Deployment),
            entity(i, NodeKind::Artifact),
            EdgeKind::Deploys,
        ),
    ];
    Event {
        schema_version: 1,
        tenant: tenant.into(),
        scope: scope(i),
        partition: format!("component-{i}"),
        version,
        event_id: format!("snapshot-{i}-{version}"),
        occurred_at: "2026-01-01T00:00:00Z".into(),
        nodes,
        edges,
    }
}

async fn publish_and_observe(
    publisher: &Publisher,
    store: &Store,
    events: &[Event],
    scopes: &[String],
) -> Result<serde_json::Value> {
    let start = Instant::now();
    let tenant = &events[0].tenant;
    let published = stream::iter(events.iter().map(|e| publisher.publish(e)))
        .buffer_unordered(16)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<Result<Vec<_>>>()?;
    let publish_end = start.elapsed();
    let newest = *published.iter().max().expect("nonempty workload");
    let visible = tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            let rows = store.current(tenant, scopes).await?;
            if events.iter().all(|wanted| {
                rows.iter().any(|row| {
                    row.scope == wanted.scope
                        && row.partition == wanted.partition
                        && row.version == wanted.version
                })
            }) {
                return Ok::<_, anyhow::Error>(rows);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;
    let elapsed = start.elapsed();
    let drain = tokio::time::timeout(Duration::from_secs(45), async {
        loop {
            let status = operator_status().await?;
            if status.ack_floor_stream_sequence >= newest
                && status.pending == 0
                && status.ack_pending == 0
            {
                return Ok::<_, anyhow::Error>(status);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;
    let drained = start.elapsed();
    let graph = Graph::from_events(visible)?;
    Ok(
        json!({"events":events.len(), "published_ms":publish_end.as_secs_f64()*1000.0,
        "visible_ms":elapsed.as_secs_f64()*1000.0, "drained_ms":drained.as_secs_f64()*1000.0,
        "nodes":graph.nodes.len(), "edges":graph.edges.len(), "ack_pending_at_end":drain.ack_pending}),
    )
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() -> Result<()> {
    let args: Vec<_> = env::args().collect();
    ensure!(
        args.len() == 5,
        "usage: storage-workload MODE TENANT SIZE WORKERS_OR_VERSIONS"
    );
    let tenant = &args[2];
    let size: usize = args[3].parse()?;
    let count: usize = args[4].parse()?;
    ensure!(
        tenant.starts_with("bench-") && (4..=1024).contains(&size) && (1..=128).contains(&count),
        "invalid workload"
    );
    let store = Store::from_env()?;
    store.init().await?;
    let scopes: Vec<_> = (0..4).map(scope).collect();
    ensure!(
        store.current(tenant, &scopes).await?.is_empty(),
        "benchmark tenant must be fresh"
    );
    if args[1] == "seed-history" {
        for version in 1..=count as u64 {
            let events: Vec<_> = (0..size)
                .map(|i| snapshot(tenant, i, size, version))
                .collect();
            for chunk in events.chunks(64) {
                store.write_batch(&chunk.iter().collect::<Vec<_>>()).await?;
            }
        }
        return Ok(());
    }
    ensure!(args[1] == "ingest" && count <= 8, "unsupported workload");
    let mut handles = Vec::new();
    for _ in 0..count {
        handles.push(tokio::spawn(worker()));
    }
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if operator_status().await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await?;
    let publisher = Publisher::connect().await?;
    let initial: Vec<_> = (0..size).map(|i| snapshot(tenant, i, size, 1)).collect();
    let full = publish_and_observe(&publisher, &store, &initial, &scopes).await?;
    let delta: Vec<_> = (0..size)
        .step_by(8)
        .map(|i| snapshot(tenant, i, size, 2))
        .collect();
    let updated = publish_and_observe(&publisher, &store, &delta, &scopes).await?;
    let rebuilt = (0..size)
        .map(|i| snapshot(tenant, i, size, if i % 8 == 0 { 2 } else { 1 }))
        .collect();
    ensure!(
        Graph::from_events(rebuilt)? == Graph::from_events(store.current(tenant, &scopes).await?)?,
        "incremental state differs from full reconstruction"
    );
    for handle in handles {
        ensure!(!handle.is_finished(), "worker exited prematurely");
        handle.abort();
    }
    println!(
        "{}",
        json!({"full":full, "incremental":updated, "workers":count, "batch":env::var("GRAPH_BATCH_SIZE")?, "partitions":size})
    );
    Ok(())
}
