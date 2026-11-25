# Paper TODO — cluster runs

Companion to `paper_plan.md`. Decided 2026-11-12: malleable runs (E2) on **MN5**;
**Lichtenberg stays planned** for the non-malleable experiments (E0/E3/E6).

## Track A — MN5 (bsc551265, account bsc98): malleable runs (E2)

Requirement: **proxy lifetime follows the DMR resize.** A node DMR releases on shrink
must lose its proxy (graceful `/leave`), and a node DMR adds on expand must gain one
(`--auto-root` join). Otherwise idle nodes keep monitoring overhead running and the
proxy tree never changes shape, so the comparison is unfair.

Proxy side is DONE (`--auto-root` join, SIGTERM → `/leave`, repair; verified
2026-09-01, `f995cdb`). The earlier test drove join/leave by hand (`docker exec` /
`pkill`), so the only missing piece is the trigger: start `proxy_v2 --auto-root` when DMR
adds a node, SIGTERM it when DMR releases one.

- [ ] Wire the trigger (glue only, no proxy changes). Constraint found in DMR source:
      re-spawns use the app's own `argv[0]` (`src/dmr.c:158` → `src/dmr_core.c:108`
      `MPI_Comm_spawn_multiple`), so a wrapper on the `mpirun` line only covers
      generation 0. Candidates:
  - [ ] Slurm4DMR `Prolog`/`Epilog` (with `PrologFlags=Alloc`) in
        `slurm-confdir-base/slurm.conf.base`: prolog starts proxy + waits for socket,
        epilog sends SIGTERM (graceful leave). Must verify it fires on expander-job
        merge and on shrink (deferred token release in `dmr_allocations.c` may delay).
  - [ ] Per-node watcher started from the outer allocation (`srun --overlap`): starts/
        stops proxy when app ranks appear/disappear. Needs the exporter to retry
        connecting (today `metric_proxy_init` fails once → rank stays unmonitored).
  - [ ] Count ranks per node during the handoff overlap (old + new generation on a
        node DMR keeps), so the proxy isn't stopped on a node that stays in the job.
- [ ] Check exporter coverage after re-spawn: is the strace/MPI exporter still attached
      to generation ≥1 ranks? (Docker E2 used `proxy_exporter_strace -c -- ./app`,
      which re-spawn bypasses.) Likely needs `LD_PRELOAD`/env forwarded through DMR's
      spawn environment instead of an argv wrapper.
- [ ] Deploy proxy: `cargo vendor` locally (no internet on MN5), copy over, build
      `proxy_v2`/`proxy_run` + strace exporter with `~/.cargo/bin/cargo`. Use `f995cdb`+.
- [ ] Build `HACC_IO_Malleable` on MN5 against `~/dmr` (only source in `~/HACC-IO`).
- [ ] Batch scripts: outer `start_slurm4dmr` + root proxy on the controller node,
      inner submit with HACC + DMR policy; 56 ranks/node (half density, avoids the
      handoff-overlap crash).
- Status 2026-11-12: trigger wired via per-rank wrapper (`exec -a "$0"`, so DMR
  relaunches go through it) + per-node pid watcher → SIGTERM after 5 s idle. Scripts:
  MN5 `/gpfs/scratch/bsc98/bsc551265/proxy_paper/e2/`. Runs t1/t2 (2→4 nodes):
  expand OK, new node proxies joined in 2–5 s, all left gracefully at end; t2 = single
  job trace (`unset SLURM_STEP_ID`). Shrink not yet exercised: HACC's
  `dmr_set_reconf_step_inhibitor(4)` honours only every 5th `dmr_check` *per process*;
  gen 1 restarts at loop 7 → shrink must be at loop 11.
- t4 (shrink@11): 112 → 224 → 112 ranks, 16/16 loops verified. Released nodes'
  proxies stopped ~5 s after their ranks left and dropped out of /topo within 1 s.
  Per-node rank counts correct, BUT the job's `job_mpi_ranks` at the root was wrong
  (only counted b58+b64). Two proxy bugs, fixed locally (uncommitted):
  1. `scrape_system_metrics` SET the job counter to the local count every scrape,
     overwriting children's merged counts on any proxy that has both → now adds
     the local delta.
  2. A child's job vanishing (or its counter dropping to 0, which `/job` omits)
     never subtracted the child's last count (`substract` even re-added it) → now
     subtracted. Local repro `scratchpad/aggtest/run.sh`: old 3 (expect 5); new 5/3/0.
