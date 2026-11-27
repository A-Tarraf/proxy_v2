#!/usr/bin/env python3
"""C (malleable HACC-IO at scale): per-run timelines and per-write-phase accuracy.

Usage: c_figs.py OUT_DIR
Reads /d/proxy_e2_data/e2_c1123_n{2,4,8}_r{1,2,3}/{series.json,write.csv,proxy_events.log}.
Writes fig_c_timelines.{pdf,png}, fig_c_phases.{pdf,png} and c_phases.json.
"""
import csv, json, os, sys
import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt

OUT = sys.argv[1]
os.makedirs(OUT, exist_ok=True)
E2D = "/d/proxy_e2_data"
plt.rcParams.update({"font.size": 8, "axes.titlesize": 8, "legend.fontsize": 7, "lines.linewidth": 1.4,
                     "axes.spines.top": False, "axes.spines.right": False,
                     "pdf.fonttype": 42, "savefig.bbox": "tight", "savefig.pad_inches": 0.03})
C = {"deriv": "#b45309", "dewrap": "#3b5b92", "hits": "#0f766e", "fixed": "#7c3aed", "gt": "#dbe7f3"}


def save(fig, name):
    for ext in ("pdf", "png"):
        fig.savefig(os.path.join(OUT, f"{name}.{ext}"), dpi=200)
    plt.close(fig)
    print(name)


def load(n, r):
    D = f"{E2D}/e2_c1123_n{n}_r{r}"
    s = json.load(open(f"{D}/series.json"))
    rows = list(csv.DictReader(open(f"{D}/write.csv")))
    t0 = float(rows[0]["t"])
    t = [float(x["t"]) - t0 for x in rows]
    col = lambda k: [float(x[k]) for x in rows]
    rk = [(p[0] - t0, p[1]) for p in s["ranks"]]
    ev = []
    for line in open(f"{D}/proxy_events.log"):
        f = line.split()
        if len(f) >= 3 and f[2] in ("PROXY_START", "PROXY_STOP"):
            ev.append((float(f[0]) - t0, f[1], f[2] == "PROXY_START"))
    ev.sort()
    st = [p[0] - t0 for p in s["size"]]
    return dict(t=t, gt=col("gt"), live=col("live"), fixed=col("fixed"), raw=col("wrapped"), rk=rk, ev=ev, st=st)


def phases(t, gt):
    ph, on = [], None
    for x, g in zip(t, gt):
        if g > 0 and on is None: on = x
        if g == 0 and on is not None: ph.append((on, x)); on = None
    return ph


def n_at(rk, x):
    v = 0
    for tt, n in rk:
        if tt > x: break
        v = n
    return v


