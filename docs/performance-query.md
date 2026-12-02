# Profiling bounded reverse dependencies

The first release profile showed 17.418 ms median to construct the eager adjacency index, 0.541 ms to run a query against an existing index, and 18.810 ms to build and query a fresh index. This identified index construction as the expensive phase of the actual request path. That exploratory run preceded the response-byte limit. The comparison below uses the final output-size accounting in both builds.

The original index validated both canonical endpoint IDs, looked up both nodes in the ordered map, and allocated a separate relationship vector for each vertex. It always constructed incoming and outgoing adjacency. The optimized implementation checks scope membership during a sequential edge pass, validates the complete ID and node when the authorized traversal frontier reaches it, and stores steps in one preallocated array. A direction-restricted request builds only the required direction. Search, lookup and status skip adjacency construction. Both variants retain per-hop authorization.

| Prebuilt release binary in execution order | Fresh query p50 | Fresh query p95 | Full bidirectional index p50 | Reused query p50 |
|---|---:|---:|---:|---:|
| Eager, run 1 | 14.083 ms | 22.648 ms | 13.614 ms | 1.032 ms |
| Compact, run 1 | 3.611 ms | 5.390 ms | 3.258 ms | 0.783 ms |
| Compact, run 2 | 5.549 ms | 10.407 ms | 4.491 ms | 1.447 ms |
| Eager, run 2 | 10.984 ms | 14.033 ms | 9.689 ms | 0.694 ms |

In these two comparisons, the median fresh query including index construction and path collection improved by factors of 3.90 and 1.98. A fresh query calls the same Rust execution entry point used by REST and MCP after storage hydration. Network transport, ClickHouse reads, authentication, graph reconstruction, and response transmission are outside these timings. The reused-index column isolates traversal for diagnosis. The HTTP service builds a fresh scoped view on each request.

## Workload and method

The deterministic generator creates 80 disconnected dependency trees with 127 package versions each, for 10,160 vertices and 10,080 edges. Each tree has a shared root, two direct consumers per internal package, and depth six. The request follows incoming dependency edges, returning 126 results with explanatory paths. One warm-up iteration precedes 25 timed iterations against different tree roots. Each run measures an independent linear scan, index construction, warm traversal, and fresh traversal with construction. Every measured traversal must agree with the reference on all result IDs and the entire ordered evidence path to each result.

The independent reference scans every edge for each expandable vertex, examining 635,040 edges per request. The indexed frontier examines 126 permitted directed steps after construction. Reference-scan medians in the four executions above were 3.682, 3.190, 4.973 and 2.899 ms respectively. The reference returns borrowed paths and assumes one already permitted tenant. Its timings describe the cost of its simpler task.

These observations were collected on an AMD Ryzen 9 7940HS host running Docker Desktop with WSL2 Linux 6.18.58.1 x86_64. The container exposed 16 logical CPUs, with no additional container CPU or memory quota. The single-threaded release executable used rustc 1.94.1 and LLVM 21.1.8. Each process held the generated graph in memory. The host also ran local development services. The spread between runs is visible in the table. Measurements apply to this finite-degree workload and machine.

## Reproduce

From the repository root, run the optimized profile.

```sh
cargo run --locked --release -p graph-query --example profile
```

Create a second checkout of the same commit in an available sibling directory, then apply the tracked comparison patch there. This switches the query package back to its eager index while preserving the current request validation, byte limits and test workload.

```sh
git worktree add --detach ../skg-eager-profile HEAD
cd ../skg-eager-profile
git apply --check crates/query/examples/eager-index.patch
git apply crates/query/examples/eager-index.patch
cargo run --locked --release -p graph-query --example profile
```

For the comparison table, build both versions first, then invoke each checkout's `target/release/examples/profile` in eager, compact, compact, eager order. Each invocation prints its own statistics and runs the equivalence assertions. The probe accepts no external data or credentials.

