#!/usr/bin/env python3
"""E1: collect per-burst metrics of all runs, bin by rho, compare with model.csv.

Usage: e1_aggregate.py RUN_DIR... [--csv bursts.csv] [--json results.json]
"""
import argparse
import json
import math
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
VARS = ("deriv", "gauge", "dewrap", "dewrap_hits", "ideal_deriv", "ideal_dewrap", "ideal_dewrap_c")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("runs", nargs="+")
    ap.add_argument("--csv", default="bursts.csv")
    ap.add_argument("--json", default="results.json")
    a = ap.parse_args()
    rows, runs = [], []
    for r in a.runs:
        out = subprocess.run([sys.executable, "-I", os.path.join(HERE, "e1_eval.py"), r, "--json"],
                             capture_output=True, text=True)
        if out.returncode:
            print(f"{r}: eval failed: {out.stderr.strip().splitlines()[-1:]}")
            continue
        res = json.loads(out.stdout)
        params = dict(kv.split("=") for kv in open(os.path.join(r, "params")).readline().split())
        res["np"], res["P"], res["bytes"] = int(params["NP"]), int(params["P"]), int(params["BYTES"])
        runs.append({k: v for k, v in res.items() if k != "bursts"})
        for b in res["bursts"]:
            rows.append(dict(run=res["run"], np=res["np"], P=res["P"], p_eff=res["p_eff"], **b))
        print(f"{res['run']:22s} P_eff {res['p_eff'] * 1e3:5.0f} ms  call {res['delta_mean']:6.3f} s  "
              f"rho {res['rho']:6.2f}  trace/GT {res['trace_gt_bytes']:.4f}  lag {res['lag_med']:.2f} s  "
              f"inside deriv/dewrap {res['deriv']['inside']:.3f}/{res['dewrap']['inside']:.3f}")
    with open(a.csv, "w") as f:
        cols = ["run", "np", "P", "p_eff", "b", "delta", "span", "rho"] + [v for x in VARS for v in (x, x + "_in")]
        f.write(",".join(cols) + "\n")
        for r in rows:
            f.write(",".join(str(r[c]) for c in cols) + "\n")
    # rho bins (half-decade), EMD normalised by call duration, median per bin
    bins = {}
    for r in rows:
        k = math.floor(math.log10(max(r["rho"], 1e-3)) * 2) / 2
        bins.setdefault((r["np"], k), []).append(r)
    summary = []
    print("\nEMD / call duration (median) and bytes inside true call windows, per rho bin")
    print(" np  rho-bin        n  deriv  dewrap  ideal_dw  ideal_c | in_deriv in_dewrap in_ideal_c")
    for (np_, k) in sorted(bins):
        g = bins[(np_, k)]
        med = lambda key: sorted(x[key] for x in g)[len(g) // 2]
        rel = lambda v: sorted(x[v] / x["delta"] for x in g)[len(g) // 2]
        s = {"np": np_, "rho_lo": 10 ** k, "rho_hi": 10 ** (k + 0.5), "n": len(g),
             "deriv": rel("deriv"), "dewrap": rel("dewrap"), "ideal_dewrap": rel("ideal_dewrap"), "dewrap_hits": rel("dewrap_hits"), "ideal_c": rel("ideal_dewrap_c"), "ideal_c_in": med("ideal_dewrap_c_in"), "hits_in": med("dewrap_hits_in"),
             "deriv_in": med("deriv_in"), "dewrap_in": med("dewrap_in")}
        summary.append(s)
        print(f" {np_:2d}  {s['rho_lo']:6.2f}-{s['rho_hi']:<6.2f} {len(g):3d}  {s['deriv']:5.2f}  {s['dewrap']:6.2f}  {s['ideal_dewrap']:8.2f}  {s['ideal_c']:7.2f} | "
              f"{s['deriv_in']:8.3f} {s['dewrap_in']:9.3f} {s['ideal_c_in']:10.3f}")
    json.dump({"runs": runs, "bins": summary}, open(a.json, "w"), indent=1)


if __name__ == "__main__":
    sys.exit(main())
