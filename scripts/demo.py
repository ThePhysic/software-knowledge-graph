"""Run the flagship workflow on this project's local Compose stack."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import time
import urllib.request
from urllib.error import HTTPError
from fixtures import ADVISORY, INPUT, REPOS, ROOT, make_repos, node_id, package, supplementary

SCOPES = ["advisories", *REPOS]
FINDING = node_id("advisories", "security_finding", ADVISORY)
BASE = "http://127.0.0.1:" + os.environ.get("SKG_PORT", "8787")
LAB = ROOT / ".lab"


def compose(*args, env=None, capture=True):
    return subprocess.run(["docker", "compose", *args], cwd=ROOT, env=env, check=True,
                          text=True, stdout=subprocess.PIPE if capture else None).stdout


def admin(*args):
    return json.loads(compose("run", "--rm", "--no-deps", "-T", "admin", *map(str, args)))


def export(tenant):
    return admin("export", "--tenant", tenant, "--scopes", ",".join(SCOPES))


def call(token, endpoint, body):
    headers = {"Authorization": "Bearer " + token, "Content-Type": "application/json",
               "Accept": "application/json, text/event-stream", "MCP-Protocol-Version": "2025-06-18"}
    req = urllib.request.Request(BASE + endpoint, json.dumps(body).encode(), headers=headers)
    with urllib.request.urlopen(req, timeout=20) as res:
        return json.load(res)


def query(token, op, **kwargs):
    return call(token, "/v1/graph/query", dict(op=op, **kwargs))


def ids(result):
    assert not result["truncated"], "demo graph query was truncated"
    return {hit["node"]["id"] for hit in result["matches"]}


def sync(tenant, scope, rev, generation, reconcile=False):
    args = ["sync-git", "--repo", "/input/repos/" + scope, "--tenant", tenant, "--scope", scope,
            "--revision", rev, "--version", str(generation)]
    return admin(*args, *(["--reconcile"] if reconcile else []))


def publish(rows, wait=True):
    (INPUT / "release-records.json").write_text(json.dumps(rows))
    return admin("publish", "/input/release-records.json", *(["--wait"] if wait else []))


def logical_hash(graph):
    # The tenant belongs to the storage key. These are the visible node + edge contents.
    return hashlib.sha256(json.dumps([graph["nodes"], graph["edges"]], sort_keys=True).encode()).hexdigest()


def main(fault=False):
    revisions = make_repos()
    tokens = json.loads((LAB / "tokens.json").read_text())
    shadow = "demo-rebuild-" + os.urandom(6).hex()
    gen = 1 + max((w["version"] for w in export("studio")["watermarks"]), default=0)
    begin = time.monotonic()
    for scope in REPOS:
        sync("studio", scope, "baseline", gen)
    baseline = export("studio")
    rows = supplementary("studio", gen, revisions, baseline)
    seq = publish(rows)["stream_sequences"]
    options = dict(start=FINDING, depth=9, limit=200)
    full = query(tokens["full"], "exposure", **options)
    limited = query(tokens["limited"], "exposure", **options)
    assert node_id("ledger", "deployment", "release-1") in ids(full)
    assert node_id("core", "component", "Cargo.toml") in ids(full)
    assert not any("ledger/" in json.dumps(v) for v in [limited])
    assert "ledger" not in {w["scope"] for w in limited["freshness"]}
    assert not ids(query(tokens["outsider"], "search", text="studio"))
    path = "/mcp"
    handshake = call(tokens["limited"], path, {"jsonrpc": "2.0", "id": 1, "method": "initialize",
                     "params":{"protocolVersion":"2025-06-18", "capabilities":{},
                               "clientInfo":{"name":"demo-client","version":"1"}}})
    assert handshake["result"]["capabilities"]["tools"] is not None
    mcp = call(tokens["limited"], path, {"jsonrpc":"2.0","id":2,"method":"tools/call",
               "params":{"name":"get_security_exposure","arguments":options}})["result"]
    assert mcp["structuredContent"] == limited and not mcp["isError"]
    # Revoke on the live service. Atomic replacement is visible through its directory mount.
    policy_path = LAB / "policy/policy.json"
    original = policy_path.read_bytes()
    policy = json.loads(original)
    key_hash = hashlib.sha256(tokens["limited"].encode()).hexdigest()
    policy["principals"] = [p for p in policy["principals"] if p["token_sha256"] != key_hash]
    temporary = policy_path.with_suffix(".temporary")
    try:
        temporary.write_text(json.dumps(policy))
        temporary.replace(policy_path)
        try:
            query(tokens["limited"], "exposure", **options)
        except HTTPError as e:
            assert e.code == 401
        else:
            raise AssertionError("revoked token succeeded")
    finally:
        temporary.write_bytes(original)
        temporary.replace(policy_path)
    start = time.monotonic()
    updated = sync("studio", "core", "remediation", gen + 1)
    incremental_seconds = time.monotonic() - start
    after = query(tokens["full"], "exposure", **options)
    assert node_id("core", "component", "Cargo.toml") not in ids(after)
    assert node_id("core", "deployment", "release-1") in ids(after)
    assert node_id("ledger", "deployment", "release-1") in ids(after)
    dependencies = query(tokens["full"], "dependencies", start=node_id("core","component","Cargo.toml"), depth=1)
    assert package("core") not in ids(dependencies)
    assert node_id("core","package_version","cargo:crates.io:ed25519-dalek@2.1.1") in ids(dependencies)
    lineage = query(tokens["full"], "lineage", start=node_id("core","deployment","release-1"), depth=6, limit=200)
    assert node_id("core","commit",revisions["core"]) in ids(lineage)
    current = export("studio")
    if fault:
        from recovery import crash_after_write
        recovery = crash_after_write(rows[0], gen + 2)
    else:
        recovery = None
    # Replay an old retained event after the fix and wait for its logical state.
    replay_seq = admin("replay", seq[-1])["stream_sequence"]
    deadline = time.monotonic() + 75
    while admin("status")["ack_floor_stream_sequence"] < replay_seq:
        if time.monotonic() >= deadline:
            raise TimeoutError("duplicate event was not acknowledged")
        time.sleep(0.25)
    duplicate_hash = logical_hash(export("studio"))
    start = time.monotonic()
    for scope in REPOS:
        sync(shadow, scope, "remediation" if scope=="core" else "baseline", gen + (scope=="core"), True)
    publish(supplementary(shadow, gen, revisions, baseline))
    rebuilt = export(shadow)
    rebuild_seconds = time.monotonic()-start
    assert logical_hash(current) == duplicate_hash == logical_hash(rebuilt)
    report = {
        "finding":ADVISORY, "generation":gen, "baseline_commits":revisions,
        "remediation":updated, "full_matches":len(ids(full)), "limited_matches":len(ids(limited)),
        "post_fix_matches":len(ids(after)), "revocation_http":401, "mcp_equal_to_rest":True,
        "current_nodes":len(current["nodes"]), "current_edges":len(current["edges"]),
        "rebuilt_and_incremental_sha256":duplicate_hash, "replayed_sequence_acknowledged":replay_seq, "recovery":recovery,
        "incremental_seconds_including_cli_startup":round(incremental_seconds,3),
        "rebuild_seconds_including_cli_startup":round(rebuild_seconds,3),
        "total_seconds":round(time.monotonic()-begin,3),
        "production_path_after_source_fix":next(h["path"] for h in after["matches"] if h["node"]["id"]==node_id("core","environment","production")),
    }
    (LAB / "demo-result.json").write_text(json.dumps(report, indent=2))
    for name, result in (("full", full),("limited",limited),("after", after),("lineage",lineage)):
        (LAB / ("response-" + name + ".json")).write_text(json.dumps(result, indent=2))
    print(json.dumps(report, indent=2))

if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fault", action="store_true", help="interrupt and restore the demo worker after a confirmed database write")
    main(parser.parse_args().fault)
