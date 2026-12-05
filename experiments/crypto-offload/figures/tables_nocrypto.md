# No-crypto ceiling experiment (2026-11-01)

Both ends ran the same build. Stub = AEAD seal/open and header-protection mask are no-ops (16-byte zero tag kept). Server qns pinned to CPU 4 (softirq on another core); client not pinned. 25 GB transfer, 8 s capture inside steady state, cubic, GSO+GRO, MTU 1500.

## Throughput and CPU

| | Sender normal | Sender no crypto | Receiver normal | Receiver no crypto |
|---|---|---|---|---|
| Payload throughput (Gbps) | 6.90 | 10.27 | 6.80 | 10.15 |
| Busiest core busy | 100% | 100% | 100% | 95.5% |
| Cycles per payload byte | 3.83 | 2.56 | 3.58 | 2.30 |
| Crypto (AEAD + header protection) | 38.0% | 0.3% | 40.7% | 1.4% |
| QUIC protocol logic | 31.1% | 46.6% | 39.6% | 59.3% |
| Kernel (IO + other) | 27.5% | 44.6% | 14.0% | 28.1% |
| Other (user, memcpy/alloc) | 3.3% | 8.5% | 5.5% | 11.1% |

## Predicted vs measured speedup

| Side | Predicted 1/(1-crypto) | Measured throughput ratio | Measured cycles/byte ratio |
|---|---|---|---|
| Sender | 1.61x | 1.49x | 1.49x |
| Receiver | 1.69x | 1.49x | 1.56x |

The receiver had ~4.5% idle time with crypto stubbed out, so the sender (100% busy) sets the ~10.3 Gbps ceiling.