def phase_stats(d):
    """Per write phase: share of the reconstructed bytes that fall inside the true window, among the
    bytes closer to this phase than to its neighbours (split at the midpoints between phases)."""
    t, ph = d["t"], phases(d["t"], d["gt"])
    dt = t[1] - t[0]
    out = []
    for i, (a, b) in enumerate(ph):
        lo = (ph[i - 1][1] + a) / 2 if i else 0.0
        hi = (b + ph[i + 1][0]) / 2 if i + 1 < len(ph) else t[-1] + dt
        row = {"i": i, "start": a, "dur": b - a, "ranks": n_at(d["rk"], (a + b) / 2),
               "gt_bytes": sum(g for x, g in zip(t, d["gt"]) if a <= x < b) * dt}
        for k in ("live", "fixed", "raw"):
            tot = ins = 0.0
            for x, v in zip(t, d[k]):
                if lo <= x < hi:
                    tot += v
                    if a <= x < b: ins += v
            row[k] = ins / tot if tot else float("nan")
            row[k + "_bytes"] = tot * dt
            # centre of the reconstructed bytes minus centre of the true bytes (s)
            cw = sum(x * v for x, v in zip(t, d[k]) if lo <= x < hi)
            cg = sum(x * g for x, g in zip(t, d["gt"]) if a <= x < b)
            sg = sum(g for x, g in zip(t, d["gt"]) if a <= x < b)
            row[k + "_delay"] = cw / tot - cg / sg if tot and sg else float("nan")
        ss = [x for x in d["st"] if a - 5 <= x <= b + 5]
        gaps = sorted(ss[j + 1] - ss[j] for j in range(len(ss) - 1))
        row["period"] = gaps[len(gaps) // 2] if gaps else float("nan")
        out.append(row)
    return out


CFG = [(2, "2 → 4 → 2"), (4, "4 → 8 → 4"), (8, "8 → 16 → 8")]
data = {(n, r): load(n, r) for n, _ in CFG for r in (1, 2, 3)}
stats = {f"n{n}_r{r}": phase_stats(d) for (n, r), d in data.items()}
json.dump(stats, open(os.path.join(OUT, "c_phases.json"), "w"), indent=1)

# 1. timelines, one r1 run per configuration: ranks (left), live proxies (right), write phases shaded
fig, axs = plt.subplots(3, 1, figsize=(7.0, 5.4), sharex=False)
fig.subplots_adjust(hspace=0.65)
for ax, (n, lab) in zip(axs, CFG):
    d = data[(n, 1)]
    for a, b in phases(d["t"], d["gt"]):
        c, w = (a + b) / 2, max(b - a, 5.0)
        ax.axvspan(c - w / 2, c + w / 2, color=C["hits"], alpha=0.35, lw=0)
    ax.step([x for x, _ in d["rk"]], [v for _, v in d["rk"]], where="post", color=C["dewrap"], lw=1.2)
    ax.set_ylim(0, 3 * 56 * n * 1.08)
    ax.set_ylabel("MPI ranks")
    ax.set_xlim(0, d["t"][-1])
    ax.set_title(f"{lab} nodes ({56*n} → {112*n} → {56*n} ranks), run 1", loc="left")
    alive, xs, ys = set(), [0.0], [0]
    for x, node, up in d["ev"]:
        (alive.add if up else alive.discard)(node)
        xs.append(x); ys.append(len(alive))
    xs.append(d["t"][-1]); ys.append(ys[-1])
    ax2 = ax.twinx()
    ax2.spines["top"].set_visible(False)
    ax2.step(xs, ys, where="post", color=C["deriv"], lw=1.1, ls="--")
    ax2.set_ylim(0, 2 * n * 1.3); ax2.set_ylabel("node proxies", color=C["deriv"])
    ax2.tick_params(axis="y", colors=C["deriv"])
axs[-1].set_xlabel("time from the first sample (s)")
h = [plt.Line2D([], [], color=C["dewrap"], lw=1.2), plt.Line2D([], [], color=C["deriv"], lw=1.1, ls="--"),
     plt.Rectangle((0, 0), 1, 1, color=C["hits"], alpha=0.35, lw=0)]
fig.legend(h, ["job_mpi_ranks at the root proxy", "node proxies alive", "HACC write phase (drawn ≥ 5 s wide)"],
           frameon=False, ncol=3, loc="lower center", bbox_to_anchor=(0.5, -0.02))
save(fig, "fig_c_timelines")

# 2. per write phase, all 9 runs: effective sample period and share of the dewrapped bytes inside the window
fig, axs = plt.subplots(2, 3, figsize=(7.0, 4.2), sharex=True)
fig.subplots_adjust(hspace=0.25, wspace=0.32)
for c, (n, lab) in enumerate(CFG):
    for row, (k, ylab) in enumerate((("period", "sample period (ms)"), ("live", "bytes inside the window"))):
        ax = axs[row, c]
        for p in stats[f"n{n}_r1"]:
            if p["ranks"] > 56 * n * 1.5:
                ax.axvspan(p["i"] - 0.5, p["i"] + 0.5, color=C["gt"], lw=0)
        for r, mk in zip((1, 2, 3), "o^s"):
            ps = stats[f"n{n}_r{r}"]
            sc = 1e3 if k == "period" else 1
            ax.plot([p["i"] for p in ps], [p[k] * sc for p in ps], mk + "-", color=C["dewrap"] if row == 0 else C["hits"],
                    ms=3, lw=0.6, mfc="none" if r > 1 else None, label=f"run {r}")
        ax.set_ylim(0, 1.03 if k == "live" else None)
        if row == 0: ax.set_title(f"{lab} nodes", loc="left")
        if row == 1: ax.set_xlabel("write phase")
        if c == 0: ax.set_ylabel(ylab)
        ax.set_xlim(-0.6, 17.6)
h = [plt.Line2D([], [], marker=m, color="#555", ms=3, lw=0.6, mfc="none" if r > 1 else None) for r, m in zip((1, 2, 3), "o^s")]
h.append(plt.Rectangle((0, 0), 1, 1, color=C["gt"], lw=0))
fig.legend(h, ["run 1", "run 2", "run 3", "job at its expanded size"], frameon=False, ncol=4, loc="lower center", bbox_to_anchor=(0.5, -0.04))
save(fig, "fig_c_phases")

# text summary for the page
med = lambda v: sorted(v)[len(v) // 2] if v else float("nan")
for n, lab in CFG:
    allp = [p for r in (1, 2, 3) for p in stats[f"n{n}_r{r}"]]
    big = [p for p in allp if p["ranks"] > 56 * n * 1.5]
    sm = [p for p in allp if p["ranks"] <= 56 * n * 1.5 and p["ranks"] > 0]
    f = lambda ps, k: med([p[k] for p in ps])
    print(f"{lab}: phases {len(allp)} (expanded {len(big)}), dur small {f(sm,'dur'):.2f} s big {f(big,'dur'):.2f} s, "
          f"live small {f(sm,'live'):.3f} big {f(big,'live'):.3f}, fixed big {f(big,'fixed'):.3f}, "
          f"raw small {f(sm,'raw'):.3f} big {f(big,'raw'):.3f}, min live {min(p['live'] for p in allp):.3f}, "
          f"period small {f(sm,'period')*1e3:.0f} big {f(big,'period')*1e3:.0f} ms, delay small {f(sm,'live_delay'):.2f} big {f(big,'live_delay'):.2f} s")
