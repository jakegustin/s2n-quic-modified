#!/bin/bash
# loopback matrix: label threads(0/1) crypto(0/1) port [size]
BIN=${BIN:-/mydata/qns-prof/target-offload/release/s2n-quic-qns}
D=${LOOPBACK_DIR:-/mydata/qns-prof/offload-loopback}; mkdir -p "$D"; cd "$D"
label=$1; thr=$2; cry=$3; port=$4; size=${5:-5000000000}
common="S2N_QUIC_IO_THREADS=$thr S2N_QUIC_CRYPTO_OFFLOAD=$cry $EXTRA_ENV"
env $common $SRV_ENV S2N_QUIC_IO_RX_CPU=6 S2N_QUIC_IO_TX_CPU=8 taskset -c 4 $BIN perf server --port $port --stats --cc cubic > $label-server.log 2>&1 &
spid=$!; sleep 1
env $common $CLI_ENV S2N_QUIC_IO_RX_CPU=3 S2N_QUIC_IO_TX_CPU=5 timeout 120 taskset -c 1 $BIN perf client --port $port --send $size --stats --cc cubic --ip 127.0.0.1 > $label-client.log 2>&1
rc=$?; sleep 0.5; kill $spid; wait $spid 2>/dev/null
rate=$(grep -v -e crypto-offload -e "io thread" $label-client.log | awk -F'\t' 'NR>1 && $1!="0bps"{print $1}' | sort -t'G' -k1 -n | awk '{a[NR]=$1} END{print a[int((NR+1)/2)]}')
lost=$(grep -v -e crypto-offload -e "io thread" $label-client.log | awk -F'\t' 'NR>1{l+=$5} END{print l}')
echo "$label threads=$thr crypto=$cry exit=$rc median_tx=$rate lost=$lost  $(grep -h 'failed=' $label-client.log | tail -2 | tr '\n' ' ')"
