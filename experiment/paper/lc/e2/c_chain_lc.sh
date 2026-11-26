#!/bin/bash
# C on Lichtenberg: MIN -> MIN+STEP -> MIN, REPS repetitions, run one after the other.
# Usage: c_chain_lc.sh MIN STEP REPS TAGBASE ; deletes each run's HACC checkpoints after it.
ulimit -c 0
E2=/work/projects/project02528/proxy_paper/e2
MIN=$1; STEP=$2; REPS=$3; BASE=$4
for REP in $(seq 1 $REPS); do
	TAG=${BASE}_r$REP
	echo "$(date +%T) start $TAG"
	PARTICLES=${PARTICLES:-5000000} HACC_RUNS=${HACC_RUNS:-18} HACC_COMPUTE_S=${HACC_COMPUTE_S:-50} PUSH_MS=20 SCRAPE_MS=20 MAX_TRACE_MB=4096 \
		"$E2/run_e2_lc.sh" $MIN $STEP "$TAG" > "$E2/driver_$TAG.out" 2>&1
	echo "$(date +%T) end $TAG rc=$?"
	while squeue -h -u "$USER" -n "e2proxy_$TAG" | grep -q .; do sleep 30; done
	rm -rf "/work/scratch/$USER/proxy_paper/e2io/$TAG" && echo "$(date +%T) removed checkpoints of $TAG"
done
echo C_CHAIN_DONE
