#!/bin/bash
# E2 driver, Lichtenberg port of run_e2.sh (login node): nested Slurm4DMR instance + malleable HACC-IO with
# one proxy_v2 per *active* node and the root proxy on the nested controller node.
#
# Usage: run_e2.sh [MIN_NODES] [STEP_NODES] [TAG]   (default 2 2 <timestamp>)
#   HACC starts on MIN_NODES, expands by STEP_NODES at loop EXPAND_AT and
#   shrinks back by STEP_NODES at loop SHRINK_AT.
set -uo pipefail
ulimit -c 0

P=/work/projects/project02528/proxy_paper
E2=$P/e2
PREFIX=$P/install_dmr # exporter built against the DMR stack Open MPI
SDV3=$P/dmr_stack/slurm4dmr
MIN_NODES=${1:-2}
STEP_NODES=${2:-2}
TAG=${3:-$(date +%Y%m%d_%H%M%S)}
OUTER_N=$((MIN_NODES + STEP_NODES)) # slurm4dmr adds the controller node itself

PPN=${PPN:-48}                       # half of the 96 cores: DMR's resize overlap
PARTICLES=${PARTICLES:-500000}       # ~19 MB per rank per checkpoint
HACC_RUNS=${HACC_RUNS:-16}
HACC_COMPUTE_S=${HACC_COMPUTE_S:-5}
EXPAND_AT=${EXPAND_AT:-5}
SHRINK_AT=${SHRINK_AT:-11}           # inhibitor 4: only every 5th dmr_check per process counts; gen 1 restarts at 7 -> 11
PUSH_MS=${PUSH_MS:-1000}             # exporter -> node proxy
SCRAPE_MS=${SCRAPE_MS:-1000}         # proxy tree scrape period
MAX_TRACE_MB=${MAX_TRACE_MB:-1024}  # root trace cap; at 32 MB a 100 ms trace folds (coarser sampling)
GRACE=${GRACE:-5}                    # s without live ranks before a node proxy leaves

