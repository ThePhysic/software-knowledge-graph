"""Run the real storage workload in fresh, project-scoped Compose services."""
from pathlib import Path
import subprocess
import sys
import uuid


ROOT = Path(__file__).resolve().parents[2]


def main():
    subprocess.run([sys.executable, "scripts/bootstrap.py"], cwd=ROOT, check=True)
    results = ROOT / ".lab/benchmarks"
    results.mkdir(exist_ok=True)
    project = "skg-bench-" + uuid.uuid4().hex
    compose = ["docker", "compose", "-p", project]
    try:
        subprocess.run([*compose, "up", "-d", "--wait", "clickhouse", "jetstream"], cwd=ROOT, check=True)
        subprocess.run([*compose, "run", "--rm", "--no-deps", "-T", "-v", f"{results}:/results",
                        "verify", "sh", "-ec",
                        "cargo build --locked --release -p graph-pipeline --example storage-workload && "
                        "python3 benchmarks/storage/measure.py --output /results/storage.json"],
                       cwd=ROOT, check=True)
    finally:
        subprocess.run([*compose, "down", "--volumes"], cwd=ROOT, check=True)
    print(f"Measurements saved to {results / 'storage.json'}")


if __name__ == "__main__":
    main()
