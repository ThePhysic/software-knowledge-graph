# A dependency fix and its deployment history

The demonstration starts with three Git repositories. `core` contains the shared `studio-auth` Rust crate. The `ledger` and `portal` services depend on it. Initially all three lockfiles resolve `ed25519-dalek` 1.0.1. The advisory catalog links that version to RUSTSEC-2022-0093 using the published affected range. Simulated release manifests identify which artifact was deployed and which team owns each service. Runtime exploitability is unknown. [RustSec advisory](https://rustsec.org/advisories/RUSTSEC-2022-0093.html)

## Measured run

Docker Desktop ran the Rust release image, ClickHouse and JetStream on one developer machine. Source revisions, the recovery sequence, and the returned production path are recorded in the [flagship output](../benchmarks/results/flagship.json).

| Check | Observation |
|---|---|
| Initial exposure for the full-access principal | 32 reachable entities and supporting paths |
| Same query with ledger access withheld | 21 reachable entities. Ledger IDs and source watermarks were absent. |
| MCP and revocation | MCP returned the same structured result as REST. Removing the limited principal immediately produced HTTP 401. |
| Source remediation | Commit `38b4b86573ba810da9723965399202fe7ad99909` changed core’s resolution to 2.1.1. The source component left the affected set. The old artifact and its production deployment remained visible. |
| Recovery | The worker wrote sequence 19, was killed before acknowledgment, and committed the redelivered sequence with delivery count 2. The durable acknowledged it 31.92 seconds after the restart began. |
| Rebuild | Incremental, replayed, and clean rebuild outputs matched across 153 nodes and 230 edges, including all returned relationship evidence. The SHA-256 digest begins `c6106d94add6194b`. |
| Backup restore | A 105,341-byte ClickHouse Native archive restored in an isolated database. Ordered raw rows, including physical duplicates and insertion timestamps, reproduced the source digest. |
| ClickHouse outage | Liveness returned 200 and readiness returned 503. The broker retained sequence 35 while storage was unavailable. The committed observation was visible 6.71 seconds after database restart began. |
| Broker outage | Reads continued from the published graph. The worker accepted a new source generation after JetStream restarted. Restart, publication and visible-state verification took 4.69 seconds. |

The measured source update took 3.18 seconds including CLI/container startup. Rebuilding the organization's three repositories and its release observations took 12.01 seconds on this run. These operations cover different work and the numbers characterize this workflow only.

The following connected observations remained in the response after the fix:

```text
RUSTSEC-2022-0093  ──affects────────▶ ed25519-dalek 1.0.1
core release 1    ──depends_on─────▶ ed25519-dalek 1.0.1
core deployment   ──deploys────────▶ core release 1
core deployment   ──runs_in────────▶ Production
```

The first edge carries the RustSec advisory as evidence with method `derived`. The next three carry release record evidence with `simulated: true`. The build pipeline still references the original source commit. A new branch tip alone cannot replace those build and deployment records.

## Repeat and inspect

Run `python scripts/demo.py --fault` after starting the Compose stack. Read `.lab/response-full.json`, `.lab/response-limited.json`, `.lab/response-after.json`, and `.lab/response-lineage.json` for complete query responses. The explorer supports the same workflow interactively. The Chromium smoke test also exercised authenticated search, artifact inspection, neighborhood rendering, evidence, freshness, and disconnect.

Run `python benchmarks/rest_latency.py` to measure the deployed API. The [REST workload results](../benchmarks/results/rest-latency.json) contain 25 requests per case with one and three concurrent callers, including HTTP and JSON parsing. These observations are separate from [Rust traversal profiling](performance-query.md) and [ClickHouse and worker measurements](performance-storage.md).
