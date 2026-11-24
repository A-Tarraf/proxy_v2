#!/usr/bin/env python3
"""Per-node MPI rank count (proxy_mpi_ranks gauge, value = total / hits) from the root's
`Node: <host>` traces of one E2 run, as change points on the run timeline of runs.json.

Usage: pernode_ranks.py RUN_DIR PORT OUT_JSON   (a replay proxy on PORT serves RUN_DIR/pn_replay)
"""
import json, subprocess, sys, urllib.parse, urllib.request
run, port, out = sys.argv[1], sys.argv[2], sys.argv[3]
base = f"http://localhost:{port}"
traces = json.load(urllib.request.urlopen(base + "/trace/list"))
ev0 = min(float(l.split()[0]) for l in open(f"{run}/proxy_events.log") if l.strip())
m = json.load(open(f"{run}/series.json"))
t0 = min(ev0, m["ranks"][0][0]) - 5  # same origin as runs.json
nodes = []
for tr in traces:
    j = tr["desc"]["jobid"]
    if not j.startswith("Node: ") or tr["size"] == 0:
        continue
    q = urllib.parse.urlencode({"job": j, "filter": "proxy_mpi_ranks"})
    ts = json.load(urllib.request.urlopen(f"{base}/trace/read?{q}"))["time_serie"]
    pts, prev = [], None
    for t, v in ts:
        g = list(v.values())[0]
        val = g["total"] / g["hits"] if "total" in g and g.get("hits") else g.get("value", 0)
        val = round(val)
        if val != prev:
            pts.append([round(t - t0, 2), val]); prev = val
    nodes.append({"host": j[6:], "pts": pts, "max": max(p[1] for p in pts) if pts else 0})
    print(j, len(ts), "samples,", len(pts), "changes, max", nodes[-1]["max"])
nodes.sort(key=lambda n: (min((t for t, v in n["pts"] if v > 0), default=1e9), n["host"]))
phases = []
for line in open(f"{run}/inner.out", errors="replace"):
    f = line.split()
    if len(f) == 6 and f[0] == "GT_IO" and f[1] == "WRITE":
        phases.append([round(float(f[2]) - t0, 2), round(float(f[3]) - t0, 2)])
json.dump({"nodes": nodes, "phases": phases, "end": round(m["ranks"][-1][0] - t0, 1)}, open(out, "w"))
