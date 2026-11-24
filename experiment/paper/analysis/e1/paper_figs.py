#!/usr/bin/env python3
"""Paper figures (PDF + PNG) from the E1/E2/ISC result files.

Usage: paper_figs.py OUT_DIR
Inputs: the results page data (e1.json, size.json; ART below), scaling_s1123.json,
ovhd/ovhd_all.json, d_size_*.json, and /d/proxy_e2_data/e2_c1123_n8_r1/{series.json,write.csv}.
"""
import csv, json, os, sys
import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt

OUT = sys.argv[1]
os.makedirs(OUT, exist_ok=True)
E1D = "/d/proxy_e1_data"
ART = "/tmp/claude-1000/-d-sim-dmr/c9c3fc06-cf78-42c0-9727-b30b9ed14040/scratchpad/e2_artifact"
E2D = "/d/proxy_e2_data"
plt.rcParams.update({"font.size": 8, "axes.titlesize": 8, "legend.fontsize": 7, "lines.linewidth": 1.4,
                     "lines.markersize": 3.5, "axes.spines.top": False, "axes.spines.right": False,
                     "pdf.fonttype": 42, "savefig.bbox": "tight", "savefig.pad_inches": 0.02})
C = {"deriv": "#b45309", "dewrap": "#3b5b92", "hits": "#0f766e", "model": "#888888", "gt": "#dbe7f3"}
W1, W2 = 3.4, 7.0  # one / two column widths (inches)


def save(fig, name):
    for ext in ("pdf", "png"):
        fig.savefig(os.path.join(OUT, f"{name}.{ext}"), dpi=200)
    plt.close(fig)
    print(name)


# 1. E1: error against rho (1 rank laptop with the model, 112 ranks MN5)
e1 = json.load(open(f"{ART}/e1.json"))
fig, axs = plt.subplots(1, 2, figsize=(W2, 2.3), sharey=True)
m = e1["model"]
for ax, key, title in ((axs[0], "np1", "Laptop, 1 rank"), (axs[1], "mn5", "MareNostrum 5, 112 ranks, proxy tree")):
    ax.plot([r[0] for r in m], [r[1] for r in m], color=C["model"], ls=":", lw=1, label="model, derivative")
    ax.plot([r[0] for r in m], [r[2] for r in m], color=C["model"], ls="--", lw=1, label="model, dewrap")
    b = [r for r in e1[key] if r["n"] > 0]
    ax.plot([r["rho"] for r in b], [r["deriv"] for r in b], "o-", color=C["deriv"], label="raw derivative")
    ax.plot([r["rho"] for r in b], [r["dewrap"] for r in b], "s-", color=C["dewrap"], label="dewrap, n(t)")
    if "dewrap_hits" in b[0]:
        ax.plot([r["rho"] for r in b], [r["dewrap_hits"] for r in b], "^-", color=C["hits"], label="dewrap, completed calls")
    ax.axvline(1, color="#bbb", lw=0.8)
    ax.set_xscale("log"); ax.set_yscale("log"); ax.set_ylim(0.01, 100)
    ax.set_xlabel("ρ = call duration / sample period"); ax.set_title(title)
axs[0].set_ylabel("EMD / call duration")
axs[1].legend(loc="upper right", frameon=False)
save(fig, "fig_e1_rho")

# 2. A: scaling with 1 GB calls
A = json.load(open(f"{E1D}/scaling_s1123.json"))
ns = [r["nodes"] for r in A]
fig, axs = plt.subplots(1, 2, figsize=(W2, 2.1))
ax = axs[0]
ax.plot(ns, [r["deriv_in"] for r in A], "o--", color=C["deriv"], label="raw derivative")
ax.plot(ns, [r["dewrap_hits_in"] for r in A], "s-", color=C["hits"], label="dewrap, completed calls")
ax.set_ylim(0, 1.02); ax.set_ylabel("bytes inside call windows"); ax.legend(frameon=False, loc="lower left")
ax = axs[1]
ax.plot(ns, [r["lag_s"] * 1e3 for r in A], "o-", color=C["dewrap"], label="delay to root")
ax.plot(ns, [r["p_eff_ms"] for r in A], "s--", color=C["model"], label="effective sample period")
ax.set_ylabel("ms"); ax.set_ylim(0); ax.legend(frameon=False, loc="upper left")
for ax in axs:
    ax.set_xscale("log", base=2); ax.set_xticks(ns, [f"{n}\n({56*n})" for n in ns]); ax.set_xlabel("nodes (ranks)")
