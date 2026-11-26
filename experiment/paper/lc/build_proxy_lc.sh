#!/bin/bash
# Build proxy_v2 + MPI exporter on Lichtenberg
ulimit -c 0
P=/work/projects/project02528/proxy_paper
module purge
module load openmpi/5.0.10-cg6r rust/1.92.0-h4sy cmake/3.31.9-btkq
export CARGO_HOME=$P/cargo_home
export PATH=$CARGO_HOME/bin:$PATH
which gcc mpicc cargo cmake; mpicc --version | head -1
which cbindgen || cargo install cbindgen --root $CARGO_HOME -j 8 || { echo BUILD_FAILED_CBINDGEN; exit 1; }
cd $P/proxy_v2 && CARGO_BUILD_JOBS=8 ./install.sh $P/install || { echo BUILD_FAILED_PROXY; exit 1; }
ls -la $P/install/bin $P/install/lib
echo BUILD_DONE
