#!/bin/bash

# how to use: run_server.sh <label> [extra qns server args...]     (on node 0; output in $OUTROOT/<label>/)
# env:   BIN (default: frame-pointer build), OUTROOT (default $DATA/qns-prof), PINCPU,
#        WARMUP (3 s), WINDOW (8 s), IDLE_LIMIT (300 s); S2N_QUIC_* go to the server
source "$(dirname "$0")/lib.sh"

label=$1
if [ -z "$label" ]; then
  die "usage: run_server.sh <label> [qns server args...]"
fi
shift
bin=${BIN:-$(server_bin fp)}
out=${OUTROOT:-$DATA/qns-prof}/$label
warmup=${WARMUP:-3}
window=${WINDOW:-8}
mkdir -p "$out"

# snapshot the network counters before the run
nstat -n
cp /proc/net/snmp "$out/snmp.before"
cp /proc/net/softnet_stat "$out/softnet.before"

# start the server, pinned if PINCPU is set
pin=""
if [ -n "$PINCPU" ]; then
  pin="taskset -c $PINCPU"
fi
$pin "$bin" perf server --port $QNS_PORT --cc cubic --ip "$SIP" --stats "$@" > "$out/server.log" 2>&1 &
server=$!
if [ -n "$PINCPU" ]; then
  taskset -p $server > "$out/affinity.txt"
fi
echo "server pid=$server, waiting for traffic on $IF (client may start now)"

# wait for the client's traffic, then let it warm up
if ! wait_for_traffic rx $server "${IDLE_LIMIT:-300}"; then
  cat "$out/server.log"
  kill $server 2>/dev/null
  exit 1
fi
echo "traffic detected; warming up ${warmup}s"
sleep "$warmup"

# capture the steady-state window and the rx rate during it
start_bytes=$(nic_bytes rx)
start_time=$(date +%s.%N)
capture_window $server "$out" "$window"
end_bytes=$(nic_bytes rx)
end_time=$(date +%s.%N)
rate=$(gbps $((end_bytes - start_bytes)) "$start_time" "$end_time")
echo "window rx rate: $rate Gbps" | tee "$out/rate.txt"

# wait for the transfer to end, stop the server, snapshot the counters again
echo "capture done; waiting for the transfer to finish"
wait_for_idle rx
kill $server 2>/dev/null
sleep 1
cp /proc/net/snmp "$out/snmp.after"
cp /proc/net/softnet_stat "$out/softnet.after"
nstat -az 2>/dev/null | grep -iE 'udp|ip(in|out)' > "$out/nstat.txt"
echo "done -> $out"
