"""Initialize local-only credentials once. Run from the repository root."""
import hashlib
from contextlib import contextmanager
import json
import os
from pathlib import Path
import secrets
from tempfile import mkstemp

ROOT = Path(__file__).resolve().parents[1]
LAB = ROOT / ".lab"


def digest(value):
    return hashlib.sha256(value.encode()).hexdigest()

@contextmanager
def setup_lock():
    # An OS lock is released on process death. Other initializers must see the
    # same token set and must never replace an existing installation's grants.
    with (LAB / ".bootstrap.lock").open("a+b") as lock:
        if os.name == "nt":
            import msvcrt
            lock.seek(0)
            msvcrt.locking(lock.fileno(), msvcrt.LK_LOCK, 1)
        else:
            import fcntl
            fcntl.flock(lock, fcntl.LOCK_EX)
        yield


def atomic_text(path, text, mode=0o600):
    fd, filename = mkstemp(dir=path.parent)
    tmp = Path(filename)
    try:
        with os.fdopen(fd, "w", encoding="utf-8", newline="\n") as file:
            file.write(text)
            file.flush()
            os.fsync(file.fileno())
        tmp.chmod(mode)
        tmp.replace(path)
    finally:
        tmp.unlink(missing_ok=True)


def main():
    LAB.mkdir(exist_ok=True, mode=0o700)
    if os.name == "posix":
        LAB.chmod(0o700)
    with setup_lock():
        initialize()


def initialize():
    assets = [LAB / path for path in ("policy/policy.json", "tokens.json", "metrics-token",
                                      "database/reader.xml")]
    journal = LAB / ".bootstrap.pending.json"
    if (ROOT / ".env").exists():
        missing = [str(path.relative_to(ROOT)) for path in assets if not path.is_file()]
        if missing:
            raise SystemExit("Restore missing bootstrap files for the existing .env: " + ", ".join(missing))
        journal.unlink(missing_ok=True)
        print("Using existing local credentials.")
        return
    if not journal.exists() and any(path.exists() for path in assets):
        raise SystemExit("Existing credential files were found without .env. Restore the matching .env.")
    for subdir in ("policy", "input", "database"):
        (LAB / subdir).mkdir(exist_ok=True)
    if journal.is_file():
        keys = json.loads(journal.read_text())
    else:
        keys = {name: secrets.token_hex(32) for name in
                ("full", "limited", "outsider", "CH_PASSWORD", "READ_PASSWORD", "BUS_TOKEN", "metrics", "GRAFANA_PASSWORD")}
        atomic_text(journal, json.dumps(keys))
    principals = [
        {"token_sha256": digest(keys[name]), "tenant": tenant, "scopes": scopes}
        for name, tenant, scopes in [
            ("full", "studio", ["advisories", "ledger", "portal", "core"]),
            ("limited", "studio", ["advisories", "portal", "core"]),
            ("outsider", "other", ["advisories", "ledger", "portal", "core"])]
    ]
    atomic_text(LAB / "policy/policy.json", json.dumps({"principals": principals}, indent=2), 0o644)
    atomic_text(LAB / "tokens.json", json.dumps({k: keys[k] for k in ("full", "limited", "outsider")}))
    atomic_text(LAB / "metrics-token", keys["metrics"], 0o644)
    # API has exactly one SELECT grant and no write or DDL grant.
    atomic_text(LAB / "database/reader.xml",
        "<clickhouse><users><graph_reader><password_sha256_hex>" + digest(keys["READ_PASSWORD"])
        + "</password_sha256_hex><networks><ip>::/0</ip></networks><profile>default</profile>"
        "<quota>default</quota><grants><query>GRANT SELECT ON graph.graph_observations_v1</query>"
        "</grants></graph_reader></users></clickhouse>", 0o644)
    env = {k: keys[k] for k in ("CH_PASSWORD", "READ_PASSWORD", "BUS_TOKEN", "GRAFANA_PASSWORD")}
    env["METRICS_HASH"] = digest(keys["metrics"])
    atomic_text(ROOT / ".env", "".join(f"{k}={v}\n" for k, v in env.items()))
    journal.unlink()
    print("Local credentials created. Explorer tokens are in .lab/tokens.json.")


if __name__ == "__main__":
    main()
