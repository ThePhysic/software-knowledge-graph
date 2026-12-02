use serde_json::json;
use std::{fs::File, process::Command};

#[test]
fn invalid_second_snapshot_is_rejected_before_connecting_to_the_broker() {
    let first = json!({
        "schema_version":1, "tenant":"test", "scope":"source", "partition":"history",
        "version":1, "event_id":"first", "occurred_at":"2025-01-01T00:00:00Z",
        "nodes":[], "edges":[]
    });
    let mut second = first.clone();
    second["partition"] = json!("cargo");
    second["event_id"] = json!("second");
    second["nodes"] = (0..20)
        .map(|n| {
            json!({
                "id":format!("source/file/{n}"), "kind":"file", "label":"file",
                "properties":{"value":"x".repeat(40_000)}
            })
        })
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.json");
    serde_json::to_writer(File::create(&path).unwrap(), &vec![first, second]).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_skg"))
        .arg("publish")
        .arg(path)
        .env("NATS_URL", "invalid-url")
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("snapshot exceeds event byte limit"));
}
