//! Versioned source partitions and the logical graph at their published watermarks.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

macro_rules! vocabulary {
    ($name:ident { $($item:ident => $wire:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        pub enum $name { $(#[serde(rename = $wire)] $item),+ }
        impl $name {
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$item => $wire),+ }
            }
            pub const ALL: &'static [Self] = &[$(Self::$item),+];
        }
    };
}
vocabulary!(NodeKind {
    Organization=>"organization", Team=>"team", Repository=>"repository", Branch=>"branch",
    Commit=>"commit", File=>"file", Component=>"component", Package=>"package",
    PackageVersion=>"package_version", MergeRequest=>"merge_request", Issue=>"issue",
    Pipeline=>"pipeline", Job=>"job", Artifact=>"artifact", Service=>"service",
    Environment=>"environment", Deployment=>"deployment", SecurityFinding=>"security_finding"
});
vocabulary!(EdgeKind {
    Contains=>"contains", DependsOn=>"depends_on", Imports=>"imports", Modifies=>"modifies",
    Builds=>"builds", Tests=>"tests", Deploys=>"deploys", RunsIn=>"runs_in", OwnedBy=>"owned_by",
    References=>"references", Affects=>"affects", ParentOf=>"parent_of", LinkedTo=>"linked_to"
});
vocabulary!(Method { Observed=>"observed", Derived=>"derived", Inferred=>"inferred" });

/// Tenant is supplied by the authenticated caller. The remaining ID is local to that tenant.
pub fn id(scope: &str, kind: NodeKind, key: &str) -> String {
    let mut result = format!("{scope}/{}/", kind.as_str());
    for byte in key.bytes() {
        if unreserved(byte) {
            result.push(byte as char);
        } else {
            write!(&mut result, "%{byte:02X}").expect("writing a string");
        }
    }
    result
}

fn unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"-._~".contains(&byte)
}

