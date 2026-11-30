# Crypto-offload results so far

**What is being tested.** The `crypto-offload` branch moves QUIC 1-RTT packet crypto and socket IO off the endpoint thread
onto dedicated IO threads and crypto workers. The question is how much this raises the throughput of a single
connection. The configurations are defined in `scripts/lib.sh`:

| Config | Meaning |
|---|---|
| A | baseline: inline crypto, no busy-polling |
| B | A + busy-polling of the RX, TX and endpoint tasks |
| T | socket IO on its own threads + busy-polling, inline crypto |
| D | full offload: IO threads + 2 crypto workers (one per direction) + busy-polling |
| W | D with one crypto worker |
| D no-poll | D without busy-polling |

All numbers are for one connection, a 25 GB transfer, the cubic congestion controller and 25 Gbps NICs. Throughput is the
server's NIC receive rate unless a table says otherwise. These write-ups were AI-assisted; check the raw data before
quoting a number. How to rerun everything: `REPRODUCE.md`.

## 1. First study: xl170-class pair (Intel E5-2640 v4, Linux 5.4, MTU 1500), early November 2026

Data in `data/` (run directories listed in `README.md`); figures 1-15.

**Baseline profile.** The baseline is limited by one core at 100%. On the receiver that core's time splits into crypto
38%, QUIC protocol logic 40% and kernel 15%. The single hottest function is AES-GCM (`_aesni_ctr32_ghash_6x`, 20%).
qns's `--multithread` mode is slower (3.5 against 6.5 Gbps) because of context switching. Tables: `figures/tables.md`.

**No-crypto ceiling** (AEAD and header protection turned into no-ops): 6.90 to 10.27 Gbps (1.49x). Without crypto the
sender is still 100% busy, so it sets a ceiling of about 10.3 Gbps. Removing crypto alone was predicted to give about
1.6x. Table: `figures/tables_nocrypto.md`.

**Offload prototype** (endpoint pinned to CPU 4; medians of the per-second rows):

| Run | Configuration | Client TX (Gbps) | Server RX (Gbps) | Speedup | Pinned cores |
|---|---|---|---|---|---|
| A | baseline | 6.96 | 6.95 | 1.00x | 1 |
| B | crypto in the RX/TX IO threads | 9.21 | 9.20 | 1.32x | 3 |
| C | B + second TX seal worker | 10.36 | 10.40 | 1.50x | 4 |
| D | B + second worker for TX seal and RX open | 11.16 | 11.22 | 1.61x | 5 |
| ref | crypto removed entirely | 10.27 | 10.15 | 1.49x | 1 |

Offload beats the no-crypto build because it spreads the remaining work over more cores. The cost is cores: throughput
per pinned core falls from 6.95 Gbps (A) to 2.24 Gbps (D). In run D the receiver's endpoint thread spends 68.5% of its
time in protocol logic and 14% in `memcpy`. Table: `figures/tables_offload.md`.

## 2. Rerun on a CloudLab c6525-25g pair (AMD EPYC 7302P, Mellanox 25G, Linux 5.4), 2026-11-19

Mean of 3 interleaved runs, rustls/aws-lc unless stated. Raw logs and `summary.json` are in `data/rerun-2026-11-19/`;
figures 16-22. The full raw data, including `perf.data`, is in `/mydata/prev-pair/results/` on the current node 0.

### 2.1 Throughput by crypto provider, MTU 1500 (figure 21)

| Provider | A (Gbps) | D (Gbps) | D / A |
|---|---|---|---|
| s2n-tls, aws-lc | 6.24 | 12.03 | 1.93x |
| rustls, aws-lc | 6.11 | 11.94 | 1.95x |
| rustls, ring | 6.26 | 12.09 | 1.93x |
| rustls, OpenSSL 1.1.1 | 4.07 | 8.32 | 2.04x |

An earlier collection agreed within 2%. OpenSSL 3.x reached only 3.50 / 3.85 Gbps (1.1x) and was dropped. graviola and
rustcrypto have no QUIC support on their TLS 1.3 suites.

### 2.2 Idle latency, median / p99 in microseconds (figure 22)

| Payload | A | B | T | D | W |
|---|---|---|---|---|---|
| 64 B | 70.4 / 78.1 | 55.4 / 70.1 | 49.5 / 61.3 | 48.4 / 52.7 | 48.2 / 68.6 |
| 16 KB | 178.1 / 195.1 | 150.4 / 168.9 | 159.3 / 172.3 | 133.2 / 143.4 | 144.8 / 155.0 |

Each step isolates one change: A to B is busy-polling, B to T the IO-thread hop, T to D the crypto offload, and D to W
the second worker. Busy-polling gives most of the 64 B gain; offload gives the 16 KB gain. The p99 tails are noisy.

### 2.3 MTU x socket buffers x busy-polling (the main tuning result)

36 interleaved runs, `failed=0` in every D run. "default" buffers = `net.core.{r,w}mem_{max,default}` 212992; 64 MB =
67108864. Mean in Gbps, with min-max in brackets; the best cell for each MTU is in bold.

| MTU | buffers | A | D busy-poll | D no-poll |
|---|---|---|---|---|
| 1500 | default | 5.86 (5.8-5.9) | **11.64** (11.4-12.0) | 5.63 (5.6-5.7) |
| 1500 | 64 MB | 6.30 (6.2-6.3) | **11.42** (11.4-11.5) | 5.63 (5.6-5.7) |
| 9000 | default | 8.52 (8.4-8.6) | 6.28 (5.3-7.2) | 9.16 (8.7-9.9) |
| 9000 | 64 MB | 11.61 (11.5-11.7) | 10.77 (10.3-11.6) | **13.73** (13.7-13.8) |

