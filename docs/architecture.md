# Architecture and decisions

The workspace contains a typed domain library, source connectors, a messaging and storage adapter, a graph execution engine, a shared REST/MCP service, tracing, and an operator CLI. Tokio runs I/O. Synchronous Git object inspection and CPU graph execution run away from the request executor. Explicit service roles let a local operator scale workers or query processes independently.

## Identity, evidence and time

The storage identity is `(tenant, scope, node kind, native key)`. The typed ID uses canonical percent encoding of key bytes. A repository scope names one authoritative repository. Package-version keys distinguish ecosystem, origin, name and exact version. Explicit edges can cross scope within one tenant. Repositories never merge solely because they share a name. Trusted connectors must keep properties and evidence in their owning scope's visibility class. A local policy administrator grants whole source scopes to a principal.

A source event contains schema version, tenant, scope, partition, monotonic resource version, event ID, RFC 3339 observation time, typed nodes, and directed edges with extraction method, source, source revision, evidence locator and simulation flag. Storage also records insertion time. Event IDs correlate observations and trace spans link asynchronous processing. Unsupported schema versions are rejected, and persisted invalid broker messages go to quarantine. Introduce a new version by adding a compatible decoder and replay test before switching producers.

A partition is a replacement boundary selected by its connector. An omitted relationship disappears from that partition on the next publication. An empty snapshot is a tombstone. The graph unions current partitions, requires identical descriptions for a node asserted by multiple current partitions, and exposes edges whose endpoints are present. An unresolved edge remains in its observation and becomes traversable when both endpoints exist. The API returns a vector of **published watermarks**, one per accessible partition. An observation's time can be old even when its most recent synchronization succeeded. Broker lag and source synchronization checkpoints answer different questions.

## Consequential choices

| Decision | Reason and consequence |
|---|---|
| Keep a modular Rust workspace | The graph, connectors and policy behavior are exercised without an HTTP process. Three executable roles share one versioned binary and one event vocabulary. |
| Durable JetStream pull consumption | Bounded batches and explicit acknowledgment permit independent worker recovery. The same message can reach a worker after a successful database write. Logical version resolution absorbs duplicates. |
| Store a complete partition in one ClickHouse row | Typed nested columns keep nodes, edges and provenance visible together at a partition revision. Monotonic selection under grouped reads works before background merges. Updating a small part of a large partition can require republishing its unchanged observations. |
| Use a vector of watermarks | Each partition has an independent writer and publication boundary. A request can observe two partitions at different generations. A Git sync marker is emitted after its required publications are visible. Inspect the marker and partition generations before asserting source-wide completeness. |
| Retain observations and index current state at read time | Replay, audit, and reconstruction stay simple. Repeated updates increase read costs and disk use. The shipped API exposes current views and immutable build/source evidence; it has no general historical time-travel language. |
| Build bounded adjacency in Rust | Cycles, reverse traversal, path explanations, and operation-specific semantics are explicit and testable. Per-request graph hydration and adjacency construction constrain the working set. The benchmark reports this cost separately. |
| Recheck permissions at request time | Scope filtering in the database and endpoint filtering during expansion prevent hidden nodes from joining visible resources. A second policy check covers revocation during execution. Policy failure denies access. |
| Keep authentication small | Random opaque bearers are verified against a file of digests. This demonstrates isolation and revocation with a reproducible local installation. Production integration would map a validated identity provider subject to trusted scope grants. |

## Synchronization and failure model

Git source revisions are immutable object IDs. Branch order is supplied by a monotonically increasing generation, including for force-pushed branches. Git synchronization extracts history and compares the Cargo tree against a published checkpoint. A higher generation republishes unchanged partition contents to fence delayed lower-generation writes. The cursor advances after the worker makes each required version visible. Equal latest versions with distinct payloads are an error and require authoritative reconciliation at a higher version. Versions supplied externally must represent the intended source order.

This design gives convergence after partial processing, with temporary mixed generations visible during a sync. An artifact has its own source record and retains its original package observation across branch updates. A vulnerability match on that version describes potential exposure. Declaring that a deployed service executed an affected code path would require separate evidence.

## Prior implementation patterns

The Visual Inspection Platform's reconciliation implementation separates durable state from transient work notifications and bounds pending hints. The AI Security Engineering Platform's database readiness probe bounds operational work and checks a usable schema. This project adopts durable repair from source snapshots and dependency-aware readiness. Their TypeScript and Python implementations use different storage contracts, so the graph platform implements those behaviors in Rust and runs independently.

## Deployment boundaries

The demo uses one durable broker and one ClickHouse server. A host or disk loss can take both out. A production deployment needs replicated stream placement, ClickHouse replication and backups, independent operator identities, private transport with TLS, managed secrets and independently exercised restoration. ClickHouse holds analytical graph observations. Using a transactional database for scheduling would be justified if a multi-writer source scheduler or globally consistent cut across sources became a requirement. General graph query language support and whole-program analysis fall outside this implementation.
