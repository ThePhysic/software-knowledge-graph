//! Deterministic algorithm profile. Each ingestion-independent measurement receives the same graph.
use graph_domain::{id, Edge, EdgeKind, Evidence, Graph, Method, Node, NodeKind};
use graph_query::{execute, IndexedGraph, Query};
use serde_json::json;
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    hint::black_box,
    time::Instant,
};

const GROUPS: usize = 80;
const GROUP_SIZE: usize = 127;
const REPEATS: usize = 25;

fn graph() -> Graph {
    let mut g = Graph::default();
    let key = |group, vertex| {
        id(
            "demo",
            NodeKind::PackageVersion,
            &format!("group-{group}/pkg-{vertex}@1"),
        )
    };
    for group in 0..GROUPS {
        for v in 0..GROUP_SIZE {
            let node = Node {
                id: key(group, v),
                kind: NodeKind::PackageVersion,
                label: format!("Package {v}"),
                properties: BTreeMap::new(),
            };
            if v > 0 {
                g.edges.push(Edge {
                    from: node.id.clone(),
                    to: key(group, (v - 1) / 2),
                    kind: EdgeKind::DependsOn,
                    evidence: Evidence {
                        source: "generated".into(),
                        revision: "1".into(),
                        locator: "Cargo.lock".into(),
                        method: Method::Observed,
                        simulated: true,
                    },
                });
            }
            g.nodes.insert(node.id.clone(), node);
        }
    }
    g
}

// Independent pre-optimization baseline scans the whole edge table at each visited vertex.
// Only the reverse-dependency operation used by this experiment is implemented here.
fn scan<'a>(graph: &'a Graph, root: &'a str) -> (Vec<(&'a str, Vec<&'a Edge>)>, usize) {
    let mut found = vec![];
    let mut scanned = 0;
    let mut queue = VecDeque::from([(root, Vec::new())]);
    let mut visited = HashSet::from([root]);
    while let Some((current, path)) = queue.pop_front() {
        if path.len() >= 6 {
            continue;
        }
        for edge in &graph.edges {
            scanned += 1;
            if edge.to == current && edge.kind == EdgeKind::DependsOn && visited.insert(&edge.from)
            {
                let mut new = path.clone();
                new.push(edge);
                queue.push_back((&edge.from, new.clone()));
                found.push((edge.from.as_str(), new));
            }
        }
    }
    (found, scanned)
}
fn timing(samples: &mut [u128]) -> serde_json::Value {
    samples.sort_unstable();
    json!({"p50_us":samples[samples.len()/2],"p95_us":samples[(samples.len()*95).div_ceil(100)-1],"min_us":samples[0]})
}
fn main() {
    let g = graph();
    let scopes = ["demo".into()];
    let view = IndexedGraph::new(&g, &scopes);
    let mut baseline = vec![];
    let mut construction = vec![];
    let mut reused = vec![];
    let mut fresh = vec![];
    let mut scan_edges = 0;
    let mut index_edges = 0;
    for pass in 0..=REPEATS {
        let root = id(
            "demo",
            NodeKind::PackageVersion,
            &format!("group-{}/pkg-0@1", pass % GROUPS),
        );
        let query: Query = serde_json::from_value(
            json!({"op":"dependencies","start":root,"direction":"in","depth":6,"limit":200}),
        )
        .unwrap();
        let t = Instant::now();
        let (expected, scanned) = scan(black_box(&g), &root);
        let t_scan = t.elapsed().as_micros();
        let t = Instant::now();
        let index = IndexedGraph::new(black_box(&g), &scopes);
        black_box(&index);
        let t_build = t.elapsed().as_micros();
        let t = Instant::now();
        let results = view.run(black_box(&query)).unwrap();
        let t_reused = t.elapsed().as_micros();
        let t = Instant::now();
        let per_request = execute(black_box(&g), &scopes, &query).unwrap();
        let t_fresh = t.elapsed().as_micros();
        let expected: BTreeMap<_, _> = expected.into_iter().collect();
        for actual in [results, per_request] {
            assert!(!actual.truncated);
            let paths: BTreeMap<&str, Vec<&Edge>> = actual
                .matches
                .iter()
                .map(|hit| (hit.node.id.as_str(), hit.path.iter().collect()))
                .collect();
            assert_eq!(paths, expected);
            index_edges = actual.expanded_edges;
        }
        scan_edges = scanned;
        if pass != 0 {
            baseline.push(t_scan);
            construction.push(t_build);
            reused.push(t_reused);
            fresh.push(t_fresh);
        }
    }
    println!("{}",serde_json::to_string_pretty(&json!({
        "workload":"reverse dependencies on balanced binary dependency trees","groups":GROUPS,
        "nodes":g.nodes.len(),"edges":g.edges.len(),"query_depth":6,"matches":126,
        "warmup_iterations":1,"timed_iterations":REPEATS,
        "baseline_edges_examined":scan_edges,"indexed_edges_examined":index_edges,
        "scan_baseline":timing(&mut baseline),"build_authorized_index":timing(&mut construction),
        "reused_index_query":timing(&mut reused),"per_request_build_and_query":timing(&mut fresh)
    })).unwrap());
}
