# Storage and ingestion measurements

On a 4,096-observation history, the current ClickHouse query used **13.0 MB median tracked memory** and returned the authorized graph in **122 ms median client time**. A version-by-version aggregation on the same input used 42.2 MB and took 220 ms. Both returned the same 563,338 bytes of JSON in all 15 comparisons.

## Which part of the query changed?

The initial plan grouped by tenant, scope, partition **and version**, sorted historical groups, then kept the first version in each partition. Each historical group retained node and edge arrays through aggregation. The new SQL groups once per tenant/scope/partition and retains the payload at the largest source version. Two compact digest aggregates compute the smallest and largest content hashes at that version. A difference signals conflicting source data. This preserves the fail-closed behavior while reducing the number of large aggregation states. The real integration test also exercises exact duplicates, reordered writes, latest-version conflicts and subsequent repairs.

| Metric | Version-by-version aggregation | Current partition aggregation |
| --- | ---: | ---: |
| Client p50 | 219.5 ms | 121.6 ms |
| Client p95 (nearest rank) | 460.3 ms | 165.3 ms |
| ClickHouse median execution time | 214 ms | 117 ms |
| ClickHouse median tracked query memory | 42,208,577 B | 13,018,537 B |
| ClickHouse median bytes read | 7,175,557 B | 7,175,557 B |
| ClickHouse median rows read | 4,097 | 4,097 |

The ClickHouse query log recorded the same scan volume for both plans. The improvement in this workload comes from less aggregation and sorting work. Timings include response serialization, HTTP transport and reading the entire response. Memory and server duration come from each query's `QueryFinish` record. P95 is the largest of 15 samples at this repetition count. Graph traversal after hydration has its own Rust profiling exercise.

## Ingestion, publication lag and incremental changes

The recorded broker throughput runs used async-nats 0.46.0. The application now uses 0.53.0, which passed the live redelivery, replay and quarantine checks. Run the harness with the current lockfile to measure throughput for the upgraded client. The paired ClickHouse SQL measurements used direct HTTP and are independent of the broker client version.

Each run publishes a fresh tenant through a 16-in-flight Rust JetStream publisher and the actual Rust durable worker. The generator creates four repository scopes, five typed nodes and six provenance-bearing edges per partition. Every component uses one shared package, and each package links to the next component, forming a directed cycle of length twice the partition count. Pipelines test components and build artifacts; deployments reference those artifacts. At 128 partitions this is 640 nodes and 768 edges, with a shared package used by 128 components.

The full burst creates all partitions. The update changes one in eight, concentrated in one repository. The driver queries until it sees the entire burst and waits for the consumer acknowledgment floor to pass the last publish sequence with an empty backlog. Every updated graph was compared with a full reconstruction. The database remains warm across runs, and rows use fresh tenants to prevent logical reuse. The following are medians of three runs per configuration. Visible time includes publication, broker delivery, worker collection and write, and client observation of the whole graph; the client starts polling after publication and sleeps 20 ms between incomplete reads.

| Partitions | Worker tasks | Batch cap | Publish burst | Full burst visible | Events/s through visibility | Durable drained | 1/8 update visible |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 64 | 1 | 1 | 11.9 ms | 665.0 ms | 96 | 674.1 ms | 146.2 ms |
| 64 | 1 | 16 | 5.3 ms | 115.3 ms | 555 | 122.5 ms | 280.7 ms |
| 128 | 1 | 16 | 9.4 ms | 196.9 ms | 650 | 203.7 ms | 85.0 ms |
| 128 | 2 | 16 | 13.4 ms | 141.8 ms | 903 | 149.1 ms | 250.6 ms |

Larger batches reduced individual ClickHouse insertion costs in the full-burst cases. Partial batches can wait up to 250 ms for the pull to expire. This explains how the eight-event update could take longer than the 64-event full burst. Two workers can split even 16 events between their pending pulls. In the 128-partition/two-worker sample the full burst corresponds to approximately 4,514 nodes/s and 5,417 edges/s. These are rates over one short burst on this machine.

The release-mode driver included the publisher, consumer tasks and polling client in one process with four Tokio runtime threads. Separate NATS and ClickHouse containers supplied real persistence. Median combined driver user+system CPU for the four configurations above was 0.176, 0.111, 0.148 and 0.166 seconds respectively, across the full and incremental bursts combined. The Linux process lifetime peak RSS reported by `wait4` was 22,812 KiB in each median, including process launch. This excludes NATS and ClickHouse memory. Seeding the 4,096 history rows grew active ClickHouse graph part bytes from zero to 393,186 at the measurement instant. Compression benefits from repeated simulated metadata; background merges and real source text change this ratio.

## Reproduce

From the repository root on a machine with Bash, Python 3 and Docker Compose:

```sh
bash benchmarks/storage/run.sh
```

The script creates or reuses a dedicated Compose project, starts the two backing services, builds a release-mode Rust workload driver and writes measurements to `benchmarks/storage/results.json`. It uses the same service configuration as the application and unique benchmark tenants. Keep the app worker off this dedicated broker. Stop the dedicated services with `docker compose -p skg-storage-lab stop` after the run. The output includes every sample, physical scan sizes, CPU timing, RSS, environment details and the shared result digest.

The recorded run used an AMD Ryzen 9 7940HS, 16 logical CPUs and a 15.2 GiB WSL2 Linux guest (kernel 6.18.58.1). Docker Desktop supplied ClickHouse 25.8.33.6 and NATS 2.11.17; the Rust compiler was 1.94.1. The benchmark containers had no explicit CPU or memory cgroup caps. The profile seeded 256 partitions with 16 full versions each. After one warm-up per SQL plan it alternated execution order across 15 paired repeats, with the regular filesystem cache enabled. Ingestion experiments rotated configuration order across the three repeats. The host was shared with development work. Extrapolating concurrent production capacity requires sustained mixed loads, larger tenant shapes, multi-host latency, retention churn and separately sized services.
