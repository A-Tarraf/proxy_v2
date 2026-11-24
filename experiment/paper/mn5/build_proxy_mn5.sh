#!/bin/bash
# Offline build of proxy_v2 (f995cdb) + cbindgen on MN5 login node.
set -x
ulimit -c 0
W=/gpfs/scratch/bsc98/bsc551265/proxy_paper
cd $W || exit 1
test -d proxy_mn5 || tar -xzf proxy_mn5_bundle.tgz
module purge
module use /apps/GPP/DMR/dmr-modules
module load dmrv3-dlb-gpp
module load cmake 2>/dev/null
export PATH=$HOME/.cargo/bin:$W/tools/bin:$PATH
export CARGO_HOME=$W/cargo_home   # keep registry/target caches off $HOME
export RUSTUP_TOOLCHAIN=stable   # cbindgen pins nightly; MN5 is offline
export DMR_PATH=$HOME/.local/dmrv3-fixed
which mpicc gcc cmake cargo; mpicc --version | head -1
cd $W/cbindgen_src/cbindgen-* && cargo install --offline --path . --root $W/tools -j 8 || { echo BUILD_FAILED_CBINDGEN; exit 1; }
cd $W/proxy_mn5 && CARGO_BUILD_JOBS=8 ./install.sh $W/install || { echo BUILD_FAILED_PROXY; exit 1; }
ls -la $W/install/bin $W/install/lib
echo BUILD_DONE
