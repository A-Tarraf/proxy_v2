#!/bin/bash
# proxy_v2 + MPI exporter against the DMR stack Open MPI (5.0.9rc1) -> install_dmr (for E2/C)
ulimit -c 0
P=/work/projects/project02528/proxy_paper; B=$P/dmr_stack
module purge
module load rust/1.92.0-h4sy cmake/3.31.9-btkq
export CARGO_HOME=$P/cargo_home PATH=$B/install/bin:$P/cargo_home/bin:$PATH
export LD_LIBRARY_PATH=$B/install/lib:$B/install/lib64
which mpicc; mpicc --version | head -1; ompi_info | grep "Open MPI:"
cd $P/proxy_v2 && CARGO_BUILD_JOBS=8 ./install.sh $P/install_dmr || { echo BUILD_FAILED_PROXY; exit 1; }
ldd $P/install_dmr/lib/libmetricproxy-exporter-mpi.so | grep libmpi
echo BUILD_DONE
