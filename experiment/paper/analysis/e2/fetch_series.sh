#!/bin/bash
# Replay a copied root profile dir with a local proxy and save the E2 series
# (absolute epoch timestamps) as series.json next to it.
# Usage: fetch_series.sh RUN_LOCAL_DIR JOBID [FN]
set -u
D=$1
J=$2
FN=${3:-mpi_file_write_at}
PROXY=/d/github/proxy_v2/target/release/proxy_v2
PORT=28151
R=$(mktemp -d "$D/replay.XXXX") # fresh copy: the replay proxy writes into it
mkdir -p "$R/traces"; cp -r "$D/root_prof/profiles" "$D/root_prof/root.url" "$R/" 2>/dev/null; cp "$D/root_prof/traces/$J.trace" "$R/traces/" # job trace only: node traces are not needed
"$PROXY" -t "$R" -p $PORT -u "$D/replay.sock" --no-ftio > "$D/replay.log" 2>&1 &
P=$!
for i in $(seq 1 50); do curl -s "localhost:$PORT/trace/list" > /dev/null && break; sleep 0.2; done
for m in "mpi___size___$FN:size" "mpi___time___$FN:time" "job_mpi_ranks:ranks" "mpi___hits___$FN:hits"; do
	curl -s -G "localhost:$PORT/trace/read" --data-urlencode "job=$J" --data-urlencode "filter=${m%%:*}" > "$D/raw_${m##*:}.json"
done
kill $P
python3 -I - "$D" "$FN" <<'EOF'
import json, sys
d, fn = sys.argv[1], sys.argv[2]
out = {"fn": fn}
for k in ("size", "time", "ranks", "hits"):
    s = json.load(open(f"{d}/raw_{k}.json"))["time_serie"]
    out[k] = [[t, list(v.values())[0]["value"]] for t, v in s]
json.dump(out, open(f"{d}/series.json", "w"))
print({k: (len(v), v[-1]) for k, v in out.items() if k != "fn"})
EOF
