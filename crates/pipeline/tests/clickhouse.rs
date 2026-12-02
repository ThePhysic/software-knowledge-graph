use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use graph_domain::{Edge, EdgeKind, Event, Evidence, Graph, Method, Node, NodeKind, id};
use graph_pipeline::Store;

fn snapshot(tenant: &str, version: u64) -> Event {
    let repo = id("api", NodeKind::Repository, "payments");
    let package = id("api", NodeKind::PackageVersion, &format!("auth@{version}"));
    Event {
        schema_version: 1,
        tenant: tenant.into(),
        scope: "api".into(),
        partition: "dependencies".into(),
        version,
        event_id: format!("git-{version}"),
        occurred_at: "2025-06-12T12:01:02Z".into(),
        nodes: vec![
            Node {
                id: repo.clone(),
                kind: NodeKind::Repository,
                label: "payments".into(),
                properties: [("path".into(), "group/payments".into())].into(),
            },
            Node {
                id: package.clone(),
                kind: NodeKind::PackageVersion,
                label: format!("auth@{version}"),
                properties: Default::default(),
            },
        ],
        edges: vec![Edge {
            from: repo,
            to: package,
            kind: EdgeKind::DependsOn,
            evidence: Evidence {
                source: "git".into(),
                revision: format!("r{version}"),
                locator: "Cargo.lock".into(),
                method: Method::Observed,
                simulated: false,
            },
        }],
    }
}

#[tokio::test]
#[ignore = "requires the project's ClickHouse service"]
async fn duplicate_reorder_conflict_rebuild_and_tombstone() -> Result<()> {
    let store = Store::from_env()?;
    store.init().await?;
    let tenant = format!(
        "test-{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    let scopes = vec!["api".into()];
    let first = snapshot(&tenant, 1);
    let latest = snapshot(&tenant, 2);
    store.write_batch(&[&latest, &first, &latest]).await?;

    let rows = store.current(&tenant, &scopes).await?;
    assert_eq!(rows, std::slice::from_ref(&latest));
    assert_eq!(
        Graph::from_events(rows)?,
        Graph::from_events(vec![latest.clone()])?
    );
    assert!(
        store
            .current(&tenant, &["restricted".into()])
            .await?
            .is_empty()
    );
    assert!(
        store
            .current(&format!("{tenant}-other"), &scopes)
            .await?
            .is_empty()
    );
    assert!(store.current(&tenant, &[]).await?.is_empty());

    let mut conflict = latest.clone();
    conflict.nodes[0].label = "a different observation".into();
    store.write(&conflict).await?;
    let error = store.current(&tenant, &scopes).await.unwrap_err();
    assert!(
        error.to_string().contains("conflicting latest"),
        "{error:#}"
    );
    let mut deletion = snapshot(&tenant, 3);
    deletion.nodes.clear();
    deletion.edges.clear();
    store.write(&deletion).await?;
    let reconciled = store.current(&tenant, &scopes).await?;
    assert_eq!(reconciled, [deletion]);
    assert!(Graph::from_events(reconciled)?.nodes.is_empty());
    eprintln!(
        "rebuild agreed; duplicate, out-of-order, isolation, conflict and tombstone assertions passed"
    );
    Ok(())
}
