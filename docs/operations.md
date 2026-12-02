# Operating the graph

## Deployment and access

Run the quickstart from the repository root. The default stack exposes the graph service only on the host loopback interface at port 8787. The broker, ClickHouse and their administrative ports stay within the Compose network. Container volumes retain source events and graph observations across restarts. The Rust processes use a read-only root filesystem, a non-root user, dropped capabilities and a writable temporary filesystem.

Bootstrap generates local credentials and digests. Keep `.env` and `.lab/` private. Mount the policy **directory** so that atomic replacement of the policy file takes effect immediately. A principal contains a token digest, tenant and list of resource scopes. For revocation, write an updated policy to a temporary sibling and atomically replace `policy.json`. Remove a scope to revoke repository access or remove the principal to revoke the credential. An unreadable or invalid policy denies access. Source permission updates must be reflected in this authoritative policy by the operator.

The worker's database identity owns the local ingest database. The query identity can select only the observations table. In a shared production network, use TLS, service-specific NATS accounts with subject permissions, a separate migration principal, and a dedicated secrets provider. The local bus token grants trusted operator access. Only authorized operators should be able to launch admin containers or access the Docker socket.

## Probes, metrics and traces

`/health` checks that the HTTP process can respond. `/ready` checks the authorization policy and usable ClickHouse schema. Broker unavailability stops new publications while previously indexed data can remain readable. Interpret a query's scoped watermarks alongside the authorized operator's broker status.

```sh
docker compose run --rm admin status
docker compose logs --tail 50 worker
```

Enable the optional observability profile by setting `SKG_OTLP=http://jaeger:4317` in the ignored `.env`, then running `docker compose --profile observe up -d`. Grafana at http://localhost:3301 uses the local `admin` account and generated `GRAFANA_PASSWORD` in `.env`. The **Software graph operations** dashboard charts requests, query failures, denials and latency. Prometheus scrapes with a separate metrics credential. View OTLP spans at http://localhost:16687. Request spans wrap storage and traversal, and producer trace context travels with JetStream deliveries. The benchmark reports and local dashboard reflect different workloads.

| Symptom | Inspect | Recovery |
|---|---|---|
| Backlog grows | Compare pending, ack-pending, worker logs, and resource saturation. Check ClickHouse readiness. | Restore the storage connection. Scale the worker on the same durable or adjust bounded batch size. Confirm ack floor advances. |
| Same event repeatedly fails | Inspect stream sequence, attempts and quarantine count as an operator. | Correct the source or schema, publish a newer valid snapshot, or replay a retained valid entry after fixing transient infrastructure. |
| Readiness drops or queries return 503 | Check policy readability, database grant, table schema, connectivity and logical version conflicts. | Repair policy or storage. For conflicts, reconcile the affected source with a higher generation. |
| Freshness stalls with no backlog | Compare actual source revision, source checkpoint and watcher logs. | Restore the source checkout or upstream access. Run an authorized full source reconciliation. |
| A release path is missing | Check endpoint visibility, publication vector, evidence source and availability of immutable artifact records. | Synchronize the owning scope. Supply an evidence-backed missing observation when available. |
| Queries are slow or truncated | Inspect query shape, degree, depth, response cap and ClickHouse read volume. | Narrow the start entity or relationship types. Use the storage benchmark to size the authorized working set. |
| Authorization errors grow | Compare the caller's current credential, tenant and exact policy scope grant. | Repair the authoritative mapping and recheck with both allowed and denied principals. |
| Missed events or stale relationships | Compare the Git checkpoint with the ref and review tombstones for removed sources. | Run `sync-git --reconcile` with the pinned authoritative revision and a new generation. Compare the result to a clean tenant rebuild. |

## Verification and recovery

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --all-targets
docker compose run --rm -T verify
python scripts/demo.py --fault
python scripts/outage_drill.py
python scripts/restore_drill.py
```

The recovery drill issues a SIGKILL to the demo worker only after a structured log confirms a ClickHouse write for the exact stream sequence. The restarted worker must see a second delivery and advance its durable acknowledgment floor. The demo checks the logical graph hash against a clean rebuild. Redelivery latency depends on the durable's configured acknowledgment deadline.

The restore drill captures the demo tenant in one ClickHouse query and saves the Native-format archive under `.lab`. A separate ClickHouse reader hashes sorted rows from the archive. The drill compares that digest with rows from the restored temporary database, so subsequent ingestion cannot affect verification. It removes the temporary database after the comparison. A production backup also needs durable stream and policy backups, source synchronization configuration, encrypted storage and off-host recovery testing. For retention settings, source deletion, schema migration and replay details see the [storage guide](storage.md).

For this local demonstration, an illustrative operating objective is a small, bounded graph query in under one second at p95 and recovery of a committed unacknowledged write within two acknowledgment windows while dependencies are healthy. The example objectives apply to the documented workloads. Use the measurements to evaluate a different deployment.
