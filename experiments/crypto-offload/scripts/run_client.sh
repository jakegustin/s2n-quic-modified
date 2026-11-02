#!/bin/bash
# Run ON THE CLIENT. Usage: run_client.sh <label> [extra qns client args...]
# Env: BIN=path to profiling s2n-quic-qns (default below), SERVER_IP, SIZE, WARMUP, WINDOW
set -u
LABEL=${1:?label}; shift
BIN=${BIN:-/users/jgustin/s2n-quic-modified/target-prof/release/s2n-quic-qns}
SERVER_IP=${SERVER_IP:-10.10.1.1}; SIZE=${SIZE:-10000000000}
WARMUP=${WARMUP:-3}; WINDOW=${WINDOW:-8}
OUTROOT=${OUTROOT:-/mydata/qns-prof}
OUT=$OUTROOT/$LABEL; mkdir -p "$OUT" || { echo "cannot create $OUT (set OUTROOT)"; exit 1; }
[ -x "$BIN" ] || { echo "missing binary $BIN (build it or set BIN=)"; exit 1; }
[ "$(cat /proc/sys/kernel/perf_event_paranoid)" -gt 1 ] && echo "NOTE: perf_event_paranoid>1; run: sudo sysctl -w kernel.perf_event_paranoid=-1 kernel.kptr_restrict=0"

"$BIN" perf client --port 44343 --send "$SIZE" --stats --cc cubic --ip "$SERVER_IP" "$@" >"$OUT/client.log" 2>&1 &
PID=$!
echo "client pid=$PID; warming up ${WARMUP}s"; sleep "$WARMUP"
kill -0 $PID 2>/dev/null || { echo "client exited early:"; tail "$OUT/client.log"; exit 1; }

mpstat -P ALL 1 "$WINDOW" >"$OUT/mpstat.txt" & M=$!
pidstat -t -p $PID 1 "$WINDOW" >"$OUT/pidstat.txt" & P=$!
perf stat -e cycles,instructions,cache-misses,context-switches,cpu-migrations -p $PID -o "$OUT/perfstat.txt" -- sleep "$WINDOW" & S=$!
perf record -F 999 -g --call-graph fp -p $PID -o "$OUT/perf.data" -- sleep "$WINDOW" >"$OUT/perfrecord.log" 2>&1
wait $M $P $S 2>/dev/null
echo "capture done; waiting for client to finish transfer..."
wait $PID
echo "---- client stats (tail) ----"; tail -5 "$OUT/client.log"
"$(dirname "$0")/analyze.sh" "$OUT" | tee "$OUT/summary.txt"
echo "done -> $OUT   (send me $OUT/summary.txt, or the whole dir)"
