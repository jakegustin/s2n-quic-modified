#!/bin/bash

# how to use: multi_server.sh <N> [label]
#
# env:   BIN      qns binary (default: the frame-pointer build)
#        PIN=1    pin server i to CPU i
#        WINDOW   measurement window in seconds (default 8)
#        OUTROOT  results root (default $DATA/qns-prof)
source "$(dirname "$0")/../lib.sh"

n=$1
if [ -z "$n" ]; then
  die "usage: multi_server.sh <N> [label]"
fi
label=${2:-multi-n$n}
bin=${BIN:-$(server_bin fp)}
window=${WINDOW:-8}
out=${OUTROOT:-$DATA/qns-prof}/$label
mkdir -p "$out"

# start N servers on consecutive ports and check that they all came up
pids=()
for i in $(seq 0 $((n - 1))); do
  pin=""
  if [ "$PIN" = 1 ]; then
    pin="taskset -c $i"
  fi
  $pin "$bin" perf server --port $((QNS_PORT + i)) --cc cubic --ip $SIP --stats > "$out/server$i.log" 2>&1 &
  pids+=($!)
done

sleep 1
for pid in ${pids[@]}; do
  if ! kill -0 $pid 2>/dev/null; then
    tail -3 "$out"/server*.log
    kill ${pids[@]} 2>/dev/null
    die "a server died"
  fi
done
echo "$n servers up on ports $QNS_PORT..$((QNS_PORT + n - 1)). Start the clients now."

# wait for the clients, then measure the aggregate rx rate over the window
wait_for_traffic rx ${pids[0]} 3600 || exit 1
echo "traffic detected; warming up 3s"
sleep 3

mpstat -P ALL 1 $window > "$out/mpstat.txt" &
mpstat_pid=$!
start_bytes=$(nic_bytes rx)
start_time=$(date +%s.%N)
sleep $window
end_bytes=$(nic_bytes rx)
end_time=$(date +%s.%N)
wait $mpstat_pid

rate=$(gbps $((end_bytes - start_bytes)) $start_time $end_time)
echo "N=$n aggregate rx over ${window}s window: $rate Gbps" | tee "$out/result.txt"
echo "busy CPUs (avg, >20% busy):" | tee -a "$out/result.txt"
busy_cpus "$out/mpstat.txt" 20 | tee -a "$out/result.txt"

# stop the servers once the transfers are over
wait_for_idle rx
kill ${pids[@]} 2>/dev/null
echo "done -> $out"
