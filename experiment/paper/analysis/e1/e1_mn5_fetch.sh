#!/bin/bash
# Copy an MN5 E1 run (job traces + GT) and turn every job into a local run dir
# runs_mn5/<job>/{out.txt,params,series.json} for e1_eval.py / e1_aggregate.py.
# Replays the local copy of each root_prof in place (MN5 keeps the original).
# Usage: e1_mn5_fetch.sh TAG
set -u
export SSH_AUTH_SOCK=/run/user/1000/gcr/ssh
TAG=$1
E1=/gpfs/scratch/bsc98/bsc551265/proxy_paper/e1
L=/d/proxy_e1_data/mn5/run_$TAG
PROXY=/d/github/proxy_v2/target/release/proxy_v2
PORT=28165
mkdir -p "$L"
rsync -a -e "ssh -o HostName=glogin1.bsc.es" --exclude 'node_*' --exclude 'Node: *' --exclude main.trace --exclude e1_burst "bsc:$E1/run_$TAG/" "$L/" 2> /dev/null
for RP in "$L"/p[0-9]*; do
	P=${RP##*/p}
	"$PROXY" -t "$RP/root_prof" -p $PORT -u "/dev/shm/e1_mn5_replay.sock" --no-ftio > "$RP/replay.log" 2>&1 &
	PID=$!
	for i in $(seq 1 100); do curl -s "localhost:$PORT/trace/list" > /dev/null && break; sleep 0.2; done
	for OUT in "$RP"/*.out; do
		J=$(basename "$OUT" .out)
		D=/d/proxy_e1_data/runs_mn5/$J
		mkdir -p "$D"
		cp "$OUT" "$D/out.txt"
		B=$(awk '/GT_RUN start/{print $13; exit}' "$OUT")
		R=$(awk '/GT_RUN start/{print $5; exit}' "$OUT")
		echo "TAG=$J P=$P BYTES=$B CALLS=1 NP=$R" > "$D/params"
		for m in "mpi___size___mpi_file_write_at:size" "mpi___time___mpi_file_write_at:time" \
			"job_mpi_ranks:ranks" "mpi___hits___mpi_file_write_at:hits"; do
			curl -s -G "localhost:$PORT/trace/read" --data-urlencode "job=$J" \
				--data-urlencode "filter=${m%%:*}" > "$D/raw_${m##*:}.json"
		done
		python3 -I - "$D" <<'EOF'
import json, sys
d = sys.argv[1]
out = {}
for k in ("size", "time", "ranks", "hits"):
    s = json.load(open(f"{d}/raw_{k}.json"))["time_serie"]
    out[k] = [[t, list(v.values())[0]["value"]] for t, v in s]
json.dump(out, open(f"{d}/series.json", "w"))
print(d.split("/")[-1], {k: (len(v), v[-1][1]) for k, v in out.items()})
EOF
	done
	kill $PID; wait $PID 2> /dev/null
done
