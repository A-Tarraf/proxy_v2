#!/usr/bin/env python3
"""E2: dewrap with the live rank count n(t) vs. n pinned to the initial count.

Inputs: series.json from fetch_series.sh (`/trace/read`, epoch timestamps) and the HACC log with
`GT_IO <WRITE|READ> <first_start> <last_end> <bytes> <ranks>` lines (wall-clock
span of each I/O phase over all ranks).

dewrap() is a line-by-line port of dewrap_bandwidth() in proxy_v2 src/trace.rs,
so both variants run the proxy's algorithm and differ only in n.

Usage: e2_dewrap.py SERIES_JSON INNER_OUT [--fn mpi_file_write_at] [--mode WRITE] [--csv OUT]
"""
import argparse
import bisect
import json
import sys


def value_at(serie, ts):
    """Last value at or before ts (None before the first point)."""
    idx = bisect.bisect_right([p[0] for p in serie], ts)
    return None if idx == 0 else serie[idx - 1][1]


def dewrap(size, time, ranks):
    """Port of dewrap_bandwidth(): returns [(t, rate)] sample-and-hold points."""
    if len(size) < 2:
        return [(t, 0.0) for t, _ in size]
    ts0 = size[0][0]
    stamps = [p[0] for p in size]
    nbytes = [0.0] * len(size)
    for k in range(1, len(size)):
        ts, sz = size[k]
        prev_ts = stamps[k - 1]
        ds = sz - size[k - 1][1]
        if ds <= 0.0:
            continue
        cur, prev = value_at(time, ts), value_at(time, prev_ts)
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


def rate_on_grid(points, grid):
    """Sample-and-hold rate series evaluated on the grid."""
    stamps = [p[0] for p in points]
    res = []
    for g in grid:
        i = bisect.bisect_right(stamps, g)
        res.append(points[i - 1][1] if i > 0 else 0.0)
    return res


def gt_on_grid(phases, grid):
    """Ground truth: each phase's bytes spread uniformly over [first, last]."""
    res = [0.0] * len(grid)
    for a, b, nb, _ in phases:
        r = nb / (b - a)
        for i, g in enumerate(grid):
            if a <= g < b:
                res[i] += r
    return res


