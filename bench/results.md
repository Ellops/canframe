# Benchmark Results — `canframe`

Measured locally in `--release` mode on Windows 11 AMD64 (AMD Ryzen 3 3200G, Rust `1.100.1`), single-threaded, using `std::hint::black_box` over 1,000,000 iterations per workload.

Note: these benchmarks exercise the runtime bit-by-bit `SignalSpec` codec (not specialized codegen constants). The Motorola frame has 40 bits of signals, the Intel frame 36.

## Reproduce

```bash
cargo build --release -j 2 --bin canframe
./target/release/canframe bench --frames 1000000
```

## Summary

Nine runs on 2026-12-26, in ns per frame.

| Workload | Encode median | best to worst | Decode median | best to worst |
| :--- | ---: | ---: | ---: | ---: |
| Intel 8 B (3 signals) | 177.2 | 170.2 to 192.9 | 57.2 | 56.4 to 63.5 |
| Motorola 8 B (3 signals) | 182.0 | 171.4 to 199.7 | 85.1 | 81.8 to 119.3 |
| CAN-FD 64 B (5 mixed signals) | 334.5 | 316.4 to 433.5 | 144.6 | 135.2 to 174.3 |

The version before found the place of a Motorola bit in a loop, now it is one formula. In the same hour, run in turns with this one, that version took:

| Workload | Encode median | Decode median |
| :--- | ---: | ---: |
| Intel 8 B (3 signals) | 182.5 | 62.7 |
| Motorola 8 B (3 signals) | 407.7 | 237.7 |
| CAN-FD 64 B (5 mixed signals) | 423.8 | 211.2 |
