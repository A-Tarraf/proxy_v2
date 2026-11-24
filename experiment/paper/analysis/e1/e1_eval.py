#!/usr/bin/env python3
"""E1: wrapped vs. dewrapped bandwidth against per-call ground truth.

Inputs (run dir from e1_run.sh): out.txt (GT_CALL rank burst call t_start t_end bytes),
series.json (job trace: cumulative size/time of mpi_file_write_at, job_mpi_ranks).

Variants, all from the same trace counters:
  deriv  : dS/dt per sample interval (what a detector derivating the counter sees)
  gauge  : dS/dT per sample interval (upstream ___bandwidth___: per-rank in-call speed)
  dewrap : dewrap_bandwidth() of src/trace.rs (live n from job_mpi_ranks)
"ideal_*" rerun deriv/dewrap on counters rebuilt exactly from GT at the same sample
times (call accounted at its end), i.e. the algorithm alone, without pipeline lag.

GT bandwidth: each call's bytes spread uniformly over [t_start, t_end], summed.
Metrics: EMD = 1-D Wasserstein distance between the normalised byte-time
distributions (s; how far bytes sit from where they were written); inside = share
of bytes inside a GT call interval; peak = median over bursts of peak/GT peak;
mass = integral / GT bytes.

Usage: e1_eval.py RUN_DIR [--dt 0.005] [--json]
"""
import argparse
import bisect
import json
import os
import sys


def value_at(serie, ts):
    idx = bisect.bisect_right([p[0] for p in serie], ts)
    return None if idx == 0 else serie[idx - 1][1]


def dewrap(size, time, ranks):
    """Port of dewrap_bandwidth() (src/trace.rs), identical to E2's e2_dewrap.py."""
    if len(size) < 2:
        return [(t, 0.0) for t, _ in size]
    ts0 = size[0][0]
    stamps = [p[0] for p in size]
    nbytes = [0.0] * len(size)
    for k in range(1, len(size)):
        ts, sz = size[k]
        ds = sz - size[k - 1][1]
        if ds <= 0.0:
            continue
        cur, prev = value_at(time, ts), value_at(time, stamps[k - 1])
        dt = cur - prev if cur is not None and prev is not None else 0.0
        n = ranks(ts)
        n = max(round(n if n is not None else 1.0), 1.0)
        start = max(ts - dt / n, ts0)
        span = ts - start
        if dt <= 1e-9 or span <= 1e-9:
            nbytes[k] += ds
            continue
        j = max(bisect.bisect_right(stamps, start), 1)
        while j <= k:
            lo, hi = max(stamps[j - 1], start), min(stamps[j], ts)
            if hi > lo:
                nbytes[j] += ds * (hi - lo) / span
            j += 1
    out = []
    for k in range(1, len(size)):
        w = stamps[k] - stamps[k - 1]
        out.append((stamps[k - 1], nbytes[k] / w if w > 1e-9 else 0.0))
    out.append((stamps[-1], 0.0))
    return out


def per_interval(size, denom):
    """Rate held over [t_{k-1}, t_k): dS_k / denom_k."""
    out = []
    for k in range(1, len(size)):
        ds = size[k][1] - size[k - 1][1]
        d = denom(k)
        out.append((size[k - 1][0], ds / d if ds > 0 and d > 1e-9 else 0.0))
    return out + [(size[-1][0], 0.0)]


def on_grid(points, grid):
    stamps = [p[0] for p in points]
    res = []
    for g in grid:
        i = bisect.bisect_right(stamps, g)
        res.append(points[i - 1][1] if i > 0 else 0.0)
    return res


