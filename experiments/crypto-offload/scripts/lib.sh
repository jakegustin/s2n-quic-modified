# how to use: source "$(dirname "$0")/lib.sh"     (shared helpers; also loads pair.conf)

SCRIPTS_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
source "$SCRIPTS_DIR/pair.conf"

QNS_PORT=44343
NODE1_SCRIPTS=$NODE1_DIR/scripts   # copy of this directory on node 1

log() { echo "$*" >&2; }
die() { echo "error: $*" >&2; exit 1; }

# configurations: `env $(config D) <command>` runs a command with configuration D (+stats adds timing stats)
POLL="S2N_QUIC_UNSTABLE_COOLDOWN_RX=1000 S2N_QUIC_UNSTABLE_COOLDOWN_TX=1000 S2N_QUIC_UNSTABLE_COOLDOWN_ENDPOINT=1000"
IO_THREADS="S2N_QUIC_IO_THREADS=1 S2N_QUIC_IO_RX_CPU=$IO_RX_CPU S2N_QUIC_IO_TX_CPU=$IO_TX_CPU"
OFFLOAD="S2N_QUIC_CRYPTO_OFFLOAD=1 $IO_THREADS S2N_QUIC_CRYPTO_TX_WORKER_CPU=$TX_WORKER_CPU S2N_QUIC_CRYPTO_RX_WORKER_CPU=$RX_WORKER_CPU"

config() {
  local vars
  case ${1%+stats} in
    A)       vars="S2N_QUIC_CRYPTO_OFFLOAD=0" ;;                    # baseline
    B)       vars="S2N_QUIC_CRYPTO_OFFLOAD=0 $POLL" ;;              # A + busy-polling
    T)       vars="S2N_QUIC_CRYPTO_OFFLOAD=0 $IO_THREADS $POLL" ;;  # IO threads, inline crypto
    D)       vars="$OFFLOAD S2N_QUIC_CRYPTO_WORKERS=2 $POLL" ;;     # full offload
    W)       vars="$OFFLOAD S2N_QUIC_CRYPTO_WORKERS=1 $POLL" ;;     # D with 1 crypto worker
    Dnopoll) vars="$OFFLOAD S2N_QUIC_CRYPTO_WORKERS=2" ;;           # D without busy-polling
    *)       die "unknown configuration $1" ;;
  esac
  if [[ $1 == *+stats ]]; then
    vars="$vars S2N_QUIC_OFFLOAD_STATS=1"
  fi
  echo "$vars"
}

# binary paths for a variant (default, ring, ossl111, fp): server on node 0, client on node 1
server_bin() {
  if [ "$1" = default ]; then
    echo "$DATA/qns-target/release/s2n-quic-qns"
  else
    echo "$DATA/qns-target-$1/release/s2n-quic-qns"
  fi
}

client_bin() { echo "qns-$1"; }

# run a command on node 1 (or here and on node 1), and copy this scripts/ directory to node 1
on_node1() { ssh "$NODE1" "$@"; }
on_both() { "$@"; on_node1 "$@"; }
sync_scripts() { rsync -a --delete "$SCRIPTS_DIR/" "$NODE1:$NODE1_SCRIPTS/"; }

# NIC byte counters (rx or tx), and the rate in Gbps between two `date +%s.%N` timestamps
nic_bytes() { cat "/sys/class/net/$IF/statistics/${1}_bytes"; }
gbps() { awk -v bytes="$1" -v start="$2" -v end="$3" 'BEGIN { printf "%.3f", bytes * 8 / (end - start) / 1e9 }'; }

# wait_for_traffic <rx|tx> <pid> <timeout>: wait for > 0.8 Gbps; fails if <pid> exits or time runs out
wait_for_traffic() {
  local direction=$1 pid=$2 timeout=$3
  local polls=0 before after
  before=$(nic_bytes "$direction")
  while [ $polls -lt $((timeout * 2)) ]; do
    sleep 0.5
    after=$(nic_bytes "$direction")
    if [ $((after - before)) -gt 50000000 ]; then   # 50 MB in 0.5 s = 0.8 Gbps
      return 0
    fi
    if ! kill -0 "$pid" 2>/dev/null; then
      log "process $pid exited before any traffic arrived"
      return 1
    fi
    before=$after
    polls=$((polls + 1))
  done
  log "no traffic after $timeout s"
  return 1
}

# wait_for_idle <rx|tx>: wait until the NIC carries < 0.1 Gbps (the transfer is over)
wait_for_idle() {
  local before after
  before=$(nic_bytes "$1")
  while true; do
    sleep 1
    after=$(nic_bytes "$1")
    if [ $((after - before)) -lt 12500000 ]; then   # 12.5 MB in 1 s = 0.1 Gbps
      return 0
    fi
    before=$after
  done
}

# capture_window <pid> <dir> <seconds>: mpstat, pidstat, perf stat and perf record of one process
capture_window() {
  local pid=$1 dir=$2 seconds=$3
  mpstat -P ALL 1 "$seconds" > "$dir/mpstat.txt" &
  local mpstat_pid=$!
  pidstat -t -p "$pid" 1 "$seconds" > "$dir/pidstat.txt" &
  local pidstat_pid=$!
  perf stat -e cycles,instructions,cache-misses,context-switches,cpu-migrations \
    -p "$pid" -o "$dir/perfstat.txt" -- sleep "$seconds" &
  local perfstat_pid=$!
  perf record -F 999 -g --call-graph fp -p "$pid" -o "$dir/perf.data" -- sleep "$seconds" > "$dir/perfrecord.log" 2>&1
  wait $mpstat_pid $pidstat_pid $perfstat_pid
}

# busy_cpus <mpstat.txt> <percent>: the CPUs whose average utilization is above <percent>
busy_cpus() {
  awk -v min="$2" '$1 == "Average:" && $2 ~ /^[0-9]+$/ {
    busy = 100 - $NF
    if (busy > min) printf "  CPU%s %.0f%%\n", $2, busy
  }' "$1"
}
