#!/bin/bash
# The strace exporter with a per-syscall log next to the counters: -C (counts + log) instead of
# proxy_run's -c. One log per rank (-C excludes -ff), threads/children in it by pid (-f).
# Replaces proxy_run (whose default loads every exporter, incl. the MPI one, which is built for a
# different MPI than the apps): sets the same environment itself.
# Usage: PROXY_JOB_ID=J PROXY_PATH=SOCK PROXY_PERIOD=MS gt_strace.sh GTDIR TRACE_EXPR -- app ...
GT=$1 EXPR=$2; shift 3
R=${PMIX_RANK:-${OMPI_COMM_WORLD_RANK:-${PMI_RANK:-${SLURM_PROCID:-$$}}}}
export METRIC_PROXY_LAUNCHER_PPID=${METRIC_PROXY_LAUNCHER_PPID:-$PPID}
mkdir -p "$GT"
exec "${STRACE_BIN:-proxy_exporter_strace}" -C -f --seccomp-bpf -e trace="$EXPR" -y -ttt -T -o "$GT/r$R.st" -- "$@"