- t5 (patched proxy, same tree shape: b05/b11 under b02 which has ranks): root
  job_mpi_ranks = 112 → 336 (handoff) → 224 → 336 (handoff) → 112, 16/16 verified.
  Proxy in/out of /topo: join 3–5 s after start, leave 0.2–1.2 s after SIGTERM
  (2 s polling). Pipeline validated → ready for the E2 comparison runs.
- 2026-11-13 analysis (`scratchpad/e2_analysis/e2_dewrap.py`, exact port of
  `dewrap_bandwidth`, checked to 1e-6 B/s against `/trace/plot`): at PARTICLES=500k and
  1 s sampling, live n(t) and fixed n give IDENTICAL output. Per-rank in-call time is
  ΔT/n = 0.02–0.06 s per checkpoint (HACC MaxTime 0.1–0.4 s; the rest is outside
  write_at), ≪ 1.1 s sample → every burst sits inside one bin whatever n is. Byte
  conservation is 1.0007 for both (dewrap conserves bytes for any n by construction, so
  this metric cannot separate the variants; the separation is in burst timing).
  → E2 needs per-rank in-call time ≥ 2–3 samples: bigger checkpoints and/or shorter
  sampling. 5-run series stopped after r1. HACC now prints `GT_IO <WRITE|READ> start end
  bytes ranks` (epoch) per phase for ground truth (deployed in e2/src).
- Pilot p10x (5M particles, 100 ms push/scrape, root `-m 1024`): resize + proxies OK,
  GT write phases 0.8–2.5 s (24 GB @112, 48 GB @224), trace/GT bytes 0.995.
  Live vs fixed n differ by only 1.8 % of bytes; wrapped (no dewrap) ≈ same as both.
  Cause: HACC writes each checkpoint as ~9 write_at calls per rank that complete
  throughout the phase, so at 100 ms the completion-time series already follows the
  burst; per sample ΔT/n is 0.03–0.06 s < 1 sample. What decides whether n matters is
  the duration of ONE call vs the sample period, not phase length or volume.
  → No HACC change (user): scale particles or sampling instead.
- p40x (20M particles/rank, 100 ms): killed (signal 9) at the first expand, likely
  memory during the handoff overlap → particle scaling is capped by node memory.
- p20ms (5M, PUSH/SCRAPE 20 ms; job 49009176, run_p20ms_1113_1338): 112→224→112, 16/16
  verified, trace/GT bytes 0.998. Effective sampling ~48 ms median (p90 99 ms), not 20.
  ΔT/n per write sample: median 0.38, p90 0.97, max 1.4 samples. Live vs fixed now differ
  by 10.4 % of bytes (peak 356 vs 274 GB/s, wrapped 387). Against the GT_IO phase windows
  all three variants put ~97 % of bytes inside the true window (live 0.968, fixed 0.970):
  phase-level GT can't rank them within a phase. Data: /d/proxy_e2_data/e2_p20ms.
- No per-call GT (user: Darshan not needed). Series s1114_1100 r1–r5 (5M, 20 ms): all
  16/16 verified, 112→224→112; trace/GT bytes 0.975–1.000; effective sampling 48–53 ms
  median. ΔT/n per write sample: median 0.33–0.40, p90 0.91–1.13, max 1.4–2.1 samples.
  Live vs fixed: 6.4–9.7 % of bytes placed differently (mean 8.7 %). Peak GB/s:
  live 317–350, fixed 210–319, wrapped 370–652. Inside GT windows: identical across
  variants per run (0.956–0.970). Analysis: scratchpad e2_analysis/analyze_runs.sh,
  data /d/proxy_e2_data/e2_s1114_1100_r*.