save(fig, "fig_scaling")

# 3. B: overhead and proxy CPU
B = json.load(open(f"{E1D}/ovhd/ovhd_all.json"))
bn = sorted({r["nodes"] for r in B})
cfgs = (("p1000", "1000 ms", C["dewrap"]), ("p100", "100 ms", C["deriv"]), ("p20", "20 ms", C["hits"]))
fig, axs = plt.subplots(1, 2, figsize=(W2, 2.1))
for i, (cfg, lab, col) in enumerate(cfgs):
    rr = [r for r in B if r["cfg"] == cfg]
    x = [bn.index(r["nodes"]) + (i - 1) * 0.22 for r in rr]
    axs[0].errorbar(x, [100 * r["ovhd_mean"] for r in rr], yerr=[100 * r["ovhd_sd"] for r in rr], fmt="o", color=col, capsize=2, label=lab)
    axs[1].plot(range(len(bn)), [r["cpu_node"] for r in rr], "o-", color=col, label=f"{lab}, median")
    axs[1].plot(range(len(bn)), [r["cpu_root"] for r in rr], "o:", color=col, label=f"{lab}, busiest")
axs[0].axhline(0, color="k", lw=0.6); axs[0].set_ylabel("wall time vs no proxy (%)"); axs[0].set_ylim(-22, 26); axs[0].legend(frameon=False, ncol=3, loc="upper left")
axs[1].set_ylabel("cores per proxy process"); axs[1].set_ylim(0, 1.05); axs[1].legend(frameon=False, ncol=3, fontsize=6, loc="upper left")
for ax in axs:
    ax.set_xticks(range(len(bn)), [f"{n}\n({56*n})" for n in bn]); ax.set_xlabel("nodes (ranks)")
save(fig, "fig_overhead")

# 4. C: one 8 -> 16 -> 8 node run. Top: ranks over the run; bottom: two write phases zoomed
D = f"{E2D}/e2_c1123_n8_r1"
s = json.load(open(f"{D}/series.json"))
rows = list(csv.DictReader(open(f"{D}/write.csv")))
t0 = float(rows[0]["t"])
t = [float(r["t"]) - t0 for r in rows]
col = lambda k: [float(r[k]) / 1e9 for r in rows]
gt, raw, live = col("gt"), col("wrapped"), col("live")
rk = [(p[0] - t0, p[1]) for p in s["ranks"]]
# write phases = runs of gt > 0
ph, on = [], None
for x, g in zip(t, gt):
    if g > 0 and on is None: on = x
    if g == 0 and on is not None: ph.append((on, x)); on = None
mid = sum(a for a, _ in ph) / len(ph)
n_at = lambda x: ([v for tt, v in rk if tt <= x] or [0])[-1]  # last value at or before x
# ranks during each phase; skip the handoff (old + new ranks briefly both alive)
import collections
nm = {p: n_at((p[0] + p[1]) / 2) for p in ph}
common = [v for v, _ in collections.Counter(nm.values()).most_common(2)]
small = [p for p in ph if nm[p] == min(common)][2]  # past the start-up phases
big = next(p for p in ph if nm[p] == max(common))
fig = plt.figure(figsize=(W2, 3.8))
gs = fig.add_gridspec(2, 2, height_ratios=[1, 1.25], hspace=0.55, wspace=0.25)
ax = fig.add_subplot(gs[0, :])
ax.step([x for x, _ in rk], [v for _, v in rk], where="post", color=C["dewrap"], lw=1.2, label="job_mpi_ranks at the root proxy")
for p in ph:
    # 1-2 s phases are invisible on a 900 s axis: draw at least 6 s wide
    c, w = (p[0] + p[1]) / 2, max(p[1] - p[0], 6.0)
    zoom = p in (small, big)
    ax.axvspan(c - w / 2, c + w / 2, color=C["hits"], alpha=0.8 if zoom else 0.4, lw=0)
