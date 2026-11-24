#!/bin/bash
# Add the call-count series (mpi___hits___) to series.json of finished E1 runs.
# Replays a scratch copy of the run's proxy dir (the replay proxy writes into it).
# Usage: e1_fetch_hits.sh RUN_DIR...
PROXY=/d/proxy_e1_data/metric-proxy/bin/proxy_v2
PORT=28162
for R in "$@"; do
	J=e1_$(basename "$R")
	T=$(mktemp -d /dev/shm/e1_replay.XXXX)
	mkdir -p "$T/traces"; cp -r "$R/prof/profiles" "$T/"; cp "$R/prof/traces/$J.trace" "$T/traces/"
	"$PROXY" -t "$T" -p $PORT -u "$T/s.sock" --no-ftio > /dev/null 2>&1 &
	P=$!
	for i in $(seq 1 50); do curl -s "localhost:$PORT/trace/list" > /dev/null && break; sleep 0.2; done
	curl -s -G "localhost:$PORT/trace/read" --data-urlencode "job=$J" --data-urlencode "filter=mpi___hits___mpi_file_write_at" > "$R/raw_hits.json"
	kill $P; wait $P 2> /dev/null
	echo "$T" >> /d/proxy_e1_data/replay_dirs.txt
	python3 -I - "$R" <<'PY'
import json, sys
d = sys.argv[1]
m = json.load(open(f"{d}/series.json"))
s = json.load(open(f"{d}/raw_hits.json"))["time_serie"]
m["hits"] = [[t, list(v.values())[0]["value"]] for t, v in s]
json.dump(m, open(f"{d}/series.json", "w"))
print(d.split("/")[-1], "hits", len(m["hits"]), m["hits"][-1][1])
PY
done
