#!/bin/bash
# C at larger scale with the fixed proxy (f51b503): 8 -> 16 -> 8, 16 -> 32 -> 16 and 32 -> 64 -> 32 nodes,
# 5 repetitions each, interleaved over the sizes so a cut-short chain still has every size.
# HACC's checkpoint files (RUNDIR/io, ~0.7 TB at 64 nodes) are removed after each run; traces and logs stay.
# Before each run, waits while the bsc98 fileset (shared, 10.7 TB quota) is above 8.5 TB.
# Usage: c_chain_1127.sh [SIZES] [FIRST_REP]  (default "32 16 8" 1); one chain per size can run side by side.
ulimit -c 0
E2=/gpfs/scratch/bsc98/bsc551265/proxy_paper/e2
SIZES=${1:-32 16 8}; FIRST=${2:-1}
used_tb() { bash -lc bsc_quota 2>/dev/null | sed 's/\x1b\[[0-9;]*m//g' | awk '$1=="gpfs_scratch" {print ($4=="TB") ? $3 : ($4=="GB") ? $3/1024 : 99; exit}'; }
for REP in $(seq $FIRST 5); do for MIN in $SIZES; do
	TAG=c1127_n${MIN}_r$REP
	QOS=gp_bsccs; TL=00:45:00
	[ "$MIN" -le 8 ] && QOS=gp_debug # 17 nodes; gp_debug allows 32
	[ "$MIN" -ge 32 ] && TL=01:00:00
	while U=$(used_tb); [ -z "$U" ] || awk -v u="$U" 'BEGIN {exit !(u > 8.5)}'; do
		echo "$(date +%T) bsc98 at ${U:-?} TB, waiting"; sleep 600
	done
	echo "$(date +%T) start $TAG ($QOS, $TL, bsc98 ${U} TB)"
	QOS=$QOS TLIMIT=$TL PARTICLES=5000000 HACC_RUNS=18 HACC_COMPUTE_S=50 PUSH_MS=20 SCRAPE_MS=20 MAX_TRACE_MB=4096 \
		"$E2/run_e2.sh" "$MIN" "$MIN" "$TAG" > "$E2/driver_$TAG.out" 2>&1
	echo "$(date +%T) end $TAG rc=$?"
	while squeue -h -u "$USER" -n "e2proxy_$TAG" | grep -q .; do sleep 30; done
	rm -rf "$E2/run_$TAG/io"
done; done
echo C_1127_DONE
