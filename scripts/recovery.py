"""Interrupt this Compose project's worker strictly between storage commit and broker ack."""
import os
import json
import time
from demo import admin, compose, publish


def crash_after_write(observation, generation):
    env = dict(os.environ, GRAPH_ACK_DELAY_MS="15000")
    compose("up", "-d", "--no-deps", "--force-recreate", "worker", env=env)
    # Use an unchanged higher-version publication in a dedicated partition. The
    # logical graph remains identical and the live worker must write the observation.
    fault = dict(observation, partition="drill:ack-gap", version=generation,
                 event_id=f"ack-gap-{generation}", nodes=[], edges=[])
    def delivery(sequence, minimum):
        lines = compose("logs", "--no-color", "--no-log-prefix", "worker").splitlines()
        for line in lines:
            try:
                fields = json.loads(line).get("fields", {})
            except ValueError:
                continue
            if fields.get("stream_sequence") == sequence and fields.get("deliveries",0) >= minimum:
                return fields
        return None
    try:
        sequence = publish(fault, wait=False)["stream_sequences"][0]
        deadline = time.monotonic() + 50
        while not delivery(sequence, 1):
            if time.monotonic() > deadline:
                raise TimeoutError("worker never confirmed write-before-ack")
            time.sleep(0.25)
        compose("kill","-s","SIGKILL","worker")
        restart = time.monotonic()
    finally:
        compose("up","-d","--no-deps","--force-recreate","worker")
    deadline = time.monotonic() + 95
    while True:
        seen = delivery(sequence, 2)
        status = admin("status")
        if seen and status["ack_floor_stream_sequence"] >= sequence:
            return {"stream_sequence":sequence, "deliveries":seen["deliveries"],
                    "recovery_seconds":round(time.monotonic()-restart,3),
                    "ack_floor":status["ack_floor_stream_sequence"]}
        if time.monotonic()>deadline:
            raise TimeoutError("original sequence never reached the restarted consumer's acknowledgment floor")
        time.sleep(0.5)
