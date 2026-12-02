# Storage, delivery and recovery

## Publication and identity

An event is a complete snapshot of one producer-owned `(tenant, scope, partition)` at a positive source version. The producer assigns versions in authoritative order and retains the same ID, timestamp and payload on retry. Disjoint partitions can advance independently. A source that rebases its history needs a new monotonic observation version. A Git commit timestamp alone cannot provide that ordering.

One ClickHouse row contains the complete partition. Graph nodes are an array of named tuples with a typed kind and a property map. Edge tuples carry both IDs, relationship kind, evidence coordinates, provenance method and a simulation flag. This co-location makes a single snapshot the minimum publication unit. A tombstone is a newer empty snapshot. Each participating source can reconcile its latest authoritative snapshot, including explicit empty snapshots for deleted partitions.

The initial migration is `crates/pipeline/sql/001_observations.sql`. It creates `graph_observations_v1` in the configured existing database. Plain MergeTree, sorted by tenant, scope, partition, version and digest, supports pruning by authorization scope and versioned reads. Keeping the default physical partition limits small-part amplification from numerous low-volume tenants. A single batched JSONEachRow insert can carry up to 64 snapshots; each is bounded to 768 KiB before publication. ClickHouse compresses the separated tuple subcolumns independently. Larger observations require producer-owned partitions with explicit deletion of discontinued shards.

For each authorized partition the reader selects the greatest source version. SHA-256 of the canonical Rust serialization distinguishes different payloads with the same version. Duplicate rows remain physically possible. If the latest version has two different digests, the scoped graph read fails and the operator must reconcile a higher source version. A later valid snapshot supersedes a historical conflict. This decision happens in the query, so results do not depend on background part merges. Concurrent duplicate/reordered writers use the same rule. Multiple partitions may contain the same node only when the node agrees. The domain layer detects conflicting definitions and defers relationships whose endpoints have yet to appear.

## Read cost and freshness

Node and edge keys use canonical percent-encoded UTF-8. Producers can preflight normalized snapshots with `graph_pipeline::validate_for_publish`. It uses the same size check as publication and storage, including default properties filled in during decoding. If a custom producer previously wrote an invalid encoded key, reconcile its owning partition with a corrected higher version.

The current implementation hydrates the latest snapshots of a user's permitted scopes using a single SELECT. This gives each graph query a consistent table snapshot and a vector of source-partition watermarks. The bounded in-memory traversal can reuse its forward and reverse adjacency maps within that graph. A second query may observe newer partitions. The model provides no globally simultaneous source checkpoint or read-after-publish guarantee. Broker acknowledgment of publication means the event was retained; consumer acknowledgment follows storage success. A graph watermark describes visible source versions and source observation times. Source downtime, missed events and quarantined events can leave the graph stale even after the broker backlog reaches zero.

The read path checks tenant and allowed scopes before reading graph rows. SQL values are bound parameters. Empty scope lists return an empty graph. Reads allow at most 256 requested scopes, 4,096 current partitions and 16 MiB of HTTP output. ClickHouse has limits of 2 million source rows, 512 MiB of bytes read, eight seconds of execution and 256 MiB of query memory. Limit violations fail the whole read. A graph too large for these budgets calls for ClickHouse-backed frontier lookups or a validated scope-specific cache. Dense multi-hop traversals and high-frequency full replacement of large partitions increase CPU and storage costs. This implementation retains version history in ClickHouse and exposes the current projection to clients.

## Broker and worker

The file-backed `GRAPH_EVENTS_V1` stream holds subjects `graph.events.v1.<sha256(tenant)>.<sha256(scope)>`. Source connectors operate under service identities. The worker validates the envelope against its subject before any storage write. Native NATS permissions can restrict source-specific publishers to the allowed subject hashes. A trusted bootstrap identity can provision streams before provisioning accounts with narrow stream lookup and publish rights. Transport authentication accepts a service token from the environment or a secret-mounted file. Use `tls://` for connections outside the isolated local network. JWT/NKey `.creds` files require a signer dependency excluded from this build; setting `NATS_CREDENTIALS` causes startup to fail before connecting. Restrict the dedicated quarantine subject and stream API to infrastructure operators because quarantined payloads may contain source text.

The explicit-ack durable `graph-index-v1` has at most 128 unacknowledged deliveries. Each worker pulls one batch at a time, capped at 4 MiB. Replica workers share the durable. On connection the client checks that pre-existing streams preserve the configured subject, file storage, limit retention, refusal at capacity, message-size ceiling and publication acknowledgments. The worker checks its durable's delivery policy, filter, explicit acknowledgments, pending limit and unlimited redelivery. An incompatible broker resource fails startup and requires operator correction.

ClickHouse writes precede broker-confirmed acknowledgments. Connection loss, process exit, or partial acknowledgment can duplicate writes. Transport failures resume from the durable cursor. Storage errors negatively acknowledge deliveries with a capped exponential delay. On a failed multi-row batch, a delivery at the retry limit gets an independent insert. Only rows still failing that insert go to quarantine. The worker publishes the original bytes to `GRAPH_QUARANTINE_V1`, waits for its storage acknowledgment, then acknowledges the original. Invalid data goes directly to quarantine. If recording quarantine fails, the original remains eligible for redelivery and healthy siblings can still commit. The DLQ message ID incorporates the original publication time and stream sequence to coalesce immediate retries. Repeated copies outside the broker deduplication window are possible.

