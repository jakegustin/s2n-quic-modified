#!/bin/bash

# how to use: latency_client.sh <config> <payload bytes>     (on node 1, called by experiment.sh)
source "$(dirname "$0")/lib.sh"

cfg=$1
size=$2
if [ -z "$size" ]; then
  die "usage: latency_client.sh <config> <payload bytes>"
fi

# 50000 sequential request/response pairs over one connection;
# the client prints "LATENCY_US n=... p50=... p99=..." (the first 1000 are dropped)
cd "$NODE1_DIR" || exit 1
env $(config $cfg) taskset -c $EP_CPU ./qns-default perf client --port $QNS_PORT --ip $SIP \
  --send $size --receive $size --streams 50000 --latency --cc cubic 2>&1
