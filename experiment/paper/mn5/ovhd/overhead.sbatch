#!/bin/bash -l
#SBATCH --exclusive
#SBATCH -t 00:45:00
#SBATCH -q gp_debug
#SBATCH -A bsc98
#SBATCH -J ovhd
#SBATCH -o /gpfs/scratch/bsc98/bsc551265/proxy_paper/ovhd/slurm_%j.out
# Overhead of the proxy on HACC-IO (non-malleable). Per repetition, every config in turn:
# plain (no proxy, no exporter) and the proxy tree (root + one proxy per node, MPI exporter)
# at each period in PLIST. Records wall time, HACC's write/read phase times (GT_IO) and the
# proxies' CPU time and memory on every node.
# Env: PLIST (ms), REPS, PPN, PARTICLES, HACC_RUNS, HACC_COMPUTE_S
ulimit -c 0
set -u
W=/gpfs/scratch/bsc98/bsc551265/proxy_paper
PREFIX=$W/install
PLIST=${PLIST:-"1000 100 20"}
REPS=${REPS:-5}
PPN=${PPN:-56}
PARTICLES=${PARTICLES:-5000000}
export HACC_RUNS=${HACC_RUNS:-6} HACC_COMPUTE_S=${HACC_COMPUTE_S:-5}
TAG=${TAG:-$SLURM_JOB_ID}
D=$W/ovhd/run_$TAG
mkdir -p "$D/io" "$D/logs"

module purge
module use /apps/GPP/DMR/dmr-modules
module load dmrv3-dlb-gpp
export DMR_PATH=$HOME/.local/dmrv3-fixed
export PATH=$DMR_PATH/bin:$PATH LD_LIBRARY_PATH=$DMR_PATH/lib:$LD_LIBRARY_PATH
export OMPI_CC=gcc OMPI_CXX=g++
S=$W/e2/src
mpicxx -g -O3 -DGLEAN_PRINT_PERROR -D_FILE_OFFSET_BITS=64 -D_LARGEFILE64_SOURCE -I"$S" \
	"$S/testHACC_Async_IO.cxx" "$S/RestartIO_GLEAN.cxx" -lstdc++ -lpthread -o "$D/HACC_IO" || { echo FATAL build; exit 1; }

NODES=($(scontrol show hostnames "$SLURM_JOB_NODELIST"))
HOSTS=$(printf "%s:$PPN," "${NODES[@]}"); HOSTS=${HOSTS%,}
echo "TAG=$TAG nodes=${#NODES[@]} PPN=$PPN PARTICLES=$PARTICLES RUNS=$HACC_RUNS COMPUTE_S=$HACC_COMPUTE_S PLIST=$PLIST REPS=$REPS" | tee "$D/params"
echo "rep config wall_s" > "$D/results.txt"

run_hacc() { # $1 = config name, rest = env assignments for the ranks
	local cfg=$1; shift
	local out=$D/${cfg}_r$REP.out t0 t1
	t0=$(date +%s.%N)
	mpirun --host "$HOSTS" env -u SLURM_STEP_ID "$@" "$D/HACC_IO" "$PARTICLES" "$D/io/hacc" > "$out" 2>&1
	echo "mpirun exit $?" >> "$out"
	t1=$(date +%s.%N)
	echo "$REP $cfg $(echo "$t1 - $t0" | bc)" | tee -a "$D/results.txt"
}

for REP in $(seq 1 $REPS); do
	run_hacc plain
	for P in $PLIST; do
		RP=$D/p${P}_r$REP
		mkdir -p "$RP/root_prof"
		srun --overlap -w "${NODES[0]}" -N1 -n1 \
			$PREFIX/bin/proxy_v2 -t "$RP/root_prof" -p 1337 -S "$P" -m 4096 --no-ftio > "$RP/root.log" 2>&1 &
		ROOT=$!
		for i in $(seq 1 120); do [ -s "$RP/root_prof/root.url" ] && break; sleep 0.5; done
		SOCK=/dev/shm/ovhd_${TAG}_p${P}_r$REP.sock
		srun --overlap -N${#NODES[@]} --ntasks-per-node=1 bash -c \
			"mkdir -p $RP/node_\$(hostname); exec $PREFIX/bin/proxy_v2 -u $SOCK -t $RP/node_\$(hostname) -S $P -p 1338 \
			--auto-root --root-url-dir $RP/root_prof --no-ftio > $RP/node_\$(hostname).log 2>&1" &
		NODEP=$!
		# proxy CPU (utime+stime ticks) and RSS on every node, every 2 s
		srun --overlap -N${#NODES[@]} --ntasks-per-node=1 bash -c \
			"while sleep 2; do for p in \$(pgrep -u \$USER -x proxy_v2); do echo \"\$(date +%s.%N) \$(hostname) \$p \$(awk '{print \$14+\$15}' /proc/\$p/stat) \$(awk '/VmRSS/{print \$2}' /proc/\$p/status)\"; done; done" \
			> "$RP/proxy_usage.log" 2>/dev/null &
		MON=$!
		sleep 8
		run_hacc p$P LD_PRELOAD=$PREFIX/lib/libmetricproxy-exporter-mpi.so PROXY_PATH=$SOCK \
			PROXY_JOB_ID=ovhd_${TAG}_p${P}_r$REP PROXY_PERIOD=$P
		kill $MON $NODEP; sleep 3; kill $ROOT; wait 2> /dev/null
		du -sb "$RP/root_prof/traces" >> "$RP/trace_size.txt"
	done
done
echo OVHD_DONE
