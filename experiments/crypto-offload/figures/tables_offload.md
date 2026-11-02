# Crypto/IO offload prototype: results

25 GB per run, one connection, cubic, MTU 1500. Endpoint thread pinned to CPU 4 on both machines. Rates are medians of the steady per-second rows (payload Gbps).

| Run | Configuration | Client Tx | Server Rx | Speedup | Pinned cores | Gbps/core |
|---|---|---|---|---|---|---|
| A | A: baseline (1 thread) | 6.96 | 6.95 | 1.00x | 1 | 6.95 |
| B | B: crypto+IO threads | 9.21 | 9.20 | 1.32x | 3 | 3.06 |
| C | C: B + 2nd TX worker | 10.36 | 10.40 | 1.50x | 4 | 2.60 |
| D | D: B + 2nd TX & RX workers | 11.16 | 11.22 | 1.61x | 5 | 2.24 |

Reference: crypto stubbed out entirely (no-crypto build, pinned): 10.27 Gbps (1.49x).

## Receiver: share of each thread's time, run D (from perf, % of that thread)

| Category | endpoint (protocol) | RX IO thread | RX crypto worker | TX IO thread | TX crypto worker | A: single thread |
|---|---|---|---|---|---|---|
| Crypto (AEAD + header protection) | 0.0 | 34.2 | 37.8 | 0.3 | 0.0 | 37.8 |
| QUIC protocol logic | 68.5 | 1.7 | 0.8 | 0.0 | 0.0 | 36.8 |
| memcpy / alloc | 14.1 | 0.1 | 0.0 | 0.0 | 0.0 | 2.6 |
| Kernel: network / IO | 0.1 | 25.3 | 0.0 | 1.4 | 0.0 | 13.2 |
| Kernel: syscall entry/exit (incl. empty polls) | 0.4 | 17.2 | 0.0 | 55.1 | 0.0 | 0.7 |
| Kernel: other | 0.2 | 4.1 | 0.0 | 5.3 | 0.0 | 1.6 |
| Polling / runtime (spin, tokio, yield) | 14.2 | 15.6 | 60.3 | 34.1 | 99.7 | 5.1 |
| Other user code | 2.7 | 1.6 | 1.0 | 3.7 | 0.3 | 2.1 |

The busy-polling threads always run at ~100% CPU, so 'Polling / runtime' is spare capacity, not work. Kernel syscall entry/exit in the IO threads also includes empty polls. Categories come from a regex over symbol names (+/- a few points).