pub fn valid_scope(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}
fn parse_id(value: &str) -> Option<(&str, NodeKind)> {
    if value.len() > 4096 {
        return None;
    }
    let mut parts = value.splitn(3, '/');
    let scope = parts.next().filter(|s| valid_scope(s))?;
    let raw_kind = parts.next()?;
    let kind = NodeKind::ALL
        .iter()
        .copied()
        .find(|k| k.as_str() == raw_kind)?;
    let key = parts.next()?.as_bytes();
    if key.is_empty() {
        return None;
    }
    if key.iter().copied().all(unreserved) {
        return Some((scope, kind));
    }
    let mut decoded_key = Vec::with_capacity(key.len());
    let mut i = 0;
    while i < key.len() {
        let b = key[i];
        if b == b'%' {
            let digits = key.get(i + 1..i + 3)?;
            if !digits
                .iter()
                .all(|c| c.is_ascii_digit() || matches!(c, b'A'..=b'F'))
            {
                return None;
            }
            let decoded = u8::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()?;
            if unreserved(decoded) {
                return None;
            }
            decoded_key.push(decoded);
            i += 3;
        } else if unreserved(b) {
            decoded_key.push(b);
            i += 1;
        } else {
            return None;
        }
    }
    std::str::from_utf8(&decoded_key).ok()?;
    Some((scope, kind))
}
pub fn scope_of(value: &str) -> Option<&str> {
    parse_id(value).map(|p| p.0)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: String,
    pub kind: NodeKind,
    pub label: String,
    #[serde(default)]
    pub properties: BTreeMap<String, String>,
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub source: String,
    pub revision: String,
    pub locator: String,
    pub method: Method,
    pub simulated: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edge {
    pub from: String,
    pub to: String,
    pub kind: EdgeKind,
    pub evidence: Evidence,
}
/// One atomic replacement, including an empty replacement for a deleted partition.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub schema_version: u16,
    pub tenant: String,
    pub scope: String,
    pub partition: String,
    pub version: u64,
    pub event_id: String,
    pub occurred_at: String,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
}
impl Event {
    pub fn validate(&self) -> Result<()> {
        ensure!(self.schema_version == 1, "unsupported event schema");
        ensure!(
            valid_scope(&self.tenant) && valid_scope(&self.scope),
            "invalid tenant or scope"
        );
        ensure!(self.version > 0, "source version must be positive");
        for v in [&self.partition, &self.event_id] {
            ensure!(
                !v.is_empty() && v.len() <= 4096 && !v.chars().any(char::is_control),
                "invalid partition or event identifier"
            );
        }
        ensure!(
            OffsetDateTime::parse(&self.occurred_at, &Rfc3339).is_ok(),
            "source timestamp must be RFC 3339"
        );
        ensure!(
            self.nodes.len() <= 10000 && self.edges.len() <= 30000,
            "partition exceeds observation limits"
        );
        let mut ids = BTreeSet::new();
        for node in &self.nodes {
            ensure!(
                parse_id(&node.id) == Some((self.scope.as_str(), node.kind)),
                "node identity disagrees with event scope or type"
            );
            ensure!(ids.insert(&node.id), "repeated node in one partition");
            ensure!(
                node.label.len() <= 8192
                    && node.properties.len() <= 128
                    && node
                        .properties
                        .iter()
                        .all(|(k, v)| !k.is_empty() && k.len() <= 256 && v.len() <= 65536),
                "node properties exceed budget"
            );
        }
        for edge in &self.edges {
            let (from_scope, from_kind) =
                parse_id(&edge.from).ok_or_else(|| anyhow::anyhow!("invalid source endpoint"))?;
            let (to_scope, to_kind) =
                parse_id(&edge.to).ok_or_else(|| anyhow::anyhow!("invalid target endpoint"))?;
            ensure!(
                from_scope == self.scope || to_scope == self.scope,
                "edge has no endpoint in its owning scope"
            );
            let valid = match edge.kind {
                EdgeKind::Affects => from_kind == NodeKind::SecurityFinding,
                EdgeKind::OwnedBy => matches!(to_kind, NodeKind::Team | NodeKind::Organization),
                EdgeKind::RunsIn => to_kind == NodeKind::Environment,
                EdgeKind::Builds => {
                    matches!(from_kind, NodeKind::Job | NodeKind::Pipeline)
                        && to_kind == NodeKind::Artifact
                }
                EdgeKind::Deploys => {
                    from_kind == NodeKind::Deployment
                        && matches!(to_kind, NodeKind::Artifact | NodeKind::Service)
                }
                _ => true,
            };
            ensure!(valid, "relationship type disagrees with its endpoint types");
            ensure!(
                [
                    &edge.evidence.source,
                    &edge.evidence.revision,
                    &edge.evidence.locator
                ]
                .iter()
                .all(|x| !x.is_empty() && x.len() <= 8192),
                "incomplete or oversized relationship evidence"
            );
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Watermark {
    pub scope: String,
    pub partition: String,
    pub version: u64,
    pub occurred_at: String,
}

#[derive(Default, Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Graph {
    pub nodes: BTreeMap<String, Node>,
    pub edges: Vec<Edge>,
    pub watermarks: Vec<Watermark>,
}
impl Graph {
    /// Resolve current partitions before joining endpoints. Missing endpoints become visible
    /// automatically on a later read if an authoritative source supplies them.
    pub fn from_events(events: Vec<Event>) -> Result<Self> {
        let mut tenant = None;
        let mut latest = BTreeMap::new();
        for event in events {
            event.validate()?;
            ensure!(
                tenant.get_or_insert_with(|| event.tenant.clone()) == &event.tenant,
                "mixed tenant graph"
            );
            let entry = latest
                .entry((event.scope.clone(), event.partition.clone()))
                .or_insert((None::<Event>, false));
            match &entry.0 {
                Some(old) if old.version > event.version => {}
                Some(old) if old.version == event.version => {
                    entry.1 |= old != &event;
                }
                _ => {
                    *entry = (Some(event), false);
                }
            }
        }
        let mut graph = Self::default();
        let mut edges = BTreeSet::new();
        for (_, (event, conflict)) in latest {
            ensure!(!conflict, "conflicting data at current source version");
            let e = event.expect("partition has an observation");
            graph.watermarks.push(Watermark {
                scope: e.scope,
                partition: e.partition,
                version: e.version,
                occurred_at: e.occurred_at,
            });
            for n in e.nodes {
                if let Some(old) = graph.nodes.insert(n.id.clone(), n.clone()) {
                    ensure!(old == n, "inconsistent node in current partitions");
                }
            }
            edges.extend(e.edges);
        }
        graph.edges = edges
            .into_iter()
            .filter(|e| graph.nodes.contains_key(&e.from) && graph.nodes.contains_key(&e.to))
            .collect();
        Ok(graph)
    }
}
