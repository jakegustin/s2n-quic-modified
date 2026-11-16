# Running the crypto-offload experiments (AI-generated, review this later)

## 1. Prerequisites

- `perf`, `sysstat` (`mpstat`, `pidstat`) on the server (`run_server.sh` calls them), `sudo`, and `ssh` from node 0 to node 1 by IP (accept the host key once).
- `kernel.perf_event_paranoid=-1` if you profile.
- The OpenSSL runs need `libssl-dev` (OpenSSL 1.1.1) on the build node and the same `libssl` on both nodes.
- Home directories are not shared: copy every binary to `~/offload/` on **both** nodes.

## 2. Build the binaries

```
cd quic
CARGO_TARGET_DIR=/mydata/qns-target          cargo build --release -p s2n-quic-qns
CARGO_TARGET_DIR=/mydata/qns-target-ring     cargo build --release -p s2n-quic-qns --features rustls-ring
CARGO_TARGET_DIR=/mydata/qns-target-ossl111  cargo build --release -p s2n-quic-qns --features rustls-openssl
```

`/mydata` may need `sudo mkdir -p <dir> && sudo chown $USER <dir>` first. Then `scp` each `.../release/s2n-quic-qns` to `~/offload/` on node 1.

| Row | Binary | `--tls` |
|---|---|---|
| s2n-tls, aws-lc | default | `s2n-tls` (default) |
| rustls, aws-lc | default | `rustls` |
| rustls, ring | `rustls-ring` | `rustls` |
| rustls, OpenSSL 1.1.1 | `rustls-openssl` | `rustls` |

## 3. Stabilize the nodes (do this on both, or results vary by tens of percent)

One connection hashes to one NIC queue, so the network softirq can land on a benchmark core. Move the NIC interrupts off the benchmark CPUs (4, 5, 6, 8, 9 and siblings 20, 21, 22, 24, 25):

```
dev=/sys/class/net/ens1f0/device
SAFE=(0 1 2 3 7 10 11 12 13 14 15 16 17 18 19 23 26 27 28 29 30 31)
for i in $(ls $dev/msi_irqs | sort -n); do echo "$i $(cat /proc/irq/$i/smp_affinity_list)"; done > ~/irq_affinity_before.txt
sudo systemctl stop irqbalance
n=0; for i in $(ls $dev/msi_irqs | sort -n); do
  echo ${SAFE[$((n % ${#SAFE[@]}))]} | sudo tee /proc/irq/$i/smp_affinity_list >/dev/null; n=$((n+1)); done
```

Undo: `while read i a; do echo $a | sudo tee /proc/irq/$i/smp_affinity_list >/dev/null; done < ~/irq_affinity_before.txt; sudo systemctl start irqbalance`.

## 4. Configurations

Use the **same** variables on both machines.

```
COOL="S2N_QUIC_UNSTABLE_COOLDOWN_RX=1000 S2N_QUIC_UNSTABLE_COOLDOWN_TX=1000 S2N_QUIC_UNSTABLE_COOLDOWN_ENDPOINT=1000"
CFG_A=""                                                              # baseline
CFG_B="$COOL"                                                         # busy-poll only
CFG_T="S2N_QUIC_IO_THREADS=1 S2N_QUIC_IO_RX_CPU=6 S2N_QUIC_IO_TX_CPU=8 S2N_QUIC_CRYPTO_OFFLOAD=0 $COOL"
CFG_D="S2N_QUIC_CRYPTO_OFFLOAD=1 S2N_QUIC_IO_THREADS=1 S2N_QUIC_IO_RX_CPU=6 S2N_QUIC_IO_TX_CPU=8 \
S2N_QUIC_CRYPTO_WORKERS=2 S2N_QUIC_CRYPTO_TX_WORKER_CPU=9 S2N_QUIC_CRYPTO_RX_WORKER_CPU=5 $COOL"
CFG_W="${CFG_D/WORKERS=2/WORKERS=1}"                                  # D with one crypto worker
```

`A` and `D` are the throughput configurations. `B`, `T` and `W` are for the latency breakdown.

## 5. Throughput (one 25 GB transfer)

Start the server first (node 0). It waits for traffic, then captures an 8 s window:

```
env $CFG_D IF=ens1f0 BIN=/mydata/qns-target/release/s2n-quic-qns PINCPU=4 IDLE_LIMIT=90 \
  experiments/crypto-offload/scripts/run_server.sh <label> --tls rustls
```

Then the client (node 1):

```
cd ~/offload && env $CFG_D taskset -c 4 ./s2n-quic-qns perf client --port 44343 \
  --send 25000000000 --stats --cc cubic --ip 10.10.1.1 --tls rustls
```

- Result: `window rx rate: X Gbps` in the server output (also in `/mydata/qns-prof/<label>/rate.txt`).
- Repeat each configuration at least 3 times, **interleaving** configurations (A, D, A, D, ...) so drift hits all equally.
- Check that offload really engaged: the D client log must show `crypto-offload tx: sealed=N failed=0` and `rx: opened=N failed=0`. Without these, offload silently fell back to inline crypto.
- For the OpenSSL rows, `ldd` the binary: it should show `libssl.so.1.1`.

## 6. Latency (idle ping-pong)

Sequential requests over one connection; the first 1000 are dropped. Do not use `run_server.sh` here (it waits for bulk traffic). Server (node 0):

```
env $CFG_X taskset -c 4 /mydata/qns-target/release/s2n-quic-qns perf server --port 44343 --ip 10.10.1.1 --cc cubic
```

Client (node 1), once per payload size (`64` and `16384`):

```
cd ~/offload && env $CFG_X taskset -c 4 ./s2n-quic-qns perf client --port 44343 --ip 10.10.1.1 \
  --send 64 --receive 64 --streams 50000 --latency --cc cubic
# LATENCY_US n=49000 p50=... p99=...
```

Kill the server between runs. Run `CFG_X` = A, B, T, D, W, three times each, interleaved. A to B isolates busy-polling, B to T the IO-thread hop, T to D the crypto offload, and D to W the second crypto worker. The `--latency` flag exists only in this branch's `qns`.

## 7. Optional: per-thread profile

Add `perf record -F 999 -g -p <pid> -- sleep 8` mid-transfer (`run_server.sh` does this on the server). Report with `perf report --no-children --sort comm --stdio -g none`. Busy-polling threads all look ~100% busy, so judge by symbols, not CPU percentages.

## 8. Reference values (AMD pair, mean of 3)

| | A (Gbps) | D (Gbps) |
|---|---|---|
| s2n-tls, aws-lc | 6.17 | 11.86 |
| rustls, aws-lc | 6.14 | 11.82 |
| rustls, ring | 6.21 | 12.04 |
| rustls, OpenSSL 1.1.1 | 4.10 | 8.29 |

| Latency p50 / p99 (µs) | A | D |
|---|---|---|
| 64 B | 70.0 / 77.7 | 48.6 / 57.9 |
| 16 KB | 177.0 / 190.7 | 132.6 / 143.8 |
