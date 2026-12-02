"""Initialize local-only credentials once. Run from the repository root."""
import hashlib
import json
import os
from pathlib import Path
import secrets

ROOT = Path(__file__).resolve().parents[1]
LAB = ROOT / ".lab"


def digest(value):
    return hashlib.sha256(value.encode()).hexdigest()


def main():
    LAB.mkdir(exist_ok=True, mode=0o700)
    if (ROOT / ".env").exists():
        if not (LAB / "policy/policy.json").is_file():
            raise SystemExit("Existing .env has no associated .lab/policy/policy.json")
        print("Using existing local credentials.")
        return
    for subdir in ("policy", "input", "database"):
        (LAB / subdir).mkdir(exist_ok=True)
    keys = {name: secrets.token_hex(32) for name in
            ("full", "limited", "outsider", "CH_PASSWORD", "READ_PASSWORD", "BUS_TOKEN", "metrics", "GRAFANA_PASSWORD")}
    principals = [
        {"token_sha256": digest(keys[name]), "tenant": tenant, "scopes": scopes}
        for name, tenant, scopes in [
            ("full", "studio", ["advisories", "ledger", "portal", "core"]),
            ("limited", "studio", ["advisories", "portal", "core"]),
            ("outsider", "other", ["advisories", "ledger", "portal", "core"])]
    ]
    (LAB / "policy/policy.json").write_text(json.dumps({"principals": principals}, indent=2))
    (LAB / "tokens.json").write_text(json.dumps({k: keys[k] for k in ("full", "limited", "outsider")}))
    (LAB / "metrics-token").write_text(keys["metrics"])
    # API has exactly one SELECT grant and no write or DDL grant.
    (LAB / "database/reader.xml").write_text(
        "<clickhouse><users><graph_reader><password_sha256_hex>" + digest(keys["READ_PASSWORD"])
        + "</password_sha256_hex><networks><ip>::/0</ip></networks><profile>default</profile>"
        "<quota>default</quota><grants><query>GRANT SELECT ON graph.graph_observations_v1</query>"
        "</grants></graph_reader></users></clickhouse>")
    env = {k: keys[k] for k in ("CH_PASSWORD", "READ_PASSWORD", "BUS_TOKEN", "GRAFANA_PASSWORD")}
    env["METRICS_HASH"] = digest(keys["metrics"])
    with (ROOT / ".env").open("x", newline="\n") as output:
        output.writelines(f"{k}={v}\n" for k, v in env.items())
    if os.name == "posix":
        for path in (ROOT / ".env", LAB / "tokens.json"):
            path.chmod(0o600)
    print("Local credentials created. Explorer tokens are in .lab/tokens.json.")


if __name__ == "__main__":
    main()
