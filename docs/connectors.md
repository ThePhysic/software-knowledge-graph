# Source connectors

The Rust connectors produce complete replacement events for independently versioned source partitions. Bind a single repository identity to each tenant and scope. Ingest a GitLab project into the same scope as its checkout when the operator has established their identity. Package coordinates are repository-scoped so a lockfile in one repository can be visible independently of another. Cross-repository ownership, publications and deployments require their own observations.

## Git and Cargo

`sync-git` reads the named commit from a local checkout or mirror. Git resolves the ref once and the reader operates on immutable tree and blob IDs. Working-copy changes, symlinks, submodules, commit hooks, dependency downloads, builds and build scripts play no role in extraction. The operator supplies a monotonically increasing version for the source snapshot. The commit hash records its identity and the commit timestamp records source time. A later force-push can legitimately publish an older commit timestamp.

| Partition | Contents and update behavior |
| --- | --- |
| `git:history` | Repository, current commit reference, up to 128 reachable commits and their observed parent edges, and the head commit's changed Cargo blobs relative to its first parent. Shallow history depends on the checkout's fetch depth. |
| `git:cargo` | Root Cargo package, explicitly selected workspace members, manifest declarations, and the root lockfile's package-version graph. A changed manifest or root lockfile triggers extraction. A source-only commit can reuse the existing Cargo facts. Deleting the root manifest produces an empty partition. |

The Git reader examines tree metadata when computing changes. A stable manifest tree skips TOML parsing and dependency graph construction. If a replaced mirror no longer contains the checkpoint object, the connector extracts the target Cargo tree in full. Git history is refreshed on each sync because deepening a shallow clone can make more ancestors visible at the same head SHA. When the first parent is outside the shallow boundary, the connector omits head modification edges because the checkout lacks the evidence for that comparison. A full reconciliation re-extracts both partitions. Unchanged Cargo facts can be republished with a new generation using `advance_snapshot`, which computes the same event ID as clean extraction. Use explicit commit SHAs to retry an interrupted run.