- User: runs too short (~3 min, resizes seconds apart) → make them longer. 40 loops ×
  20 s was OOM-killed twice at loop 25: HACC's RestartIO_GLEAN::Read() allocates new
  read arrays every loop and never frees the old ones (original code), ~190 MB/rank/loop
  (~11 GB/node/loop at 5M particles). Freed on each DMR relaunch, so the cap is loops per
  generation (≤7 is safe). Longer runs = longer HACC_COMPUTE_S, not more loops:
  long_1114_1222 = 18 loops × 50 s, expand@5, shrink@11 (~6 / 4.5 / 6 min phases).
  run_e2.sh now logs per-node memory (logs/mem_<node>.log, 10 s).
- Long series s1114_1438 r1–r5 (18 × 50 s, expand@5, shrink@11, 5M, 20 ms; ~17 min,
  phases ~5 / 4.3 / 6 min): all 18/18 verified, 112→224→112, peak node memory 119–128 GB,
  trace/GT bytes 0.987–0.997, effective sampling 42–48 ms median. Live vs fixed:
  6.4–8.4 % of bytes (mean 7.5 %). Peak GB/s: live 284–378, fixed 175–306, wrapped
  339–549. Inside GT windows identical per run across variants (0.960–0.981).
  Same picture as the 3-min series → E2 result is stable vs run length.
- [x] E2 done (live vs fixed n; join 3–5 s, leave 0.3–2 s). Results page:
      https://claude.ai/artifact/PGd8febLSoLKjqLpo5AFrx
- FTIO comparison dropped (2026-11-16, user): paper is about the proxy, not FTIO.

## E1 — dewrap ablation, local (laptop `night`), proxy only (no FTIO, user 2026-11-16)

