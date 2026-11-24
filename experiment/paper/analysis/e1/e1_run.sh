#!/bin/bash
# One E1 run: local proxy (scrape -S P) + e1_burst under `proxy_run -e mpi -S P`.
# Saves GT (out.txt) and the job's size/time/ranks series (series.json).
# Usage: e1_run.sh TAG P_MS BYTES [CALLS=1] [BURSTS=10] [COMPUTE_S=5] [NP=4]
set -u
TAG=$1 P=$2 BYTES=$3 CALLS=${4:-1} BURSTS=${5:-10} COMPUTE=${6:-5} NP=${7:-4}
MAX_MB=${MAX_MB:-1024} # trace size cap (-m): the proxy folds the trace and doubles the period above it
BASE=/d/proxy_e1_data
PFX=$BASE/metric-proxy
R=$BASE/runs/$TAG
J=e1_$TAG
PORT=28161
export PATH=$PFX/bin:$PATH LD_LIBRARY_PATH=$PFX/lib:${LD_LIBRARY_PATH:-}
SHM=/dev/shm/e1_prof_$TAG # proxy state in RAM: /d is ntfs3 and the benchmark saturates it
rm -rf "$R" "$SHM" && mkdir -p "$R" "$SHM"
echo "TAG=$TAG P=$P BYTES=$BYTES CALLS=$CALLS BURSTS=$BURSTS COMPUTE=$COMPUTE NP=$NP MAX_MB=$MAX_MB" > "$R/params"
proxy_v2 -t "$SHM" -u "$SHM/proxy.sock" -p $PORT -S "$P" -m "$MAX_MB" --no-ftio > "$R/proxy.log" 2>&1 &
PROXY=$!
for i in $(seq 1 100); do [ -S "$SHM/proxy.sock" ] && curl -s "localhost:$PORT/trace/list" > /dev/null && break; sleep 0.1; done
mpirun -np "$NP" proxy_run -e mpi -u "$SHM/proxy.sock" -j "$J" -S "$P" -- \
	$BASE/scripts/e1_burst "$BASE/runs/f.dat" "$BURSTS" "$COMPUTE" "$CALLS" "$BYTES" > "$R/out.txt" 2> "$R/err.txt"
echo "mpirun exit $?" >> "$R/params"
sleep $(( P / 500 + 2 )) # let the final samples reach the trace
for m in "mpi___size___mpi_file_write_at:size" "mpi___time___mpi_file_write_at:time" "job_mpi_ranks:ranks"; do
	curl -s -G "localhost:$PORT/trace/read" --data-urlencode "job=$J" --data-urlencode "filter=${m%%:*}" > "$R/raw_${m##*:}.json"
done
kill $PROXY; wait $PROXY 2> /dev/null
rm -f "$SHM/proxy.sock"; mv "$SHM" "$R/prof"
python3 -I - "$R" <<'EOF'
import json, sys
d = sys.argv[1]
out = {}
for k in ("size", "time", "ranks"):
    s = json.load(open(f"{d}/raw_{k}.json"))["time_serie"]
    out[k] = [[t, list(v.values())[0]["value"]] for t, v in s]
json.dump(out, open(f"{d}/series.json", "w"))
print(d.split("/")[-1], {k: (len(v), v[-1][1]) for k, v in out.items()})
EOF
