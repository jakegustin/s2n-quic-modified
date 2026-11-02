## CPU time split

| Bucket | Receiver % | Sender % |
|---|---|---|
| Crypto | 37.9 | 38 |
| QUIC protocol logic | 40.3 | 31 |
| Kernel (IO + other) | 15.0 | 27 |
| Other (user, memcpy) | 6.6 | 4 |

## Top hotspots (receiver)

| Function | Bucket | % |
|---|---|---|
| `_aesni_ctr32_ghash_6x` | Crypto | 20.00 |
| `transport::connection::connection_impl::ConnectionImpl` | QUIC protocol logic | 7.82 |
| `transport::space::application::ApplicationSpace` | QUIC protocol logic | 4.90 |
| `copy_user_enhanced_fast_string` | Kernel: network / IO | 4.50 |
| `aes_hw_encrypt` | Crypto | 3.09 |
| `transport::endpoint::Endpoint::server` | QUIC protocol logic | 2.54 |
| `__memcpy_avx_unaligned_erms` | memcpy / alloc | 2.37 |
| `core::packet::short::Short` | QUIC protocol logic | 2.32 |
| `transport::stream::stream_container::StreamContainer` | QUIC protocol logic | 2.16 |
| `CRYPTO_gcm128_decrypt_ctr32` | Crypto | 1.96 |
| `transport::stream::receive_stream::ReceiveStream` | QUIC protocol logic | 1.87 |
| `__check_object_size` | Kernel: network / IO | 1.51 |
| `gcm_gmult_clmul` | Crypto | 1.49 |
| `gcm_ghash_avx` | Crypto | 1.41 |
| `_copy_to_iter` | Kernel: network / IO | 1.39 |

## Single connection vs. multithread (client side)

| | single-thread | --multithread |
|---|---|---|
| Throughput (Gbps) | 6.5 | 3.5 |
| Busiest core | 100% | ~24% |
| Context switches (8 s) | 24 | 330,669 |
| IPC | 1.8 | 1.32 |

## Ideal pipeline speedup

| Split | Receiver | Sender |
|---|---|---|
| IO | rest | 1.18x | 1.37x |
| IO+crypto | protocol | 1.85x | 1.54x |
