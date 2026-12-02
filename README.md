# Distributed Software Knowledge Graph

A Rust backend for tracing a software change from a repository to the artifacts, environments and teams it may affect. The graph distinguishes three claims that often get conflated during incident response: a manifest declares a dependency, a lockfile resolves a version, and a build or deployment record places it in a release. Every traversal returns the observations behind its answer.

## Run the demonstration

Use Git, Python 3.10 or newer, and Docker with Compose v2. Run from this repository.

```sh
python scripts/bootstrap.py
docker compose build api
docker compose up -d --no-build --wait
python scripts/demo.py --fault
```

Bootstrap creates random credentials under the ignored `.lab/` directory and in `.env`. Open **http://localhost:8787** and use the `full` or `limited` bearer token from `.lab/tokens.json`. Search for `RUSTSEC-2022-0093`, then inspect the exposure paths. The demo builds three real, deterministic Git histories locally from controlled source and Cargo-resolved lockfiles. Build, ownership, and deployment observations in this scenario carry `simulated: true`. The advisory and its patched version range come from the [RustSec advisory database](https://rustsec.org/advisories/RUSTSEC-2022-0093.html).

The demo fixes the shared library while its previously built artifact remains deployed. It checks that lineage reaches the deployed commit and excludes the newer, unbuilt fix. It compares two users’ views, revokes a disposable credential, and checks a read-only MCP tool against REST. With `--fault`, it transfers ownership of the core service and kills the worker between the ClickHouse write and broker acknowledgment. It verifies the new owner, replays the obsolete ownership record, and compares the result with a separate tenant rebuilt from Git and the original release fixtures. Actual responses and a machine-readable report are written to `.lab/`. Repeated runs use a new generation and a separate rebuild tenant.

## Data path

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

A trusted operator supplies a tenant, repository scope and monotonic source generation. The query service derives the tenant and visible scopes from a bearer credential. It reads only permitted source partitions with a SELECT-only database identity. The Rust engine checks both endpoints of every edge before it can connect a path or contribute to an aggregate. The API has no JetStream credential.

## Use the interfaces

```sh
docker compose run --rm admin status
docker compose run --rm admin sync-git --repo /input/repos/core --tenant studio --scope core --revision remediation --version 10
docker compose run --rm admin sync-gitlab --project-id 694920 --tenant studio --scope gitlab-pages --version 11
```

Choose source generations above the current checkpoint for a changed resource. The GitLab command reads a real project and needs network access. Give a new GitLab project its own repository scope when it represents a different repository. For continuous Git indexing, configure the watcher described in the connector guide. Admin commands run inside the operator network. REST deployments can run the `skg query` CLI independently with a scoped client token.

```sh
curl -fsS http://localhost:8787/v1/graph/query \
  -H "Authorization: Bearer $GRAPH_TOKEN" -H "Content-Type: application/json" \
  -d '{"op":"exposure","start":"advisories/security_finding/RUSTSEC-2022-0093","depth":9,"limit":100}'
```

OpenAPI is available at `/openapi.json`. MCP clients use Streamable HTTP at `/mcp`. Each tool uses the same query and authorization implementation as REST. Authorization policy changes take effect on subsequent requests, including cached client connections.

## Engineering evidence

| Topic | Where to inspect |
|---|---|
| Identity, partitions, and distributed consistency | [Architecture and decisions](docs/architecture.md) |
| Git and GitLab extraction, actual public source runs | [Connector guide](docs/connectors.md) |
| Durable workers, replay, and ClickHouse representation | [Storage and messaging](docs/storage.md) |
| REST, MCP, and authorization | [API guide](docs/api.md) |
| Query and storage experiments | [Query profile](docs/performance-query.md) and [storage measurements](docs/performance-storage.md) |
| Flagship demonstration and actual output | [Measured demonstration](docs/demonstration.md) |
| Deployment, diagnosis and recovery | [Operator runbook](docs/operations.md) |

The verified deployment is a single-host Compose stack. Query workloads fit a bounded authorized working set, and publication is atomic at the source-partition level. Reports give dataset sizes, configuration and failure observations so the demonstrated limits can be reproduced.
