use graph_connectors::{component_id, git_events, registry_version_id};
use graph_domain::{EdgeKind, Graph, NodeKind};
use std::{fs, path::Path, process::Command};
use tempfile::tempdir;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Connector test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn commit(dir: &Path) -> String {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-qm", "source update"]);
    git(dir, &["rev-parse", "HEAD"])
}

fn lock(patched: bool) -> String {
    let version = if patched { "1.3.1" } else { "1.3.0" };
    format!(
        r#"
version = 4
[[package]]
name = "wallet"
version = "0.2.0"
dependencies = ["common 1.0.0", "common 2.0.0"]
[[package]]
name = "common"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
dependencies = ["codec"]
[[package]]
name = "common"
version = "2.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
[[package]]
name = "codec"
version = "{version}"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#
    )
}

#[test]
fn git_incremental_matches_clean_at_same_commit_and_tombstones_deleted_dependencies() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-q"]);
    fs::create_dir(dir.join("wallet")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        r#"
[workspace]
members = ["wallet"]
[workspace.package]
version = "0.2.0"
[workspace.dependencies]
common = "1"
"#,
    )
    .unwrap();
    fs::write(
        dir.join("wallet/Cargo.toml"),
        r#"
[package]
name = "wallet"
version.workspace = true
[dependencies]
common = { workspace = true, optional = true }
[target.'cfg(unix)'.dev-dependencies]
common-new = { package = "common", version = "2" }
"#,
    )
    .unwrap();
    fs::write(dir.join("Cargo.lock"), lock(false)).unwrap();
    let initial = commit(dir);
    let mut arrivals = git_events(dir, "org", "wallet", &initial, None, 1).unwrap();
    assert_eq!(
        arrivals,
        git_events(dir, "org", "wallet", "HEAD", None, 1).unwrap()
    );
    let graph = Graph::from_events(arrivals.clone()).unwrap();
    let component = component_id("wallet", "wallet/Cargo.toml");
    let common = registry_version_id("wallet", "common", "1.0.0");
    let old_codec = registry_version_id("wallet", "codec", "1.3.0");
    assert!(
        graph
            .edges
            .iter()
            .any(|e| e.from == component && e.to == common && e.kind == EdgeKind::DependsOn)
    );
    assert!(
        graph
            .edges
            .iter()
            .any(|e| e.from == common && e.to == old_codec)
    );
    assert!(graph.nodes.values().any(|n| n.kind == NodeKind::Package
        && n.properties["optional"] == "true"
        && n.properties["requirement"] == "1"));
    assert!(graph.nodes.values().any(|n| n.kind == NodeKind::Package
        && n.properties["target"] == "cfg(unix)"
        && n.properties["kind"] == "development"));

    fs::write(dir.join("README.md"), "docs").unwrap();
    let docs = commit(dir);
    // This uncommitted edit must never influence earlier commit observations.
    fs::write(dir.join("Cargo.lock"), lock(true)).unwrap();
    let delta = git_events(dir, "org", "wallet", &docs, Some(&initial), 2).unwrap();
    assert_eq!(delta.len(), 1);
    assert_eq!(delta[0].partition, "git:history");
    let from_cache = graph_connectors::advance_snapshot(
        arrivals
            .iter()
            .find(|e| e.partition == "git:cargo")
            .unwrap()
            .clone(),
        2,
        &delta[0].occurred_at,
    )
    .unwrap();
    let clean = git_events(dir, "org", "wallet", &docs, None, 2).unwrap();
    assert_eq!(
        Some(&from_cache),
        clean.iter().find(|e| e.partition == "git:cargo")
    );
    arrivals.extend(delta);
    let actual = Graph::from_events(arrivals.clone()).unwrap();
    let rebuilt =
        Graph::from_events(git_events(dir, "org", "wallet", &docs, None, 2).unwrap()).unwrap();
    assert_eq!(actual.edges, rebuilt.edges);
    assert_eq!(actual.nodes, rebuilt.nodes);

    let patched = commit(dir);
    let delta = git_events(dir, "org", "wallet", &patched, Some(&docs), 3).unwrap();
    arrivals.extend(delta.clone());
    arrivals.extend(delta);
    let actual = Graph::from_events(arrivals.clone()).unwrap();
    assert!(!actual.nodes.contains_key(&old_codec));
    assert!(
        actual
            .nodes
            .contains_key(&registry_version_id("wallet", "codec", "1.3.1"))
    );
    fs::remove_file(dir.join("Cargo.toml")).unwrap();
    let deleted = commit(dir);
    arrivals.extend(git_events(dir, "org", "wallet", &deleted, Some(&patched), 4).unwrap());
    let actual = Graph::from_events(arrivals).unwrap();
    let rebuilt =
        Graph::from_events(git_events(dir, "org", "wallet", &deleted, None, 4).unwrap()).unwrap();
    assert_eq!(actual, rebuilt);
    assert!(
        actual
            .nodes
            .values()
            .all(|n| n.kind != NodeKind::PackageVersion)
    );
}

#[test]
fn malformed_lockfile_fails_whole_sync() {
    let tmp = tempdir().unwrap();
    git(tmp.path(), &["init", "-q"]);
    fs::write(
        tmp.path().join("Cargo.toml"),
        "[package]\nname='x'\nversion='1.0.0'",
    )
    .unwrap();
    fs::write(
        tmp.path().join("Cargo.lock"),
        lock(false).replace("\"common 1.0.0\"", "\"common\""),
    )
    .unwrap();
    commit(tmp.path());
    assert!(git_events(tmp.path(), "org", "a", "HEAD", None, 1).is_err());
}

#[test]
#[ignore = "requires the public hexyl release checkout described in docs/connectors.md"]
fn public_hexyl_release() {
    let dir = std::env::var("SKG_HEXYL_CHECKOUT").expect("path to hexyl v0.16.0");
    let dir = Path::new(&dir);
    let sha = "abc20a380c8c2d9d76c1976222725d3211cef809";
    let previous = graph_connectors::resolve_commit(dir, &format!("{sha}^")).unwrap();
    let mut history = git_events(dir, "public", "hexyl", &previous, None, 1).unwrap();
    let incremental = git_events(dir, "public", "hexyl", sha, Some(&previous), 2).unwrap();
    let updated = incremental.len();
    history.extend(incremental);
    let result = Graph::from_events(history).unwrap();
    let rebuilt =
        Graph::from_events(git_events(dir, "public", "hexyl", sha, None, 2).unwrap()).unwrap();
    assert_eq!(result.nodes, rebuilt.nodes);
    assert_eq!(result.edges, rebuilt.edges);
    let resolved = result
        .nodes
        .values()
        .filter(|n| n.kind == NodeKind::PackageVersion)
        .count();
    assert!(resolved > 1);
    println!(
        "hexyl {sha}: {} nodes, {} edges, {} lockfile versions; {} updated partitions",
        result.nodes.len(),
        result.edges.len(),
        resolved,
        updated
    );
}
