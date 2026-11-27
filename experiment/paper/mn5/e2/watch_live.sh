#!/bin/bash
# Watch the running C experiment live: tunnel localhost:LPORT to the root proxy (port 1337) of the
# newest c1127 run that has started, then open http://localhost:LPORT/ (proxy web UI, /trace/list, ...).
# One SSH call to find the node, one long-lived tunnel. The root node changes with every run:
# rerun this script for the next run, but not in a tight loop (BSC bans IPs that reconnect too often).
# Usage: watch_live.sh [TAG] [LPORT]   (TAG defaults to the newest c1127 run with a root proxy)
set -eu
export SSH_AUTH_SOCK=/run/user/1000/gcr/ssh
E2=/gpfs/scratch/bsc98/bsc551265/proxy_paper/e2
TAG=${1:-}
LPORT=${2:-1337}
SSH=(ssh -o BatchMode=yes -o HostName=glogin1.bsc.es bsc)
read -r TAG NODE < <("${SSH[@]}" "cd $E2; f=\$(ls -t driver_${TAG:-c1127_}*.out 2>/dev/null | head -1); \
	t=\${f#driver_}; echo \"\${t%.out} \$(sed -n 's/^=== root proxy on \(.*\) ===\$/\1/p' \$f)\"" 2> /dev/null)
[ -n "${NODE:-}" ] || { echo "run ${TAG:-?} has no root proxy yet (still queued?)"; exit 1; }
echo "run $TAG: root proxy on $NODE -> http://localhost:$LPORT/   (Ctrl-C to close)"
exec "${SSH[@]}" -N -o ExitOnForwardFailure=yes -o ServerAliveInterval=60 -L "$LPORT:$NODE:1337"
