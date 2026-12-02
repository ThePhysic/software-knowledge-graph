"""Run the flagship workflow on this project's local Compose stack."""
import argparse
import hashlib
import json
from functools import cache
from pathlib import Path
import secrets
from tempfile import NamedTemporaryFile, TemporaryDirectory
import subprocess
import time
import urllib.request
from urllib.error import HTTPError
from bootstrap import atomic_text
from fixtures import ADVISORY, INPUT, REPOS, ROOT, make_repos, node_id, package, supplementary

SCOPES = ["advisories", *REPOS]
FINDING = node_id("advisories", "security_finding", ADVISORY)
LAB = ROOT / ".lab"


def compose(*args, env=None, capture=True):
    return subprocess.run(["docker", "compose", *args], cwd=ROOT, env=env, check=True,
                          text=True, stdout=subprocess.PIPE if capture else None).stdout


def admin(*args):
    return json.loads(compose("run", "--rm", "--no-deps", "-T", "admin", *map(str, args)))


@cache
def base_url():
    # Compose also reads SKG_PORT from .env; the Python process may not have that variable.
    return loopback_url(compose("port", "api", "8080"))


def loopback_url(binding):
    host, port = binding.strip().rsplit(":", 1)
    if host not in {"127.0.0.1", "[::1]"} or not port.isdecimal():
        raise RuntimeError("Expected the demo API to be published on loopback")
    return f"http://{host}:{int(port)}"


def export(tenant):
    return admin("export", "--tenant", tenant, "--scopes", ",".join(SCOPES))


def call(token, endpoint, body, *, base=None):
    headers = {"Authorization": "Bearer " + token, "Content-Type": "application/json",
               "Accept": "application/json, text/event-stream", "MCP-Protocol-Version": "2025-06-18"}
    req = urllib.request.Request((base or base_url()) + endpoint, json.dumps(body).encode(), headers=headers)
    with urllib.request.urlopen(req, timeout=20) as res:
        return json.load(res)


def query(token, op, **kwargs):
    return call(token, "/v1/graph/query", dict(op=op, **kwargs))


def ids(result):
    verify(not result["truncated"], "demo graph query was truncated")
    return {hit["node"]["id"] for hit in result["matches"]}

def verify(condition, message):
    if not condition:
        raise AssertionError(message)


def sync(tenant, scope, rev, generation, reconcile=False):
    args = ["sync-git", "--repo", "/input/repos/" + scope, "--tenant", tenant, "--scope", scope,
            "--revision", rev, "--version", str(generation)]
    return admin(*args, *(["--reconcile"] if reconcile else []))


def publish(rows, wait=True):
    with NamedTemporaryFile(mode="w", dir=INPUT, suffix=".json", delete=False) as output:
        path = Path(output.name)
        json.dump(rows, output)
    try:
        # The non-root admin container reads this file from its private bind mount.
        path.chmod(0o644)
        return admin("publish", "/input/" + path.name, *(["--wait"] if wait else []))
    finally:
        path.unlink(missing_ok=True)


def logical_hash(graph):
    # The tenant belongs to the storage key. These are the visible node + edge contents.
    return hashlib.sha256(json.dumps([graph["nodes"], graph["edges"]], sort_keys=True).encode()).hexdigest()


def verify_revocation(limited_token, body, expected):
    policy = json.loads((LAB / "policy/policy.json").read_text())
    key_hash = hashlib.sha256(limited_token.encode()).hexdigest()
    grant = next(p for p in policy["principals"] if p["token_sha256"] == key_hash)
    trial_token = secrets.token_hex(32)
    grant = dict(grant, token_sha256=hashlib.sha256(trial_token.encode()).hexdigest())
    name = "skg-revocation-" + secrets.token_hex(10)
    with TemporaryDirectory(dir=LAB, prefix="revocation-") as directory:
        folder = Path(directory)
        folder.chmod(0o755)  # Allow the container's unprivileged UID to read its policy.
        path = folder / "policy.json"
        atomic_text(path, json.dumps({"principals": [grant]}), 0o644)
        # Bind the directory so the reader sees atomic replacements of policy.json.
        try:
            compose("run", "--rm", "--detach", "--no-deps", "--name", name,
                    "--publish", "127.0.0.1::8080", "--volume", f"{folder}:/policy:ro", "api")
            binding = subprocess.check_output(["docker", "port", name, "8080/tcp"], text=True)
            url = loopback_url(binding)
            deadline = time.monotonic() + 45
            while True:
                try:
                    with urllib.request.urlopen(url + "/ready", timeout=3):
                        break
                except OSError:
                    if time.monotonic() >= deadline:
                        raise TimeoutError("isolated revocation API did not become ready")
                    time.sleep(0.25)
            verify(call(trial_token, "/v1/graph/query", body, base=url) == expected,
                   "isolated grant differs from its source")
            atomic_text(path, json.dumps({"principals": []}), 0o644)
            try:
                call(trial_token, "/v1/graph/query", body, base=url)
            except HTTPError as e:
                verify(e.code == 401, f"revocation returned HTTP {e.code}")
            else:
                raise AssertionError("revoked token succeeded")
        finally:
            # Also clean up if Compose was interrupted while starting the named container.
            cleanup = subprocess.run(["docker", "rm", "--force", name], capture_output=True, text=True)
            if cleanup.returncode and "No such container" not in cleanup.stderr:
                cleanup.check_returncode()


