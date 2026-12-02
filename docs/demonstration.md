# A dependency fix and its deployment history

The demonstration starts with three Git repositories. `core` contains the shared `studio-auth` Rust crate. The `ledger` and `portal` services depend on it. Initially all three lockfiles resolve `ed25519-dalek` 1.0.1. The advisory catalog links that version to RUSTSEC-2022-0093 using the published affected range. Simulated release manifests identify which artifact was deployed and which team owns each service. Runtime exploitability is unknown. [RustSec advisory](https://rustsec.org/advisories/RUSTSEC-2022-0093.html)

## Measured run

Docker Desktop ran the Rust release image, ClickHouse and JetStream on one developer machine. Source revisions, the recovery sequence, and the returned production path are recorded in the [flagship output](../benchmarks/results/flagship.json).

| Check | Observation |
|---|---|
| Initial exposure for the full-access principal | 32 reachable entities and supporting paths |
| Same query with ledger access withheld | 21 reachable entities. Ledger IDs and source watermarks were absent. |
| MCP and revocation | MCP returned the same structured result as REST for the restricted user. Removing a disposable grant with that user's scopes caused the next request to return HTTP 401. |
| Source remediation | Commit `38b4b86573ba810da9723965399202fe7ad99909` changed core’s resolution to 2.1.1. The source component left the affected set. The old artifact and its production deployment remained visible. |
| Recovery | The worker wrote ownership transfer 143 and was killed before acknowledgment. JetStream delivered that sequence a second time. The durable acknowledged it 31.12 seconds after restart began, and the new owner was visible. |
| Rebuild | Replaying the superseded ownership record left the new owner in place. The incremental graph, replayed graph, and independent reconstruction matched across 153 nodes and 230 edges, including relationship evidence. The SHA-256 digest begins `b89a99a0a77feb31`. |
| Backup restore | A 427,609-byte ClickHouse Native archive restored in an isolated database. The ordered raw rows, including physical duplicates and insertion timestamps, matched the archived rows. Both digests begin `783aa2a51ac296fb`. |
| ClickHouse outage | Liveness returned 200 and readiness returned 503. The broker retained sequence 125 while storage was unavailable. After database restart, the queued observation and its generation were visible within 7.39 seconds. |
| Broker outage | Reads continued from the published graph. The worker accepted a new generation after JetStream restarted. Restart, publication and visible-state verification took 4.46 seconds. |

The measured source update took 2.16 seconds including CLI and container startup. Rebuilding the organization's three repositories and release observations took 9.10 seconds. These operations cover different work, and the measurements describe this local workflow.

The following connected observations remained in the response after the fix:

```text
RUSTSEC-2022-0093  ──affects────────▶ ed25519-dalek 1.0.1
core release 1    ──depends_on─────▶ ed25519-dalek 1.0.1
core deployment   ──deploys────────▶ core release 1
core deployment   ──runs_in────────▶ Production
```

The first edge carries the RustSec advisory as evidence with method `derived`. The next three carry release record evidence with `simulated: true`. The deployment lineage query returned the original build commit and excluded the unbuilt remediation commit. The later ownership transfer changed which team owned the service while preserving its release history.

## Repeat and inspect

Run `python scripts/demo.py --fault` after starting the Compose stack. Read `.lab/response-full.json`, `.lab/response-limited.json`, `.lab/response-after.json`, and `.lab/response-lineage.json` for complete query responses. The explorer supports the same workflow interactively. The Chromium smoke test also exercised authenticated search, artifact inspection, neighborhood rendering, evidence, freshness, and disconnect.

Run `python benchmarks/rest_latency.py` to measure the deployed API. The [REST workload results](../benchmarks/results/rest-latency.json) contain 25 requests per case with one and three concurrent callers, including HTTP and JSON parsing. These observations are separate from [Rust traversal profiling](performance-query.md) and [ClickHouse and worker measurements](performance-storage.md).