def burst_onsets(rate, grid, phases, pad=2.0):
    """Per GT phase: first grid time with reconstructed rate > 0 inside [a-pad, b+pad]."""
    out = []
    for a, b, nb, nr in phases:
        on = next((g for g, r in zip(grid, rate) if a - pad <= g <= b + pad and r > 0), None)
        out.append(on)
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("series", help="series.json from fetch_series.sh (epoch timestamps)")
    ap.add_argument("inner")
    ap.add_argument("--fn", default="mpi_file_write_at")
    ap.add_argument("--mode", default="WRITE")
    ap.add_argument("--dt", type=float, default=0.05)
    ap.add_argument("--csv")
    ap.add_argument("--decimate", type=int, default=1, help="keep every k-th trace sample (trace size / k)")
    a = ap.parse_args()

    m = json.load(open(a.series))
    size, time, nlive = m["size"], m["time"], m["ranks"]
    if a.decimate > 1:  # time/ranks/hits are read with value_at at these stamps
        size = size[::a.decimate] + ([size[-1]] if (len(size) - 1) % a.decimate else [])
    a.fn = m.get("fn", a.fn)

    phases = []
    for line in open(a.inner, errors="replace"):
        f = line.split()
        if len(f) == 6 and f[0] == "GT_IO" and f[1] == a.mode:
            phases.append((float(f[2]), float(f[3]), float(f[4]), int(f[5])))

    # Initial rank count: HACC's own size in its first I/O phase (the trace's
    # n(t) still ramps while the first ranks connect)
    if phases:
        n0 = phases[0][3]
    else:  # first value held for >= 5 consecutive samples (end of the startup ramp)
        n0 = next(v for i, (_, v) in enumerate(nlive) if all(w == v for _, w in nlive[i:i + 5]))

    # "wrapped": no dewrap, each sample's bytes at its completion sample
    wrapped = [(size[k - 1][0], (size[k][1] - size[k - 1][1]) / (size[k][0] - size[k - 1][0]))
               for k in range(1, len(size))] + [(size[-1][0], 0.0)]
    hits = m.get("hits")
    prev_stamp = {size[k][0]: size[k - 1][0] for k in range(1, len(size))}

    def hits_delta(ts):
        c = (value_at(hits, ts) or 0) - (value_at(hits, prev_stamp.get(ts, ts)) or 0)
        return round(c) if c >= 1 else 10 ** 9

    variants = {
        "live": dewrap(size, time, lambda ts: value_at(nlive, ts)),
        "fixed": dewrap(size, time, lambda ts: n0),
        # proxy since 2026-11-16: divisor min(n(t), calls completed in the sample)
        "live_hits": dewrap(size, time, lambda ts: min(max(round(value_at(nlive, ts) or 1), 1), hits_delta(ts)))
        if hits else None,
        "wrapped": wrapped,
    }
    variants = {k: v for k, v in variants.items() if v is not None}
    t_lo = min([size[0][0]] + [p[0] for p in phases]) - 1
    t_hi = max([size[-1][0]] + [p[1] for p in phases]) + 1
    grid = [t_lo + i * a.dt for i in range(int((t_hi - t_lo) / a.dt) + 1)]
    gt = gt_on_grid(phases, grid) if phases else None
    total_ds = size[-1][1] - size[0][1]

    print(f"trace: {a.fn}  S total {total_ds:.4e} B  n0={n0:.0f}  "
          f"n(t) range {min(v for _, v in nlive):.0f}..{max(v for _, v in nlive):.0f}")
    gaps = sorted(size[k][0] - size[k - 1][0] for k in range(1, len(size)))
    print(f"sampling: median {gaps[len(gaps) // 2] * 1e3:.0f} ms  p90 {gaps[9 * len(gaps) // 10] * 1e3:.0f} ms")
    # Per-rank in-call time of each write sample, in units of that sample's period
    span = []
    for k in range(1, len(size)):
        cur, prev = value_at(time, size[k][0]), value_at(time, size[k - 1][0])
        n, w = value_at(nlive, size[k][0]), size[k][0] - size[k - 1][0]
        if size[k][1] > size[k - 1][1] and None not in (cur, prev, n) and w > 0:
            span.append((cur - prev) / max(round(n), 1) / w)
    span.sort()
    if span:
        print(f"dT/n per write sample [samples]: median {span[len(span) // 2]:.2f}  "
              f"p90 {span[9 * len(span) // 10]:.2f}  max {span[-1]:.2f}")
    if phases:
        gt_bytes = sum(p[2] for p in phases)
        print(f"ground truth: {len(phases)} {a.mode} phases, {gt_bytes:.4e} B "
              f"(trace/GT bytes = {total_ds / gt_bytes:.4f})")
    rows = {}
    for name, pts in variants.items():
        r = rate_on_grid(pts, grid)
        rows[name] = r
        integral = sum(pts[i][1] * (pts[i + 1][0] - pts[i][0]) for i in range(len(pts) - 1))
        line = f"{name:9s}: bytes conserved {integral / total_ds:.4f}  peak {max(r) / 1e9:.2f} GB/s"
        if gt:
            # Fraction of bytes placed at the wrong time: 0.5 * L1(r - gt) / total
            l1 = 0.5 * sum(abs(x - y) for x, y in zip(r, gt)) / sum(gt)
            on = burst_onsets(r, grid, phases)
            # Bytes placed inside any true phase window (no assumption about the shape inside it)
            inside = sum(x for x, g in zip(r, grid) if any(pa <= g < pb for pa, pb, _, _ in phases)) / sum(r)
            line += f"  inside GT windows {inside:.3f}  misplaced bytes (uniform GT) {l1:.3f}"
            print(line)
            by_n = {}
            for (pa, pb, nb, nr), o in zip(phases, on):
                if o is not None:
                    by_n.setdefault(nr, []).append(o - pa)
            for nr in sorted(by_n):
                e = by_n[nr]
                print(f"        ranks={nr:4d}: {len(e):2d} bursts, onset error mean {sum(e) / len(e):+.2f} s "
                      f"(min {min(e):+.2f}, max {max(e):+.2f})")
        else:
            print(line)
    d = 0.5 * sum(abs(x - y) for x, y in zip(rows["live"], rows["fixed"])) * a.dt / total_ds
    print(f"live vs fixed: {d:.4f} of the bytes placed differently")
    if "live_hits" in rows:
        d = 0.5 * sum(abs(x - y) for x, y in zip(rows["live"], rows["live_hits"])) * a.dt / total_ds
        print(f"live vs live_hits: {d:.4f} of the bytes placed differently")
    if a.csv:
        with open(a.csv, "w") as f:
            f.write("t,live,fixed,wrapped" + (",gt" if gt else "") + "\n")
            for i, g in enumerate(grid):
                f.write(f"{g:.3f},{rows['live'][i]:.1f},{rows['fixed'][i]:.1f},{rows['wrapped'][i]:.1f}" +
                        (f",{gt[i]:.1f}" if gt else "") + "\n")


if __name__ == "__main__":
    sys.exit(main())
