#!/bin/bash

# how to use: bulk_client.sh <label> <config> [extra qns client args...]     (on node 1, called by experiment.sh)
# env:   VARIANT (default), TLS (rustls), CLIENT_STATS (1 = --stats),
#        CLIENT_PROBE: none, pidstat, perf, or sched (perf sched of the benchmark CPUs, then stop)
# output in $NODE1_DIR: <label>.log, <label>.rc (exit status), <label>.probe
source "$(dirname "$0")/lib.sh"

label=$1
cfg=$2
if [ -z "$cfg" ]; then
  die "usage: bulk_client.sh <label> <config> [qns client args...]"
fi
shift 2
probe=${CLIENT_PROBE:-none}
probe_delay=7   # seconds into the transfer before the probe starts
stats=""
if [ "${CLIENT_STATS:-1}" = 1 ]; then
  stats=--stats
fi

# start one 25 GB transfer to the server
cd "$NODE1_DIR" || exit 1
env $(config $cfg) taskset -c $EP_CPU ./$(client_bin ${VARIANT:-default}) perf client \
  --port $QNS_PORT --send 25000000000 $stats --cc cubic --ip $SIP --tls ${TLS:-rustls} "$@" \
  > $label.log 2>&1 &
client=$!

# probe the client mid-transfer, if asked
if [ $probe = pidstat ]; then
  sleep $probe_delay
  pidstat -t -p $client 1 8 > $label.probe 2>&1
elif [ $probe = perf ]; then
  sleep $probe_delay
  perf record -F 999 -g --call-graph fp -p $client -o $label.probe -- sleep 8 > /dev/null 2>&1
elif [ $probe = sched ]; then
  sleep $probe_delay
  perf sched record -a -C $BENCH_CPUS -o $label.probe -- sleep 3 > /dev/null 2>&1
  kill $client
fi

# wait for the transfer and save the exit status
wait $client
echo $? > $label.rc