ax.axvspan(0, 0, color=C["hits"], alpha=0.4, label="HACC write phase (drawn ≥ 6 s wide)")
for p, lab in ((small, "(b)"), (big, "(c)")):
    ax.annotate(lab, ((p[0] + p[1]) / 2, ax.get_ylim()[1] * 0.02), xytext=(0, -2), textcoords="offset points",
                ha="center", va="top", fontsize=7)
ax.set_xlim(0, t[-1]); ax.set_ylim(0, 1500); ax.set_ylabel("MPI ranks"); ax.set_xlabel("time (s)"); ax.set_title("(a) whole run", loc="left")
ax.legend(frameon=False, ncol=2, loc="lower right", bbox_to_anchor=(1.0, 0.98))
for k, (a, b) in enumerate((small, big)):
    ax2 = fig.add_subplot(gs[1, k])
    lo, hi = a - 1.0, b + 1.5
    idx = [i for i, x in enumerate(t) if lo <= x <= hi]
    tt = [t[i] for i in idx]
    ax2.fill_between(tt, 0, [gt[i] for i in idx], color=C["gt"], step="post", lw=0, label="ground truth (HACC timing)")
    ax2.plot(tt, [live[i] for i in idx], color=C["hits"], lw=1.4, label="dewrap, live n(t)")
    ax2.plot(tt, [raw[i] for i in idx], color=C["deriv"], lw=0.9, ls="--", label="raw derivative")
    ax2.set_xlim(lo, hi); ax2.set_ylim(0); ax2.set_xlabel("time (s)")
    ax2.set_title(f"({'bc'[k]}) write phase at {nm[(a, b)]:.0f} ranks", loc="left")
    if k == 0:
        ax2.set_ylabel("GB/s")
        fig.legend(*ax2.get_legend_handles_labels(), frameon=False, ncol=3, loc="lower center", bbox_to_anchor=(0.5, -0.09))
save(fig, "fig_malleable_8_16_8")

# 5. D: accuracy against trace size (keep every k-th sample)
z = json.load(open(f"{ART}/size.json"))
fig, ax = plt.subplots(figsize=(W1, 2.2))
ax.plot([1 / r["k"] for r in z["e2"]], [r["inside_hits"] for r in z["e2"]], "o-", color=C["hits"], label="HACC-IO E2 (dewrap)")
ax.plot([1 / r["k"] for r in z["b1024"]], [r["dewrap_hits_in"] for r in z["b1024"]], "s-", color=C["dewrap"], label="E1 1 GB calls (dewrap)")
ax.plot([1 / r["k"] for r in z["b1024"]], [r["deriv_in"] for r in z["b1024"]], "s--", color=C["deriv"], label="E1 1 GB calls (raw)")
n500 = json.load(open(f"{E1D}/d_size_native_p500.json"))[0]
ax.plot([1 / 8], [n500["dewrap_hits_in"]], "*", ms=8, color=C["dewrap"], label="E1 sampled at 500 ms (dewrap)")
ax.plot([1 / 8], [n500["deriv_in"]], "*", ms=8, color=C["deriv"], label="E1 sampled at 500 ms (raw)")
ax.set_xscale("log", base=2); ax.invert_xaxis(); ax.set_ylim(0, 1.02)
ks = [1, 2, 4, 8, 16, 32]; ax.set_xticks([1 / k for k in ks], ["1"] + [f"1/{k}" for k in ks[1:]]); ax.minorticks_off()
ax.set_xlabel("trace size (fraction of 20 ms trace)"); ax.set_ylabel("bytes inside write windows")
ax.legend(frameon=False, fontsize=6, loc="lower left")
save(fig, "fig_size")
