#!/bin/bash

# how to use: multi_client.sh <N> [label]
#
# env:   BIN      qns binary (default: the frame-pointer build)
#        PIN=1    pin client i to CPU i
#        PERPROC  bytes each client sends (default 10 GB)
#        WINDOW   mpstat length in seconds (default 8)
#        OUTROOT  results root (default $DATA/qns-prof)
source "$(dirname "$0")/../lib.sh"

n=$1
if [ -z "$n" ]; then
  die "usage: multi_client.sh <N> [label]"
fi
label=${2:-multi-n$n}
bin=${BIN:-$(server_bin fp)}
out=${OUTROOT:-$DATA/qns-prof}/$label
mkdir -p "$out"

# start N clients, one per server port, and wait for all of them
start_bytes=$(nic_bytes tx)
start_time=$(date +%s.%N)
pids=()
for i in $(seq 0 $((n - 1))); do
  pin=""
  if [ "$PIN" = 1 ]; then
    pin="taskset -c $i"
  fi
  $pin "$bin" perf client --port $((QNS_PORT + i)) --send ${PERPROC:-10000000000} --stats --cc cubic --ip $SIP \
    > "$out/client$i.log" 2>&1 &
  pids+=($!)
done
mpstat -P ALL 1 ${WINDOW:-8} > "$out/mpstat.txt" 2>/dev/null &
wait ${pids[@]}
end_bytes=$(nic_bytes tx)
end_time=$(date +%s.%N)

# average NIC rate over the whole run
bytes=$((end_bytes - start_bytes))
echo "N=$n: client NIC tx $((bytes / 1000000)) MB"
echo "average over the whole run (incl. handshake/ramp): $(gbps $bytes $start_time $end_time) Gbps"

# steady rate per client: average of its TX rate column, skipping the ramp-up rows and the last two
total=0
for i in $(seq 0 $((n - 1))); do
  rate=$(tail -n +6 "$out/client$i.log" | head -n -2 | cut -f1 \
    | awk '/Gbps/ { sum += $1; n++ }  /Mbps/ { sum += $1 / 1000; n++ }  END { printf "%.2f", n ? sum / n : 0 }')
  echo "  client$i steady TX: $rate Gbps"
  total=$(echo "$total + $rate" | bc)
done
echo "SUM of per-process steady TX: $total Gbps" | tee "$out/result.txt"
echo "busy CPUs (avg >20%):" | tee -a "$out/result.txt"
busy_cpus "$out/mpstat.txt" 20 | tee -a "$out/result.txt"
echo "done -> $out"
