#!/bin/bash
# E2 repeat series: N back-to-back runs of the validated config (one gp_debug job at a time).
cd /gpfs/scratch/bsc98/bsc551265/proxy_paper/e2 || exit 1
N=${1:-5}
S=$(date +%m%d_%H%M)
for i in $(seq 1 $N); do
	TAG=s${S}_r$i
	echo "$(date +%T) start $TAG"
	./run_e2.sh 2 2 $TAG > driver_$TAG.out 2>&1 < /dev/null
	echo "$(date +%T) done $TAG: $(grep -c "ranks: " run_$TAG/inner.out 2>/dev/null) rank lines, $(grep -c "CONTENTS VERIFIED... Success" run_$TAG/inner.out 2>/dev/null) verified"
done
echo SERIES_DONE
