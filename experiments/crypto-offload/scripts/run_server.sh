#!/bin/bash
# Usage: run_server.sh <label> [extra qns server args...]
# Starts the profiled qns server, waits for traffic on ens1f1, then captures
# mpstat, per-thread pidstat, perf stat, and perf record for a steady-state window.
set -u
LABEL=${1:?label}; shift
OUT=${OUTROOT:-/mydata/qns-prof}/$LABEL; mkdir -p "$OUT"
BIN=${BIN:-/users/jgustin/s2n-quic-modified/target-prof/release/s2n-quic-qns}
IF=${IF:-ens1f1}
WARMUP=${WARMUP:-3}     # seconds of traffic before capture starts
WINDOW=${WINDOW:-8}     # capture window seconds
IDLE_LIMIT=${IDLE_LIMIT:-300}

nstat -n   # reset nstat deltas
cp /proc/net/snmp "$OUT/snmp.before"; cp /proc/net/softnet_stat "$OUT/softnet.before"

PINCPU=${PINCPU:-}     # if set, pin only the qns server to this CPU (not perf/mpstat)
${PINCPU:+taskset -c "$PINCPU"} "$BIN" perf server --port 44343 --cc cubic --ip 10.10.1.1 --stats "$@" >"$OUT/server.log" 2>&1 &
PID=$!
echo "server pid=$PID${PINCPU:+ pinned to CPU $PINCPU}, waiting for traffic on $IF (client may start now)"
[ -n "$PINCPU" ] && taskset -p $PID >"$OUT/affinity.txt"

rx() { cat /sys/class/net/$IF/statistics/rx_bytes; }
b=$(rx); waited=0
while :; do
  sleep 0.5; waited=$((waited+1))
  n=$(rx); rate=$(( (n-b)*2 )); b=$n          # bytes/s
  [ "$rate" -gt 100000000 ] && break           # >0.8 Gbps
  kill -0 $PID 2>/dev/null || { echo "server died"; cat "$OUT/server.log"; exit 1; }
  [ $waited -gt $((IDLE_LIMIT*2)) ] && { echo "no traffic"; kill $PID; exit 1; }
done
echo "traffic detected; warming up ${WARMUP}s"; sleep "$WARMUP"

mpstat -P ALL 1 "$WINDOW" >"$OUT/mpstat.txt" &
M=$!
pidstat -t -p $PID 1 "$WINDOW" >"$OUT/pidstat.txt" &
P=$!
R0=$(rx); T0=$(date +%s.%N)
perf stat -e cycles,instructions,cache-misses,context-switches,cpu-migrations -p $PID -o "$OUT/perfstat.txt" -- sleep "$WINDOW" &
S=$!
perf record -F 999 -g --call-graph fp -p $PID -o "$OUT/perf.data" -- sleep "$WINDOW" >"$OUT/perfrecord.log" 2>&1
wait $M $P $S 2>/dev/null
R1=$(rx); T1=$(date +%s.%N)
echo "window rx rate: $(echo "($R1-$R0)*8/($T1-$T0)/1000000000" | bc -l | cut -c1-6) Gbps" | tee "$OUT/rate.txt"

echo "capture done; waiting for transfer to finish (rx idle)..."
b=$(rx)
while :; do
  sleep 1; n=$(rx)
  [ $(( (n-b)*8 )) -lt 100000000 ] && break    # < 0.1 Gbps for 1 s => done
  b=$n
done
kill $PID 2>/dev/null; sleep 1
cp /proc/net/snmp "$OUT/snmp.after"; cp /proc/net/softnet_stat "$OUT/softnet.after"
nstat -az 2>/dev/null | grep -iE 'udp|ip(in|out)' >"$OUT/nstat.txt"
echo "done -> $OUT"