RUNDIR=$E2/run_$TAG
IODIR=/work/scratch/$USER/proxy_paper/e2io/$TAG # HACC checkpoints: ~290 GB at 32 nodes, off the project quota
mkdir -p "$IODIR"
ROOT_PROF=$RUNDIR/root_prof
mkdir -p "$RUNDIR/src" "$RUNDIR/logs" "$ROOT_PROF"
cp "$E2"/src/* "$RUNDIR/src/"
exec > >(tee -a "$RUNDIR/driver.log") 2>&1

fill() {
	sed -e "s|@RUNDIR@|$RUNDIR|g" -e "s|@RUNTAG@|$TAG|g" -e "s|@APP@|$RUNDIR/HACC_IO_Malleable|g" \
		-e "s|@PROXY_BIN@|$PREFIX/bin/proxy_v2|g" -e "s|@EXPORTER@|$PREFIX/lib/libmetricproxy-exporter-mpi.so|g" \
		-e "s|@ROOT_URL_DIR@|$ROOT_PROF|g" -e "s|@GRACE@|$GRACE|g" -e "s|@SCRAPE_MS@|$SCRAPE_MS|g" \
		-e "s|@PORT@|1337|g" -e "s|@PROXY_JOB_ID@|hacc_e2_$TAG|g" -e "s|@PUSH_MS@|$PUSH_MS|g" \
		-e "s|@HACC_RUNS@|$HACC_RUNS|g" -e "s|@HACC_COMPUTE_S@|$HACC_COMPUTE_S|g" \
		-e "s|@EXPAND_AT@|$EXPAND_AT|g" -e "s|@SHRINK_AT@|$SHRINK_AT|g" -e "s|@STEP_NODES@|$STEP_NODES|g" \
		-e "s|@PPN@|$PPN|g" -e "s|@PARTICLES@|$PARTICLES|g" -e "s|@IODIR@|$IODIR|g" -e "s|@STACK@|$P/dmr_stack|g" "$1" > "$2"
	chmod +x "$2"
}
fill "$E2/proxy_node_wrap.sh.in" "$RUNDIR/proxy_node_wrap.sh"
fill "$E2/submit_e2_lc.sh.in" "$RUNDIR/submit_e2.sh"
echo "TAG=$TAG MIN=$MIN_NODES STEP=$STEP_NODES OUTER_N=$OUTER_N PPN=$PPN PARTICLES=$PARTICLES RUNS=$HACC_RUNS COMPUTE_S=$HACC_COMPUTE_S EXPAND_AT=$EXPAND_AT SHRINK_AT=$SHRINK_AT PUSH_MS=$PUSH_MS SCRAPE_MS=$SCRAPE_MS GRACE=$GRACE MAX_TRACE_MB=$MAX_TRACE_MB"

module purge
module use $SDV3/share/modulefiles
module load slurm4dmr
export SDV3_STARTUP_TIMEOUT=300

echo "=== starting nested instance ==="
# Site filter: -n and --mem-per-cpu are required; slurm4dmr adds the controller node (+1)
OUT=$(slurm4dmr start -N "$OUTER_N" -n $((96 * (OUTER_N + 1))) --mem-per-cpu=3800 -C i01 -A ${ACCOUNT:-l0003258} -t ${TLIMIT:-00:45:00} -J "e2proxy_$TAG" 2>&1)
echo "$OUT"
JOBID=$(echo "$OUT" | grep -oE '[0-9]+$' | tail -1)
echo "JOBID=$JOBID"
[ -n "$JOBID" ] || { echo "FATAL: no job id"; exit 1; }
trap 'echo "=== stopping instance $JOBID ==="; slurm4dmr stop "$JOBID"; scancel "$JOBID" 2>/dev/null' EXIT

ST=""
for i in $(seq 1 51840); do # up to 72 h in the queue (l0003258 is over its grant)
	ST=$(squeue -j "$JOBID" -h -o %T 2>/dev/null)
	[ "$ST" = RUNNING ] && break
	[ -z "$ST" ] && { echo "FATAL: $JOBID left the queue"; exit 1; }
	sleep 5
done
[ "$ST" = RUNNING ] || { echo "FATAL: never RUNNING"; exit 1; }
ALL_NODES=$(scontrol show hostnames "$(squeue -j "$JOBID" -h -o %N)" | paste -sd,)
CTRL=${ALL_NODES%%,*}
echo "ALL_NODES=$ALL_NODES CTRL=$CTRL"

echo "=== root proxy on $CTRL ==="
# Host srun, before `slurm4dmr enter` repoints this shell at the nested instance.
srun --jobid="$JOBID" --overlap -w "$CTRL" -N1 -n1 bash -c "
	$PREFIX/bin/proxy_v2 -t $ROOT_PROF -p 1337 -S $SCRAPE_MS -m $MAX_TRACE_MB --no-ftio > $RUNDIR/logs/root_proxy.log 2>&1 &
	while sleep 2; do
		echo \"\$(date +%s.%N) \$(curl -s --max-time 2 http://localhost:1337/topo | tr -d '\n')\" >> $RUNDIR/topo.log
	done" &
ROOT_SRUN=$!

# Per-node memory log (the 40-loop run was OOM-killed on a compute node after ~11 min).
NNODES=$(echo "$ALL_NODES" | tr ',' '\n' | wc -l)
srun --jobid="$JOBID" --overlap -N"$NNODES" --ntasks-per-node=1 bash -c "
	L=$RUNDIR/logs/mem_\$(hostname).log
	while sleep 10; do
		echo \"=== \$(date +%s) used_MB=\$(free -m | awk '/Mem:/{print \$3}') shm_MB=\$(du -sm /dev/shm 2>/dev/null | cut -f1)\"
		ps -eo rss,comm --sort=-rss | head -6
		ps -eo rss,comm | awk '{s[\$2]+=\$1} END {for (c in s) if (s[c] > 1048576) print \"sum\", c, int(s[c] / 1024), \"MB\"}'
	done >> \$L" &
MEM_SRUN=$!

for i in $(seq 1 110); do slurm4dmr enter "$JOBID" 2>&1 && break; sleep 3; done
cd "$RUNDIR"
# The fresh nested slurmctld can time out an sbatch it actually accepted, and a
# blind retry then runs two HACCs at once (t3). Wait until it answers, and before
# every retry ask whether the earlier attempt landed.
for i in $(seq 1 60); do squeue -h > /dev/null 2>&1 && break; sleep 5; done
OK=0
for i in $(seq 1 8); do
	if [ -n "$(squeue -h -n e2hacc -o %i 2>/dev/null)" ]; then OK=1; break; fi
	S=$(slurm4dmr submit -N "$MIN_NODES" "$RUNDIR/submit_e2.sh" 2>&1); echo "$S"
	echo "$S" | grep -qi "Submitted batch job" && { OK=1; break; }
	sleep 15
done
[ $OK = 1 ] || { echo "FATAL: submit failed"; exit 1; }
squeue -h -n e2hacc -o "%i %T %N"

echo "=== waiting for HACC ==="
for i in $(seq 1 160); do
	grep -q "DMR_MPIRUN_EXIT" inner.out 2>/dev/null && break
	sleep 15
done
sleep $((GRACE + 5)) # let the last node proxies leave
echo "=== resize evidence ==="
grep -E "\[MALLEABLE\]|DMR_MPIRUN_EXIT|FATAL|rror" inner.out | head -40
echo "=== proxy events ==="
cat proxy_events.log
kill $ROOT_SRUN $MEM_SRUN 2>/dev/null
echo "=== DRIVER DONE ==="
