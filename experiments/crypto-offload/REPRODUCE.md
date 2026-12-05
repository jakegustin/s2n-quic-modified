# Running the crypto-offload experiments on a CloudLab xl170 pair

This branch of s2n-quic moves QUIC packet crypto and socket IO off the endpoint thread onto dedicated threads, and
measures what that does for the throughput and latency of a single connection. This page explains how to run the
experiments on two xl170 nodes.

## What you need

- Two CloudLab **xl170** nodes (Intel Xeon E5-2640 v4, 10 cores / 20 threads, Mellanox 25 Gbps NIC) joined by an
  experiment LAN, running Ubuntu 20.04 (Linux 5.4). In this guide, node 0 is the server (10.10.1.1) and node 1 is the
  client (10.10.1.2).
- A large disk on `/mydata` on both nodes. `/` is only 16 GB, so binaries, the toolchain and results go on `/mydata`.
- This branch checked out on node 0.
- From node 0, `ssh 10.10.1.2 true` must work without a password. Run it once to accept the host key.
- Passwordless `sudo` on both nodes (the CloudLab default).

Everything below runs on **node 0** unless it says otherwise. The paths are relative to `experiments/crypto-offload/`.

## 1. Check the node-pair settings

`scripts/pair.conf` holds the interface (`IF=ens1f1`), the two addresses, and the CPU numbers. The CPU defaults are
chosen for the xl170: benchmark cores 4, 5, 6, 8 and 9; their SMT siblings 14-19 stay idle; NIC IRQs go to the other
cores. Change the interface or the addresses if your nodes differ (`ip -br addr` shows them).

## 2. Set up both nodes

```
scripts/setup.sh
```

Run on node 0, `setup.sh` sets up both nodes:

- installs `perf`, `sysstat`, `rsync`, `iperf3`, `libssl-dev` and matplotlib;
- installs the rust toolchain into `/mydata` (and adds it to `~/.bashrc`);
- builds the four qns variants, which takes about 10 minutes the first time (build log in `/mydata/build.log`);
- copies the binaries to `/mydata/offload/` on node 1;
- applies the runtime settings: perf access with kernel symbols, a readable tracefs (for the scheduler trace), and
  NIC IRQ pinning off the benchmark cores. Without IRQ pinning, identical runs can differ by tens of percent.

It finishes with a 5 s iperf3 check, which should show about 23-25 Gbps.

`setup.sh` is safe to rerun. **Rerun it after every reboot**, since the runtime settings don't survive one. After a
code change, rerun it to rebuild and recopy the binaries. Use `SKIP_BUILD=1` to skip the build. To restore the IRQ
settings: `scripts/irq_pin.sh undo`.

## 3. Run the experiments

Each command writes its raw logs under `$ROOT/<phase>/`. Use a fresh `ROOT` per sweep. Each bulk run moves 25 GB, and
`REPS` (default 3) repeats each configuration, interleaved. The configurations (A, B, T, D, W, Dnopoll) are defined
in `scripts/lib.sh`.

| Experiment | Command | Time |
|---|---|---|
| Throughput by crypto provider, A vs D | `ROOT=/mydata/results/rerun scripts/experiment.sh throughput` | ~15 min |
| Idle latency, A/B/T/D/W | `ROOT=/mydata/results/rerun scripts/experiment.sh latency` | ~10 min |
| Per-thread timing stats | `ROOT=/mydata/results/rerun scripts/experiment.sh stats` | ~4 min |
| Frame-pointer profile of D | `ROOT=/mydata/results/rerun scripts/experiment.sh profile` | ~1 min |
| Flow-control window check | `ROOT=/mydata/results/rerun scripts/experiment.sh window` | ~4 min |
| Real per-thread utilization (no busy-polling) | `ROOT=/mydata/results/nopoll scripts/experiment.sh nopoll` | ~1 min |
| `--stats` overhead | `ROOT=/mydata/results/ring scripts/experiment.sh nostats` | ~8 min |
| Ring occupancy | `ROOT=/mydata/results/ring scripts/experiment.sh ring` | ~4 min |
| TX queue depth sweep | `ROOT=/mydata/results/ring scripts/experiment.sh queue` | ~10 min |
| Scheduler trace | `ROOT=/mydata/results/sched scripts/experiment.sh sched` | ~2 min |
| MTU x socket buffers x busy-polling matrix (see Limitations) | `ROOT=/mydata/results/matrix scripts/matrix_sweep.sh` | ~40 min |

`scripts/experiment.sh` with no argument lists every phase. The times are approximate (about 40 s per bulk run).

## 4. Read the output

Each bulk run prints one line:

```
<label> rc=0 server_gbps=<rate> client: crypto-offload tx: sealed=<n> failed=0 crypto-offload rx: opened=<n> failed=0
```

- `rc` is the client's exit status. `server_gbps` is the server's NIC receive rate over an 8 s steady-state window.
- **An offload run (D, W, Dnopoll) counts only if it shows `sealed=` and `opened=` with `failed=0`.** Otherwise offload
  silently fell back to inline crypto. Runs without offload (A, B, T) show no counters.
- The capture files for each run (`mpstat.txt`, `pidstat.txt`, `perf.data`, `server.log`, `client.log`, ...) are in
  `$ROOT/<phase>/<label>/`. The latency lines (`LATENCY_US n=... p50=... p99=...`) are in `$ROOT/latency/*.client.log`.
- Figures from the throughput, latency, stats, window and profile phases (run all five with the same `ROOT` first):

  ```
  cd plots
  RAW=<ROOT> SUMMARY=<ROOT>/summary.json python3 prep_rerun.py
  SUMMARY=<ROOT>/summary.json QNS_FIGS=<ROOT>/figures python3 make_bottleneck_plots.py
  ```

  This writes figures 16-22 to `<ROOT>/figures/`. Without `SUMMARY` and `QNS_FIGS`, the scripts write into the repo's
  `data/` and `figures/` instead.

## Limitations

- **MTU-dependent experiments.** The MTU x buffer matrix, and every other run at jumbo MTU, needs the experiment
  interface set to MTU 9000 on both nodes, and the LAN must carry jumbo frames. Check first: after
  `sudo ip link set ens1f1 mtu 9000` on both nodes, `ping -c 3 -M do -s 8972 10.10.1.2` must show 0% loss. If it
  doesn't, those experiments can't run on that pair; the MTU 1500 experiments are unaffected. `matrix_sweep.sh` changes
  the MTU and the socket-buffer sysctls on both nodes and restores MTU 1500 at the end. It leaves the 64 MB buffers in
  place (set `FINAL_BUF=212992` to restore the default).
- **Single connection, one node pair.** Run-to-run variation is a few percent after IRQ pinning. Use at least 3 reps
  and keep the configurations interleaved.
- The runtime settings (IRQ pinning, sysctls, tracefs) and any MTU change reset on reboot; rerun `setup.sh` afterwards.
