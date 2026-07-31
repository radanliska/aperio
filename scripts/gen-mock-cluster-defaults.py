#!/usr/bin/env python3
"""Regenerates crates/ap-mockes/data/cluster-defaults.json: the settings the mock lists, with
realistic default values from a real cluster and a flag for each saying whether the settings
catalog (crates/ap-es/data/cluster-settings-catalog.json) calls it dynamic.

The mock refuses writes to non-dynamic keys with ES's error text, so the flag must agree with the
catalog; the test `catalog_keys_exist_in_the_recorded_defaults` (crates/ap-es/tests/real_catalog.rs)
fails when it does not. Run it after every catalog change, and after an ES upgrade to refresh the
defaults:

    python3 -I scripts/gen-mock-cluster-defaults.py [--es https://localhost:9202] [--user elastic] [--password changeme]

Without --es only the flags are recomputed from the existing file. Keys that the cluster sets
explicitly are not in its defaults answer: their rows are kept from the existing file. Node
specific values (names, paths, addresses) are scrubbed.
"""
import argparse, base64, json, re, ssl, urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CATALOG = ROOT / "crates/ap-es/data/cluster-settings-catalog.json"
OUT = ROOT / "crates/ap-mockes/data/cluster-defaults.json"
SCRUB = {
    "cluster.initial_master_nodes": [], "cluster.name": "mock-cluster", "discovery.seed_hosts": [],
    "node.external_id": "mock-node", "node.name": "mock-node",
    "path.home": "/usr/share/elasticsearch", "path.logs": "/usr/share/elasticsearch/logs",
}


def fetch(url, user, password):
    ctx = ssl.create_default_context()
    ctx.check_hostname = False
    ctx.verify_mode = ssl.CERT_NONE
    req = urllib.request.Request(url.rstrip("/") + "/_cluster/settings?include_defaults=true&flat_settings=true")
    req.add_header("Authorization", "Basic " + base64.b64encode(f"{user}:{password}".encode()).decode())
    with urllib.request.urlopen(req, context=ctx) as r:
        return json.load(r)["defaults"]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--es")
    ap.add_argument("--user", default="elastic")
    ap.add_argument("--password", default="changeme")
    args = ap.parse_args()
    values = {k: v for k, v, _ in json.loads(OUT.read_text())}
    if args.es:
        values.update(fetch(args.es, args.user, args.password))
        values.update(SCRUB)
    cat = json.loads(CATALOG.read_text())
    entries = [e["key"] for e in cat["entries"] if 9 in e.get("majors", [8, 9])]
    static = set(cat["static_exceptions"])
    patterns = [(re.compile("^" + ".+".join(map(re.escape, p.split("*"))) + "$")) for p in entries if "*" in p]

    def dynamic(k):
        if k in static:
            return False
        return k in entries or any(p.match(k) for p in patterns)

    rows = [[k, v, dynamic(k)] for k, v in sorted(values.items())]
    OUT.write_text("[\n" + ",\n".join(json.dumps(r) for r in rows) + "\n]\n")
    print(f"{len(rows)} settings, {sum(r[2] for r in rows)} dynamic -> {OUT.relative_to(ROOT)}")


main()