Synthetic `e1_burst` (B bursts: sleep C s, barrier, 1 `MPI_File_write_at` of S bytes per
rank; logs every call's [start,end] = per-call GT). Scored vs GT: deriv (dS/dt), gauge
(dS/dT), dewrap; metric = EMD (how far bytes sit from where they were written) / call
duration, per burst, binned by rho = call / effective sample period.
- Sweep s1116: NP 1 (64M/256M/1G) and NP 4 (64M/256M) x P 100/300/1000/3000 ms, 8 bursts;
  +2 NP 4 runs (256M, P 100, 16 bursts). 22/22 OK, trace/GT bytes 1.0000 in all.
- NP 1 matches the model (`e1_model.py`): identical for rho <= 1; above 1 deriv stays at
  0.5 call (bytes delta/2 late), dewrap -> ~P/2: rho 3-10: 0.52 vs 0.13, rho >10: 0.46 vs
  0.02; bytes inside true call windows 0.41 -> 0.87 and 0.81 -> 0.97.
- NP 4 (ranks share the disk, calls in one burst 0.09-3.9 s): dewrap barely helps (rho
  3-10: 0.58 vs 0.53) — divisor n(t) is wrong when only some ranks complete in a sample.
- `dewrap_bandwidth(.., hits)` in `src/trace.rs` (uncommitted, divisor min(n, d hits)) is
  WRONG as is: the MPI wrapper counts hits at CALL_START, size/time at CALL_END, so d hits
  in a completion sample = calls STARTED (0 for long calls). The earlier "0.53 -> 0.17" was an
  eval artifact (clamped d hits=0 to 1). Becomes correct if hits move to CALL_END (or a
  completion counter is added). MN5 install has it (old binary `install/bin/proxy_v2.af0dc05`).
- 2026-11-17 (user OK): hits moved to CALL_END in `exporters/mpi/mpi_wrappers.w` (uncommitted),
  so d hits = calls completed in the sample and the trace.rs change is correct. Local check
  (h1117x1/x2, NP 4, 256M, P 100, 16 bursts): hits step with size; dewrap n -> completions:
  rho 3-10 0.48 -> 0.21 (bound 0.17), rho >10 0.43 -> 0.09 (bound 0.09); inside 0.84 -> 0.96,
  0.93 -> 0.98. `/trace/plot` == offline rule (diff 0).
- MN5 rebuilt 2026-11-17: `build_proxy_mn5.sh` (Rust part; its `module load` silently fails, so
  no mpicc) + exporter by hand in `proxy_paper/build_wrap/` (Lmod init, dmrv3-dlb-gpp, wrap.py,
  mpicc). Old exporter: `install/lib/libmetricproxy-exporter-mpi.so.hitsstart`.
- MN5 rerun m1117 (job 49165945, same sweep, new exporter + proxy): 9/9 OK, trace/GT 1.0000,
  hits step with size. deriv / dewrap n(t) / dewrap completions (bound): rho 3-10 0.72 / 0.39 /
  0.23 (0.11), inside 0.56 / 0.84 / 0.91; rho 30-100 0.25 / 0.16 / 0.14 (0.14), inside 0.998.
  1 GB calls took 4.0 s (2.3 s on 11-16): GPFS speed varies.
- E2 rerun h1117_r1 with new exporter (same env as s1114_1438, `run_e2.sh 2 2 h1117_r1`): 18/18,
  112 -> 224 -> 112, 4 joins / 4 leaves, trace/GT 0.985, sampling 43 ms. live vs fixed 7.3 %;
  completions divisor moves 5.4 %, inside GT windows 0.989 -> 0.994. (`fetch_series.sh` now also
  pulls hits.) The s1114_1438 "live_hits" numbers used start-counted hits: ignore them.

## ISC plan (2026-11-19, user: "continue" on A-D; E (Darshan DXT) not approved)
- A scaling, MN5 `e1/run_s1119_n{1,2,4,8,16}` (jobs 49247262-66; `PLIST=20 SLIST=268435456 REPS=3
  BURSTS=10 COMPUTE_S=6 sbatch -N <n> e1_mn5.sbatch`; local `e1_mn5_fetch.sh s1119_n<n>`,
  `e1_scaling.py s1119 1 2 4 8 16`): 15/15 OK. P_eff 50/65/82/113/171 ms, lag to root
  0.20/0.13/0.25/0.31/0.54 s, 74 KB/sample at every N. 256 MB calls stay ~0.15 s (GPFS scales)
  -> rho ~1-2.5, accuracy dominated by lag: rerun with 1 GB calls for the accuracy-vs-N plot?
  Tree unbalanced at 16 nodes (one interior proxy with 12 children; 8 nodes: 2/4/2).
  Cause (2026-11-23): a proxy placed under the root then calls the root's /join; join_one
  pushed a 2nd ClientPivot (depth 1, refcount 0) because already_in_tree skips the root's own
  children. get_target_node picks that never-full duplicate, mapto fills the first entry ->
  unbounded fan-out. Fix in webserver.rs join_one (no entry if one exists). Local staggered
  test (2 proxies, then 14): before 14 children on one proxy, after 8 x 2. Installed on MN5
  (old binary install/bin/proxy_v2.hitsend). Node proxies ran with default -m 32 MB and fold
  their local traces to 160-640 ms; the root job trace (-m 4096) is unaffected (same at every N).
- A rerun with 1 GB calls (2026-11-23, fixed tree): `PLIST=20 SLIST=1073741824 REPS=3 BURSTS=6
  COMPUTE_S=6 TAG=s1123_n<n> sbatch --dependency=singleton -N <n>`, n 1-16, jobs 49332948-53.
  56 ppn kept: 14 ppn x 1 GB = 14 GB/node stays in page cache (calls ~0.15 s). f.dat up to 917 GB.
  Result 15/15 OK, tree 2 children per parent at every N, trace/GT bytes 1.0000 everywhere,
  `/d/proxy_e1_data/scaling_s1123.json`. N 1/2/4/8/16: call 2.3/2.3/3.2/3.2/4.1 s, P_eff
  49/63/95/115/181 ms, lag 0.11/0.14/0.27/0.37/0.45 s, rho 48/37/34/29/22. EMD/call deriv
  0.53/0.52/0.78/0.77/0.72 -> dewrap 0.10/0.07/0.32/0.29/0.20; inside 0.86/0.84/0.86/0.73/0.37
  -> 0.990/0.988/0.990/0.982/0.941. Raw derivative degrades with N (lag), dewrap holds.
- C malleability at scale: `e2/c_chain.sh` (nohup on glogin2, log `e2/c_chain_1123.log`) waits
  for A, then run_e2.sh 2 2 / 4 4 / 8 8 x 3 reps, tags c1123_n<min>_r<k>, h1117 settings.
  Local: `scripts/analyze_runs.sh c1123_n<min>_r<k>` -> /d/proxy_e2_data/e2_<tag>/. r1, all
  18/18 verified, proxies start/stop 4/8/16 each: ranks 112-224-112 / 224-448-224 / 448-896-448,
  sampling median 47/64/94 ms, trace/GT 0.997/0.997/1.000, inside live 0.982/0.985/0.979,
  live_hits 0.986/0.989/0.981, peak 343/378/635 GB/s.
  r2/r3 also 18/18 verified with all proxies started/stopped. live_hits inside per rep
  (r1/r2/r3): 2-4-2 0.986/0.984/0.941, 4-8-4 0.989/0.943/0.971, 8-16-8 0.981/0.935/0.979;
  trace/GT 0.986-1.000. Chain done 13:26.
- Proxy fixes 2026-11-23 (uncommitted): trace.rs fold keeps the later timestamp (was the mean)
  and an odd last sample (was dropped), unit test fold_keeps_the_later_sample_time_and_value;
  main.rs default cap 32 -> 256 MB; scrapper.rs job traces get only unlabelled node metrics
  (no per-core/sensor/disk/NIC series): laptop job trace 12.4 -> 2.6 KB/sample (run g1123).
  MN5 install/bin/proxy_v2 (prev proxy_v2.treefix). Checks: o1123_n16 overhead (job 49348421),
  g1123_n16 E1 1 GB (49348422).
  o1123_n16 result: job trace at 100 ms 16.3 -> 0.97 MB (17x; node/main traces unchanged, ~18 MB
  per node). Wall within noise: fastest of 5 plain 46.2 s vs 45.8/45.9/46.0 s at 1000/100/20 ms
  (plain r3/r4 89/98 s, file-system noise). Proxy CPU 0.03/0.18/0.43 cores, RSS <= 542 MB.
  g1123_n16 result (1 run, 6 bursts, `e1_scaling.py g1123 16`): 2 KB/frame (s1123: 75 KB), 0.9 MB
  trace; P_eff 176 ms, lag 0.44 s, call 2.97 s; inside deriv/dewrap 0.885/0.942 (s1123 0.371/0.941);
  EMD/call dewrap 0.70 (s1123 0.20) from a single run: rerun 3 reps before quoting EMD.
  g1124_n16 (3 reps, final binary): inside deriv/dewrap 0.717/0.964 (s1123 0.371/0.941), but
  EMD/call dewrap 0.43 (s1123 0.20). Lag-free ideal_dewrap_c is better (0.13 vs 0.17 call), so the
  loss is in the live pipeline or the run conditions (calls 3.0 s vs 4.1 s, median 2.47 vs mean 2.96:
  more stragglers). A/B back to back: t1124old_n16 (proxy_v2.treefix, job 49368398) then
  t1124new_n16 (final, 49368399). e1_mn5.sbatch now takes PROXY_BIN (backup .bak1124).
  t1124old_n16 (old binary, same day): inside 0.363/0.944, EMD/call dewrap 0.47, lag 0.72 s, call
  3.40 s. So the EMD rise is the day's run conditions, not the final binary. EMD/call at 16 nodes
  varies 0.20-0.47 between days; inside windows is stable (0.94-0.96). Quote inside; EMD with range.
  t1124new_n16 (final binary, right after old): inside 0.752/0.980, EMD/call dewrap 0.28, lag 0.51 s,
  P_eff 166 ms, 0.9 MB trace. Final binary better on every metric vs old (0.944, 0.47, 0.72 s, 182 ms,
  23.8 MB): smaller frames make the tree faster.
- Larger scale (2026-11-24, final binary): A s1124_n32 (gp_debug, 49368668) and s1124_n64
  (gp_bsccs, 49368667), 3 reps, 1 GB calls; B o1124_n32 (49368669, 5 reps); C 16-32-16 x 3 via
  e2/c_chain_big.sh (33 nodes incl. nested controller -> QOS=gp_bsccs; run_e2.sh takes QOS, backup
  run_e2.sh.bak1124). Scripts/results/figs collected in experiment/paper/.
- B o1124_n32 (5 reps): within noise (fastest plain 51.7 s vs 49.1/47.7/49.6 s; sd 11-25 %), proxy CPU
  0.04/0.18/0.43 cores, busiest 0.46-0.56, RSS max 993 MB (root node). ovhd_analyze.py skips the usage
  line cut off when the step is killed. Merged into ovhd/ovhd_all.json.
- A s1124_n32 (3 reps): r2/r3 inside dewrap 0.88/0.89, lag 1.5/0.7 s; r1 has a 36 s gap in the root
  trace (bursts 2-4) -> inside 0.57, lag 16 s. Node-trace replay (mn5/stall_s1124_n32): leaf proxies
  (local 56 ranks only) also have 30-40 s gaps from 17-25 s on, so node proxies stopped sampling.
  GT calls normal (3.6-3.9 s). No errors logged. Hypothesis: TraceState::push writes every frame
  synchronously (open/write/stat under state lock) to GPFS, and in r1 the benchmark grows f.dat
  0.96 -> 1.9 TB (new allocation), stalling the proxies' small trace writes. r2/r3 overwrite.
  Test: e1_mn5.sbatch IOFILE + NODE_TRACE=shm (backup .bak1124b); s1124g_n32 (GPFS traces, fresh
  f_g.dat, 49369965) vs s1124m_n32 (/dev/shm traces, fresh f_m.dat, 49369966); s1124b_n32 (3 more
  reps, overwrite f.dat, 49369922). f_g.dat/f_m.dat (1.9 TB each) to delete after, with OK.
  Results: s1124b_n32 (overwrite) inside 0.90/0.94/0.71, no long stall (r3: lag 2.5 s). s1124g_n32
  (fresh file, GPFS traces): r1 0.93; at 11:39:03Z ten parents' 5 s scrapes timed out at once, the
  children were removed (/remove) and never rejoined -> r2/r3 trace/GT 0.6875 (22 of 32 nodes).
  s1124m_n32 (shm traces) invalid: bsc98 scratch fileset quota (11 TB, shared by the project) full.
  A s1124_n64: r1/r2 trace/GT 1.0000, inside 0.787/0.772, lag 2.3/2.2 s, P_eff 468/454 ms, call
  5.2/4.2 s; r1 16.9 s gap (file growth again); r3 lost (job cancelled on quota). No proxy removed.
  Cleanup 2026-11-24: deleted f.dat, f_g/f_m.dat, all HACC io/ dirs (ovhd, e2), failed runs
  c1124_n16_r1, s1124m_n32: fileset 9.26 -> 3.11 TB. C 16-32-16 chain cancelled.
  Defects to fix: (1) TraceState::push writes each frame synchronously to GPFS in the sampling path;
  (2) scrapper evicts a child after one 5 s timeout (exporter.rs remove_proxy_scrape), no rejoin.
- Paper figures: `/d/proxy_e1_data/scripts/paper_figs.py figs` -> `/d/proxy_e1_data/figs/`
  fig_e1_rho, fig_scaling, fig_overhead, fig_malleable_8_16_8, fig_size (PDF + PNG).
- B results (all 5 reps): wall overhead within noise at every N (2: +0.2..+0.5 ± 2 %, 4: -1.7..+2.2
  ± 3-7 %, 8/16: -8..+2 ± 9-15 %). Proxy CPU median 0.04 / 0.18 / 0.4 cores at 1000/100/20 ms,
  busiest proxy 0.26-0.72 cores. RSS <= 200 MB (2 nodes) .. 542 MB (16 nodes, 100 ms).
  `ovhd/ovhd_all.json`. Micro (1 node, 56 ranks, 5 reps): allreduce 3.71 -> 3.88 us (+0.17 us
  per call), barrier unchanged, 4 KB write_at noise (800-900 us). 2-node micro timed out
  (inter-node write_at 4.9 ms x 20k calls); rerun with fewer ITERS if needed.
- B overhead, MN5 `ovhd/overhead.sbatch` (HACC non-malleable, plain vs tree at 1000/100/20 ms,
  5M particles, 6 loops x 5 s, 56 ppn, interleaved per rep; analysis `ovhd_analyze.py`).
  Pilot (2 nodes, 1 rep): +0.6-1.4 % wall, proxy 0.05-0.4 cores, RSS <= 174 MB, traces 14/103/142 MB.
  Full: `REPS=5 TAG=o1119_n<n> sbatch -N <n> overhead.sbatch`, n = 2/4/8/16 (jobs 49247862-65).
- D size vs accuracy, offline (2026-11-22), MN5 m1116+m1117 1 GB calls (4 s), 2 reps pooled,
  `e1_decimate.py` -> `/d/proxy_e1_data/d_size_*.json`. Same trace size, two ways to get it:
  record at 20 ms and keep every 8th sample (P_eff 571 ms): inside deriv/dewrap/hits
  0.881/0.888/0.904; record natively at -S 500 (P_eff 559 ms): 0.614/0.809/0.838. The native
  coarse run also has 0.63 s tree lag (vs 0.08 s at 20 ms): every tree hop waits up to one
  period. Dewrap recovers most of that (+0.22). Decimation k=32 (2.4 s, rho 1.6): 0.66 all.
  64 MB / 256 MB calls (rho < 2.4): nothing works at any size (inside <= 0.5).

## Trace size (2026-11-18)
- 79 KB per sample (705 node gauges: per-core CPU use/frequency, temperatures, disk/net; 91
  counters; field names stored as text). One 17-min HACC run: 9.7 GB of traces, job trace 1.54 GB.
- Lossless: zstd -3 261x (E1 trace) / 360x (E2 trace), gzip 17x. Dropping node gauges from job
  traces ~6x (estimate). Lossy: keep every k-th sample (`--decimate k` in e1_eval.py /
  e2_dewrap.py; `scripts/e1_decimate.py`). HACC inside write windows 0.994 / 0.967 / 0.878 /
  0.777 / 0.552 at 1, 1/4, 1/8, 1/16, 1/32 size; live vs fixed n identical from 1/8.
- Ranks per node (h1117_r1): node traces copied to `/d/proxy_e2_data/e2_h1117_r1/node_traces/`,
  `scripts/pernode_ranks.py` (proxy_mpi_ranks). Added nodes fill to 56 in 3.7 s, empty in 0.22 s.
- Results + task list (db-backed): https://claude.ai/artifact/PGd8febLSoLKjqLpo5AFrx
- Trace cap test (-m): fold() pairs samples (later value, MEAN timestamp; odd last dropped),
  then that trace's period doubles. Laptop c1118 (`MAX_MB=<cap> e1_run.sh`, `e9_cap_sweep.sh`):
  caps 1024/32/16/8 no fold (8.2 MB / 40 bursts); 4 MB 2 folds -> 2.96 MB, inside 0.60;
  2 MB 4 folds -> 1.18 MB, inside 0.37. `e9_fold_sim.py` (time-based) reproduces folds and
  size exactly. HACC h1117_r1 simulated: 1 GB 1 fold 0.992; 256 MB 4 folds 0.786;
  default 32 MB 7 folds, 2.6 s sampling, inside 0.286, peak 18.6 vs 361 GB/s.
- Upper bound with a completion counter (ideal counters, divisor = GT completions/sample):
  MN5 rho 10-30: 0.35 -> 0.08, rho 30-100: 0.40 -> 0.10, inside 0.997; local NP 4 3-10: 0.49 -> 0.22.
- MN5 E1 (job 49123415, `e1/run_m1116`, 2 nodes x 56 ranks, GPFS, proxy tree, P 20/100/500 ms x
  64M/256M/1G per call, 10 bursts; P_eff 67/124/558 ms, tree lag 0.17-0.78 s): 9/9 OK,
  trace/GT 1.0000. dewrap vs deriv: rho 3-10 0.44 vs 0.60 (inside 0.78 vs 0.62), rho >30
  0.45 vs 0.55 (0.95 vs 0.89). Fetch: `scripts/e1_mn5_fetch.sh <TAG>` -> `runs_mn5/`.
- Proxy finding: effective sample period = P + 170-270 ms here. The system-metrics scrape
  (sysinfo refresh_components_list: nvme hwmon read 85 ms) runs in the same serial loop as
  the trace scrape. On MN5 20 ms -> 42-48 ms.
- Data/scripts: `/d/proxy_e1_data/` (`scripts/e1_{burst.c,run.sh,sweep.sh,fetch_hits.sh,
  eval.py,aggregate.py,model.py}`, `runs/`, `bursts_s1116.csv`, `results_s1116.json`,
  `model.csv`). Rerun: `scripts/e1_sweep.sh <stamp>`; `scripts/e1_fetch_hits.sh runs/<stamp>_*`;
  `scripts/e1_aggregate.py runs/<stamp>_*`.

### E2: what was run (to reproduce)

MN5 dir `E2=/gpfs/scratch/bsc98/bsc551265/proxy_paper/e2` (scripts: `run_e2.sh`,
`submit_e2.sh.in`, `proxy_node_wrap.sh.in`, `e2_series.sh`; HACC + GT_IO patch in `src/`).
Login node glogin2 (glogin1 refused ssh on 2026-11-14).

```
# final long series (5 runs, one gp_debug job at a time, ~17 min each)
cd $E2; PARTICLES=5000000 PUSH_MS=20 SCRAPE_MS=20 HACC_RUNS=18 HACC_COMPUTE_S=50 \
  SHRINK_AT=11 MAX_TRACE_MB=4096 nohup ./e2_series.sh 5 > series_<stamp>.log &
# single run: same env, ./run_e2.sh 2 2 <tag>   (2 nodes start, +2 / -2)
# local analysis (copies job trace + logs, replays with proxy_v2, live/fixed/wrapped)
/d/proxy_e2_data/scripts/analyze_runs.sh s1114_1438_r1 ... s1114_1438_r5
```
Earlier runs, same scripts: pilots `p10x` (100 ms), `p20ms`, `p40x` (OOM), short series
`s1114_1100` (16 × 5 s), `long_*` pilots. Per run: `run_<tag>/{inner.out,topo.log,
proxy_events.log,root_prof/,logs/}`; local copies `/d/proxy_e2_data/e2_<tag>/`.

## Track B — Lichtenberg (av53jyqe, project02528): planned, not started

- [ ] Update `~/github/proxy_v2` from `0d4acc1` to `f995cdb`+ and rebuild (rust/1.92).
- [ ] E0/E3/E6 sweeps (non-malleable; proxy + HACC sweeps already work there).
- [ ] Optional later: port Slurm4DMR + DMR (OpenSSL 1.0.2j `-fpic`, Slurm 17.02 custom,
      git-master PMIx 7.0.0a1/PRRTE/OMPI, DLB; node line → 4×24 cores, no SMT; check
      inter-node ports 7002/7003/7009). DMR README: nested mode "not intended outside MN5".

## 2026-11-25: fixes for the 32/64-node defects

- Stall: trace files are written by a background thread (`trace.rs` `TRACE_WRITER`); sampling only
  encodes the frame and queues it. Folding writes `<trace>.fold` and renames it. SIGTERM flushes
  the queue (at most 20 s) before exit.
- Eviction: a child proxy that does not answer is kept and retried every 5 s; it is evicted only
  after 60 s of failures (`scrapper.rs` `PROXY_EVICT_MS`). Scrape timeout 5 s -> 2 s.
- Rejoin: a child not scraped for 60 s + 3 periods joins the tree again (`main.rs` watchdog,
  `join?...&rejoin=1`). The new parent takes its first scrape as baseline only, because the old
  parent kept what it counted. Bytes written between the last good scrape and the rejoin are lost.
  Still open: TBON repair re-attaches the evicted node's children under a replacement that counts
  their full totals again (double count). Rare now that eviction needs 60 s of failures.
- Local check (3 proxies, child frozen with SIGSTOP): 30 s freeze kept the child ("answers again
  after 27784 ms"); 90 s freeze evicted it at 60 s, and it rejoined 65 s after its last scrape.
- MN5 rerun pending: SSH to glogin1/2 refused (port 22) on 2026-11-25.
