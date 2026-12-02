# Querying the software graph

Open the local explorer at the Compose URL, enter your issued bearer token, search for a package, and select a result. Expand its neighborhood, inspect an edge's source and revision, or trace a path to another canonical ID. Tokens live in page memory for the current session. The explorer submits its queries to the same authenticated endpoint used by the CLI. See the machine-readable contract at `GET /openapi.json`.

The live Chromium smoke test exercised sign-in, search for the ledger artifact, neighborhood rendering, edge evidence, publication freshness and disconnect on the populated Compose demo. To repeat it, use Node with Playwright and its Chromium distribution installed, then run `node frontend/smoke.cjs` from the repository root. `GRAPH_DEMO_URL` selects another loopback demo port. `PLAYWRIGHT_MODULE` can select an existing Playwright installation.

## HTTP

Send JSON to `POST /v1/graph/query` with `Authorization: Bearer <token>`. An example request for the impact on production after changing a package is shown below. Supply an ID returned by search.

```json
{"op":"impact","start":"payments/package_version/lib%401","node_types":["environment"],"depth":8,"limit":20}
```

| Operation | Behavior |
|---|---|
| search | Case-insensitive substring search on label or canonical ID, with exact property and node-kind filters. Resume after the exclusive ID in `next_after`. A new request sees the latest published view. |
| lookup | Read one visible entity by its ID. |
| neighbors, traverse | One-hop or bounded multi-hop breadth-first traversal, with optional direction and allowed edge kinds. |
| paths | Return one shortest visible path between start and target within the depth bound. |
| dependencies | Follow declared or resolved dependency edges. Use `direction: "in"` for reverse dependencies. Repository and component roots may expand outgoing containment to reach packages. |
| impact, exposure | Follow incoming dependencies, artifact build and deployment observations, and ownership. Impact from a repository starts at its contained components. A commit can reach its modified manifest blobs, their current components, and outputs of builds tied to that commit. Exposure from a finding follows its outgoing affects edges. |
| lineage | Follow the deployment's recorded release, producing build, built revision, version-specific dependencies and related work items. The path can identify the repository and its owners. Its mutable branch head and a service's current artifact are separate observations outside that release lineage. |
| ownership | Resolve teams and organizations through direct ownership or containment in an owning component or repository. |
| aggregate | Count distinct reachable nodes by kind within the specified bounds. Counts omit the start node and carry any traversal truncation flag. |
| status | Return the authenticated view's published partition watermarks. |

The default traversal depth is six and the default result count is 50. Maximums are 12 and 200. A node-kind or exact-property filter applies to returned nodes, allowing traversal through other visible kinds. Edge filters and direction constrain each expansion. A result path starts at the query origin and retains each edge's original orientation and evidence. The path to a given result is the first shortest path under the chosen traversal rules. Package presence, runtime reachability and deployment are different facts. Inspect evidence for whether a relationship is observed, derived or inferred, and whether the source is simulated.

Requests specify a depth-bounded neighborhood. A reached depth bound completes that neighborhood. Extra matches beyond the result count, or exhausted edge, vertex, or traversal-time budgets, set `truncated`. The engine visits at most 10,000 unique nodes and examines at most 50,000 visible directed steps per traversal. The in-memory walk runs with a two-second deadline, with four concurrent query slots per process and a 15-second service timeout including storage. The storage client additionally limits bytes and partitions hydrated. Query capacity exhaustion returns HTTP 429 and unavailable policy or storage returns HTTP 503. A missing or inaccessible start or target uses the same HTTP 404 response.

Configure the process-wide concurrency limit with `GRAPH_QUERY_SLOTS` (1–64, default 4). The structured response has a 1 MiB budget, including JSON-escaped labels, properties and evidence repeated along result paths. Up to 128 KiB may be used for published watermarks. `output_limited` marks omitted data, including a single match too large to return. `freshness_truncated` marks omitted watermarks. Search resumes after the last returned ID, or after the skipped oversized entity when a single entity exhausts the whole page. MCP's duplicate text-plus-structured encoding incurs additional bounded transport overhead.

Each result includes published source-partition versions and source observation times. These values identify the data actually used. An upstream event may still be queued. Data can be incomplete even when the query completed within its limits. Operator backlog and worker telemetry supply the ingestion perspective.

## Authorization and service identities

Mount a policy directory and point `GRAPH_POLICY_FILE` to a JSON file within it. Replace the file atomically within that directory to change credentials or scope grants. Linux bind mounts of individual files can keep an old inode after replacement. Use randomly generated bearer secrets and store lowercase SHA-256 digests in the policy. Each digest occurs once and maps to one tenant and an explicit list of scopes.

```json
{"principals":[{"token_sha256":"<64 lowercase hex characters>","tenant":"example","scopes":["packages","payments"]}]}
```

Every request rereads and validates the whole policy. Graph queries recheck the grant after computation, including when an entity was missing. A subsequent request therefore sees committed revocation. Data previously delivered to a client remains in that client's possession. The explorer performs an authenticated lookup on entity selection and clears its search, details, and diagram on disconnect or credential replacement. The storage query includes the authenticated tenant and allowed scopes. Both endpoints must exist and be permitted before an edge can be expanded. Paths, discovery counts, evidence and watermarks derive from this authorized graph. Connectors must place labels, arbitrary source text, evidence and properties in scopes whose readers may read that source content. The graph cannot infer additional access rules embedded inside arbitrary prose.

`GRAPH_BIND` defaults to loopback on port 8080. Set `GRAPH_ALLOWED_ORIGINS` to a comma-separated list of exact trusted browser origins. Requests with an unrecognized Origin return 403. Browser clients use the same origin as the service. Protect nonlocal connections with TLS at ingress. `/health` reports process liveness and `/ready` checks the policy and graph storage. Service-wide Prometheus metrics at `/metrics` require a separate bearer credential selected by `GRAPH_METRICS_TOKEN_SHA256`.

## MCP

The read-only server at `POST /mcp` implements the JSON response form of Streamable HTTP for MCP revision 2025-06-18. It is stateless and authenticates each request. Send a bearer token, Content-Type application/json, and Accept application/json, text/event-stream. After initialization, send the negotiated MCP-Protocol-Version header. The endpoint does not open a server event stream; GET returns 405. The initialization request uses the standard JSON-RPC envelope.

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"local-explorer","version":"1"}}}
```

Send `notifications/initialized`, then `tools/list` for tool names and JSON input schemas. To call an exposure investigation, use the following request.

```json
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_security_exposure","arguments":{"start":"payments/security_finding/advisory","depth":8}}}
```

A successful call includes structuredContent and an equivalent text representation for older clients. Both contain the same authorized query result and a source-text policy. Labels, properties, paths and evidence may include source-provided text. Clients should interpret those strings as data and preserve their provenance when presenting conclusions. Administrative controls run through the operator CLI.

Protocol details follow the [MCP transport specification](https://modelcontextprotocol.io/specification/2025-06-18/basic/transports) and the [MCP tools specification](https://modelcontextprotocol.io/specification/2025-06-18/server/tools).

