"""Warm REST measurements against the demo organization. Run after scripts/demo.py."""
from concurrent.futures import ThreadPoolExecutor
import json
import math
from pathlib import Path
import platform
import statistics
import sys
from time import perf_counter

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
from demo import FINDING, LAB, export, query
from fixtures import node_id


def run(token, concurrency, repeats, op, args):
    def once(_):
        start = perf_counter()
        result = query(token, op, **args)
        if result["truncated"]:
            raise ValueError("Benchmark exceeded query budget")
        return (perf_counter() - start) * 1000, len(result["matches"])
    once(0)
    start = perf_counter()
    with ThreadPoolExecutor(max_workers=concurrency) as pool:
        samples = list(pool.map(once, range(repeats)))
    elapsed = perf_counter() - start
    values = sorted(v for v, _ in samples)
    if len({n for _, n in samples}) != 1:
        raise ValueError("query result changed during benchmark")
    return {"op":op, "args":args, "clients":concurrency,"repetitions":repeats, "matches":samples[0][1],
            "p50_ms": round(statistics.median(values),2), "p95_ms":round(values[math.ceil(.95*len(values))-1],2),
            "requests_per_second":round(repeats/elapsed,1)}


def main():
    graph = export("studio")
    degree = dict.fromkeys(graph["nodes"], 0)
    for edge in graph["edges"]:
        degree[edge["from"]] += 1
        degree[edge["to"]] += 1
    token = json.loads((LAB / "tokens.json").read_text())["full"]
    rows = [run(token, concurrency, 25, op, args)
            for op,args in [
              ("neighbors", {"start":node_id("core","component","Cargo.toml")}),
              ("exposure",{"start":FINDING,"depth":9,"limit":200}),
              ("lineage",{"start":node_id("core","deployment","release-1"),"depth":6,"limit":200})]
            for concurrency in (1,3)]
    report={"client":platform.platform(), "logical_processors":__import__("os").cpu_count(),
            "nodes":len(degree), "edges":len(graph["edges"]), "median_degree":statistics.median(degree.values()),
            "maximum_degree":max(degree.values()), "cache":"one warmup per case, no application result cache",
            "method":"client-side HTTP request through authenticated service, including JSON decoding; pooled thread clients",
            "results":rows}
    (LAB / "rest-latency.json").write_text(json.dumps(report, indent=2))
    print(json.dumps(report,indent=2))


if __name__=="__main__":
    main()
