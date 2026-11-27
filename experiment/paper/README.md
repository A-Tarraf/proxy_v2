# Proxy paper experiments

Scripts, small result files and figures for the proxy paper (dewrap accuracy, scaling,
overhead, malleability, trace size). Raw traces and run directories are too large for the
repository and stay where the scripts write them (see "Data").

## Layout

- `mn5/`: what runs on MareNostrum 5 (`/gpfs/scratch/bsc98/bsc551265/proxy_paper/`)
  - `build_proxy_mn5.sh`: offline build of proxy_v2 and the MPI exporter
  - `e1/e1_mn5.sbatch`, `e1/e1_burst.c`: one `MPI_File_write_at` per rank per burst with
    per-call ground truth, under the proxy tree (root + one proxy per node).
    Env: `PLIST SLIST PPN BURSTS COMPUTE_S REPS TAG`, `PROXY_BIN` (default `install/bin/proxy_v2`)
  - `e2/run_e2.sh`: malleable HACC-IO under DMR in a nested Slurm (slurm4dmr), one proxy per
    active node. `run_e2.sh MIN STEP TAG`; `QOS` (default `gp_debug`)
  - `e2/c_chain.sh` (2-4-2, 4-8-4, 8-16-8 x 3), `e2/c_chain_big.sh` (16-32-16 x 3, `gp_bsccs`),
    `e2/c_chain_1127.sh [SIZES] [FIRST_REP]` (fixed proxy: 8-16-8, 16-32-16, 32-64-32 x 5, one chain
    per size in parallel), `e2/watch_live.sh [TAG] [LPORT]` (tunnel to a running run's root proxy web UI),
    `e2/e2_series.sh` (long 112-224-112 series)
  - `e2/src/`: HACC-IO malleable sources as run; only change is the `GT_IO` timing line
  - `ovhd/overhead.sbatch`: HACC-IO plain vs proxy tree at 1000/100/20 ms, interleaved per rep;
    `ovhd/micro.sbatch`: allreduce/barrier/4 KB write_at per-call cost
- `analysis/e1/`: E1, A, B, D evaluation (laptop side)
  - `e1_mn5_fetch.sh TAG`: copy a run, replay its job traces, write `runs_mn5/<job>/`
  - `e1_eval.py RUN`: deriv / dewrap / dewrap with completed calls vs ground truth (EMD, inside)
  - `e1_scaling.py STAMP N... --json`: A summary per node count
  - `ovhd_analyze.py RUN... --json`: B summary
  - `e1_decimate.py`: D (keep every k-th sample)
  - `e1_model.py`: analytic error model; `e9_*`: trace cap / fold study
  - `paper_figs.py OUT_DIR`: all paper figures
  - `f/lammps.sbatch`, `f/in.f_lj`: F, unmodified LAMMPS (Intel MPI module) under the proxy tree,
    POSIX I/O through the strace exporter; plain vs proxy per repetition
  - `f/gt_strace.sh`: strace exporter with a per-syscall log (`-C -ttt -T -y`, one file per rank) as
    ground truth; sets proxy_run's environment itself (no MPI exporter preload)
- `lc/`: Lichtenberg ports (`build_*`, `e1/e1_lc.sbatch`, `e2/run_e2_lc.sh`,
  `e2/c_chain_lc.sh "SIZES" REPS TAGBASE [FIRST_REP]`)
- `analysis/e2/`: C and E2 (`analyze_runs.sh TAG...`, `e2_dewrap.py`, `c_figs.py OUT_DIR`: Fig. 4b/4c)
- `results/`: summaries the figures and the results page are built from
- `figs/`: paper figures (PDF + PNG)

## Experiments

| | What | Runs (tag) | Result file |
|---|---|---|---|
| E1 | dewrap vs ρ, laptop 1/4 ranks and MN5 112 ranks | s1116, m1116, m1117 | `results_*.json`, `bursts_*.csv` |
| A | scaling, 1 GB calls, 1-16 nodes (56 ppn), 3 reps | s1123_n{1..16} | `scaling_s1123.json` |
| A+ | 32 and 64 nodes, 3 reps (final binary) | s1124_n{32,64} | `paper_todo.md` (stall, eviction) |
| A++ | 32 and 64 nodes, fixed proxy (f51b503) | s1125_n{32,64} | n32 done, n64 queued |
| B | overhead, 2-16 nodes, 5 reps | o1119_n{2..16}, o1123_n16 | `ovhd_all.json` |
| B+ | 32 nodes, 5 reps | o1124_n32 | `ovhd_all.json` |
| C | malleable HACC 2-4-2, 4-8-4, 8-16-8, 3 reps | c1123_n{2,4,8}_r{1,2,3} | `/d/proxy_e2_data/e2_c1123_*` |
| C+ | 8-16-8, 16-32-16, 32-64-32 x 5, fixed proxy; LC 8-16-8, 16-32-16 x 5 | c1127_n{8,16,32}_r{1..5}, lc_c1127_* | running |
| F | LAMMPS (MN5), DLIO (Lichtenberg), non-malleable, strace ground truth | f smoke1, ... | running |
| D | accuracy vs trace size (offline) | m1116 + m1117 | `d_size_*.json`, `dec_mn5_*.json` |
| check | final binary, 16 nodes | g1123_n16, g1124_n16; old vs new t1124{old,new}_n16 | `paper_todo.md` |

Commands and results per experiment: `docs/paper_todo.md`. Results page:
https://claude.ai/artifact/PGd8febLSoLKjqLpo5AFrx (private).

## Data

- MN5: `/gpfs/scratch/bsc98/bsc551265/proxy_paper/{e1,e2,ovhd}/run_<TAG>/`
- Local: `/d/proxy_e1_data/` (`mn5/`, `runs_mn5/`, `runs/`, `ovhd/`), `/d/proxy_e2_data/e2_<TAG>/`

The analysis scripts read from those paths.
