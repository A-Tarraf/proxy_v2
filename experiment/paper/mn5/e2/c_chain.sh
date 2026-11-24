#!/bin/bash
# C: malleability at scale. Waits until no e1mn5 job of ours is queued, then runs
# run_e2.sh MIN STEP for MIN in 2 4 8, 3 repetitions each, one at a time.
ulimit -c 0
E2=/gpfs/scratch/bsc98/bsc551265/proxy_paper/e2
while squeue -h -u "$USER" -n e1mn5 | grep -q .; do sleep 60; done
for REP in 1 2 3; do for MIN in 2 4 8; do
	TAG=c1123_n${MIN}_r$REP
	echo "$(date +%T) start $TAG"
	PARTICLES=5000000 HACC_RUNS=18 HACC_COMPUTE_S=50 PUSH_MS=20 SCRAPE_MS=20 MAX_TRACE_MB=4096 \
		"$E2/run_e2.sh" "$MIN" "$MIN" "$TAG" > "$E2/driver_$TAG.out" 2>&1
	echo "$(date +%T) end $TAG rc=$?"
	while squeue -h -u "$USER" -q gp_debug | grep -q .; do sleep 30; done
done; done
echo C_CHAIN_DONE
