#!/bin/bash

# how to use: experiment.sh <phase>     (on node 0; with no phase it lists them; see HANDOFF.md section 5)
# env:   ROOT (default $DATA/results/rerun), REPS (3, configurations interleaved),
#        MTU_LABEL / BUF_LABEL (MTU and buffer tags in run labels; set the MTU itself first)
source "$(dirname "$0")/lib.sh"

ROOT=${ROOT:-$DATA/results/rerun}
REPS=${REPS:-3}

# copy a file from $NODE1_DIR on node 1
fetch() { scp -q "$NODE1:$NODE1_DIR/$1" "$2"; }

# the client's last TX (sealed=) and RX (opened=) offload counters; empty when offload is off
offload_counters() {
  local tx rx
  tx=$(grep "crypto-offload tx: sealed=" "$1" | tail -1)
  rx=$(grep "crypto-offload rx: opened=" "$1" | tail -1)
  echo "$tx $rx"
}

# one 25 GB transfer: bulk_run <phase> <label> <config> [qns args for both sides]
# (optional in front of the call: VARIANT, TLS, CLIENT_STATS=0, CLIENT_PROBE=pidstat|perf)
bulk_run() {
  local phase=$1 label=$2 cfg=$3
  shift 3
  local variant=${VARIANT:-default}
  local tls=${TLS:-rustls}
  local probe=${CLIENT_PROBE:-none}
  local out=$ROOT/$phase
  mkdir -p "$out"

  # start the server (it captures a window and exits when the transfer is done), then the client
  env $(config $cfg) OUTROOT="$out" BIN="$(server_bin $variant)" PINCPU=$EP_CPU IDLE_LIMIT=90 \
    "$SCRIPTS_DIR/run_server.sh" $label --tls $tls "$@" > "$out/$label.out" 2>&1 &
  local server=$!
  sleep 3

  on_node1 env VARIANT=$variant TLS=$tls CLIENT_STATS=${CLIENT_STATS:-1} CLIENT_PROBE=$probe \
    $NODE1_SCRIPTS/bulk_client.sh $label $cfg "$@"
  wait $server

  # collect the client's files and print a one-line summary
  fetch $label.log "$out/$label/client.log"
  fetch $label.rc "$out/$label/client.rc"
  if [ $probe = pidstat ]; then
    fetch $label.probe "$out/$label/client-pidstat.txt"
  elif [ $probe = perf ]; then
    fetch $label.probe "$out/$label/client-perf.data"
  fi

  local rate rc
  rate=$(awk '/window rx rate/ { print $4 }' "$out/$label.out")
  rc=$(cat "$out/$label/client.rc")
  echo "$label rc=$rc server_gbps=$rate client: $(offload_counters "$out/$label/client.log")"
}

# E1: crypto providers, A and D each
phase_throughput() {
  local r provider variant tls c
  for r in $(seq $REPS); do
    for provider in s2n-awslc rustls-awslc rustls-ring rustls-ossl111; do
      case $provider in
        s2n-awslc)      variant=default tls=s2n-tls ;;
        rustls-awslc)   variant=default tls=rustls ;;
        rustls-ring)    variant=ring    tls=rustls ;;
        rustls-ossl111) variant=ossl111 tls=rustls ;;
      esac
      for c in A D; do
        VARIANT=$variant TLS=$tls bulk_run throughput $provider-$c-r$r $c
      done
    done
  done
}

# E3: per-thread timing stats (endpoint busy, worker busy, batch wait)
phase_stats() {
  local r c
  for r in $(seq $REPS); do
    for c in A D; do
      bulk_run stats stats-$c-r$r $c+stats
    done
  done
}

# E5: default flow-control window vs a 13x larger one, D only
phase_window() {
  local r
  for r in $(seq $REPS); do
    bulk_run window win150-r$r D
    bulk_run window win2000-r$r D --max-throughput 2000
  done
}

# Single-config MTU runs (precursors of the matrix); set the MTU on both nodes first
phase_mtu() {
  local r c
  for r in $(seq $REPS); do
    for c in A D; do
      bulk_run mtu mtu${MTU_LABEL:-9000}-$c-r$r $c
    done
  done
}

phase_mtustats() {
  local r c
  for r in $(seq $REPS); do
    for c in A D; do
      bulk_run mtustats mtu${MTU_LABEL:-9000}stats-$c-r$r $c+stats
    done
  done
}

phase_mtuwin() {
  local r c
  for r in $(seq $REPS); do
    for c in A D; do
      bulk_run mtuwin mtu${MTU_LABEL:-9000}win-$c-r$r $c --max-throughput 2000
    done
  done
}

# E6: one cell group of the MTU x socket-buffer matrix (matrix_sweep.sh runs all four)
phase_matrix() {
  if [ -z "$MTU_LABEL" ] || [ -z "$BUF_LABEL" ]; then
    die "the matrix phase needs MTU_LABEL and BUF_LABEL"
  fi
  local tag=mtu$MTU_LABEL-buf$BUF_LABEL r
  for r in $(seq $REPS); do
    bulk_run matrix $tag-A-r$r A
    bulk_run matrix $tag-Dpoll-r$r D
    bulk_run matrix $tag-Dnopoll-r$r Dnopoll
  done
}

# A against D without busy-polling (run at MTU 9000 with large socket buffers)
phase_jumbo_ad() {
  local r
  for r in $(seq $REPS); do
    bulk_run jumbo_ad mtu${MTU_LABEL:-9000}-A-r$r A
    bulk_run jumbo_ad mtu${MTU_LABEL:-9000}-Dnopoll-r$r Dnopoll
  done
}

