#!/usr/bin/env python3
"""E1: accuracy vs trace size. Re-scores runs keeping every k-th sample (size / k).

Usage: e1_decimate.py RUN_DIR... [--k 1 2 4 8 16 32] [--json out.json]
Per k: median over bursts of EMD / call (deriv, dewrap, dewrap_hits) and of the bytes
inside the true call windows, plus the effective sample period.
"""
import argparse, json, os, subprocess, sys
HERE = os.path.dirname(os.path.abspath(__file__))
ap = argparse.ArgumentParser()
ap.add_argument("runs", nargs="+")
ap.add_argument("--k", type=int, nargs="+", default=[1, 2, 4, 8, 16, 32])
ap.add_argument("--json")
a = ap.parse_args()
res = []
for k in a.k:
    rows, peff = [], []
    for r in a.runs:
        o = subprocess.run([sys.executable, "-I", os.path.join(HERE, "e1_eval.py"), r, "--json", "--decimate", str(k)],
                           capture_output=True, text=True)
        if o.returncode:
            print(r, k, "failed", o.stderr.strip().splitlines()[-1:]); continue
        j = json.loads(o.stdout); peff.append(j["p_eff"]); rows += j["bursts"]
    med = lambda f: sorted(f(b) for b in rows)[len(rows) // 2]
    row = {"k": k, "p_eff": sorted(peff)[len(peff) // 2], "n": len(rows),
           "rho": med(lambda b: b["rho"]),
           **{v: med(lambda b, v=v: b[v] / b["delta"]) for v in ("deriv", "dewrap", "dewrap_hits")},
           **{v + "_in": med(lambda b, v=v: b[v + "_in"]) for v in ("deriv", "dewrap", "dewrap_hits")}}
    res.append(row)
    print(f"k {k:3d}  size 1/{k:<3d} P_eff {row['p_eff']*1e3:6.0f} ms  rho {row['rho']:6.2f}  "
          f"EMD/call deriv {row['deriv']:.2f} dewrap {row['dewrap']:.2f} hits {row['dewrap_hits']:.2f}  "
          f"inside {row['deriv_in']:.3f} {row['dewrap_in']:.3f} {row['dewrap_hits_in']:.3f}")
if a.json:
    json.dump(res, open(a.json, "w"), indent=1)
