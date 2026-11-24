#!/usr/bin/env python3
"""Overhead of the proxy on HACC-IO: per node count and config, vs the plain runs.

Input: local copies of MN5 ovhd/run_<TAG>/ (results.txt, <cfg>_r<k>.out, p<P>_r<k>/{proxy_usage.log,
trace_size.txt}). Proxy CPU = utime+stime ticks (100 Hz) over the run, per proxy process.
Usage: ovhd_analyze.py RUN_DIR... [--json out.json]
"""
import argparse, collections, glob, json, os, statistics as st, sys
ap = argparse.ArgumentParser()
ap.add_argument("runs", nargs="+")
ap.add_argument("--json")
a = ap.parse_args()
out = []
for d in a.runs:
    params = dict(kv.split("=") for kv in open(f"{d}/params").read().split() if "=" in kv)
    n = int(params["nodes"])
    wall = collections.defaultdict(dict)
    for line in open(f"{d}/results.txt").readlines()[1:]:
        r, cfg, w = line.split()
        wall[cfg][int(r)] = float(w)
    io = collections.defaultdict(dict)
    for f in glob.glob(f"{d}/*_r*.out"):
        cfg, r = os.path.basename(f)[:-4].rsplit("_r", 1)
        ph = [l.split() for l in open(f, errors="replace") if l.startswith("GT_IO ")]
        io[cfg][int(r)] = sum(float(p[3]) - float(p[2]) for p in ph)
        if sum(1 for l in open(f, errors="replace") if "CONTENTS VERIFIED... Success" in l) < int(params["RUNS"]):
            print("WARNING unverified", f)
    base = wall["plain"]
    for cfg in sorted(wall, key=lambda c: (c != "plain", -int(c[1:]) if c != "plain" else 0)):
        reps = sorted(wall[cfg])
        # paired by repetition: plain and the proxy configs of one rep ran back to back
        rel = [wall[cfg][r] / base[r] - 1 for r in reps if r in base]
        row = {"nodes": n, "ranks": n * int(params["PPN"]), "cfg": cfg, "reps": len(reps),
               "wall_mean": st.mean(wall[cfg][r] for r in reps), "wall_sd": st.pstdev([wall[cfg][r] for r in reps]),
               "ovhd_mean": st.mean(rel) if cfg != "plain" else 0.0, "ovhd_sd": st.pstdev(rel) if cfg != "plain" else 0.0,
               "io_mean": st.mean(io[cfg].values()) if io[cfg] else None}
        if cfg != "plain":
            cores_all, rss = [], []
            for r in reps:
                f = f"{d}/{cfg}_r{r}/proxy_usage.log"
                if not os.path.exists(f):
                    continue
                per = collections.defaultdict(list)
                for l in open(f):
                    if len(l.split()) != 5:  # a sample cut off when the job step was killed
                        continue
                    t, host, pid, ticks, kb = l.split()
                    per[(host, pid)].append((float(t), int(ticks), int(kb)))
                for s_ in per.values():
                    if len(s_) >= 3:  # cores used over the run by one proxy process
                        cores_all.append((s_[-1][1] - s_[0][1]) / 100 / (s_[-1][0] - s_[0][0]))
                        rss.append(max(x[2] for x in s_) / 1024)
            cores_all.sort()
            cpu_node = cores_all[len(cores_all) // 2] if cores_all else None  # typical proxy
            cpu_root = cores_all[-1] if cores_all else None  # busiest proxy (the root under load)
            ts = [int(open(f"{d}/{cfg}_r{r}/trace_size.txt").read().split()[0]) for r in reps if os.path.exists(f"{d}/{cfg}_r{r}/trace_size.txt")]
            row.update(cpu_node=cpu_node, cpu_root=cpu_root,
                       rss_max_mb=max(rss) if rss else None, trace_mb=st.mean(ts) / 2**20 if ts else None)
        out.append(row)
        print(f"N={n:2d} {cfg:6s} reps {row['reps']}  wall {row['wall_mean']:6.1f} ± {row['wall_sd']:.1f} s  "
              f"overhead {100 * row['ovhd_mean']:+5.2f} ± {100 * row['ovhd_sd']:.2f} %  I/O {row['io_mean']:.1f} s"
              + (f"  proxy CPU median {row['cpu_node']:.3f} max {row['cpu_root']:.3f} cores  RSS max {row['rss_max_mb']:.0f} MB  traces {row['trace_mb']:.0f} MB"
                 if cfg != "plain" and row.get("cpu_node") is not None else ""))
if a.json:
    json.dump(out, open(a.json, "w"), indent=1)
