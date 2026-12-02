"""Maintainer helper. Refresh the four resolved inputs with Cargo in a temporary checkout."""
from pathlib import Path
from tempfile import TemporaryDirectory
import subprocess

from fixtures import LOCKS, REPOS, manifest

def resolve(repo, output):
    subprocess.run(["cargo", "generate-lockfile", "--manifest-path", str(repo / "Cargo.toml")], check=True)
    output.write_bytes((repo / "Cargo.lock").read_bytes())

if __name__ == "__main__":
    LOCKS.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory() as tmp:
        for scope in REPOS:
            repo = Path(tmp) / scope
            (repo / "src").mkdir(parents=True)
            (repo / "src/lib.rs").touch()
            (repo / "Cargo.toml").write_text(manifest(scope))
            resolve(repo, LOCKS / (scope + ".lock"))
        repo = Path(tmp) / "core"
        (repo / "Cargo.toml").write_text(manifest("core", True))
        resolve(repo, LOCKS / "core-fixed.lock")
