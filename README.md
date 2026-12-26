# canframe

Zero-allocation `#![no_std]`, zero-dependency `CAN` 2.0B / `CAN-FD` signal codec in Rust supporting both Intel (little-endian) and Motorola (big-endian sawtooth) Vector `DBC` bit ordering, paired with a CLI for `DBC` inspection, collision checking, `#![no_std]` Rust code generation, and Linux `SocketCAN` `candump` decoding.

`#![forbid(unsafe_code)]` across the entire workspace.

![canframe Intel 8B, Motorola 8B, and CAN-FD 64B encode/decode throughput across 1M frames](https://raw.githubusercontent.com/Ellops/canframe/main/docs/bench.png)

*Regenerate the chart with `python bench/plot.py`.*

## Features

- **Strict `#![no_std]` core (`crates/canframe`):** Zero runtime dependencies, zero heap allocations, builds cleanly for `thumbv7em-none-eabihf` (ARM Cortex-M) and `riscv32imc-unknown-none-elf` (ESP32-C3). Uses `core::error::Error` directly.
- **Intel & Motorola sawtooth bit packing:** Arbitrary offset and bit width (`1..=64`) across 8 B classic `CAN` and 64 B `CAN-FD` payloads, unsigned, two's-complement signed, and IEEE 754 `float` / `double` raw values, non-clobbering masked writes, strict & saturating physical scaling (`raw * factor + offset`).
- **Vector `DBC` parser & overlap validator (`canframe-cli::dbc`):** Parses `VERSION`, `BO_`, `SG_`, `CM_`, `SIG_VALTYPE_` (float and double signals) and `SG_MUL_VAL_` records and the long names in `BA_` with line-numbered errors, reads UTF-8 and Windows-1252 files, rejects out-of-frame signals and floats that are not 32 or 64 bits, and detects bit-level collisions across both Intel and Motorola layouts using the exact same `bit_position()` helper as the runtime codec.
- **No signal is lost without a word:** Whatever decides how a frame is decoded is read strictly. A typo such as `SG` for `SG_`, a missing quote, two messages with one ID or two signals with one name are errors. Comments and attributes may have mistakes, as they do in some files of real cars.
- **Multiplexed signals:** one or several selectors, selectors inside pages (`m2M`) and value ranges. A decoded frame shows only the signals that are in it. Signals may share bits if they can never be in the same frame. Files that leave it open which selector counts are refused.
- **`#![no_std]` Rust codegen (`canframe-cli::codegen`):** Generates typed structs with `ID`, `CAN_ID` (standard or extended), `DLC`, `*_SPEC` constants, `decode(&CanFrame)`, and `encode(&mut [u8])`. Every name becomes one that Rust accepts: `Type` -> `r#type`, `4WD` -> `_4_wd`, and `EngineSpeed` next to `Engine_Speed` -> `engine_speed2`. Multiplexed signals become `Option<f64>`, and `encode` writes the page that the selector chooses and leaves the other bits alone.
- **`SocketCAN` `candump` decoder (`canframe-cli::candump`):** Turns classic and `CAN-FD` frames into physical units as text or JSON. Reads the log file format (`123#HEX`, `123##0HEX`) and what `candump` prints to the screen (`123   [8]  11 22 ...`), one line at a time, so a log can have any size. Says how many lines were no frame, and how many frames have an ID that is not in the DBC file.

### Intel vs. Motorola Sawtooth Bit Order

- **Intel (`@1`, little-endian):** `start_bit` is the signal's least-significant bit (LSB); consecutive steps increment linearly (`bit + 1`, rolling into `byte + 1, bit 0`).
- **Motorola (`@0`, big-endian sawtooth):** `start_bit` is the signal's most-significant bit (MSB); each step moves downward within the byte (`bit - 1`), and stepping past `bit 0` jumps to `byte + 1, bit 7`.

## Install

```bash
cargo add canframe             # the codec, for firmware or a computer
cargo install canframe-cli     # the `canframe` program
```

## CLI Examples

Inspect the included original [`examples/motor_drive.dbc`](https://github.com/Ellops/canframe/blob/main/examples/motor_drive.dbc) (generic brushless motor controller + BMS telemetry):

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

### Multiplexed messages

In [`examples/multiplexed.dbc`](https://github.com/Ellops/canframe/blob/main/examples/multiplexed.dbc), `Page` decides what the other bytes mean:

```bash
canframe inspect --dbc examples/multiplexed.dbc
```

```text
BO_ 0x300 (STD) SensorPage — 8 bytes, TX=SENSOR
  Page                 start=0   len=4  Intel@1    (u) scale=1 offset=0 [0|15] "" selector
  Counter              start=4   len=4  Intel@1    (u) scale=1 offset=0 [0|15] ""
  Temperature          start=8   len=16 Intel@1    (i) scale=0.1 offset=0 [-40|125] "degC" if Page=0
  Humidity             start=24  len=8  Intel@1    (u) scale=0.5 offset=0 [0|100] "%" if Page=0,3-4
  Pressure             start=15  len=24 Motorola@0 (u) scale=0.01 offset=0 [0|1100] "hPa" if Page=1
  ...
```

The generated code for this file, `SensorPage::decode` and `encode`, is in [`crates/canframe-cli/tests/generated`](https://github.com/Ellops/canframe/blob/main/crates/canframe-cli/tests/generated/multiplexed.rs).

## Checked against other programs

**[cantools](https://github.com/cantools/cantools) 46.0.0**, a Python library, with 200 random frames of every message in two collections of DBC files: the ones for its own tests, and [opendbc](https://github.com/commaai/opendbc) (state of 2026-12-26) with files of real cars. Both programs show the same signals with the same values.

| | cantools | opendbc |
| :--- | ---: | ---: |
| Files | 91 | 118 |
| Files that canframe reads | 87 | 93 |
| Frames compared | 76,207 | 504,249 |
| Values compared | 173,705 | 3,825,800 |
| Differences | 0 | 0 |

- canframe refuses the other 29 files, and so does cantools. In most of them signals overlap or do not fit into their frame, or a message ID is too large.
- Another 3,344 random frames had a selector value that belongs to no signal. There cantools reports an error, and canframe shows the signals that are always present.
- The generated code of all 180 files compiles without a warning. For 157 of them it also ran next to the decoder: 204,674 values, all the same.

**[candump](https://github.com/linux-can/can-utils)**: its own print functions wrote random frames in the log file format and in the screen format with different options. canframe read all 1,055,874 lines back exactly.

## Benchmarks

Measured in `--release` on Windows 11 AMD64 (Ryzen 3 3200G, Rust `1.100.1`), single-threaded, 1,000,000 frames per workload via `std::hint::black_box`, median of 9 runs on 2026-12-26. The best and worst runs are in [`bench/results.md`](https://github.com/Ellops/canframe/blob/main/bench/results.md).

| Workload | Encode | Decode |
| :--- | ---: | ---: |
| Intel 8 B (3 signals) | 5.64M frames/s (177.2 ns/frame) | 17.48M frames/s (57.2 ns/frame) |
| Motorola 8 B (3 signals) | 5.49M frames/s (182.0 ns/frame) | 11.75M frames/s (85.1 ns/frame) |
| CAN-FD 64 B (5 mixed signals) | 2.99M frames/s (334.5 ns/frame) | 6.92M frames/s (144.6 ns/frame) |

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
cargo check -p canframe --target thumbv7em-none-eabihf -j 2
cargo check -p canframe --target riscv32imc-unknown-none-elf -j 2
```

Tests cover known Intel/Motorola vectors, `CAN-FD` 64-byte signed round-trips, non-clobbering neighboring writes, `DLC` mapping, `proptest` round-trips across arbitrary bit offsets/widths `1..=64` for both byte orders, IEEE 754 float/double signals (known vectors and a `proptest` round-trip of random finite `f32` values), `DBC` overlap & out-of-frame rejection, records in unusual spelling and damaged files, multiplexing, `candump` decoding, what the program writes and how it ends, and generated code that is compiled into the tests and has to agree with the decoder on random frames.

## Limits

- **DBC subset:** Value tables (`VAL_`), attributes other than the long names of messages and signals (`BA_`) and node lists (`BU_`) are not read.
- **IDs are compared as they are:** The parts of a J1939 ID, such as the sender, are not told apart. A DBC file can have messages of more than 64 bytes, which J1939 sends in several frames, but `decode` does not put them together.
- **Some options of `candump`** give lines that count as no frame: dates (`-tA`), colors (`-c`), binary digits (`-i`) and swapped bytes (`-S`). CAN XL frames do as well.
- **Selectors are compared as unsigned numbers**, before sign and scaling, because the page numbers in a DBC file have no sign.
- **Floating-point scaling precision:** Physical scaling uses `f64`, which loses integer exactness beyond 53 bits for 64-bit raw signals.
- **`no_std` rounding helper:** To stay zero-dependency without `libm`, `round_nearest` casts via `i128` (ties away from zero), saturating extreme values outside `i128` range.
- **Bit-by-bit codec:** Runtime `pack_raw`/`unpack_raw` iterates one bit at a time rather than emitting byte-aligned fast paths (adequate for millions of frames/s on desktop and high-rate control loops on MCUs).

## License

MIT — Copyright (c) 2026 Ewerton Vasconcelos Lopes
