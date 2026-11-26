#!/bin/bash -l
#SBATCH -N 2
#SBATCH --exclusive
#SBATCH -t 00:50:00
#SBATCH -p deflt
#SBATCH -A l0003258
#SBATCH -C i01
#SBATCH --mem-per-cpu=3800
#SBATCH -n 192
# site filter needs -n: submit with -N N -n $((96*N))
#SBATCH -J e1lc
#SBATCH -o /work/projects/project02528/proxy_paper/e1/slurm_%j.out
# E1 on Lichtenberg (port of e1_mn5.sbatch): e1_burst (1 MPI_File_write_at per rank per burst, per-call GT) on GPFS under
# the proxy tree (root proxy + one proxy per node). Proxies restart per sampling period P.
# Env: PLIST (ms), SLIST (bytes per call), PPN, BURSTS, COMPUTE_S
ulimit -c 0
set -u
E1=/work/projects/project02528/proxy_paper/e1
PREFIX=/work/projects/project02528/proxy_paper/install
PROXY_BIN=${PROXY_BIN:-$PREFIX/bin/proxy_v2}
PLIST=${PLIST:-"20 100 500"}
SLIST=${SLIST:-"16777216 67108864 268435456"}
PPN=${PPN:-48} # half of the 96 cores, as 56 of 112 on MN5
BURSTS=${BURSTS:-10}
COMPUTE_S=${COMPUTE_S:-4}
REPS=${REPS:-1}
IOFILE=${IOFILE:-/work/scratch/$USER/proxy_paper/io/f.dat}
# NODE_TRACE=shm: node proxies keep traces in node-local /dev/shm, copied to GPFS at the end
NODE_TRACE=${NODE_TRACE:-gpfs}
TAG=${TAG:-$SLURM_JOB_ID}
D=$E1/run_$TAG
mkdir -p "$D" "$(dirname "$IOFILE")"

module purge
module load openmpi/5.0.10-cg6r # the OpenMPI the exporter was built against (system gcc 11.5)
mpicc -O2 -o "$D/e1_burst" "$E1/e1_burst.c" || { echo FATAL build; exit 1; }

NODES=($(scontrol show hostnames "$SLURM_JOB_NODELIST"))
HOSTS=$(printf "%s:$PPN," "${NODES[@]}"); HOSTS=${HOSTS%,}
echo "TAG=$TAG nodes=${NODES[*]} PPN=$PPN PLIST=$PLIST SLIST=$SLIST REPS=$REPS BURSTS=$BURSTS COMPUTE_S=$COMPUTE_S" | tee "$D/params"
srun --overlap -N${#NODES[@]} --ntasks-per-node=1 bash -c 'echo "$(hostname) $(date +%s.%N)"' > "$D/clocks.txt"

for P in $PLIST; do
	RP=$D/p$P
	mkdir -p "$RP/root_prof" "$RP/logs"
	srun --overlap -w "${NODES[0]}" -N1 -n1 \
		$PROXY_BIN -t "$RP/root_prof" -p 1337 -S "$P" -m 4096 --no-ftio > "$RP/logs/root.log" 2>&1 &
	ROOT=$!
	for i in $(seq 1 120); do [ -s "$RP/root_prof/root.url" ] && break; sleep 0.5; done
	SOCK=/dev/shm/e1n_${TAG}_p$P.sock
	NT="$RP/node_\$(hostname)"; [ "$NODE_TRACE" = shm ] && NT=/dev/shm/e1t_${TAG}_p$P
	srun --overlap -N${#NODES[@]} --ntasks-per-node=1 bash -c \
		"mkdir -p $NT; exec $PROXY_BIN -u $SOCK -t $NT -S $P -p 1338 \
		--auto-root --root-url-dir $RP/root_prof --no-ftio > $RP/logs/node_\$(hostname).log 2>&1" &
	NODEP=$!
	sleep 8 # node proxies up and joined
	curl -s --max-time 2 "http://${NODES[0]}:1337/topo" > "$RP/topo_start.json"
	for REP in $(seq 1 $REPS); do for S in $SLIST; do
		J=e1lc_${TAG}_p${P}_b$((S >> 20))$([ $REPS -gt 1 ] && echo _r$REP)
		echo "=== $J $(date +%T)"
		# SLURM_STEP_ID would suffix the job id per node (E2 t2)
		mpirun --host "$HOSTS" env -u SLURM_STEP_ID LD_PRELOAD=$PREFIX/lib/libmetricproxy-exporter-mpi.so \
			PROXY_PATH=$SOCK PROXY_JOB_ID=$J PROXY_PERIOD=$P \
			"$D/e1_burst" "$IOFILE" "$BURSTS" "$COMPUTE_S" 1 "$S" > "$RP/$J.out" 2> "$RP/$J.err"
		echo "mpirun exit $? calls $(grep -c GT_CALL "$RP/$J.out")"
		sleep 3
	done; done
	kill $NODEP; sleep 3; kill $ROOT; wait 2> /dev/null
	[ "$NODE_TRACE" = shm ] && srun --overlap -N${#NODES[@]} --ntasks-per-node=1 bash -c \
		"mkdir -p $RP/node_\$(hostname) && cp -r /dev/shm/e1t_${TAG}_p$P/. $RP/node_\$(hostname)/ && rm -rf /dev/shm/e1t_${TAG}_p$P"
	ls -la "$RP/root_prof/traces"
done
echo E1_DONE
