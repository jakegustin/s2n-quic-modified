#!/bin/bash

# how to use: loopback.sh <label> <io threads 0|1> <crypto offload 0|1> <port> [bytes]

# env:   BIN           qns binary (default: the default build)
#        LOOPBACK_DIR  output directory (default $DATA/qns-prof/offload-loopback)
#        EXTRA_ENV     VAR=value words for both sides; SRV_ENV / CLI_ENV for one side only
source "$(dirname "$0")/../lib.sh"

if [ $# -lt 4 ]; then
  die "usage: loopback.sh <label> <io threads 0|1> <crypto 0|1> <port> [bytes]"
fi
label=$1
threads=$2
crypto=$3
port=$4
size=${5:-5000000000}
bin=${BIN:-$(server_bin default)}
dir=${LOOPBACK_DIR:-$DATA/qns-prof/offload-loopback}
mkdir -p "$dir"

# run a server and a client over loopback
common="S2N_QUIC_IO_THREADS=$threads S2N_QUIC_CRYPTO_OFFLOAD=$crypto $EXTRA_ENV"

# (server on CPU 4 with IO threads on 6 and 8, client on CPU 1 with IO threads on 3 and 5)
env $common $SRV_ENV S2N_QUIC_IO_RX_CPU=6 S2N_QUIC_IO_TX_CPU=8 \
  taskset -c 4 "$bin" perf server --port $port --stats --cc cubic > "$dir/$label-server.log" 2>&1 &
server=$!
sleep 1
env $common $CLI_ENV S2N_QUIC_IO_RX_CPU=3 S2N_QUIC_IO_TX_CPU=5 \
  timeout 120 taskset -c 1 "$bin" perf client --port $port --send $size --stats --cc cubic --ip 127.0.0.1 \
  > "$dir/$label-client.log" 2>&1
rc=$?
sleep 0.5
kill $server
wait $server 2>/dev/null

# summarize the client's --stats table (column 1 is the TX rate, column 5 the lost packets)
table=$(grep -v -e crypto-offload -e "io thread" "$dir/$label-client.log")
median=$(echo "$table" | awk -F'\t' 'NR > 1 && $1 != "0bps" { print $1 }' | sort -n | awk '{ a[NR] = $1 } END { print a[int((NR + 1) / 2)] }')
lost=$(echo "$table" | awk -F'\t' 'NR > 1 { lost += $5 } END { print lost }')
counters=$(grep -h 'failed=' "$dir/$label-client.log" | tail -2 | tr '\n' ' ')
echo "$label threads=$threads crypto=$crypto exit=$rc median_tx=$median lost=$lost  $counters"