def main(fault=False):
    revisions = make_repos()
    tokens = json.loads((LAB / "tokens.json").read_text())
    shadow = "demo-rebuild-" + secrets.token_hex(6)
    gen = 1 + max((w["version"] for w in export("studio")["watermarks"]), default=0)
    begin = time.monotonic()
    for scope in REPOS:
        sync("studio", scope, "baseline", gen)
    rows = supplementary("studio", gen, revisions)
    seq = publish(rows)["stream_sequences"]
    options = dict(start=FINDING, depth=9, limit=200)
    full = query(tokens["full"], "exposure", **options)
    limited = query(tokens["limited"], "exposure", **options)
    verify(node_id("ledger", "deployment", "release-1") in ids(full), "full user is missing the ledger deployment")
    verify(node_id("core", "component", "Cargo.toml") in ids(full), "initial source exposure missing")
    verify("ledger/" not in json.dumps(limited), "restricted response included a ledger ID")
    verify("ledger" not in {w["scope"] for w in limited["freshness"]}, "restricted watermark leaked")
    verify(not ids(query(tokens["outsider"], "search", text="studio")), "cross-tenant search returned data")
    path = "/mcp"
    handshake = call(tokens["limited"], path, {"jsonrpc": "2.0", "id": 1, "method": "initialize",
                     "params":{"protocolVersion":"2025-06-18", "capabilities":{},
                               "clientInfo":{"name":"demo-client","version":"1"}}})
    verify(handshake["result"]["capabilities"]["tools"] is not None, "MCP tool negotiation failed")
    mcp = call(tokens["limited"], path, {"jsonrpc":"2.0","id":2,"method":"tools/call",
               "params":{"name":"get_security_exposure","arguments":options}})["result"]
    verify(mcp["structuredContent"] == limited and not mcp["isError"], "MCP and REST grants disagree")
    verify_revocation(tokens["limited"], dict(op="exposure", **options), limited)
    start = time.monotonic()
    updated = sync("studio", "core", "remediation", gen + 1)
    incremental_seconds = time.monotonic() - start
    after = query(tokens["full"], "exposure", **options)
    verify(node_id("core", "component", "Cargo.toml") not in ids(after), "fixed source still reported as affected")
    for scope in ("core", "ledger"):
        verify(node_id(scope, "deployment", "release-1") in ids(after), f"deployed exposure lost for {scope}")
    dependencies = query(tokens["full"], "dependencies", start=node_id("core","component","Cargo.toml"), depth=1)
    verify(package("core") not in ids(dependencies), "removed dependency still attached to source")
    verify(node_id("core","package_version","cargo:crates.io:ed25519-dalek@2.1.1") in ids(dependencies),
           "patched resolved version missing")
    lineage = query(tokens["full"], "lineage", start=node_id("core","deployment","release-1"), depth=6, limit=200)
    verify(node_id("core","commit",revisions["core"]) in ids(lineage), "deployed commit missing")
    verify(node_id("core","commit",updated["commit"]) not in ids(lineage), "lineage included an unbuilt commit")
    handoff = next(row for row in supplementary("studio", gen, revisions, handoff_version=gen+2)
                   if row["scope"] == "core")
    if fault:
        from recovery import crash_after_write
        recovery = crash_after_write(handoff)
    else:
        publish(handoff)
        recovery = None
    current = export("studio")
    old_owner, new_owner = (node_id("core", "team", key) for key in ("owners", "release-engineering"))
    verify(old_owner not in current["nodes"] and new_owner in current["nodes"], "handoff did not replace the owner")
    verify(any(edge["kind"] == "owned_by" and edge["to"] == new_owner for edge in current["edges"]),
           "handoff ownership edge missing")
    verify(any(w["scope"] == "core" and w["partition"] == "release:1" and
               w["version"] == gen+2 for w in current["watermarks"]), "wrong release watermark after handoff")
    # Replay an old retained event after the fix and wait for its logical state.
    old_sequence = next(s for row, s in zip(rows, seq) if row["scope"] == "core")
    replay_seq = admin("replay", old_sequence)["stream_sequence"]
    deadline = time.monotonic() + 75
    while admin("status")["ack_floor_stream_sequence"] < replay_seq:
        if time.monotonic() >= deadline:
            raise TimeoutError("duplicate event was not acknowledged")
        time.sleep(0.25)
    duplicate_hash = logical_hash(export("studio"))
    start = time.monotonic()
    for scope in REPOS:
        sync(shadow, scope, "remediation" if scope=="core" else "baseline", gen + (scope=="core"), True)
    publish(supplementary(shadow, gen, revisions, handoff_version=gen+2))
    rebuilt = export(shadow)
    rebuild_seconds = time.monotonic()-start
    verify(logical_hash(current) == duplicate_hash == logical_hash(rebuilt),
           "incremental, replayed and independently rebuilt graphs differ")
    report = {
        "finding":ADVISORY, "generation":gen, "baseline_commits":revisions,
        "remediation":updated, "new_owner":new_owner, "removed_owner":old_owner,
        "full_matches":len(ids(full)), "limited_matches":len(ids(limited)),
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
