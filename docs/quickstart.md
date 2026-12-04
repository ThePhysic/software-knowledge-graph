# Local evaluation

The [recorded explorer](https://thephysic.github.io/software-knowledge-graph/) requires only a browser. To run the authenticated API, live explorer and crash drill, use Git, Python 3.10 or newer, and Docker with Compose v2. The pinned application build runs inside Docker. For host-side development, `rust-toolchain.toml` selects Rust 1.94.1 with rustfmt and Clippy.

## Build and start

From a fresh clone, allow network access for registry and dependency downloads. Plan for about 4 GiB of Docker memory and 10 GiB of free disk to leave room for build caches. These are planning estimates. After the clean local demo, the four running containers together used about 524 MiB of memory in an idle sample. Optional observability services and compilation need additional headroom.

```sh
git clone https://github.com/ThePhysic/software-knowledge-graph.git
cd software-knowledge-graph
python scripts/bootstrap.py
docker compose build api
docker compose up -d --no-build --wait
python scripts/demo.py --fault
```

Bootstrap prints `Local credentials created` on the first run. Compose should report a healthy API at [http://localhost:8787](http://localhost:8787). The recovery run should finish with a JSON report containing values like these:

```json
{
  "full_matches": 32,
  "limited_matches": 21,
  "post_fix_matches": 29,
  "revocation_http": 401,
  "mcp_equal_to_rest": true,
  "current_nodes": 153,
  "current_edges": 230
}
```

The excerpt omits recovery timings, stream positions, the rebuild digest and the returned production path. The full demo report and raw responses are under `.lab/`. The clean run took 65 seconds after the stack became ready. Most of the recovery time came from the configured 30-second acknowledgment window. [Clean-run output](demo/data/capture.json)

## Inspect results

- Open the explorer on loopback and paste the `full` bearer from `.lab/tokens.json` into **Access token**. Search for `RUSTSEC-2022-0093` and run **Security exposure** at depth 9. Expand a **Production** result to read its four-hop evidence.
- Search for `core deployment`, select the deployment, and use **Deployment lineage**. The build still points to the original Git commit. The remediation changes the source resolution while the simulated release still carries the old dependency.
- Disconnect, sign in with the `limited` bearer and rerun the exposure query. The restricted graph view omits the ledger scope.
- Use the [API reference](api.md) for REST and MCP requests, or the [connector guide](connectors.md) for real Git and GitLab inputs.

## Diagnose and stop

If port 8787 is occupied, set `SKG_PORT` in the generated `.env` before starting Compose and use the new loopback port in your browser. If the stack fails to become ready, inspect `docker compose ps` and `docker compose logs --tail 80 api worker`. Inspect lag with `docker compose run --rm admin status`. The [operator runbook](operations.md) covers policy, connectivity, replay and restore.

`docker compose down` stops and removes that project's containers and network. Use `docker compose down --volumes` only when you intend to discard the local JetStream and ClickHouse data. Both commands leave the checkout's `.env` and `.lab/` on disk. These contain local credentials and data. Keep them out of reports and commits.
