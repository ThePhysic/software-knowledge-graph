use graph_domain::*;
use proptest::prelude::*;

fn record(version: u64, label: &str) -> Event {
    Event {
        schema_version: 1,
        tenant: "a".into(),
        scope: "repo".into(),
        partition: "head".into(),
        version,
        event_id: format!("git-{version}"),
        occurred_at: "2025-01-01T00:00:00Z".into(),
        nodes: vec![Node {
            id: id("repo", NodeKind::Branch, "feature/x"),
            kind: NodeKind::Branch,
            label: label.into(),
            properties: Default::default(),
        }],
        edges: vec![],
    }
}
proptest! {
    #[test]
    fn replay_and_reordering_converge(versions in prop::collection::vec(1u64..64,1..100)) {
        let max=*versions.iter().max().unwrap();
        let events:Vec<_>=versions.into_iter().map(|v|record(v,&v.to_string())).collect();
        let rebuilt=Graph::from_events(vec![record(max,&max.to_string())]).unwrap();
        let actual=Graph::from_events(events.iter().rev().chain(&events).cloned().collect()).unwrap();
        prop_assert_eq!(actual,rebuilt);
    }
}
#[test]
fn conflicts_fail_closed_and_newer_tombstones_repair_them() {
    let e = record(1, "main");
    let other = record(1, "stale");
    assert!(Graph::from_events(vec![e.clone(), other.clone()]).is_err());
    let mut deletion = record(2, "unused");
    deletion.nodes.clear();
    assert!(
        Graph::from_events(vec![deletion, other, e])
            .unwrap()
            .nodes
            .is_empty()
    );
}
#[test]
fn identities_and_tenants_are_validated() {
    let e = record(1, "main");
    let mut other = e.clone();
    other.tenant = "b".into();
    assert!(Graph::from_events(vec![e.clone(), other]).is_err());
    assert!(scope_of("repo/branch/feature%2Fx").is_some());
    assert!(scope_of("repo/branch/feature/x").is_none());
    assert!(scope_of("repo/branch/%FF").is_none());
    assert!(scope_of("repo/branch/%C3x%A9").is_none());
    assert_eq!(
        scope_of(&id("repo", NodeKind::Branch, "révision/✨")),
        Some("repo")
    );
    let mut wrong = e;
    wrong.scope = "other".into();
    assert!(wrong.validate().is_err());
}

#[test]
fn build_evidence_requires_a_job_or_pipeline_and_an_artifact() {
    let mut e = record(1, "main");
    e.edges.push(Edge {
        from: e.nodes[0].id.clone(),
        to: id("repo", NodeKind::Artifact, "v1"),
        kind: EdgeKind::Builds,
        evidence: Evidence {
            source: "fixture".into(),
            revision: "1".into(),
            locator: "job result".into(),
            method: Method::Observed,
            simulated: true,
        },
    });
    assert!(e.validate().is_err());
    e.edges[0].from = id("repo", NodeKind::Job, "test");
    assert!(e.validate().is_ok());
}