# E7: real per-thread utilization: D without busy-polling, pidstat on both sides (one run)
phase_nopoll() {
  CLIENT_PROBE=pidstat bulk_run nopoll nopoll-D Dnopoll
}

# E4: frame-pointer profile of D on both sides, plus text reports next to the perf.data files
phase_profile() {
  VARIANT=fp CLIENT_PROBE=perf bulk_run profile fp-D D
  local dir=$ROOT/profile/fp-D
  profile_reports "$dir/perf.data" s2n-quic-qns "$dir/server"
  profile_reports "$dir/client-perf.data" $(client_bin fp) "$dir/client"
  echo "profile done -> $dir"
}

# Text reports of one perf.data: time by thread, and the endpoint thread's inclusive and self time.
profile_reports() {
  local data=$1 thread=$2 prefix=$3
  perf report -i "$data" --stdio -g none --no-children --sort comm > "$prefix-by-thread.txt" 2>/dev/null
  perf report -i "$data" --stdio -g none --children --comm $thread --percentage relative --sort symbol \
    > "$prefix-endpoint-inclusive.txt" 2>/dev/null
  perf report -i "$data" --stdio -g none --no-children --comm $thread --percentage relative --sort symbol \
    > "$prefix-endpoint-self.txt" 2>/dev/null
}

# E9: ring occupancy, D with and without busy-polling
phase_ring() {
  local r
  for r in $(seq $REPS); do
    bulk_run ring mtu${MTU_LABEL:-1500}-poll-r$r D+stats
    bulk_run ring mtu${MTU_LABEL:-1500}-nopoll-r$r Dnopoll+stats
  done
}

# E11: TX queue depth sweep. QUEUES (bytes), NOPOLL=1, QEXTRA (more qns args), QTAG (label tag)
phase_queue() {
  local cfg=D r q
  if [ "$NOPOLL" = 1 ]; then
    cfg=Dnopoll
  fi
  for r in $(seq $REPS); do
    for q in ${QUEUES:-131072 524288 2097152 8388608}; do
      bulk_run queue mtu${MTU_LABEL:-1500}-${QTAG:-poll}-q$q-r$r $cfg+stats --queue-send-buffer-size $q $QEXTRA
    done
  done
}

# E11: cost of the client's own --stats flag
phase_nostats() {
  local r c
  for r in $(seq $REPS); do
    for c in A D; do
      bulk_run nostats $c-withstats-r$r $c
      CLIENT_STATS=0 bulk_run nostats $c-nostats-r$r $c
    done
  done
}

# E10: scheduler trace (perf sched) of both sides in D, polling and not; 3 s windows. Needs tracefs
# readable. Never use `perf sched record -p`: it loses the switch-out events.
phase_sched() {
  local mode cfg label dir server client side
  for mode in poll nopoll; do
    if [ $mode = poll ]; then
      cfg=D+stats
    else
      cfg=Dnopoll+stats
    fi
    label=${MTU_LABEL:-1500}-$mode
    dir=$ROOT/sched/$label
    mkdir -p "$dir"

    env $(config $cfg) taskset -c $EP_CPU "$(server_bin default)" perf server \
      --port $QNS_PORT --ip $SIP --cc cubic --tls rustls > "$dir/server.log" 2>&1 &
    server=$!
    sleep 3
    on_node1 env CLIENT_PROBE=sched $NODE1_SCRIPTS/bulk_client.sh sched-$label $cfg &
    client=$!
    sleep 10   # the client records from 7 s to 10 s into its transfer; record the server over the same span
    perf sched record -a -C $BENCH_CPUS -o "$dir/server-sched.data" -- sleep 3 > "$dir/server-rec.log" 2>&1
    wait $client
    kill $server
    wait $server

    fetch sched-$label.probe "$dir/client-sched.data"
    fetch sched-$label.log "$dir/client.log"
    for side in server client; do
      perf sched timehist -i "$dir/$side-sched.data" -s -I > "$dir/$side-timehist-summary.txt" 2>/dev/null
      perf sched latency -i "$dir/$side-sched.data" > "$dir/$side-latency.txt" 2>/dev/null
    done
    echo "$label done"
  done
}

# E2: idle latency, one run: server here, latency_client.sh on node 1
latency_run() {
  local label=$1 cfg=$2 size=$3
  local out=$ROOT/latency
  mkdir -p "$out"

  env $(config $cfg) taskset -c $EP_CPU "$(server_bin default)" perf server \
    --port $QNS_PORT --ip $SIP --cc cubic > "$out/$label.server.log" 2>&1 &
  local server=$!
  sleep 2
  on_node1 $NODE1_SCRIPTS/latency_client.sh $cfg $size > "$out/$label.client.log"
  kill $server
  wait $server
  sleep 1
  echo "$label $(grep -E 'LATENCY_US|panic' "$out/$label.client.log")"
}

phase_latency() {
  local r size c
  for r in $(seq $REPS); do
    for size in 64 16384; do
      for c in A B T D W; do
        latency_run $c-${size}B-r$r $c $size
      done
    done
  done
}

# run the phase given on the command line
PHASES="throughput latency stats profile window mtu mtustats mtuwin matrix jumbo_ad nopoll ring queue nostats sched"

phase=$1
if [ -z "$phase" ] || [[ " $PHASES " != *" $phase "* ]]; then
  echo "usage: $0 <phase>"
  echo "phases: $PHASES"
  echo "(see HANDOFF.md section 5 for what each one measures)"
  exit 1
fi

sync_scripts
phase_$phase
echo "PHASE_DONE $phase"
