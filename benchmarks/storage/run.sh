#!/usr/bin/env bash
# Use a dedicated lab broker: the benchmark runs multiple copies of the real durable worker.
set -euo pipefail
cd "$(dirname "$0")/../.."
python3 scripts/bootstrap.py
docker compose -p skg-storage-lab up -d --wait clickhouse jetstream
docker run --rm --network skg-storage-lab_default --env-file .env \
  --env CLICKHOUSE_URL=http://clickhouse:8123 --env CLICKHOUSE_DATABASE=graph \
  --env CLICKHOUSE_USER=indexer --env NATS_URL=nats://jetstream:4222 \
  --mount "type=bind,src=$PWD,dst=/work" \
  --mount type=volume,src=skg-storage-lab-target,dst=/work/target \
  --mount type=volume,src=skg-storage-lab-cargo,dst=/usr/local/cargo/registry \
  -w /work rust:1.94-bookworm sh -ec '
    export CLICKHOUSE_PASSWORD="$CH_PASSWORD" NATS_TOKEN="$BUS_TOKEN"
    cargo build --locked --release -p graph-pipeline --example storage-workload
    exec python3 benchmarks/storage/measure.py --output benchmarks/storage/results.json
  '
