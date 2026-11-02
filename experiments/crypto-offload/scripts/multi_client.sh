#!/bin/bash
# CLIENT side. Usage: multi_client.sh <N> [label]   (N parallel client processes, each sends PERPROC bytes (default 10 GB))
# Env: BIN, IF (default ens1f1), PIN=1 pins process i to CPU i, PERPROC (default 10000000000), SERVER_IP
set -u
N=${1:?N}; LABEL=${2:-multi-n$N}
BIN=${BIN:-/users/jgustin/s2n-quic-modified/target-prof/release/s2n-quic-qns}
IF=${IF:-ens1f1}; SERVER_IP=${SERVER_IP:-10.10.1.1}; PERPROC=${PERPROC:-10000000000}; PIN=${PIN:-0}; BASE=${BASE:-44343}
OUT=${OUTROOT:-/mydata/qns-prof}/$LABEL; mkdir -p "$OUT" || exit 1
PER=$PERPROC
tx() { cat /sys/class/net/$IF/statistics/tx_bytes; }
T0b=$(tx); S=$(date +%s.%N)
pids=()
for i in $(seq 0 $((N-1))); do
  pre=""; [ "$PIN" = 1 ] && pre="taskset -c $i"
  $pre "$BIN" perf client --port $((BASE+i)) --send $PER --stats --cc cubic --ip $SERVER_IP >"$OUT/client$i.log" 2>&1 &
  pids+=($!)
done
mpstat -P ALL 1 $(( ${WINDOW:-8} )) >"$OUT/mpstat.txt" 2>/dev/null &
for p in "${pids[@]}"; do wait $p; done
E=$(date +%s.%N); T1b=$(tx)
echo "N=$N: total bytes on wire (client tx) $(( (T1b-T0b)/1000000 )) MB in $(echo "$E-$S" | bc -l | awk '{printf "%.1f",$1}') s"
echo "average over whole run (incl. handshake/ramp): $(echo "($T1b-$T0b)*8/($E-$S)/1000000000" | bc -l | awk '{printf "%.2f",$1}') Gbps  [NIC tx counter; approximate]"
# per-process steady-state Tx rate = mean of Tx Rate column excluding first/last 2 rows
tot=0
for i in $(seq 0 $((N-1))); do
  r=$(awk -F'\t' 'NR>3{v=$1; if(v ~ /Gbps/){sub("Gbps","",v)} else if(v ~ /Mbps/){sub("Mbps","",v); v=v/1000} else v=0; a[++n]=v} END{s=0;c=0;for(k=3;k<=n-2;k++){s+=a[k];c++} if(c) printf "%.2f", s/c; else print 0}' "$OUT/client$i.log")
  echo "  client$i steady Tx: $r Gbps"; tot=$(echo "$tot+$r" | bc -l)
done
echo "SUM of per-process steady Tx: $(echo $tot | awk '{printf "%.2f",$1}') Gbps" | tee "$OUT/result.txt"
echo "busy CPUs (avg >20%):"; grep Average "$OUT/mpstat.txt" | awk 'NR>1 && $2!="all" && $2!="CPU"{b=100-$NF; if(b>20) printf "  CPU%s %.0f%%\n",$2,b}' | tee -a "$OUT/result.txt"
echo "done -> $OUT"
