"""Measure dependency outages on the local demonstration stack; existing volumes stay attached."""
from urllib import request, error
import json
import time
from demo import base_url, LAB, admin, compose, export, publish, query, verify
from fixtures import event, node

def probe(path):
    try:
        with request.urlopen(base_url() + path, timeout=15) as response:
            return response.status
    except error.HTTPError as exc:
        return exc.code


def main():
    tenant = "dependency-drill"
    scope = "core"
    version = 1 + max((w["version"] for w in export(tenant)["watermarks"]), default=0)
    entity = node(scope, "component", "outage-check", "Recovery check")
    row = event(tenant, scope, "drill", version, [entity], [])
    token = json.loads((LAB / "tokens.json").read_text())["full"]
    before = query(token, "lookup", start="core/component/Cargo.toml")
    compose("stop", "clickhouse")
    try:
        live, ready = probe("/health"), probe("/ready")
        verify((live,ready) == (200,503), "database outage did not produce expected health/readiness status")
        seq = publish(row, wait=False)["stream_sequences"][0]
    finally:
        restarted = time.monotonic()
        compose("start","clickhouse")
    deadline = restarted + 80
    while probe("/ready") != 200:
        if time.monotonic() > deadline:
            raise TimeoutError("ClickHouse readiness did not recover")
        time.sleep(.25)
    while admin("status")["ack_floor_stream_sequence"] < seq:
        if time.monotonic() > deadline:
            raise TimeoutError("consumer did not acknowledge the queued event")
        time.sleep(.25)
    recovered = export(tenant)
    verify(recovered["nodes"][entity["id"]] == entity, "queued entity was lost")
    verify(any(w["partition"] == "drill" and w["version"] == version for w in recovered["watermarks"]),
           "queued generation was not published")
    ch_seconds = time.monotonic() - restarted
    compose("stop","jetstream")
    try:
        retained = query(token, "lookup", start="core/component/Cargo.toml")
        verify(retained == before, "broker outage changed the published view")
    finally:
        started = time.monotonic()
        compose("start", "jetstream")
    deadline = started + 60
    while True:
        try:
            status = admin("status")
            if status["ack_floor_stream_sequence"] >= seq:
                break
        except Exception:
            pass
        if time.monotonic() >= deadline:
            raise TimeoutError("JetStream durable did not recover")
        time.sleep(.5)
    # Submit another version after broker restart and verify the worker receives it.
    second = event(tenant, scope, "drill", version + 1, [entity], [])
    publish(second)
    print(json.dumps({"health_during_storage_outage":live, "readiness_during_storage_outage":ready,
                      "queued_sequence":seq,"database_recovery_seconds":round(ch_seconds,3),
                      "readable_during_broker_outage":True,"post_broker_revision":version+1,
                      "broker_recovery_seconds": round(time.monotonic()-started,3)},indent=2))


if __name__ == "__main__":
    main()
