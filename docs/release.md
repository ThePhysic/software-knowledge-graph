# Release notes

The `0.1.0` workspace includes an incremental Git/Cargo and GitLab indexer, versioned ClickHouse storage, JetStream workers, a typed graph query engine, an authenticated REST and MCP service, an explorer and an operator CLI.

- Try the [public recorded explorer](https://thephysic.github.io/software-knowledge-graph/) for a dependency-remediation walkthrough with four real API responses from controlled fixtures. [Capture revision and report](demo/data/capture.json)
- Build the [local evaluation stack](quickstart.md) for live credentials, scoped traversal and crash recovery. Source-level changes, built artifacts and deployment observations keep separate revisions and provenance.
- Inspect the [measured workload and failure evidence](demonstration.md) and the benchmark methods for [Rust traversal](performance-query.md) and [ClickHouse and worker indexing](performance-storage.md). The published values apply to the documented single-host workloads.

The Docker base and core service images are pinned by digest. Host Rust and CI use `rust-toolchain.toml`, and Rust builds use `Cargo.lock` with `--locked`. The runtime image installs Debian packages from configured apt repositories. Optional observability images are version-tagged. These inputs support repeatable evaluation without claiming byte-for-byte image reproducibility.

GitHub Actions publishes a short-lived `flagship-report` artifact containing only the JSON summary from CI’s controlled fixture run. Live credentials, policies, archives and raw logs stay local to the run. GitHub Pages receives only the files under `docs/demo/`. To serve the same assets locally, run `python -m http.server 8081 --bind 127.0.0.1 --directory docs/demo` and open the loopback URL.

The [evaluation license](../LICENSE) covers local inspection and execution of project code. Third-party packages retain their own terms. The [social preview](demo/social-preview.png) is a 1280 × 640 PNG and is wired into the recorded demo’s Open Graph metadata.
