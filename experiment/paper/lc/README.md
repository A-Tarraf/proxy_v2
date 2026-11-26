# Lichtenberg port (2026-11-26)

Fallback for MN5 (SSH refused, queue stalled). Root: `/work/projects/project02528/proxy_paper`,
account `l0003258` (`project02528` has MaxSubmit=0). Nodes `-C i01`: 96 cores, 48 ranks per node
(half, as 56 of 112 on MN5). Site job filter needs `-n` and `--mem-per-cpu` (no `--mem`).
SSH: reuse the user's ControlMaster (`-o ControlPath=~/.ssh/cm-%r@%h:%p`).

- `build_proxy_lc.sh`: proxy_v2 + MPI exporter with OpenMPI 5.0.10 module (system gcc 11.5;
  the gcc 13 module breaks the mpic++ wrapper) -> `install/` (for A, B).
- `build_dmr_stack.sh`: the MN5 `dmrv3-dlb-gpp` stack rebuilt: OpenPMIx 1a792dae9, PRRTE
  e4ed74b594, Open MPI v5.0.9rc1 (UCX), json-c 0.18, Slurm4DMR v3 (25.05.8, DMR repo
  tools/slurm), DMR = MN5 `~/dmrv3-src` (3.0.0, DMR_CHECKPOINT_RESTART=0) -> `dmr_stack/`.
- `build_dmr_exporter.sh`: proxy + exporter against that Open MPI -> `install_dmr/` (for C).
- `e1/e1_lc.sbatch`: A (port of mn5/e1/e1_mn5.sbatch). Submit `-N N -n $((96*N))`.
- `e2/run_e2_lc.sh`, `e2/submit_e2_lc.sh.in` (+ mn5/e2/proxy_node_wrap.sh.in): C (port of
  run_e2.sh); HACC checkpoints in `/work/scratch/$USER/proxy_paper/e2io/<TAG>`.
  `e2/c_chain_lc.sh MIN STEP REPS TAG` runs repetitions and deletes each run's checkpoints.
