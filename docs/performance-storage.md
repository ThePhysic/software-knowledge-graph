# Storage and ingestion measurements

On a 4,096-observation history, the current ClickHouse query used **13.8 MB median tracked memory** and returned the authorized graph in **55.0 ms median client time**. A version-by-version aggregation on the same input used 38.8 MB and took 111.4 ms. Both returned the same 563,338 bytes of JSON in all 15 comparisons.

## Which part of the query changed?

The initial plan grouped by tenant, scope, partition **and version**, sorted historical groups, then kept the first version in each partition. Each historical group retained node and edge arrays through aggregation. The new SQL groups once per tenant/scope/partition and retains the payload at the largest source version. Two compact digest aggregates compute the smallest and largest content hashes at that version. A difference signals conflicting source data. This preserves the fail-closed behavior while reducing the number of large aggregation states. The real integration test also exercises exact duplicates, reordered writes, latest-version conflicts and subsequent repairs.

| Metric | Version-by-version aggregation | Current partition aggregation |
| --- | ---: | ---: |
| Client p50 | 111.4 ms | 55.0 ms |
| Client p95 (nearest rank) | 148.3 ms | 81.3 ms |
| ClickHouse median execution time | 109 ms | 53 ms |
| ClickHouse median tracked query memory | 38,788,132 B | 13,824,156 B |
| ClickHouse median bytes read | 7,175,785 B | 7,175,785 B |
| ClickHouse median rows read | 4,097 | 4,097 |

The ClickHouse query log recorded the same scan volume for both plans. The improvement in this workload comes from less aggregation and sorting work. Timings include response serialization, HTTP transport and reading the entire response. Memory and server duration come from each query's `QueryFinish` record. P95 is the largest of 15 samples at this repetition count. Graph traversal after hydration has its own Rust profiling exercise.

## Ingestion, publication lag and incremental changes

The broker throughput runs used async-nats 0.53.0 from the application lockfile. The paired ClickHouse SQL measurements used direct HTTP.

Each run publishes a fresh tenant through a 16-in-flight Rust JetStream publisher and the actual Rust durable worker. The generator creates four repository scopes, five typed nodes and six provenance-bearing edges per partition. Every component uses one shared package, and each package links to the next component, forming a directed cycle of length twice the partition count. Pipelines test components and build artifacts; deployments reference those artifacts. At 128 partitions this is 640 nodes and 768 edges, with a shared package used by 128 components.

The full burst creates all partitions. The update changes one in eight, concentrated in one repository. The driver queries until it sees the entire burst and waits for the consumer acknowledgment floor to pass the last publish sequence with an empty backlog. Every updated graph was compared with a full reconstruction. The database remains warm across runs, and rows use fresh tenants to prevent logical reuse. The following are medians of three runs per configuration. Visible time includes publication, broker delivery, worker collection and write, and client observation of the whole graph; the client starts polling after publication and sleeps 20 ms between incomplete reads.

| Partitions | Worker tasks | Batch cap | Publish burst | Full burst visible | Events/s through visibility | Durable drained | 1/8 update visible |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 64 | 1 | 1 | 4.8 ms | 637.5 ms | 100 | 643.5 ms | 117.3 ms |
| 64 | 1 | 16 | 7.5 ms | 108.7 ms | 589 | 115.6 ms | 251.8 ms |
| 128 | 1 | 16 | 11.4 ms | 169.9 ms | 754 | 175.8 ms | 78.2 ms |
| 128 | 2 | 16 | 9.4 ms | 121.5 ms | 1,053 | 129.4 ms | 223.0 ms |

At 64 partitions, increasing the cap from one row to 16 cut median time to full visibility from 637.5 to 108.7 ms. The eight-event update took 251.8 ms with the larger cap. A partial batch can wait up to 250 ms for its pull to expire. Two workers can also split a 16-event update between pending pulls. At 128 partitions and two workers, median full-burst throughput corresponded to 5,266 nodes/s and 6,320 edges/s. These rates cover short bursts on one machine.

The release-mode driver included the publisher, consumer tasks and polling client in one process with four Tokio runtime threads. Separate NATS and ClickHouse containers supplied real persistence. Median combined user and system CPU time for the driver was 0.148, 0.077, 0.097 and 0.119 seconds for the four configurations, respectively, across both bursts. Median peak RSS reported by `wait4` was 22,460 KiB in each configuration, including process launch. NATS and ClickHouse ran in separate processes. Seeding the 4,096 history rows grew active ClickHouse graph part bytes from zero to 366,916 at the measurement instant. Background merges and the amount of repetition in source text can change the compression ratio.

## Reproduce

From the repository root, run the launcher with Python 3 and Docker Compose.

```sh
python benchmarks/storage/run.py
```

Each run creates a fresh Compose project with a dedicated broker and database, builds the release-mode Rust workload driver and writes measurements to `.lab/benchmarks/storage.json`. The launcher works on Windows and POSIX hosts with Docker Compose and removes its temporary services and volumes on exit. The output includes every sample, physical scan sizes, CPU timing, RSS, environment details and the shared result digest. The complete recorded run is available in the [benchmark results](../benchmarks/storage/results.json).

The recorded run used an AMD Ryzen 9 7940HS, 16 logical CPUs and a 15.2 GiB WSL2 Linux guest (kernel 6.18.58.1). Docker Desktop supplied ClickHouse 25.8.33.6 and NATS 2.11.17; the Rust compiler was 1.94.1. The benchmark containers had no explicit CPU or memory cgroup caps. The profile seeded 256 partitions with 16 full versions each. After one warm-up per SQL plan it alternated execution order across 15 paired repeats, with the regular filesystem cache enabled. Ingestion experiments rotated configuration order across the three repeats. The host was shared with development work. Extrapolating concurrent production capacity requires sustained mixed loads, larger tenant shapes, multi-host latency, retention churn and separately sized services.
