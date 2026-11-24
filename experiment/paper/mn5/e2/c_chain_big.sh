#!/bin/bash
# C at larger scale: 16 -> 32 -> 16 nodes (33 with the nested controller: over gp_debug, so gp_bsccs), 3 repetitions.
ulimit -c 0
E2=/gpfs/scratch/bsc98/bsc551265/proxy_paper/e2
for REP in 1 2 3; do
	TAG=c1124_n16_r$REP
	echo "$(date +%T) start $TAG"
	QOS=gp_bsccs PARTICLES=5000000 HACC_RUNS=18 HACC_COMPUTE_S=50 PUSH_MS=20 SCRAPE_MS=20 MAX_TRACE_MB=4096 \
		"$E2/run_e2.sh" 16 16 "$TAG" > "$E2/driver_$TAG.out" 2>&1
	echo "$(date +%T) end $TAG rc=$?"
	while squeue -h -u "$USER" -n "e2proxy_$TAG" | grep -q .; do sleep 30; done
done
echo C_BIG_DONE
