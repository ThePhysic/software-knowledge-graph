"""Back up one demo tenant's ClickHouse observations and verify an isolated restore."""
import hashlib
import secrets
import subprocess
from fixtures import ROOT

CMD = ["docker", "compose", "exec", "-T", "clickhouse", "clickhouse-client", "--query"]
TABLE = "graph.graph_observations_v1"


def query(sql, **kwargs):
    return subprocess.run([*CMD, sql], cwd=ROOT, check=True, **kwargs)

def signature(command, stdin=None):
    digest = hashlib.sha256()
    with subprocess.Popen(command, cwd=ROOT, stdin=stdin, stdout=subprocess.PIPE) as process:
        for block in iter(lambda: process.stdout.read(1024 * 1024), b""):
            digest.update(block)
        if process.wait():
            raise subprocess.CalledProcessError(process.returncode, command)
    return digest.hexdigest()


def main():
    target = "restore_drill_" + secrets.token_hex(8)
    backup = ROOT / ".lab" / (target + ".native")
    # Capture one statement snapshot. An operator should journal the source checkpoints
    # along with the archive to resume processing from a known boundary.
    with backup.open("xb") as stream:
        query(f"SELECT * FROM {TABLE} WHERE tenant='studio' ORDER BY ALL FORMAT Native", stdout=stream)
    # Compare against the captured statement snapshot, even if ingestion continues.
    # Native block boundaries may change on restore; hash ordered row contents.
    local = ["docker", "compose", "exec", "-T", "clickhouse", "clickhouse-local",
             "--input-format", "Native", "--query", "SELECT * FROM table ORDER BY ALL FORMAT RowBinary"]
    if backup.stat().st_size == 0:
        raise SystemExit("The studio tenant has no source data. Run the demo first.")
    with backup.open("rb") as stream:
        original = signature(local, stream)
    if original == hashlib.sha256(b"").hexdigest():
        raise SystemExit("The archive contains no observations. Run the demo first.")
    query(f"CREATE DATABASE {target}")
    try:
        query(f"CREATE TABLE {target}.observations AS {TABLE}")
        with backup.open("rb") as stream:
            query(f"INSERT INTO {target}.observations FORMAT Native", stdin=stream)
        restored = signature([*CMD, f"SELECT * FROM {target}.observations ORDER BY ALL FORMAT RowBinary"])
        if original != restored:
            raise ValueError("Restored observations differ from the captured archive.")
        print(f"Restored {backup.stat().st_size} bytes, SHA-256 of ordered rows {restored}")
    finally:
        # This unique database was created by this invocation after a successful CREATE.
        query(f"DROP DATABASE {target} SYNC")


if __name__ == "__main__":
    main()