- At MTU 1500, busy-polling is what makes D fast (about 2x A); the socket buffers barely matter.
- At MTU 9000 with the default buffers, the socket buffers overflow (UDP `RcvbufErrors`, lost packets), and every
  configuration suffers.
- With jumbo frames and 64 MB buffers, A already reaches 11.6 Gbps without any code change. Busy-polling then hurts, and
  D without polling is best: 13.7 Gbps, 1.18x A. A separate interleaved run (`jumbo_ad`) confirmed this: 11.55 against
  13.68.

### 2.4 Where the time goes after offload (MTU 1500 unless stated)

- **Busy threads** (timing stats, D): the endpoint is 73-83% busy. The crypto section is 43% (client TX) and 29%
  (server RX) of the IO threads' time. The crypto workers are 39% (TX) and 28% (RX) busy. Each batch waits for its
  worker for 0.5 us (TX, ~10 segments) or 1.4 us (RX, ~113 segments). Figures 16-18.
- **Real utilization without polling** (MTU 9000, 64 MB): server RX IO thread 79% (74% of it in the kernel,
  `copy_user_generic_string` 35%), server endpoint 37%, client TX IO thread 61% (49% of it in AES-GCM), client endpoint
  50%. No thread is saturated.
- **Endpoint profile** (D, frame pointers; figure 19). Client endpoint self time: packet building about 24%
  (`ApplicationSpace::on_transmit` 14.9%), `memcpy` 12.6%, the KeySet encrypt path about 9% (`PacketKey::tag_len` alone
  1.8%), TX queue/GSO about 8%, event/stats publishing about 6%, waker registration 3.5%. At jumbo MTU, `memcpy` is 26%
  (server) and 41.5% (client) of the endpoint.
- **Scheduler** (`perf sched`): wake-up to run delay is 1-2 us on average (at most 16 us). Without polling, the client
  endpoint (53%) and TX IO thread (55%) add up to about 100%, meaning they take turns instead of overlapping; inflight is
  only 0.4-0.8 MB against a 4.1 MB cwnd.
- **Ring between endpoint and IO thread**: the TX ring has only 2 slots (128 KiB send queue / 64 KiB GSO slots), and the
  TX task finds it empty 41-46% of the time, so the endpoint is starving it. The server RX ring averages 37% full.

### 2.5 Things that did not help

| Tried | Result |
|---|---|
| 13x larger flow-control window | 11.93 Gbps both ways at MTU 1500 (figure 20); inflight stays below cwnd |
| Deeper TX queue (512 KiB - 8 MiB) | slower: 6.0-8.3 Gbps against 10.7-11.0. The endpoint wakes less often, ACKs come back late, and SRTT rises from 1 to 2-2.7 ms |
| Wake watermarks (`S2N_QUIC_WAKE_*`) | RX wake +3%, TX wake no effect; dropped from the branch |
| Pacing | never active (SRTT stays below the 2 ms pacing threshold) |
| Other providers | ring = aws-lc; OpenSSL 1.1.1 slower; OpenSSL 3.x 1.1x only |

The client's own `--stats` flag costs about 2.5% (D 11.46 without it against 11.16 with it). All numbers above include it.
IRQ pinning is not a gain, but it is required: without it, identical runs differed by up to 45%.

### 2.6 Conclusions

- Single-connection throughput is limited by per-packet CPU work on the endpoint thread and by the hand-off between
  threads. The link (iperf3: 24.7 Gbps TCP, 24.8 Gbps UDP), the window, pacing, scheduler delay and saturated threads
  were all ruled out.
- Crypto offload and a larger MTU are two routes to the same bottleneck, and they stack. At MTU 1500, offload with
  busy-polling gives about 1.9x (6.2 to 11.4-12.0 Gbps). With jumbo frames and 64 MB buffers, offload without polling
  adds 18% on top of an 11.6 Gbps baseline, for 13.7 Gbps.
- Which polling setting is best depends on the MTU. One hypothesis, not yet tested: at large packet sizes a spinning
  `recvmsg` contends with kernel packet delivery.
- Going further would need deeper changes: less per-packet work on the endpoint (packet building, `memcpy`) or a
  different hand-off between threads. Cheap ideas were estimated from the profile but not tried: caching
  `PacketKey::tag_len`, skipping unchanged waker re-registration, and trimming event publishing, about 5-10% in total.

### 2.7 Open questions

- Why does busy-polling hurt at MTU 9000?
- Why does D lose about 1 Gbps with 64 MB buffers at MTU 1500 in single-configuration runs? (The interleaved matrix shows
  a smaller gap.)
- Why is the server endpoint idle about 40% of the time, yet iterates so rarely when the TX ring is deep?

## 3. Current xl170 pair (CloudLab Utah), from 2026-11-30

No results yet. Only single smoke runs have been done to check the scripts, without IRQ pinning: A 6.3-6.6 Gbps, D
11.2-11.7 Gbps (`failed=0`), D no-poll 5.5-5.7 Gbps. These agree with sections 1 and 2.3 but are not measurements.
The first questions for this pair: is offload still about 1.9x at MTU 1500, and is "jumbo + 64 MB buffers + no polling"
still the best cell (if jumbo frames are available; see `REPRODUCE.md`, Limitations)?
