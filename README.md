# canframe

Zero-allocation `#![no_std]`, zero-dependency `CAN` 2.0B / `CAN-FD` signal codec in Rust supporting both Intel (little-endian) and Motorola (big-endian sawtooth) Vector `DBC` bit ordering, paired with a CLI for `DBC` inspection, collision checking, `#![no_std]` Rust code generation, and Linux `SocketCAN` `candump` decoding.

`#![forbid(unsafe_code)]` across the entire workspace.

![canframe Intel 8B, Motorola 8B, and CAN-FD 64B encode/decode throughput across 1M frames](docs/bench.png)

*Regenerate the chart with `python bench/plot.py`.*

## Features

- **Strict `#![no_std]` core (`crates/canframe`):** Zero runtime dependencies, zero heap allocations, builds cleanly for `thumbv7em-none-eabihf` (ARM Cortex-M) and `riscv32imc-unknown-none-elf` (ESP32-C3). Uses `core::error::Error` directly.
- **Intel & Motorola sawtooth bit packing:** Arbitrary offset and bit width (`1..=64`) across 8 B classic `CAN` and 64 B `CAN-FD` payloads, unsigned, two's-complement signed, and IEEE 754 `float` / `double` raw values, non-clobbering masked writes, strict & saturating physical scaling (`raw * factor + offset`).
- **Vector `DBC` parser & overlap validator (`canframe-cli::dbc`):** Parses `VERSION`, `BO_`, `SG_`, `CM_`, and `SIG_VALTYPE_` (float and double signals) records with line-numbered errors, rejects out-of-frame signals and floats that are not 32 or 64 bits, and detects bit-level collisions across both Intel and Motorola layouts using the exact same `bit_position()` helper as the runtime codec.
- **`#![no_std]` Rust codegen (`canframe-cli::codegen`):** Generates typed structs with `ID`, `DLC`, `*_SPEC` constants, `decode(&CanFrame)`, and `encode(&mut [u8])`. Signals named after a Rust keyword become raw identifiers (`Type` -> `r#type`).
- **`SocketCAN` `candump` decoder (`canframe-cli::candump`):** Parses classic (`123#HEX`) and `CAN-FD` (`123##0HEX`) log lines into physical units as text or JSON.

### Intel vs. Motorola Sawtooth Bit Order

- **Intel (`@1`, little-endian):** `start_bit` is the signal's least-significant bit (LSB); consecutive steps increment linearly (`bit + 1`, rolling into `byte + 1, bit 0`).
- **Motorola (`@0`, big-endian sawtooth):** `start_bit` is the signal's most-significant bit (MSB); each step moves downward within the byte (`bit - 1`), and stepping past `bit 0` jumps to `byte + 1, bit 7`.

## Install

```bash
cargo add canframe            # the codec, for firmware or a computer
cargo install canframe-cli    # the `canframe` program
```

## CLI Examples

Inspect the included original [`examples/motor_drive.dbc`](examples/motor_drive.dbc) (generic brushless motor controller + BMS telemetry):

```bash
cargo run --release --bin canframe -- inspect --dbc examples/motor_drive.dbc
cargo run --release --bin canframe -- decode --dbc examples/motor_drive.dbc --log examples/sample.candump --json
cargo run --release --bin canframe -- codegen --dbc examples/motor_drive.dbc --out src/generated_can.rs
```

Sample `decode --json` output:

```json
[
  {
    "timestamp": 1700000001.1,
    "interface": "can0",
    "id_hex": "0x100",
    "message": "MotorTelemetry",
    "signals": {
      "ControllerTempC": 55.0,
      "Enabled": 1.0,
      "FaultCode": 2.0,
      "MotorSpeedRpm": 3000.0,
      "PhaseCurrentA": -12.5
    }
  }
]
```

## Benchmarks

Measured in `--release` on Windows 11 AMD64 (Ryzen 3 3200G, Rust `1.100.1`), single-threaded, 1,000,000 frames per workload via `std::hint::black_box`. Full raw output is in [`bench/results.md`](bench/results.md).

| Workload | Encode | Decode |
| :--- | ---: | ---: |
| Intel 8 B (3 signals) | 6,535,469 frames/s (153.0 ns/frame) | 19,574,835 frames/s (51.1 ns/frame) |
| Motorola 8 B (3 signals) | 3,189,941 frames/s (313.5 ns/frame) | 4,773,990 frames/s (209.5 ns/frame) |
| CAN-FD 64 B (5 mixed signals) | 2,924,898 frames/s (341.9 ns/frame) | 5,903,383 frames/s (169.4 ns/frame) |

Reproduce:

```bash
cargo build --release -j 2 --bin canframe
./target/release/canframe bench --frames 1000000
```

## Verification

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -j 2 -- -D warnings
cargo test --workspace -j 2
cargo check -p canframe --no-default-features --target thumbv7em-none-eabihf -j 2
cargo check -p canframe --no-default-features --target riscv32imc-unknown-none-elf -j 2
```

Tests cover known Intel/Motorola vectors, `CAN-FD` 64-byte signed round-trips, non-clobbering neighboring writes, `DLC` mapping, `proptest` round-trips across arbitrary bit offsets/widths `1..=64` for both byte orders, IEEE 754 float/double signals (known vectors and a `proptest` round-trip of random finite `f32` values), `DBC` overlap & out-of-frame rejection, `candump` decoding, and codegen output checks.

## Limits

- **DBC subset:** Parses `VERSION`, `BO_`, `SG_`, `CM_`, and `SIG_VALTYPE_` records only. Files with multiplexed signals (`M` / `m0`) are rejected with a line-numbered error. Value tables (`VAL_`), attributes (`BA_`), and node/receiver graphs (`BU_`) are not yet supported, so names longer than 32 characters keep the short form written in `SG_` / `BO_` instead of the full `SystemSignalLongSymbol` name.
- **Floating-point scaling precision:** Physical scaling uses `f64`, which loses integer exactness beyond 53 bits for 64-bit raw signals.
- **`no_std` rounding helper:** To stay zero-dependency without `libm`, `round_nearest` casts via `i128` (ties away from zero), saturating extreme values outside `i128` range.
- **Bit-by-bit codec:** Runtime `pack_raw`/`unpack_raw` iterates one bit at a time rather than emitting byte-aligned fast paths (adequate for millions of frames/s on desktop and high-rate control loops on MCUs, though specialized shifts would be faster for Motorola fields).

## License

MIT — Copyright (c) 2026 Ewerton Vasconcelos Lopes
