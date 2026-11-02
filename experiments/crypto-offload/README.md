# Crypto/IO offload experiments (branch `crypto-offload`)

Measurement scripts, inputs and figures for the single-connection throughput study of s2n-quic: profiling the baseline, the no-crypto ceiling, and the crypto/IO offload prototype.

| Run | Configuration | Client Tx (Gbps) | Server Rx (Gbps) | Speedup |
|---|---|---|---|---|
| A | baseline (offload off) | 6.96 | 6.95 | 1.00x |
| B | crypto in RX/TX IO threads, one thread per stage | 9.21 | 9.20 | 1.32x |
| C | B + 2nd TX seal worker | 10.36 | 10.40 | 1.50x |
| D | B + 2nd worker for TX seal and RX open | 11.16 | 11.22 | 1.61x |
| ref | crypto removed entirely (no-crypto stub build) | 10.27 | 10.15 | 1.49x |

25 GB per run, one connection, cubic, MTU 1500, 25 Gbps NICs, Intel E5-2640 v4, Linux 5.4.

## Layout

| Path | Content |
|---|---|
| `scripts/` | Measurement scripts (bash) |
| `plots/` | Plot/table generators (Python 3 + matplotlib, default styling) |
| `data/<run>/` | Per-run inputs: `server.log` (qns `--stats`), `perfstat.txt`, `mpstat.txt` |
| `data/*.tsv`, `data/data.json` | `perf report` symbol exports and the derived baseline profile data |
| `figures/` | Generated figures (1–15) and tables (`tables*.md`) |

`perf.data` captures are not included (hundreds of MB); the `.tsv` files are their exports (`perf report --no-children --sort comm,dso,sym --field-separator=$'\t'`, or `--sort dso,sym` for `syms_raw.tsv`).

| Run directory | Used for |
|---|---|
| `baseline` | baseline profile (figures 1–7, via `data.json`) |
| `pin-normal`, `pin-nocrypto` | no-crypto ceiling (figures 8–10) |
| `s4-A`, `s4-B`, `s4-B2`, `s4-B3`, `s5-C`, `s5-D` | offload runs A–D (figures 11–15; B2/B3 are repeats of B) |

## Regenerating figures

```
cd plots
python3 prep_data.py            # data/syms_raw.tsv + data/baseline/mpstat.txt -> data/data.json
python3 make_plots.py           # figures 1-7, tables.md
python3 make_nocrypto_plots.py  # figures 8-10, tables_nocrypto.md
python3 make_offload_plots.py   # figures 11-15 (13a receiver, 13b sender), tables_offload.md
```

`QNS_DATA` and `QNS_FIGS` override the input and output directories (default `../data`, `../figures`). Client-side rates are hardcoded in the scripts (taken from the client logs).

| Figure | Shows |
|---|---|
| 1–4 | Baseline receiver profile: CPU split, hotspots, protocol modules, per-CPU load |
| 5–7 | Throughput configurations, GSO/GRO ablation, ideal pipeline speedups |
| 8–10 | No-crypto ceiling: throughput, cycles per byte, per-second rate |
| 11 | Offload runs A–D throughput (client and server) |
| 12 | Per-second server rate over each 25 GB transfer |
| 13a / 13b | Per-thread time breakdown, receiver / sender (baseline vs run D) |
| 14 | Measured speedups vs ideal pipeline predictions |
| 15 | Throughput per pinned core (the CPU cost) |

## Running the experiments

Server = 10.10.1.1 (`ens1f1`), client = 10.10.1.2. Build qns with frame pointers for profiling:

```
cd quic && CARGO_TARGET_DIR=<target> CARGO_PROFILE_RELEASE_DEBUG=true \
  RUSTFLAGS="-C force-frame-pointers=yes" cargo build --release -p s2n-quic-qns
```

Profiling needs `kernel.perf_event_paranoid=-1` (and `kernel.kptr_restrict=0` for kernel symbols).

| Script | Side | Purpose |
|---|---|---|
| `run_server.sh <label> [qns args]` | server | Starts the qns server (port 44343), waits for traffic, captures 8 s of `mpstat`, `pidstat`, `perf stat`, `perf record`, waits for the transfer to end. Env: `BIN`, `OUTROOT` (default `/mydata/qns-prof`), `PINCPU` (pin the server process), `WARMUP`, `WINDOW`, `IDLE_LIMIT`. |
| `run_client.sh <label> [qns args]` | client | Same capture on the client, then `analyze.sh`. Env: `BIN`, `OUTROOT`, `SERVER_IP`, `SIZE`. |
| `analyze.sh <dir>` | either | Buckets a `perf.data` by category, top symbols, `perf stat`, busiest CPUs. |
| `multi_server.sh` / `multi_client.sh <N> [label]` | server / client | N independent qns processes on consecutive ports; aggregate NIC rate. |
| `client_prof.sh <label>` | client | Offload client (run D settings; `WORKERS=1` disables the crypto workers) with a per-thread `perf` profile mid-transfer. Expects the binary at `~/offload/s2n-quic-qns`. |
| `matrix.sh <label> <threads 0/1> <crypto 0/1> <port> [bytes]` | one machine | Loopback server + client pair; prints median rate, losses and offload counters. Env: `BIN`, `LOOPBACK_DIR`, `EXTRA_ENV` (both sides), `SRV_ENV`, `CLI_ENV`. |
| `pidrun.sh <label> <threads> <crypto> <port>` | one machine | `matrix.sh` plus a per-thread `pidstat`. |

### Offload settings (run D, same on both machines)

```
S2N_QUIC_CRYPTO_OFFLOAD=1                     # deferred TX sealing + early RX opening
S2N_QUIC_IO_THREADS=1                         # socket tasks on their own threads
S2N_QUIC_IO_RX_CPU=6 S2N_QUIC_IO_TX_CPU=8     # pin them
S2N_QUIC_CRYPTO_WORKERS=2                     # one crypto worker per direction
S2N_QUIC_CRYPTO_TX_WORKER_CPU=9 S2N_QUIC_CRYPTO_RX_WORKER_CPU=5
S2N_QUIC_UNSTABLE_COOLDOWN_RX=1000 S2N_QUIC_UNSTABLE_COOLDOWN_TX=1000 S2N_QUIC_UNSTABLE_COOLDOWN_ENDPOINT=1000
# endpoint thread: taskset -c 4 (or PINCPU=4 with run_server.sh)
```

Server for run D:
```
<settings above> BIN=<qns> PINCPU=4 IDLE_LIMIT=900 scripts/run_server.sh <label>
```
Baseline: the same without the offload/thread/worker/cooldown variables.

With busy-polling threads, `mpstat` shows every pinned core near 100%; use per-thread `perf` (`perf report --sort comm`) to judge real load.
