#!/bin/bash
# E1 sweep: rho = call duration / sample period, via call size x sampling period.
# Usage: e1_sweep.sh STAMP
S=$1
cd /d/proxy_e1_data
for np in 1 4; do
	sizes="67108864 268435456"; [ $np = 1 ] && sizes="$sizes 1073741824"
	for b in $sizes; do
		c=6; [ $b = 1073741824 ] && c=10
		for p in 100 300 1000 3000; do
			scripts/e1_run.sh ${S}_n${np}_b$((b >> 20))_p$p $p $b 1 8 $c $np
		done
	done
done
echo SWEEP_DONE
