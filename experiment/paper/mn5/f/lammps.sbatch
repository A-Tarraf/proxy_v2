#!/bin/bash -l
#SBATCH --exclusive
#SBATCH -t 01:30:00
#SBATCH -q gp_debug
#SBATCH -A bsc98
#SBATCH -J f_lammps
#SBATCH -o /gpfs/scratch/bsc98/bsc551265/proxy_paper/f/slurm_%j.out
# F: the proxy on an unmodified, non-malleable application (LAMMPS LJ melt, Intel MPI module).
# The I/O is POSIX (per-rank text dumps, binary restarts), seen by the strace exporter. Ground truth:
# the same strace also logs every traced syscall (start, duration, bytes, path) per rank (gt_strace.sh).
# Per repetition: plain LAMMPS, then LAMMPS under the proxy tree (root + one proxy per node).
# Weak scaling: ~4M atoms per node. Env: REPS, P (ms), STEPS, DUMPN, RESTN, PPN
ulimit -c 0
set -u
W=/gpfs/scratch/bsc98/bsc551265/proxy_paper
PREFIX=$W/install
F=$W/f
REPS=${REPS:-3}
P=${P:-20}
PPN=${PPN:-56}
STEPS=${STEPS:-6000} DUMPN=${DUMPN:-600} RESTN=${RESTN:-3000}
TRACE=${TRACE:-write,pwrite64,writev,pwritev,read,pread64,readv,preadv}
TAG=${TAG:-$SLURM_JOB_ID}
D=$F/run_$TAG
NODES=($(scontrol show hostnames "$SLURM_JOB_NODELIST"))
NN=${#NODES[@]}
L=$(python3 -c "print(round(($NN * 1e6) ** (1 / 3)))") # 4 L^3 atoms
mkdir -p "$D"
[ -x $PREFIX/bin/proxy_exporter_strace ] || { echo "FATAL no strace exporter"; exit 1; }

module purge
module load oneapi/2023.2.0 hdf5/1.14.1-2 pnetcdf/1.12.3 netcdf/2023-06-14 lammps/2025-07
LMP=$(command -v lmp || command -v lmp_mpi) || { echo "FATAL no lmp"; exit 1; }
echo "TAG=$TAG nodes=$NN PPN=$PPN L=$L atoms=$((4 * L * L * L)) STEPS=$STEPS DUMPN=$DUMPN RESTN=$RESTN P=$P REPS=$REPS LMP=$LMP TRACE=$TRACE" | tee "$D/params"
echo "rep config wall_s" > "$D/results.txt"

lmp_run() { # $1 = config, $2 = io dir, rest = launcher prefix
	local cfg=$1 io=$2; shift 2
	mkdir -p "$io"
	local t0=$(date +%s.%N)
	srun -N$NN --ntasks-per-node=$PPN --cpu-bind=cores "$@" "$LMP" -in $F/in.f_lj -log "$D/${cfg}_r$REP.log" -screen none \
		-var L $L -var STEPS $STEPS -var DUMPN $DUMPN -var RESTN $RESTN -var IO "$io" > "$D/${cfg}_r$REP.out" 2>&1
	echo "srun exit $?" >> "$D/${cfg}_r$REP.out"
	echo "$REP $cfg $(echo "$(date +%s.%N) - $t0" | bc)" | tee -a "$D/results.txt"
	du -sb "$io" >> "$D/io_bytes.txt"
	rm -rf "$io"
}

for REP in $(seq 1 $REPS); do
	lmp_run plain "$D/io_plain"
	RP=$D/proxy_r$REP
	mkdir -p "$RP/root_prof"
	$PREFIX/bin/proxy_v2 -t "$RP/root_prof" -p 1337 -S "$P" -m 4096 --no-ftio > "$RP/root.log" 2>&1 &
	ROOT=$!
	for i in $(seq 1 120); do [ -s "$RP/root_prof/root.url" ] && break; sleep 0.5; done
	SOCK=/dev/shm/f_${TAG}_r$REP.sock
	GT=/dev/shm/f_${TAG}_r${REP}_gt
	srun --overlap -N$NN --ntasks-per-node=1 bash -c \
		"mkdir -p $RP/node_\$(hostname); exec $PREFIX/bin/proxy_v2 -u $SOCK -t $RP/node_\$(hostname) -S $P -p 1338 \
		--auto-root --root-url-dir $RP/root_prof --no-ftio > $RP/node_\$(hostname).log 2>&1" &
	NODEP=$!
	srun --overlap -N$NN --ntasks-per-node=1 bash -c \
		"while sleep 2; do for p in \$(pgrep -u \$USER -x proxy_v2); do echo \"\$(date +%s.%N) \$(hostname) \$p \$(awk '{print \$14+\$15}' /proc/\$p/stat) \$(awk '/VmRSS/{print \$2}' /proc/\$p/status)\"; done; done" \
		> "$RP/proxy_usage.log" 2>/dev/null &
	MON=$!
	sleep 8
	J=f_${TAG}_r$REP
	PROXY_JOB_ID=$J PROXY_PATH=$SOCK PROXY_PERIOD=$P STRACE_BIN=$PREFIX/bin/proxy_exporter_strace \
		lmp_run proxy "$D/io_proxy" $F/gt_strace.sh "$GT" "$TRACE" --
	sleep 3 # last samples up the tree
	curl -s -G localhost:1337/trace/read --data-urlencode "job=$J" --data-urlencode "filter=strace___" > "$RP/trace_strace.json"
	curl -s localhost:1337/trace/list > "$RP/trace_list.json"
	kill $MON $NODEP; sleep 3; kill $ROOT; wait 2> /dev/null
	srun --overlap -N$NN --ntasks-per-node=1 bash -c "mkdir -p $RP/gt && cp $GT/*.st $RP/gt/ ; rm -rf $GT $SOCK"
	du -sb "$RP/root_prof/traces" >> "$RP/trace_size.txt"
done
echo F_DONE
