#!/bin/bash
# Trace size cap test: same E1 workload under different -m caps (MB).
# Usage: e9_cap_sweep.sh STAMP [CAPS...]
S=$1; shift
CAPS=${*:-"1024 32 16 8 4 2"}
cd /d/proxy_e1_data
for c in $CAPS; do
	MAX_MB=$c scripts/e1_run.sh ${S}_cap$c 100 268435456 1 40 5 4
	echo "cap $c: folds $(grep -c 'Lowering sampling period' runs/${S}_cap$c/proxy.log), trace $(stat -c %s runs/${S}_cap$c/prof/traces/e1_${S}_cap$c.trace) B"
done
echo CAP_SWEEP_DONE