def emd(a, b, dt):
    sa, sb = sum(a), sum(b)
    if sa <= 0 or sb <= 0:
        return float("nan")
    ca = cb = d = 0.0
    for x, y in zip(a, b):
        ca += x / sa
        cb += y / sb
        d += abs(ca - cb)
    return d * dt


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("run")
    ap.add_argument("--dt", type=float, default=0.005)
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--decimate", type=int, default=1,
                    help="keep every k-th trace sample (trace size / k): the cost of coarser sampling")
    a = ap.parse_args()

    calls = []
    for line in open(os.path.join(a.run, "out.txt")):
        f = line.split()
        if f and f[0] == "GT_CALL":
            calls.append((int(f[1]), int(f[2]), float(f[4]), float(f[5]), float(f[6])))
    m = json.load(open(os.path.join(a.run, "series.json")))
    size, time, nlive = m["size"], m["time"], m["ranks"]
    if a.decimate > 1:  # the other series are read with value_at at these stamps
        size = size[::a.decimate] + ([size[-1]] if (len(size) - 1) % a.decimate else [])
    # The write counter enters the trace with its first call: it was 0 at the frame before
    # (job_mpi_ranks is in every frame since the job connected)
    prev = [t for t, _ in nlive if t < size[0][0]]
    if prev and size[0][1] > 0:
        size.insert(0, [prev[-1], 0.0])
        time.insert(0, [prev[-1], 0.0])
    stamps = [p[0] for p in size]
    gaps = sorted(stamps[k] - stamps[k - 1] for k in range(1, len(stamps)))
    p_eff = gaps[len(gaps) // 2]
    durs = sorted(c[3] - c[2] for c in calls)
    delta = sum(durs) / len(durs)

    # Counters rebuilt from GT at the trace's own sample times (no pipeline lag)
    # One earlier frame, so a burst that ends before the first stamp still has an interval
    istamps = [t for t, _ in nlive if t < stamps[0]][-1:] + stamps

    iprev = {istamps[k]: istamps[k - 1] for k in range(1, len(istamps))}

    def ideal(field):
        return [[t, sum((c[4] if field == "size" else c[3] - c[2]) for c in calls if c[3] <= t)]
                for t in istamps]
    isize, itime = ideal("size"), ideal("time")
    nranks = len({c[0] for c in calls})

    hits = m.get("hits")
    if hits and size[0][0] < hits[0][0]:
        hits.insert(0, [size[0][0], 0.0])
    prev_stamp = {stamps[k]: stamps[k - 1] for k in range(1, len(stamps))}

    def hits_delta(ts):
        # same rule as dewrap_bandwidth() in src/trace.rs: no completed call -> keep n
        d = (value_at(hits, ts) or 0) - (value_at(hits, prev_stamp.get(ts, ts)) or 0)
        return round(d) if d >= 1 else 10 ** 9

    def tdelta(series):
        return lambda k: value_at(series, stamps[k]) - value_at(series, stamps[k - 1])

    variants = {
        "deriv": per_interval(size, lambda k: stamps[k] - stamps[k - 1]),
        "gauge": per_interval(size, tdelta(time)),
        "dewrap": dewrap(size, time, lambda ts: value_at(nlive, ts)),
        # proposed: divisor = ranks that can have completed calls in this sample, min(n(t), dHits)
        "dewrap_hits": dewrap(size, time, lambda ts: min(value_at(nlive, ts) or 1, hits_delta(ts))) if hits else None,
        "ideal_deriv": per_interval(isize, lambda k: istamps[k] - istamps[k - 1]),
        "ideal_dewrap": dewrap(isize, itime, lambda ts: nranks),
        # upper bound for a completion counter: divisor = calls completed in the sample (GT)
        "ideal_dewrap_c": dewrap(isize, itime, lambda ts: min(nranks, max(1, sum(
            1 for c in calls if iprev.get(ts, ts) < c[3] <= ts)))),
    }

    t_lo = min(min(c[2] for c in calls), stamps[0]) - 1
    t_hi = max(max(c[3] for c in calls), stamps[-1]) + 1
    grid = [t_lo + i * a.dt for i in range(int((t_hi - t_lo) / a.dt) + 1)]
    gt = [0.0] * len(grid)
    for _, _, t0, t1, nb in calls:
        r = nb / max(t1 - t0, a.dt)
        for i in range(max(0, int((t0 - t_lo) / a.dt)), min(len(grid), int((t1 - t_lo) / a.dt) + 1)):
            gt[i] += r
    busy = [g > 0 for g in gt]
    gt_bytes = sum(c[4] for c in calls)

    # Burst windows (all ranks): for per-burst peaks and pipeline lag
    bursts = {}
    for _, b, t0, t1, _ in calls:
        lo, hi = bursts.get(b, (t0, t1))
        bursts[b] = (min(lo, t0), max(hi, t1))
    win = [(lo - 0.5, hi + 2.0 + 2 * p_eff) for lo, hi in bursts.values()]

    def burst_peaks(r):
        out = []
        for lo, hi in win:
            idx = [i for i, g in enumerate(grid) if lo <= g < hi]
            pg = max(gt[i] for i in idx)
            out.append(max(r[i] for i in idx) / pg if pg > 0 else float("nan"))
        return sorted(out)[len(out) // 2]

    # Pipeline lag: time from a burst's last call end to the trace showing its bytes
    lags = []
    cum = 0.0
    for b in sorted(bursts):
        cum += sum(c[4] for c in calls if c[1] == b)
        t_seen = next((t for t, v in size if v >= cum - 1), None)
        if t_seen is not None:
            lags.append(t_seen - bursts[b][1])

    res = {"run": os.path.basename(a.run.rstrip("/")), "ranks": nranks, "calls": len(calls),
           "p_eff": p_eff, "delta_mean": delta, "delta_med": durs[len(durs) // 2],
           "rho": delta / p_eff, "trace_gt_bytes": (size[-1][1] - size[0][1]) / gt_bytes,
           "lag_med": sorted(lags)[len(lags) // 2] if lags else None}
    variants = {k: v for k, v in variants.items() if v is not None}
    for name, pts in variants.items():
        r = on_grid(pts, grid)
        mass = sum(pts[i][1] * (pts[i + 1][0] - pts[i][0]) for i in range(len(pts) - 1))
        res[name] = {"emd": emd(r, gt, a.dt), "inside": sum(x for x, bz in zip(r, busy) if bz) / max(sum(r), 1e-30),
                     "peak": burst_peaks(r), "mass": mass / gt_bytes}
    # Per burst: each burst is an independent event; its own call duration sets rho
    res["bursts"] = []
    rgrid = {name: on_grid(pts, grid) for name, pts in variants.items()}
    for b, (lo, hi) in zip(bursts, win):
        idx = [i for i, g in enumerate(grid) if lo <= g < hi]
        db = [c[3] - c[2] for c in calls if c[1] == b]
        row = {"b": b, "delta": sum(db) / len(db), "span": bursts[b][1] - bursts[b][0]}
        row["rho"] = row["delta"] / p_eff
        g = [gt[i] for i in idx]
        for name in variants:
            r = [rgrid[name][i] for i in idx]
            row[name] = emd(r, g, a.dt)
            row[name + "_in"] = sum(x for x, i in zip(r, idx) if busy[i]) / max(sum(r), 1e-30)
        res["bursts"].append(row)
    if a.json:
        print(json.dumps(res))
        return
    print(f"{res['run']}: {nranks} ranks, {len(calls)} calls, P_eff {p_eff * 1e3:.0f} ms, "
          f"call {delta:.3f} s (median {res['delta_med']:.3f}), rho {res['rho']:.2f}, "
          f"trace/GT bytes {res['trace_gt_bytes']:.4f}, lag {res['lag_med']:.3f} s")
    for name in variants:
        v = res[name]
        print(f"  {name:13s} EMD {v['emd']:.3f} s ({v['emd'] / delta:.2f} call)  inside {v['inside']:.3f}  "
              f"peak/GT {v['peak']:.2f}  mass {v['mass']:.3f}")


if __name__ == "__main__":
    sys.exit(main())
