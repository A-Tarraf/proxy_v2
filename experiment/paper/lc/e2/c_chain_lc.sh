#!/bin/bash
# C on Lichtenberg: MIN -> 2*MIN -> MIN for every MIN in SIZES, REPS repetitions, interleaved over the sizes
# so a cut-short chain still has every size. Deletes each run's HACC checkpoints after it.
# Usage: c_chain_lc.sh "SIZES" REPS TAGBASE [FIRST_REP]   e.g. c_chain_lc.sh "16 8" 5 lc_c1127 -> lc_c1127_n16_r1, ...
# Chains for different sizes can run side by side (each nested instance has its own ports and state dir).
ulimit -c 0
E2=/work/projects/project02528/proxy_paper/e2
SIZES=$1; REPS=$2; BASE=$3; FIRST=${4:-1}
for REP in $(seq $FIRST $REPS); do for MIN in $SIZES; do
	TAG=${BASE}_n${MIN}_r$REP
	TL=00:45:00
	[ "$MIN" -ge 16 ] && TL=01:00:00
	echo "$(date +%T) start $TAG ($TL)"
	TLIMIT=$TL PARTICLES=${PARTICLES:-5000000} HACC_RUNS=${HACC_RUNS:-18} HACC_COMPUTE_S=${HACC_COMPUTE_S:-50} \
		PUSH_MS=20 SCRAPE_MS=20 MAX_TRACE_MB=4096 "$E2/run_e2_lc.sh" $MIN $MIN "$TAG" > "$E2/driver_$TAG.out" 2>&1
	echo "$(date +%T) end $TAG rc=$?"
	while squeue -h -u "$USER" -n "e2proxy_$TAG" | grep -q .; do sleep 30; done
	rm -rf "/work/scratch/$USER/proxy_paper/e2io/$TAG" && echo "$(date +%T) removed checkpoints of $TAG"
done; done
echo C_CHAIN_DONE
