# Software Knowledge Graph

[![CI](https://github.com/ThePhysic/software-knowledge-graph/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/ThePhysic/software-knowledge-graph/actions/workflows/ci.yml)
[![Rust 1.94.1](https://img.shields.io/badge/Rust-1.94.1-B7410E)](rust-toolchain.toml)
[![NATS JetStream 2.11](https://img.shields.io/badge/NATS_JetStream-2.11-277C72)](compose.yaml)
[![ClickHouse 25.8](https://img.shields.io/badge/ClickHouse-25.8-BEA134)](compose.yaml)

**Trace a dependency fix from source to the release that’s still running.** Software Knowledge Graph turns Git and Cargo history, GitLab merge requests and pipelines, and structured observations into an incrementally maintained property graph. Engineers and agents can ask which services might be affected, what actually went into a build, and which observations support each answer.

[**Open the recorded explorer**](https://thephysic.github.io/software-knowledge-graph/) · [Run locally](#run-locally) · [Architecture](#architecture) · [Evidence and documentation](#evidence-and-documentation)

## A patched source revision and an older deployed release

The flagship scenario starts with three controlled Git repositories. Their Cargo lockfiles resolve `ed25519-dalek` 1.0.1, which matches a RustSec advisory. A new source commit moves the shared library to 2.1.1. The source goes out of scope for that finding, while the old artifact and its simulated production deployment stay in scope. Deployment lineage still resolves to the commit used by the build. The recorded explorer lets you examine the advisory, lockfile-derived graph, release evidence and exact commit. [Advisory](https://rustsec.org/advisories/RUSTSEC-2022-0093.html) · [Scenario and live screenshots](docs/demonstration.md)

![Live explorer showing 29 exposure results after the shared library was fixed, with the old resolved versions still reachable from the advisory](docs/media/explorer-exposure.png)

The initial exposure query returned **32 matches** with all repository scopes and **21** with ledger withheld. Restricted results omitted ledger paths and watermarks. MCP returned the same structured result as REST for the restricted principal. The public explorer displays those recorded responses side by side. Live authorization requires the local API. [Recorded responses](docs/demo/data) · [Authorization model](docs/api.md)

## Measured on a single host

| Experiment | Observed result |
|---|---|
| **Rust reverse-dependency traversal** | Median fresh-query time fell from **14.08 to 3.61 ms** in one comparison and **10.98 to 5.55 ms** in the other. Each query builds its scoped adjacency index and returns paths on an in-memory graph of 10,160 nodes and 10,080 edges. [Profile and method](docs/performance-query.md) |
| **ClickHouse latest-state query** | Median client time fell from **111.4 to 55.0 ms** and median tracked query memory from **38.8 to 13.8 MB** across 15 paired runs on 4,096 historical observations. Both plans returned identical data. [Storage method and raw results](docs/performance-storage.md) |
| **JetStream batch indexing** | At 64 partitions with one worker task, raising the cap from one to 16 rows cut median full-burst time to graph visibility from **638 to 109 ms**. Small partial batches can wait for the pull to expire. [Ingestion workload](docs/performance-storage.md#ingestion-publication-lag-and-incremental-changes) |

![ClickHouse comparison showing lower p50 client time and median tracked query memory with partition aggregation](docs/media/clickhouse.png)

In a clean-checkout crash drill, the worker wrote an ownership change to ClickHouse and was killed before acknowledging it. JetStream redelivered the same event, and the durable acknowledged it about **31 seconds** after restart began. An obsolete event replay preserved the new owner. The incremental graph and a clean rebuild matched across **153 nodes and 230 edges**, including relationship evidence. [Clean-run report](docs/demo/data/capture.json) · [Recovery and restore drills](docs/operations.md#verification-and-recovery)

## Architecture

```mermaid
flowchart LR
    G[Git and Cargo] --> P[Source connectors]
    L[GitLab merge requests and pipelines] --> P
    S[Structured source observations] --> P
    P --> J[NATS JetStream]
    J --> W[Rust index workers]
    W --> C[(ClickHouse versioned graph)]
    W --> D[Quarantine stream]
    C --> Q[Authorized Rust query engine]
    Q --> H[REST API]
    Q --> M[Read-only MCP]
    H --> U[Graph explorer and CLI]
```

- **Durable indexing.** JetStream delivers versioned observations. Workers acknowledge after ClickHouse commits, quarantine invalid input, and reconcile missed source changes. A newer version replaces a producer-owned partition. Readers resolve duplicates and outdated writes without waiting for background merges.
- **Scoped traversal.** The API derives the tenant and repository scopes from the authenticated principal. ClickHouse returns only those scopes, and traversal checks both endpoints at each hop. The API uses a SELECT-only database identity. REST and read-only MCP share the query engine.
- **Explicit limits.** Writes are atomic per partition. Queries expose the published source watermarks, bound traversal and identify partial output. The tested deployment is a single-host Compose stack. [Design decisions and deployment boundaries](docs/architecture.md)

## Run locally

Use Git, Python 3.10 or newer, and Docker with Compose v2. Allow about 4 GiB for Docker and 10 GiB free disk for image pulls and build caches as a starting point. The four running containers used about 524 MiB in an idle, populated lab. The first image build depends on network and hardware. The fault demonstration itself took about a minute on the verification machine.

```sh
python scripts/bootstrap.py
docker compose build api
docker compose up -d --no-build --wait
python scripts/demo.py --fault
```

Look for **Local credentials created** and a **Healthy** API. The final JSON includes `full_matches: 32`, `limited_matches: 21`, `post_fix_matches: 29`, and a recovery delivery count of 2. Stream sequences and timing vary. Open **http://localhost:8787**, enter the `full` token from `.lab/tokens.json`, and search for `RUSTSEC-2022-0093`. Try **Security exposure** at depth 9, then disconnect and repeat with the `limited` token. Keep `.env` and `.lab/` private. [Setup, troubleshooting and teardown](docs/quickstart.md)

## Evidence and documentation

| Topic | Where to look |
|---|---|
| Git, Cargo, GitLab and source reconciliation | [Connectors and verified public-source runs](docs/connectors.md) |
| Graph identity, versioning and delivery guarantees | [Architecture](docs/architecture.md) · [Storage and messaging](docs/storage.md) |
| REST query shapes, MCP tools, permissions and bounds | [API and MCP](docs/api.md) |
| Benchmark data and reproduction | [Rust traversal](docs/performance-query.md) · [ClickHouse and indexing](docs/performance-storage.md) · [End-to-end REST samples](benchmarks/results/rest-latency.json) |
| Failure recovery, metrics and traces | [Operator runbook](docs/operations.md) · [Measured demonstration](docs/demonstration.md) |
| Evaluation terms and release notes | [License](LICENSE) · [Release notes](docs/release.md) |
