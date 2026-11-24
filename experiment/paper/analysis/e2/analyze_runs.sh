#!/bin/bash
# Copy each E2 run's job trace + HACC log from MN5 and run the live/fixed/wrapped comparison.
# Usage: analyze_runs.sh TAG...   (TAG as in run_<TAG> on MN5)
set -u
export SSH_AUTH_SOCK=/run/user/1000/gcr/ssh
A=/d/proxy_e2_data/scripts
E2=/gpfs/scratch/bsc98/bsc551265/proxy_paper/e2
for T in "$@"; do
	D=/d/proxy_e2_data/e2_$T
	J=hacc_e2_$T
	mkdir -p "$D/root_prof/traces"
	rsync -a "bsc:$E2/run_$T/inner.out" "bsc:$E2/run_$T/proxy_events.log" "$D/" 2>/dev/null
	rsync -a "bsc:$E2/run_$T/root_prof/profiles" "bsc:$E2/run_$T/root_prof/root.url" "$D/root_prof/" 2>/dev/null
	rsync -a "bsc:$E2/run_$T/root_prof/traces/$J.trace" "$D/root_prof/traces/" 2>/dev/null
	echo "=== $T: $(grep -c 'CONTENTS VERIFIED... Success' "$D/inner.out") verified, ranks $(grep -o 'ranks: [0-9]*' "$D/inner.out" | awk '{print $2}' | uniq | paste -sd' ')"
	bash "$A/fetch_series.sh" "$D" "$J" > /dev/null
	python3 -I "$A/e2_dewrap.py" "$D/series.json" "$D/inner.out" --dt 0.01 --csv "$D/write.csv" | grep -v "ranks="
done
