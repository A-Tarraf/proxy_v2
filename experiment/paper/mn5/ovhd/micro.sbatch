#!/bin/bash -l
#SBATCH --exclusive
#SBATCH -t 00:30:00
#SBATCH -q gp_debug
#SBATCH -A bsc98
#SBATCH -J micro
#SBATCH -o /gpfs/scratch/bsc98/bsc551265/proxy_paper/ovhd/micro_%j.out
# Per-call exporter cost: mpi_ovhd under plain / exporter + proxy tree at each P, REPS times,
# interleaved, at PPN ranks per node.
ulimit -c 0
set -u
W=/gpfs/scratch/bsc98/bsc551265/proxy_paper
PREFIX=$W/install
PLIST=${PLIST:-"1000 20"}
REPS=${REPS:-5}
PPN=${PPN:-56}
ITERS=${ITERS:-200000}
TAG=${TAG:-$SLURM_JOB_ID}
D=$W/ovhd/micro_$TAG
mkdir -p "$D"
module purge
module use /apps/GPP/DMR/dmr-modules
module load dmrv3-dlb-gpp
export DMR_PATH=$HOME/.local/dmrv3-fixed
export PATH=$DMR_PATH/bin:$PATH LD_LIBRARY_PATH=$DMR_PATH/lib:$LD_LIBRARY_PATH
mpicc -O2 -o "$D/mpi_ovhd" "$W/ovhd/mpi_ovhd.c" || { echo FATAL build; exit 1; }
NODES=($(scontrol show hostnames "$SLURM_JOB_NODELIST"))
HOSTS=$(printf "%s:$PPN," "${NODES[@]}"); HOSTS=${HOSTS%,}
echo "TAG=$TAG nodes=${#NODES[@]} PPN=$PPN ITERS=$ITERS PLIST=$PLIST REPS=$REPS" | tee "$D/params"
for REP in $(seq 1 $REPS); do
	echo "rep $REP plain $(mpirun --host "$HOSTS" env -u SLURM_STEP_ID "$D/mpi_ovhd" "$ITERS" "$D/f.dat" 2>&1 | grep MICRO)" | tee -a "$D/results.txt"
	for P in $PLIST; do
		RP=$D/p${P}_r$REP
		mkdir -p "$RP/root_prof"
		srun --overlap -w "${NODES[0]}" -N1 -n1 \
			$PREFIX/bin/proxy_v2 -t "$RP/root_prof" -p 1337 -S "$P" -m 4096 --no-ftio > "$RP/root.log" 2>&1 &
		ROOT=$!
		for i in $(seq 1 120); do [ -s "$RP/root_prof/root.url" ] && break; sleep 0.5; done
		SOCK=/dev/shm/micro_${TAG}_p${P}_r$REP.sock
		srun --overlap -N${#NODES[@]} --ntasks-per-node=1 bash -c \
			"mkdir -p $RP/node_\$(hostname); exec $PREFIX/bin/proxy_v2 -u $SOCK -t $RP/node_\$(hostname) -S $P -p 1338 \
			--auto-root --root-url-dir $RP/root_prof --no-ftio > $RP/node_\$(hostname).log 2>&1" &
		NODEP=$!
		sleep 8
		echo "rep $REP p$P $(mpirun --host "$HOSTS" env -u SLURM_STEP_ID LD_PRELOAD=$PREFIX/lib/libmetricproxy-exporter-mpi.so \
			PROXY_PATH=$SOCK PROXY_JOB_ID=micro_${TAG}_p${P}_r$REP PROXY_PERIOD=$P "$D/mpi_ovhd" "$ITERS" "$D/f.dat" 2>&1 | grep MICRO)" | tee -a "$D/results.txt"
		kill $NODEP; sleep 3; kill $ROOT; wait 2> /dev/null
	done
done
echo MICRO_DONE
