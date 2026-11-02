#!/bin/bash
# Runs the Design B client and profiles it per thread mid-transfer.
# usage: ./client_prof.sh <label>      (output in ~/offload/<label>.*)
L=${1:-B3}; D=~/offload; BIN=$D/s2n-quic-qns
export S2N_QUIC_CRYPTO_OFFLOAD=1 S2N_QUIC_IO_THREADS=1 S2N_QUIC_IO_RX_CPU=6 S2N_QUIC_IO_TX_CPU=8 \
       S2N_QUIC_UNSTABLE_COOLDOWN_RX=1000 S2N_QUIC_UNSTABLE_COOLDOWN_TX=1000 S2N_QUIC_UNSTABLE_COOLDOWN_ENDPOINT=1000 \
       S2N_QUIC_CRYPTO_WORKERS=${WORKERS:-2} S2N_QUIC_CRYPTO_TX_WORKER_CPU=9 S2N_QUIC_CRYPTO_RX_WORKER_CPU=5
taskset -c 4 $BIN perf client --port 44343 --send 25000000000 --stats --cc cubic --ip 10.10.1.1 > $D/$L.log 2>&1 &
PID=$!
sleep 5
echo "recording 8s of pid $PID ..."
perf record -F 999 -g -p $PID -o $D/$L-client.data -- sleep 8 > $D/$L-perfrecord.log 2>&1 || { echo "perf record failed:"; cat $D/$L-perfrecord.log; }
wait $PID
echo "== throughput (middle rows)"; grep -v -e crypto-offload -e "io thread" $D/$L.log | awk -F'\t' 'NR>1{print $1}' | sed -n '5,14p' | tr '\n' ' '; echo
grep -h -e "failed=" -e "worker started" $D/$L.log | tail -3
for t in s2n-quic-qns s2n-quic-rx s2n-quic-tx s2n-quic-txw s2n-quic-rxw; do
  echo "== $t"
  perf report -i $D/$L-client.data --no-children --comm $t --sort sym --stdio -g none 2>/dev/null | grep -v '^#' | grep -v '^$' | head -15 | cut -c1-120
done
