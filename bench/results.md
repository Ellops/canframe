# Benchmark Results — `canframe`

Measured locally in `--release` mode on Windows 11 AMD64 (AMD Ryzen 3 3200G, Rust `1.100.1`), single-threaded, using `std::hint::black_box` over 1,000,000 iterations per workload.

Note: these benchmarks exercise the runtime bit-by-bit `SignalSpec` codec (not specialized codegen constants), so Motorola sawtooth stepping is visibly slower than Intel linear shifts.

## Reproduce

```bash
cargo build --release -j 2 --bin canframe
./target/release/canframe bench --frames 1000000
```

## Summary

Nine runs on 2026-12-25, in ns per frame.

| Workload | Encode median | best to worst | Decode median | best to worst |
| :--- | ---: | ---: | ---: | ---: |
| Intel 8 B (3 signals) | 168.5 | 164.1 to 179.5 | 59.1 | 57.4 to 60.4 |
| Motorola 8 B (3 signals) | 379.2 | 360.6 to 413.4 | 225.1 | 220.0 to 262.4 |
| CAN-FD 64 B (5 mixed signals) | 393.3 | 386.9 to 399.3 | 199.3 | 194.1 to 218.3 |

An earlier version of this table came from a single run before float signals were added, and was 7 to 21 % faster (51.1, 209.5 and 169.4 ns for decoding).
