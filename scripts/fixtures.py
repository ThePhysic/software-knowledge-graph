"""Create deterministic Git histories and local-only, synthetic build/deployment records."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
from urllib.parse import quote

ROOT = Path(__file__).resolve().parents[1]
INPUT = ROOT / ".lab/input"
LOCKS = ROOT / "fixtures/locks"
REPOS = ("core", "ledger", "portal")
DATE = "2025-03-01T12:00:00Z"
ADVISORY = "RUSTSEC-2022-0093"
ADVISORY_URL = f"https://rustsec.org/advisories/{ADVISORY}.html"


def run_git(repo, *args):
    env = dict(os.environ, GIT_AUTHOR_DATE=DATE, GIT_COMMITTER_DATE=DATE,
               GIT_AUTHOR_NAME="Graph Fixture", GIT_AUTHOR_EMAIL="fixture@example.invalid",
               GIT_COMMITTER_NAME="Graph Fixture", GIT_COMMITTER_EMAIL="fixture@example.invalid")
    return subprocess.check_output(["git", "-c", "commit.gpgsign=false", "-c", "core.autocrlf=false",
                                    "-C", str(repo), *args], env=env, text=True).strip()


def manifest(scope, fixed=False):
    name = "studio-auth" if scope == "core" else f"studio-{scope}"
    dependency = ('ed25519-dalek = "=2.1.1"' if fixed else 'ed25519-dalek = "=1.0.1"') if scope == "core" else 'studio-auth = { path = "../core" }'
    return f'[package]\nname = "{name}"\nversion = "0.1.0"\nedition = "2021"\n\n[dependencies]\n{dependency}\n'


def build_checkout(repo, scope):
    repo.mkdir()
    run_git(repo, "init", "-q", "-b", "main")
    (repo / "src").mkdir()
    (repo / "src/lib.rs").write_bytes(b'pub const SERVICE: &str = env!("CARGO_PKG_NAME");\n')
    (repo / "Cargo.toml").write_bytes(manifest(scope).encode())
    (repo / "Cargo.lock").write_bytes((LOCKS / f"{scope}.lock").read_bytes().replace(b"\r\n", b"\n"))
    run_git(repo, "add", "Cargo.toml", "Cargo.lock", "src/lib.rs")
    run_git(repo, "commit", "-qm", "Record initial dependency resolution")
    run_git(repo, "tag", "baseline")
    if scope == "core":
        (repo / "Cargo.toml").write_bytes(manifest(scope, True).encode())
        (repo / "Cargo.lock").write_bytes((LOCKS / "core-fixed.lock").read_bytes().replace(b"\r\n", b"\n"))
        run_git(repo, "add", "Cargo.toml", "Cargo.lock")
        run_git(repo, "commit", "-qm", "Upgrade signing dependency to the patched major release")
        run_git(repo, "tag", "remediation")


def make_repos():
    revisions = {}
    repos = INPUT / "repos"
    repos.mkdir(exist_ok=True, parents=True)
    for scope in REPOS:
        repo = repos / scope
        if not repo.exists():
            with TemporaryDirectory(dir=repos) as staging:
                ready = Path(staging) / scope
                build_checkout(ready, scope)
                try:
                    ready.rename(repo)
                except OSError:
                    # Another initializer can publish its completed checkout first.
                    if not repo.is_dir():
                        raise
        revisions[scope] = run_git(repo, "rev-parse", "baseline^{commit}")
    return revisions


def node_id(scope, kind, key):
    return scope + "/" + kind + "/" + quote(key, safe="")


def node(scope, kind, key, label):
    return dict(id=node_id(scope, kind, key), kind=kind, label=label, properties={})


def package(scope):
    return node_id(scope, "package_version", "cargo:crates.io:ed25519-dalek@1.0.1")


def event(tenant, scope, partition, version, nodes, edges):
    row = dict(schema_version=1, tenant=tenant, scope=scope, partition=partition, version=version,
               event_id="", occurred_at=DATE, nodes=nodes, edges=edges)
    row["event_id"] = hashlib.sha256(json.dumps(row, sort_keys=True).encode()).hexdigest()
    return row


def supplementary(tenant, version, revisions, *, handoff_version=None):
    finding = node("advisories", "security_finding", ADVISORY, ADVISORY)
    finding["properties"] = {"package": "ed25519-dalek", "patched": ">=2", "source": ADVISORY_URL}
    result = [event(tenant, "advisories", "rustsec", version, [finding], [])]
    for scope in REPOS:
        commit = revisions[scope]
        def proof(locator, source="demo-release-record", simulated=True):
            return dict(source=source, revision=commit, locator=locator, method="observed", simulated=simulated)
        def edge(a, kind, b, locator):
            return dict(from_id=a, kind=kind, to=b, evidence=proof(locator))

        asset = node(scope, "artifact", "release-1", scope + " release 1")
        deploy = node(scope, "deployment", "release-1", scope + " deployment")
        env = node(scope, "environment", "production", "Production")
        pipeline = node(scope, "pipeline", "build-1", scope + " pipeline")
        handoff = scope == "core" and handoff_version is not None
        team = (node(scope, "team", "release-engineering", "Release engineering") if handoff
                else node(scope, "team", "owners", scope.title() + " maintainers"))
        service = node(scope, "service", "runtime", scope + " service")
        component = node_id(scope, "component", "Cargo.toml")
        # The simulated release inventory independently identifies the locked version.
        # Copying the node from the running graph would make it an input to its own rebuild test.
        pkg = dict(id=package(scope), kind="package_version", label="ed25519-dalek 1.0.1",
                   properties=dict(name="ed25519-dalek", version="1.0.1", ecosystem="cargo",
                                   source="crates.io", state="locked"))
        edges = [
            edge(asset["id"], "depends_on", pkg["id"], "simulated artifact inventory"),
            edge(pipeline["id"], "builds", asset["id"], "simulated build result"),
            edge(pipeline["id"], "references", node_id(scope, "commit", commit), "simulated pipeline source"),
            edge(deploy["id"], "deploys", asset["id"], "simulated release manifest"),
            edge(deploy["id"], "runs_in", env["id"], "simulated environment record"),
            edge(service["id"], "references", asset["id"], "simulated deployed service"),
            edge(service["id"], "owned_by", team["id"], "simulated ownership record"),
            edge(component, "owned_by", team["id"], "simulated ownership record"),
        ]
        if scope != "core":
            edges.append(edge(component, "depends_on", node_id("core", "component", "Cargo.toml"),
                              "demo mapping of path ../core to the shared source checkout"))
            edges[-1]["evidence"]["method"] = "derived"
        affected = edge(finding["id"], "affects", pkg["id"], ADVISORY_URL)
        affected["evidence"] = dict(source="rustsec", revision=ADVISORY, locator=ADVISORY_URL,
                                    method="derived", simulated=False)
        edges.append(affected)
        for e in edges:
            e["from"] = e.pop("from_id")
        if handoff:
            for relationship in edges:
                if relationship["kind"] == "owned_by":
                    relationship["evidence"] = dict(source="demo-ownership-register",
                        revision="release-handoff-2", locator="simulated transfer to Release engineering",
                        method="observed", simulated=True)
        result.append(event(tenant, scope, "release:1", handoff_version if handoff else version,
                            [asset, deploy, env, pipeline, team, service, pkg], edges))
    return result
