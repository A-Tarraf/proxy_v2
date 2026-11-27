#!/bin/bash
# DMR v3 stack on Lichtenberg (system gcc 11.5), the versions MN5's runs used
# (dmrv3-dlb-gpp module, read 2026-11-26): OpenPMIx 1a792dae9 (7.0.0a1), PRRTE e4ed74b594
# (5.0.0a1), Open MPI v5.0.9rc1 (external PMIx/PRRTE, UCX), json-c 0.18, Slurm4DMR v3
# (tools/slurm, Slurm 25.05.8), DMR = MN5 ~/dmrv3-src (3.0.0) as built into dmrv3-fixed
# (DMR_CHECKPOINT_RESTART=0: spawn, no TALP). Plus autoconf 2.72 for the Git builds.
# Each stage leaves $ST/<stage>.done and is skipped on a rerun.
ulimit -c 0
set -eo pipefail
B=/work/projects/project02528/proxy_paper/dmr_stack
PFX=$B/install            # autoconf, json-c, pmix, prrte, ompi
SDV3=$B/slurm4dmr         # nested Slurm
DMRI=$B/dmr_install
SRC=$B/src; ST=$B/stages
mkdir -p $PFX $SRC $ST
module purge
module load cmake/3.31.9-btkq # system automake 1.16 + libtool 2.4.6: the automake module's aclocal misses libtool's macros
export ACLOCAL_PATH=/usr/share/aclocal
export PATH=$PFX/bin:$PATH LD_LIBRARY_PATH=$PFX/lib:$PFX/lib64:${LD_LIBRARY_PATH:-}
export PKG_CONFIG_PATH=$PFX/lib/pkgconfig:$PFX/lib64/pkgconfig:${PKG_CONFIG_PATH:-}
J=32
stage() { [ -f $ST/$1.done ] && { echo "== $1 already done"; return 1; }; echo "== $1 $(date +%T)"; }
done_() { touch $ST/$1.done; echo "== $1 done $(date +%T)"; }
gitrev() { # url dir rev
	cd $SRC; [ -d $2 ] || git clone -q $1 $2; cd $2; git fetch -q origin; git checkout -q $3
	git submodule update -q --init --recursive
}

if stage autoconf; then
	cd $SRC; curl -sL https://ftp.gnu.org/gnu/autoconf/autoconf-2.72.tar.gz | tar xz
	cd autoconf-2.72 && ./configure -q --prefix=$PFX && make -s -j$J
	make -s install; done_ autoconf
fi
if stage jsonc; then
	cd $SRC; curl -sL https://s3.amazonaws.com/json-c_releases/releases/json-c-0.18.tar.gz | tar xz
	cmake -S json-c-0.18 -B json-c-build -DCMAKE_INSTALL_PREFIX=$PFX -DCMAKE_INSTALL_LIBDIR=lib64 -DBUILD_TESTING=OFF > /dev/null
	cmake --build json-c-build -j$J > /dev/null
	cmake --install json-c-build > /dev/null; done_ jsonc
fi
autoconf --version | head -1
if stage pmix; then
	gitrev https://github.com/openpmix/openpmix.git openpmix 1a792dae9
	./autogen.pl > ../pmix_autogen.log 2>&1
	./configure --prefix=$PFX --disable-debug --with-libevent=/usr --with-hwloc=/usr --with-munge=/usr --disable-sphinx > ../pmix_conf.log 2>&1
	make -j$J > ../pmix_make.log 2>&1
	make install > /dev/null; done_ pmix
fi
if stage prrte; then
	gitrev https://github.com/openpmix/prrte.git prrte e4ed74b594
	./autogen.pl > ../prrte_autogen.log 2>&1
	# Slurm support stays on (the flake turns it off for its Docker tests): DMR grows a DVM through Slurm.
	# No --with-libevent=/usr / --with-hwloc=/usr: they put -L/usr/lib64 first and prted then links
	# the system libpmix.so.2.2.33 instead of ours.
	# --with-jansson (default off): without it the Slurm elastic extensions build as stubs and every
	# DMR expand is rejected with PMIX_ERR_NOT_AVAILABLE. Bare, so no -L/usr/lib64 is added.
	make distclean > /dev/null 2>&1 || true
	./configure --prefix=$PFX --disable-debug --with-pmix=$PFX --with-jansson --without-pbs --disable-sphinx > ../prrte_conf.log 2>&1
	make -j$J > ../prrte_make.log 2>&1
	make install > /dev/null; done_ prrte
fi
if stage ompi; then
	gitrev https://github.com/open-mpi/ompi.git ompi v5.0.9rc1
	./autogen.pl --no-3rdparty openpmix,prrte > ../ompi_autogen.log 2>&1
	./configure --prefix=$PFX --disable-debug --with-libevent=external --with-hwloc=external --with-pmix=$PFX --with-prrte=$PFX --with-ucx=/usr --disable-sphinx > ../ompi_conf.log 2>&1
	make -j$J > ../ompi_make.log 2>&1
	make install > /dev/null; done_ ompi
fi
mpicc --version | head -1; ompi_info | grep -i -E "prrte|pmix" | head -4
if stage slurm4dmr; then
	cd $B/dmr/tools/slurm; mkdir -p build && cd build
	../slurm-src/configure --prefix=$SDV3 --sysconfdir=$SDV3/etc --with-json=$PFX > $B/sdv3_conf.log 2>&1
	make -j$J > $B/sdv3_make.log 2>&1 && make install > /dev/null
	cd .. && bin/install-nested.sh --prefix $SDV3 --jsonc $PFX > $B/sdv3_install.log 2>&1; done_ slurm4dmr
fi
if stage dmr; then
	cd $B/dmrv3-src
	export SLURM4DMR_ROOT=$SDV3
	cmake -B build -DCMAKE_INSTALL_PREFIX=$DMRI -DCMAKE_C_COMPILER=gcc -DDMR_CHECKPOINT_RESTART=0 > $B/dmr_cmake.log 2>&1
	cmake --build build -j$J > $B/dmr_make.log 2>&1
	cmake --install build > /dev/null; done_ dmr
fi
ls $PFX/bin | grep -E "^(mpicc|prte|prterun|pmix_info)$"; ls $SDV3/bin | head; ls $DMRI/lib* | head
echo STACK_DONE
