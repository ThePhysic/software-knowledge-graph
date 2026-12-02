mod cargo;
mod git;
mod gitlab;

use anyhow::Result;
use graph_domain::{Edge, EdgeKind, Event, Evidence, Method, Node, NodeKind, id};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub use git::{git_events, resolve_commit};
pub use gitlab::gitlab_events;

pub fn repository_id(scope: &str) -> String {
    id(scope, NodeKind::Repository, "repository")
}

pub fn component_id(scope: &str, manifest_path: &str) -> String {
    id(scope, NodeKind::Component, manifest_path)
}

pub fn commit_id(scope: &str, sha: &str) -> String {
    id(scope, NodeKind::Commit, sha)
}

pub fn registry_version_id(scope: &str, name: &str, version: &str) -> String {
    id(
        scope,
        NodeKind::PackageVersion,
        &format!("cargo:crates.io:{name}@{version}"),
    )
}

/// Republish unchanged connector facts after checking the source cursor. This produces the
/// same observation as extracting the same graph facts at the supplied generation and time.
pub fn advance_snapshot(mut snapshot: Event, version: u64, occurred_at: &str) -> Result<Event> {
    anyhow::ensure!(
        version >= snapshot.version,
        "cannot rewind a connector snapshot"
    );
    snapshot.version = version;
    snapshot.occurred_at = occurred_at.into();
    snapshot.event_id.clear();
    seal(snapshot)
}

fn seal(mut snapshot: Event) -> Result<Event> {
    snapshot.event_id = format!("{:x}", Sha256::digest(serde_json::to_vec(&snapshot)?));
    snapshot.validate()?;
    Ok(snapshot)
}

fn node(id: String, kind: NodeKind, label: &str, props: &[(&str, &str)]) -> Node {
    Node {
        id,
        kind,
        label: label.to_string(),
        properties: props
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    }
}

fn edge(from: &str, kind: EdgeKind, to: &str, evidence: &Evidence) -> Edge {
    Edge {
        from: from.into(),
        to: to.into(),
        kind,
        evidence: evidence.clone(),
    }
}

fn evidence(source: &str, revision: &str, locator: &str, method: Method) -> Evidence {
    Evidence {
        source: source.into(),
        revision: revision.into(),
        locator: locator.into(),
        method,
        simulated: false,
    }
}

/// Collect in a stable order so re-reading a fixed Git revision is byte reproducible.
#[derive(Default)]
struct Facts {
    nodes: BTreeMap<String, Node>,
    edges: Vec<Edge>,
}

impl Facts {
    fn add(&mut self, node: Node) {
        self.nodes.insert(node.id.clone(), node);
    }

    fn finish(
        mut self,
        tenant: &str,
        scope: &str,
        partition: &str,
        version: u64,
        occurred_at: &str,
    ) -> Result<Event> {
        self.edges.sort_unstable();
        self.edges.dedup();
        let event = Event {
            schema_version: 1,
            tenant: tenant.into(),
            scope: scope.into(),
            partition: partition.into(),
            version,
            event_id: String::new(),
            occurred_at: occurred_at.into(),
            nodes: self.nodes.into_values().collect(),
            edges: self.edges,
        };
        seal(event)
    }
}