Each manifest declaration records its alias, requested version, dependency kind, target predicate, optional status and source category. Root workspace inheritance and renamed packages are supported. A component's edge to a declaration records developer intent. A component's edge to a resolved version derives from the matching local package entry in Cargo.lock. Direct version-to-version edges come from the lockfile and can be traversed transitively. Name, version and source qualifiers disambiguate dependency entries. Ambiguous or unresolved lockfile entries fail the sync. A lockfile records resolution across potential features and targets. Evidence for actual inclusion in a particular artifact or deployment must come from that build or deployment. [Cargo dependency resolution](https://doc.rust-lang.org/cargo/reference/resolver.html)

The supported Cargo surface is the root workspace, explicit workspace members and globs, exclusions, and a root version 3 or 4 lockfile. Implicit workspace membership through transitive path dependencies, independent nested workspaces, legacy lock formats, Cargo configuration overrides and platform-specific feature activation are outside the parser. A checkout with no lockfile yields declarations. The Git reader bounds tree output to 16 MiB, candidate manifests to 2,048, each Cargo blob to 4 MiB, and selected Cargo input to 16 MiB per extraction. Graph and publisher limits also apply. A large repository may need narrower partitions to fit these limits.

## Continuous Git synchronization

Run `skg watch /path/to/sources.json --interval-seconds 15` to observe local Git refs. An example configuration follows.

```json
{
  "reconcile_every_seconds": 3600,
  "sources": [
    { "tenant": "acme", "scope": "wallet", "repo": "./checkouts/wallet", "revision": "refs/heads/main" }
  ]
}
```

Relative paths resolve from the configuration file. The default revision is HEAD. An external checkout updater can advance the watched ref. Polling works across missed webhook notifications or a process restart, and a ref that moves several times between polls contributes its latest observed state. Immutable Git ancestry can still reveal intermediate commits. Each startup and periodic reconciliation re-extracts authoritative facts. Up to four scopes synchronize concurrently. Git object commands have a 30-second deadline and cannot fetch additional objects over a transport. A missing checkout or ref leaves the last published watermarks in place and triggers a retry. To retire a source deliberately, stop its watcher and publish higher-generation empty snapshots for its `git:history`, `git:cargo` and `sync:git` partitions.

Deploy one active scheduler/writer per tenant and scope. This version has no distributed scheduler election. The watcher reads the published `sync:git` checkpoint and Git partitions before assigning a generation one above their maximum. An interrupted newer partition with an older checkpoint triggers a rebuild at a fresh generation. Distinct contents at the same generation cause a read error and need operator reconciliation. SIGTERM or Ctrl-C cancels polling. Incomplete writes are recoverable from published state after restart.

With the Compose worker running, reproduce the live watcher check using `docker compose run --rm verify cargo test --locked -p skg live_watcher_tracks_ref_and_recovers_after_restart -- --ignored --nocapture`. The test starts polling before a disposable checkout exists, observes the initial and next revisions, stops polling, and commits two more changes. On restart the watcher restored the updated manifest and all four commits. The recorded checkpoint generations were 1, 2 and 3.

## GitLab activity

`sync-gitlab` reads the project and paginates merge requests and pipelines through GitLab REST v4. It records proposed heads separately from observed merge commits, and records pipeline status and source revision. A scope can contain a repository and pipeline observations before its checkout arrives. Edges to commits resolve when the matching commit becomes visible. [GitLab merge requests](https://docs.gitlab.com/api/merge_requests/) · [GitLab pipelines](https://docs.gitlab.com/api/pipelines/)

Supply the instance base URL and numeric project ID. An optional read token comes from the CLI environment. HTTPS is required outside loopback. Redirects are disabled to keep the credential on the configured origin. Use a project-scoped identity with consistent access to the selected records. The connector reads up to 50 pages of 100 records per collection, limits each response to 8 MiB and each collection to 16 MiB, retries transient failures with backoff and honors short numeric rate-limit delays. It recognizes next-page Link relations and issues each request against the original project URL. A failed page, duplicate resource, inconsistent reported total, unexpected cursor or budget overrun aborts publication.

`gitlab:activity` replaces the project's accessible MR and pipeline collection as of the poll. GitLab can mutate collections between requests. Its offset pagination does not provide a cross-page snapshot, and a later full poll reconciles changes. The event timestamp is the latest project or resource activity observed. Query responses carry the index generation so callers can assess visibility separately from source time.

## Public source verification

The connector tests also run independently of JetStream and ClickHouse, so their output measures extraction and logical assembly. Both public checks below were exercised on December 2, 2026.

| Input | Observed result |
| --- | --- |
| [sharkdp/hexyl v0.16.0](https://github.com/sharkdp/hexyl/commit/abc20a380c8c2d9d76c1976222725d3211cef809), depth 8 | 97 nodes, 160 edges and 68 lockfile package versions. Ingesting the parent and incrementally updating to the release changed two partitions and produced the same logical nodes and edges as a clean release rebuild. |
| [pages/plain-html](https://gitlab.com/pages/plain-html), GitLab project 694920 | 392 merge requests, 13 pipelines and 819 relationship observations before endpoint resolution. Latest source activity returned was 2026-10-24 21:14:53.706 UTC. These live counts can change. |

The pinned hexyl test also passed as Linux UID 65534 reading a checkout owned by root. The Git subprocess trusts the canonical directory selected by the operator for that invocation so a read-only mount can retain its original ownership.

Run from the workspace root with Rust and Git available. The GitLab check uses public API access without credentials.

```sh
git clone --depth 8 --branch v0.16.0 https://github.com/sharkdp/hexyl.git /tmp/skg-hexyl-v0.16.0
SKG_HEXYL_CHECKOUT=/tmp/skg-hexyl-v0.16.0 cargo test --locked -p graph-connectors --test git public_hexyl_release -- --ignored --nocapture
cargo test --locked -p graph-connectors --test gitlab public_gitlab_pages_project -- --ignored --nocapture
```

The default suite creates disposable Git repositories and an HTTP fixture server. It covers dirty working trees, duplicate deliveries, docs-only commits, ambiguous lockfile references, Cargo's Git and path source qualifiers, shallow history, missing checkpoint objects, manifest deletion, incremental/rebuild agreement, rate limits, drifting page totals, and the distinction between proposed and merged work.

