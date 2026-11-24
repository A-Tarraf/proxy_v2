#!/usr/bin/env python3
"""E1 scaling summary: per node count, medians over all bursts of all repetitions.

Usage: e1_scaling.py STAMP N... [--json out.json]
Reads runs_mn5/e1mn5_<STAMP>_n<N>_p20_b256_r*/ (from e1_mn5_fetch.sh <STAMP>_n<N>) and the job
traces in mn5/run_<STAMP>_n<N>/p20/root_prof/traces/.
"""
import argparse, glob, json, os, subprocess, sys
HERE = os.path.dirname(os.path.abspath(__file__))
BASE = os.path.dirname(HERE)
ap = argparse.ArgumentParser()
ap.add_argument("stamp")
ap.add_argument("nodes", nargs="+", type=int)
ap.add_argument("--json")
a = ap.parse_args()
med = lambda v: sorted(v)[len(v) // 2] if v else float("nan")
rows = []
for n in a.nodes:
    runs = sorted(glob.glob(f"{BASE}/runs_mn5/e1mn5_{a.stamp}_n{n}_p20_*"))
    bursts, peff, lag, bgt = [], [], [], []
    for r in runs:
        o = subprocess.run([sys.executable, "-I", os.path.join(HERE, "e1_eval.py"), r, "--json"], capture_output=True, text=True)
        if o.returncode:
            print(r, "eval failed", o.stderr.strip().splitlines()[-1:]); continue
        j = json.loads(o.stdout)
        bursts += j["bursts"]; peff.append(j["p_eff"]); lag.append(j["lag_med"]); bgt.append(j["trace_gt_bytes"])
    traces = glob.glob(f"{BASE}/mn5/run_{a.stamp}_n{n}/p20/root_prof/traces/e1mn5_*.trace")
    tsize = med([os.path.getsize(t) for t in traces])
    frames = med([len(json.load(open(f"{r}/series.json"))["ranks"]) for r in runs]) if runs else 0
    row = {"nodes": n, "ranks": 56 * n, "runs": len(runs), "bursts": len(bursts),
           "p_eff_ms": med(peff) * 1e3, "lag_s": med(lag), "trace_gt_bytes": min(bgt) if bgt else None,
           "call_s": med([b["delta"] for b in bursts]), "rho": med([b["rho"] for b in bursts]),
           "trace_mb": tsize / 2**20, "frame_kb": tsize / max(frames, 1) / 1024}
    for v in ("deriv", "dewrap", "dewrap_hits"):
        row[v] = med([b[v] / b["delta"] for b in bursts])
        row[v + "_in"] = med([b[v + "_in"] for b in bursts])
    rows.append(row)
    print(f"N={n:2d} ({56*n:4d} ranks) runs {row['runs']} bursts {row['bursts']:2d}  P_eff {row['p_eff_ms']:5.0f} ms  lag {row['lag_s']:.2f} s  "
          f"call {row['call_s']:.2f} s  rho {row['rho']:5.1f}  trace {row['trace_mb']:6.1f} MB ({row['frame_kb']:.0f} KB/frame)  "
          f"EMD/call deriv {row['deriv']:.2f} dewrap {row['dewrap_hits']:.2f}  inside {row['deriv_in']:.3f} -> {row['dewrap_hits_in']:.3f}")
if a.json:
    json.dump(rows, open(a.json, "w"), indent=1)
