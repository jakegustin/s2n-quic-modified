#!/bin/bash

# how to use: matrix_sweep.sh     (on node 0; changes MTU and socket-buffer sysctls on BOTH nodes)
# env:   ROOT (default $DATA/results/rerun_matrix), REPS (3), MTUS ("1500 9000"),
#        DEFBUF (212992, the original sysctl value), BIGBUF (64 MB), FINAL_BUF (left behind, default BIGBUF)
source "$(dirname "$0")/lib.sh"

export ROOT=${ROOT:-$DATA/results/rerun_matrix}
export REPS=${REPS:-3}
defbuf=${DEFBUF:-212992}
bigbuf=${BIGBUF:-67108864}

# helpers that change a setting here and on node 1
set_buffers() {
  on_both sudo sysctl -qw net.core.rmem_max=$1 net.core.rmem_default=$1 net.core.wmem_max=$1 net.core.wmem_default=$1
}

set_mtu() {
  on_both sudo ip link set $IF mtu $1
}

# run `experiment.sh matrix` for every MTU and buffer size
for mtu in ${MTUS:-1500 9000}; do
  set_mtu $mtu
  for buf in def 64m; do
    if [ $buf = def ]; then
      set_buffers $defbuf
    else
      set_buffers $bigbuf
    fi
    sleep 2
    echo "### mtu=$mtu buf=$buf"
    MTU_LABEL=$mtu BUF_LABEL=$buf "$SCRIPTS_DIR/experiment.sh" matrix | awk '{ print $1, $3 }'
  done
done

# leave MTU 1500 and the final buffer size behind
set_mtu 1500
set_buffers ${FINAL_BUF:-$bigbuf}
echo ALLDONE
