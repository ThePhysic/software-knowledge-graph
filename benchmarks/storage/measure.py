"""Measure the real worker and ClickHouse projection on an isolated, freshly bootstrapped lab."""
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import platform
import statistics
import subprocess
import tempfile
import time
import uuid
from urllib.parse import urlencode
from urllib.request import Request, urlopen

ROOT = Path(__file__).resolve().parents[2]
HERE = ROOT / "benchmarks/storage"
BINARY = ROOT / "target/release/examples/storage-workload"
SCOPES = json.dumps([f"repo-{i}" for i in range(4)])


def query(sql, **parameters):
    # Traces and query IDs use opaque unique identifiers. Service credentials stay in the header.
    parameters.update(database=os.environ["CLICKHOUSE_DATABASE"], wait_end_of_query=1)
    url = os.environ["CLICKHOUSE_URL"] + "/?" + urlencode(parameters)
    auth = os.environ["CLICKHOUSE_USER"] + ":" + os.environ["CLICKHOUSE_PASSWORD"]
    headers = {"Authorization": "Basic " + base64.b64encode(auth.encode()).decode()}
    with urlopen(Request(url, sql.encode(), headers=headers), timeout=20) as response:
        return response.read()


def driver(mode, tenant, size, count, batch):
    cmd = [str(BINARY), mode, tenant, str(size), str(count)]
    with tempfile.TemporaryFile() as output:
        with subprocess.Popen(cmd, env={**os.environ, "GRAPH_BATCH_SIZE": str(batch)}, stdout=output) as child:
            _, status, usage = os.wait4(child.pid, 0)
            child.returncode = os.waitstatus_to_exitcode(status)
            if child.returncode:
                raise subprocess.CalledProcessError(child.returncode, cmd)
        output.seek(0)
        result = output.read()
    metrics = {"process_user_s": usage.ru_utime, "process_system_s": usage.ru_stime,
               "process_peak_rss_kib": usage.ru_maxrss}
    return (json.loads(result) if result else {}) | metrics


def stored_bytes():
    return int(query("""SELECT sum(bytes_on_disk) FROM system.parts
        WHERE database = currentDatabase() AND table = 'graph_observations_v1' AND active"""))


def percentile(values, p):
    import math
    return sorted(values)[math.ceil(len(values) * p) - 1]


def profile(prefix, tenant, repetitions):
    candidates = {
        "baseline": (HERE / "baseline.sql").read_text(),
        "current": (ROOT / "crates/pipeline/sql/current.sql").read_text(),
    }
    common = {"param_tenant": tenant, "param_scopes": SCOPES}
    # Repeatable sort in both SQL programs and stable JSON object order allow exact equality here.
    expected = query(candidates["baseline"], **common)
    if len(expected.splitlines()) != 256 or query(candidates["current"], **common) != expected:
        raise ValueError("SQL warmups disagree with the expected 256-partition graph")
    samples = []
    for i in range(repetitions):
        order = ["current", "baseline"] if i % 2 else ["baseline", "current"]
        for name in order:
            key = f"{prefix}-{name}-{i}"
            start = time.perf_counter_ns()
            result = query(candidates[name], query_id=key, **common)
            elapsed = (time.perf_counter_ns() - start) / 1_000_000
            if result != expected:
                raise ValueError(f"{name} returned different graph contents on repetition {i}")
            samples.append({"plan": name, "query_id": key, "client_ms": round(elapsed, 3)})
    query("SYSTEM FLUSH LOGS")
    rows = query("""SELECT query_id, query_duration_ms, memory_usage, read_bytes, read_rows, written_bytes
        FROM system.query_log WHERE type = 'QueryFinish' AND startsWith(query_id, {prefix:String})
        FORMAT JSONEachRow""", param_prefix=prefix)
    profiles = {r["query_id"]: r for r in map(json.loads, rows.splitlines())}
    for sample in samples:
        measurement = profiles[sample.pop("query_id")]
        sample.update({field: int(measurement[field]) for field in
                       ["query_duration_ms", "memory_usage", "read_bytes", "read_rows"]})
    summary = {}
    for plan in candidates:
        subset = [s for s in samples if s["plan"] == plan]
        client = [s["client_ms"] for s in subset]
        summary[plan] = {"client_ms_p50": statistics.median(client), "client_ms_p95": percentile(client, .95)}
        for metric in ["query_duration_ms", "memory_usage", "read_bytes", "read_rows"]:
            summary[plan][metric + "_median"] = statistics.median(s[metric] for s in subset)
    return {"samples": samples, "summary": summary, "result_bytes": len(expected),
            "partition_count": 256, "versions": 16, "warmup_per_plan": 1,
            "sha256_result": hashlib.sha256(expected).hexdigest()}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    run = "bench-" + uuid.uuid4().hex[:12]
    tenant = run + "-history"
    print("Loading a versioned graph into ClickHouse", flush=True)
    disk_before = stored_bytes()
    driver("seed-history", tenant, 256, 16, 16)
    disk_after = stored_bytes()
    memory = Path("/proc/meminfo").read_text().splitlines()[0]
    cpu = next(line.split(":", 1)[1].strip() for line in Path("/proc/cpuinfo").read_text().splitlines()
               if line.startswith("model name"))
    report = {
        "environment": {"os": platform.platform(), "cpu": cpu, "logical_cpus": os.cpu_count(),
                        "linux_guest_memory": memory, "clickhouse": query("SELECT version()").decode().strip(),
                        "rustc": subprocess.check_output(["rustc", "--version"], text=True).strip(),
                        "cgroup_memory_max": Path("/sys/fs/cgroup/memory.max").read_text().strip(),
                        "cgroup_cpu_max": Path("/sys/fs/cgroup/cpu.max").read_text().strip()},
        "history_seed_disk": {"active_part_bytes_before": disk_before, "active_part_bytes_after": disk_after},
        "sql_profile": profile(run + "-query", tenant, 15),
        "ingestion": [],
    }
    settings = [(64, 1, 1), (64, 16, 1), (128, 16, 1), (128, 16, 2)]
    for repeat in range(3):
        # Rotate order to reduce exposure to time-dependent host load.
        for size, batch, workers in settings[repeat:] + settings[:repeat]:
            print(f"Run {repeat + 1}/3, {size} partitions, batch {batch}, {workers} workers", flush=True)
            case = f"{run}-{size}-{batch}-{workers}-{repeat}"
            measurement = driver("ingest", case, size, workers, batch)
            report["ingestion"].append(measurement)
    args.output.write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    main()
