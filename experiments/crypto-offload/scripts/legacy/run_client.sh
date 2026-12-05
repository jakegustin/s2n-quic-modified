#!/bin/bash

# how to use: run_client.sh <label> [extra qns client args...]     (on node 1; output in $OUTROOT/<label>/)
# env:   BIN (default: frame-pointer build), OUTROOT (default $DATA/qns-prof), SIZE (10 GB),
#        WARMUP (3 s), WINDOW (8 s); S2N_QUIC_* go to the client
source "$(dirname "$0")/../lib.sh"

label=$1
if [ -z "$label" ]; then
  die "usage: run_client.sh <label> [qns client args...]"
fi
shift
bin=${BIN:-$(server_bin fp)}
out=${OUTROOT:-$DATA/qns-prof}/$label
warmup=${WARMUP:-3}
mkdir -p "$out"

# check the binary and perf permissions
if [ ! -x "$bin" ]; then
  die "missing binary $bin (build it or set BIN=)"
fi
if [ "$(cat /proc/sys/kernel/perf_event_paranoid)" -gt 1 ]; then
  echo "note: run  sudo sysctl -w kernel.perf_event_paranoid=-1 kernel.kptr_restrict=0  for perf"
fi

# start the client and let it warm up
"$bin" perf client --port $QNS_PORT --send "${SIZE:-10000000000}" --stats --cc cubic --ip "$SIP" "$@" \
  > "$out/client.log" 2>&1 &
client=$!
echo "client pid=$client; warming up ${warmup}s"
sleep "$warmup"
if ! kill -0 $client 2>/dev/null; then
  tail "$out/client.log"
  die "client exited early"
fi

# capture the steady-state window, then wait for the transfer to end
capture_window $client "$out" "${WINDOW:-8}"
echo "capture done; waiting for the client to finish"
wait $client

# summarize
echo "---- client stats (tail) ----"
tail -5 "$out/client.log"
"$SCRIPTS_DIR/legacy/analyze.sh" "$out" | tee "$out/summary.txt"
echo "done -> $out"
