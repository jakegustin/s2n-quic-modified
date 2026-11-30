#!/bin/bash

# how to use: client_prof.sh [label]          output in $NODE1_DIR/<label>.*
# env:   BIN (default $NODE1_DIR/qns-default), WORKERS=1 for single crypto worker
source "$(dirname "$0")/../lib.sh"

label=${1:-B3}
dir=$NODE1_DIR
bin=${BIN:-$dir/qns-default}
cfg=D
if [ "$WORKERS" = 1 ]; then
  cfg=W
fi

# run the offload client and record 8 s of it mid-transfer
env $(config $cfg) taskset -c $EP_CPU "$bin" perf client --port $QNS_PORT --send 25000000000 --stats \
  --cc cubic --ip $SIP > "$dir/$label.log" 2>&1 &
client=$!
sleep 5
echo "recording 8s of pid $client ..."
if ! perf record -F 999 -g -p $client -o "$dir/$label-client.data" -- sleep 8 > "$dir/$label-perfrecord.log" 2>&1; then
  echo "perf record failed:"
  cat "$dir/$label-perfrecord.log"
fi
wait $client

# print a few throughput rows, the offload counters, and the top symbols of each thread
echo "== throughput (middle rows)"
grep -v -e crypto-offload -e "io thread" "$dir/$label.log" | awk -F'\t' 'NR > 1 { print $1 }' | sed -n '5,14p' | tr '\n' ' '
echo
grep -h -e "failed=" -e "worker started" "$dir/$label.log" | tail -3

for thread in s2n-quic-qns s2n-quic-rx s2n-quic-tx s2n-quic-txw s2n-quic-rxw; do
  echo "== $thread"
  perf report -i "$dir/$label-client.data" --no-children --comm $thread --sort sym --stdio -g none 2>/dev/null \
    | grep -v -e '^#' -e '^$' | head -15 | cut -c1-120
done