By default each stream retains data for seven days, up to 512 MiB. Reaching the byte limit refuses new publications; reaching the age limit expires old records independently of consumer progress. Configure retention for the worst outage plus catch-up window. Loss of a single-node broker's volume requires authoritative source resynchronization. An operator can replay one retained event or a valid quarantined event by sequence; incorrect source metadata requires a corrected authoritative snapshot. ClickHouse history has no automatic TTL. Archive and test restoration before adopting a pruning policy that preserves a latest snapshot or tombstone for every retained partition.

## Operator settings

| Variable | Default | Use |
| --- | --- | --- |
| `CLICKHOUSE_URL`, `CLICKHOUSE_DATABASE` | `http://127.0.0.1:8123`, `default` | HTTP(S) endpoint and existing database |
| `CLICKHOUSE_USER`, `CLICKHOUSE_PASSWORD` | `default`, empty | Database service credentials passed via HTTP authorization |
| `NATS_URL` | `nats://127.0.0.1:4222` | NATS or TLS URL |
| `NATS_TOKEN` or `NATS_TOKEN_FILE` | unset | One service token, directly or via a UTF-8 secret file up to 16 KiB with an optional final newline |
| `GRAPH_BATCH_SIZE` | 16 | Pull at most 1–64 events per insert |
| `GRAPH_WRITE_ATTEMPTS` | 8 | Quarantine after 1–100 failed delivery attempts |
| `GRAPH_ACK_WAIT_SECONDS` | 30 | Ack deadline on creation of the durable, 1–300 seconds |
| `GRAPH_ACK_DELAY_MS` | 0 | Lab experiment delaying acknowledgment after insertion, 0–15000 milliseconds |

Connection URLs must contain no embedded credentials. In a production deployment use isolated service networks and TLS. Grant the serving identity SELECT only; give the worker INSERT and migration/bootstrap its own DDL privileges. Worker startup calls idempotent table initialization, so a deployment with split DDL privileges must prepare the table and arrange a worker role that can perform the initialization. Keep global broker status and replay controls accessible only to operators. `operator_status` exposes pending, unacknowledged and outstanding redelivered messages, ack-floor sequence, and retained quarantine count. Redelivered here measures the broker's current outstanding count. Per-event logs include the delivery attempt for cumulative recovery evidence. Structured logs exclude raw failed records.

## Exercises and recovery

- For growing lag, inspect `pending`, `ack_pending`, ClickHouse latency, worker restarts and available disk. Increase workers or batch size within measured limits. Sustained write errors can send batches to quarantine. After restoring storage, validate and replay affected records, then reconcile with the source.
- For conflicting latest versions, compare authoritative state with the stored version/digest groups under the affected scope. Correct version assignment and send a higher version. Advancing a version without re-reading the source would hide the inconsistency.
- For a quarantine alert, inspect the restricted headers `Graph-Original-Subject`, `Graph-Source-Sequence` and `Graph-Reason`. Record the problem before replay. Correct invalid envelopes at the connector. Retain the diagnostic copy until the retention window expires.
- For a lost-ack experiment, start the worker with an artificial delay. Match the log `index write committed before acknowledgment` for the published stream sequence, stop the worker, then restart it with zero delay. Confirm that the same stream sequence is committed with `deliveries >= 2`, the durable drains and the visible graph equals a clean reconstruction.
- For a clean storage rebuild use a fresh dedicated database and isolated broker consumer, restore authoritative snapshots and replay retained events including tombstones. Compare logical partition watermarks plus sorted nodes, edges and evidence. A stream shorter than the historical snapshot set cannot reconstruct missing partitions on its own.
- Before a database schema migration, restore a backup in an isolated database, apply the versioned schema, verify both the old reader and intended new reader, then rehearse replay. Preserve the old table until the new projection has passed graph comparisons. To physically erase a tenant, stop its source, purge its retained stream subjects and quarantined copies under the operator account, delete its ClickHouse rows, and verify completion of ClickHouse mutations and backup-retention obligations before resuming.

Run the integration checks with the project services available:

```sh
cargo test -p graph-pipeline -- --ignored --nocapture
```

The broker test uses a unique tenant and short-lived test durable. It disconnects after an actual ClickHouse write, waits for redelivery, and checks one logical result. It also verifies durable quarantine of a malformed record. The storage test checks an exact round trip of typed nodes, edge evidence, and properties, isolation, duplicate and out-of-order insertion, conflict detection, tombstone publication and clean-rebuild agreement.

[ClickHouse HTTP interface](https://clickhouse.com/docs/interfaces/http) · [ClickHouse MergeTree](https://clickhouse.com/docs/engines/table-engines/mergetree-family/mergetree) · [JetStream consumers](https://docs.nats.io/nats-concepts/jetstream/consumers)
