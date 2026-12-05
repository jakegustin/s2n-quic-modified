#!/bin/bash

# how to use: loopback_pidstat.sh <label> <io threads 0|1> <crypto offload 0|1> <port>
#        (see loopback.sh for related env items)
source "$(dirname "$0")/../lib.sh"

if [ $# -lt 4 ]; then
  die "usage: loopback_pidstat.sh <label> <io threads 0|1> <crypto 0|1> <port>"
fi
label=$1
dir=${LOOPBACK_DIR:-$DATA/qns-prof/offload-loopback}
mkdir -p "$dir"

# pidstat both qns processes for 3 s, starting 5 s in
(sleep 5; pidstat -t -p $(pgrep -d, s2n-quic-qns) 3 1 > "$dir/$label-pidstat.txt") &
"$SCRIPTS_DIR/legacy/loopback.sh" $1 $2 $3 $4 10000000000
wait

# the header row, then the threads above 5% CPU (columns as in the first study)
grep "^Average" "$dir/$label-pidstat.txt" | awk 'NR == 1 || $8 + 0 > 5 { print $4, $5, $6, $7, $8, $10, $11 }' | column -t
