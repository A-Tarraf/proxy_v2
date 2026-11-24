#!/usr/bin/env python3
"""Simulate the proxy's trace size cap (-m) on a full-resolution trace.

Mirrors src/trace.rs: frames are appended; when the file exceeds the cap, fold() pairs
adjacent counter frames (value of the later frame, timestamp = mean of the two; an odd
last frame is dropped) and the trace's scrape period doubles, so afterwards only every
2^f-th incoming frame is kept. Frame size is taken as constant (the measured bytes/frame).

Input: a run dir with series.json (size, time, ranks[, hits]) at full resolution.
Output: OUT_DIR/series.json with the folded series (plus a copy of the GT files), and a
summary line (folds, frames kept, final size, final period).

Usage: e9_fold_sim.py RUN_DIR OUT_DIR --cap-mb 32 --frame-kb 57
"""
import argparse
import bisect
import json
import os
import shutil
import sys


def value_at(serie, ts):
    i = bisect.bisect_right([p[0] for p in serie], ts)
    return None if i == 0 else serie[i - 1][1]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("run")
    ap.add_argument("out")
    ap.add_argument("--cap-mb", type=float, required=True)
    ap.add_argument("--frame-kb", type=float, required=True)
    ap.add_argument("--period-ms", type=float, required=True,
                    help="requested sampling period; after f folds a frame is kept only if P*2^f has passed")
    a = ap.parse_args()
    m = json.load(open(os.path.join(a.run, "series.json")))
    keys = [k for k in ("size", "time", "ranks", "hits") if k in m]
    # every frame of the job carries job_mpi_ranks: use its stamps as the frame clock
    stamps = [t for t, _ in m["ranks"]]
    frames = [[t] + [value_at(m[k], t) for k in keys] for t in stamps]
    cap, fb = a.cap_mb * 1024 * 1024, a.frame_kb * 1024
    # the scraper skips a trace until its period has passed since the last scrape; the frames
    # arrive no faster than the sampling floor, so time (not frame index) decides what is kept
    kept, folds, last = [], 0, -1e18
    for f in frames:
        if (f[0] - last) * 1000 < a.period_ms * 2 ** folds * 0.999:
            continue
        kept.append(f)
        last = f[0]
        if len(kept) * fb > cap:
            pairs = [kept[j:j + 2] for j in range(0, len(kept) - 1, 2)]
            kept = [[(p[0][0] + p[1][0]) / 2] + p[1][1:] for p in pairs]  # later value, mean time
            folds += 1
    os.makedirs(a.out, exist_ok=True)
    out = {k: [[f[0], f[1 + j]] for f in kept if f[1 + j] is not None] for j, k in enumerate(keys)}
    json.dump(out, open(os.path.join(a.out, "series.json"), "w"))
    for g in ("out.txt", "params", "inner.out"):
        if os.path.exists(os.path.join(a.run, g)):
            shutil.copy(os.path.join(a.run, g), a.out)
    gaps = sorted(kept[k][0] - kept[k - 1][0] for k in range(1, len(kept)))
    print(f"{os.path.basename(a.run.rstrip('/'))} cap {a.cap_mb:g} MB: {folds} folds, {len(kept)}/{len(frames)} frames, "
          f"size {len(kept) * fb / 2**20:.1f} MB, last gap {gaps[-1] if gaps else 0:.2f} s, "
          f"median gap {gaps[len(gaps) // 2] if gaps else 0:.2f} s")


if __name__ == "__main__":
    sys.exit(main())
