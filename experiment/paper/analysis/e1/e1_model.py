#!/usr/bin/env python3
"""E1 prediction: timing error (EMD / call duration) vs. rho for one ideal burst.

One burst of n synchronous ranks writing for delta seconds, sampled every P with
uniform random phase; counters exact at the sample times (call accounted at its end).
deriv puts the bytes over the completion interval [t_k - P, t_k]; dewrap over
[t_k - delta, t_k] binned on the sample grid (same code as e1_eval.dewrap).
Closed form for rho >> 1: deriv -> 1/2 (bytes centred delta/2 late), dewrap -> ~1/(2 rho).

Usage: e1_model.py [--out model.csv]
"""
import argparse
import math
import random
import sys

sys.path.insert(0, __file__.rsplit("/", 1)[0])
from e1_eval import dewrap, emd, on_grid, per_interval  # noqa: E402


def one(rho, phase, n=4, P=1.0, dt=None):
    delta = rho * P
    dt = dt or min(P, delta) / 200
    s0 = 5 * P + phase * P  # call start
    e = s0 + delta
    stamps = [k * P for k in range(int((e + 5 * P) / P) + 2)]
    size = [[t, n * 1.0 if t >= e else 0.0] for t in stamps]
    time = [[t, n * delta if t >= e else 0.0] for t in stamps]
    grid = [i * dt for i in range(int(stamps[-1] / dt) + 1)]
    gt = [1.0 if s0 <= g < e else 0.0 for g in grid]
    out = {}
    out["deriv"] = emd(on_grid(per_interval(size, lambda k: P), grid), gt, dt) / delta
    out["dewrap"] = emd(on_grid(dewrap(size, time, lambda ts: n), grid), gt, dt) / delta
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default="model.csv")
    a = ap.parse_args()
    random.seed(1)
    rows = []
    for i in range(41):
        rho = 10 ** (-2 + i * 0.1)  # 0.01 .. 100
        acc = {"deriv": 0.0, "dewrap": 0.0}
        reps = 40
        for _ in range(reps):
            r = one(rho, random.random())
            for k in acc:
                acc[k] += r[k] / reps
        rows.append((rho, acc["deriv"], acc["dewrap"]))
        print(f"rho {rho:8.3f}  deriv {acc['deriv']:.3f}  dewrap {acc['dewrap']:.3f}")
    with open(a.out, "w") as f:
        f.write("rho,deriv,dewrap\n")
        for r in rows:
            f.write(",".join(f"{x:.5g}" for x in r) + "\n")


if __name__ == "__main__":
    sys.exit(main())
