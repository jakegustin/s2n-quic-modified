#!/bin/bash
# SERVER side. Usage: multi_server.sh <N> [label]   (starts N qns servers on ports 44343..44343+N-1)
# Env: BIN, IF (default ens1f1), PIN=1 pins process i to CPU i (distinct physical cores 0-9), WINDOW (s), IP
set -u
N=${1:?N}; LABEL=${2:-multi-n$N}
BIN=${BIN:-/users/jgustin/s2n-quic-modified/target-prof/release/s2n-quic-qns}
IF=${IF:-ens1f1}; IP=${IP:-10.10.1.1}; WINDOW=${WINDOW:-8}; PIN=${PIN:-0}; BASE=${BASE:-44343}
OUT=${OUTROOT:-/mydata/qns-prof}/$LABEL; mkdir -p "$OUT"
pids=()
for i in $(seq 0 $((N-1))); do
  pre=""; [ "$PIN" = 1 ] && pre="taskset -c $i"
  $pre "$BIN" perf server --port $((BASE+i)) --cc cubic --ip $IP --stats >"$OUT/server$i.log" 2>&1 &
  pids+=($!)
done
sleep 1
for p in "${pids[@]}"; do kill -0 $p 2>/dev/null || { echo "a server died:"; tail -3 "$OUT"/server*.log; kill "${pids[@]}" 2>/dev/null; exit 1; }; done
echo "$N servers up on ports $BASE..$((BASE+N-1)) (pids ${pids[*]}). Start the clients now."
rx() { cat /sys/class/net/$IF/statistics/rx_bytes; }
b=$(rx)
while :; do sleep 0.5; n=$(rx); [ $(( (n-b)*2 )) -gt 100000000 ] && break; b=$n; done
echo "traffic detected; warming up 3s"; sleep 3
mpstat -P ALL 1 "$WINDOW" >"$OUT/mpstat.txt" & M=$!
R0=$(rx); T0=$(date +%s.%N)
sleep "$WINDOW"; R1=$(rx); T1=$(date +%s.%N)
wait $M 2>/dev/null
G=$(echo "($R1-$R0)*8/($T1-$T0)/1000000000" | bc -l | awk '{printf "%.2f",$1}')
echo "N=$N aggregate rx over ${WINDOW}s window: $G Gbps" | tee "$OUT/result.txt"
echo "busy CPUs (avg, >20% busy):"; grep Average "$OUT/mpstat.txt" | awk 'NR>1 && $2!="all" && $2!="CPU"{b=100-$NF; if(b>20) printf "  CPU%s %.0f%%\n",$2,b}' | tee -a "$OUT/result.txt"
# wait until traffic stops, then stop servers
b=$(rx); idle=0
while [ $idle -lt 6 ]; do sleep 0.5; n=$(rx); if [ $(( (n-b)*2 )) -lt 10000000 ]; then idle=$((idle+1)); else idle=0; fi; b=$n; done
kill "${pids[@]}" 2>/dev/null; sleep 1
echo "done -> $OUT"
