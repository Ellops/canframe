# Benchmark Results — `canframe`

Measured locally in `--release` mode on Windows 11 AMD64 (AMD Ryzen 3 3200G, Rust `1.100.1`), single-threaded, using `std::hint::black_box` over 1,000,000 iterations per workload.

Note: these benchmarks exercise the runtime bit-by-bit `SignalSpec` codec (not specialized codegen constants), so Motorola sawtooth stepping is visibly slower than Intel linear shifts.

## Reproduce

```bash
cargo build --release -j 2 --bin canframe
./target/release/canframe bench --frames 1000000
```

## Summary

| Workload | Encode Time | Encode Throughput | Encode ns/frame | Decode Time | Decode Throughput | Decode ns/frame |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| Intel 8 B (3 signals) | 153.01 ms | 6,535,469 frames/s | 153.0 ns | 51.09 ms | 19,574,835 frames/s | 51.1 ns |
| Motorola 8 B (3 signals) | 313.49 ms | 3,189,941 frames/s | 313.5 ns | 209.47 ms | 4,773,990 frames/s | 209.5 ns |
| CAN-FD 64 B (5 mixed signals) | 341.89 ms | 2,924,898 frames/s | 341.9 ns | 169.39 ms | 5,903,383 frames/s | 169.4 ns |

## Raw CLI Output

```text
canframe benchmark (1000000 frames per workload)
  Intel 8B (3 signals)           encode: 153.01 ms (   6535469 frames/s,  153.0 ns/frame) | decode:  51.09 ms (  19574835 frames/s,   51.1 ns/frame)
  Motorola 8B (3 signals)        encode: 313.49 ms (   3189941 frames/s,  313.5 ns/frame) | decode: 209.47 ms (   4773990 frames/s,  209.5 ns/frame)
  CAN-FD 64B (5 mixed signals)   encode: 341.89 ms (   2924898 frames/s,  341.9 ns/frame) | decode: 169.39 ms (   5903383 frames/s,  169.4 ns/frame)
```
