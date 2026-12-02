"""Back up one demo tenant's ClickHouse observations and verify an isolated restore."""
from pathlib import Path
import hashlib
import secrets
import subprocess
from fixtures import ROOT

CMD = ["docker", "compose", "exec", "-T", "clickhouse", "clickhouse-client", "--query"]
TABLE = "graph.graph_observations_v1"


def query(sql, **kwargs):
    return subprocess.run([*CMD, sql], cwd=ROOT, check=True, **kwargs)


def main():
    target = "restore_drill_" + secrets.token_hex(8)
    backup = ROOT / ".lab" / (target + ".native")
    # Capture one statement snapshot. An operator should journal the source checkpoints
    # along with the archive to resume processing from a known boundary.
    with backup.open("xb") as stream:
        query(f"SELECT * FROM {TABLE} WHERE tenant='studio' ORDER BY ALL FORMAT Native", stdout=stream)
    if backup.stat().st_size == 0:
        raise SystemExit("The studio tenant has no source data. Run the demo first.")
    query(f"CREATE DATABASE {target}")
    try:
        query(f"CREATE TABLE {target}.observations AS {TABLE}")
        with backup.open("rb") as stream:
            query(f"INSERT INTO {target}.observations FORMAT Native", stdin=stream)
        # Re-serialize restored rows with a deterministic format independent of block boundaries.
        def signature(sql):
            return hashlib.sha256(query(sql, stdout=subprocess.PIPE).stdout).hexdigest()
        comparison = "SELECT * FROM {} WHERE tenant='studio' ORDER BY ALL FORMAT RowBinary"
        original = signature(comparison.format(TABLE))
        restored = signature(comparison.format(target + ".observations"))
        if original != restored:
            raise ValueError("Restore differs from current source. Rerun the drill with demo writes paused.")
        print(f"Restored {backup.stat().st_size} bytes, SHA-256 of ordered rows {restored}")
    finally:
        # This unique database was created by this invocation after a successful CREATE.
        query(f"DROP DATABASE {target} SYNC")


if __name__ == "__main__":
    main()
