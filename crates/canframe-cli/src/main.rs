//! CLI entrypoint for `canframe`: `inspect`, `decode`, `codegen`, and `bench`.

use std::fmt;
use std::fs::{self, File};
use std::hint::black_box;
use std::io::{self, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use canframe::{decode_physical, encode_physical_clamped, ByteOrder, SignalSpec, ValueType};
use canframe_cli::candump::{DecodedFrame, LogDecoder};
use canframe_cli::codegen::generate_rust;
use canframe_cli::dbc::{DbcByteOrder, DbcDatabase, DbcSignal, DbcValueType};
use clap::{Parser, Subcommand};
use serde::ser::{SerializeSeq, Serializer};

#[derive(Debug, Parser)]
#[command(
    name = "canframe",
    version,
    about = "DBC parser, no_std Rust code generator, SocketCAN candump decoder, and CAN benchmark"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[allow(clippy::doc_markdown)]
#[derive(Debug, Subcommand)]
enum Commands {
    /// Inspect messages, signals, and bit layout in a DBC file.
    Inspect {
        #[arg(long)]
        dbc: PathBuf,
    },
    /// Decode a SocketCAN candump log into physical signal values.
    Decode {
        #[arg(long)]
        dbc: PathBuf,
        #[arg(long)]
        log: PathBuf,
        /// Write a JSON array instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Generate standalone no_std Rust codecs from a DBC file.
    Codegen {
        #[arg(long)]
        dbc: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Benchmark Intel 8 B, Motorola 8 B, and CAN-FD 64 B encode/decode throughput.
    Bench {
        #[arg(long, default_value_t = 1_000_000)]
        frames: usize,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let mut out = BufWriter::with_capacity(1 << 16, io::stdout().lock());
    let result = match cli.command {
        Commands::Inspect { dbc } => run_inspect(&mut out, &dbc),
        Commands::Decode { dbc, log, json } => run_decode(&mut out, &dbc, &log, json),
        Commands::Codegen { dbc, out: path } => run_codegen(&mut out, &dbc, path.as_deref()),
        Commands::Bench { frames } => run_bench(&mut out, frames).map_err(Into::into),
    };
    match result {
        // The reader of a pipe has seen enough, for example `head`.
        Err(error) if is_closed_pipe(&error) => Ok(()),
        result => result,
    }
}

fn is_closed_pipe(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<io::Error>()
        .is_some_and(|error| error.kind() == io::ErrorKind::BrokenPipe)
}

/// Shows very large and very small numbers with an exponent instead of hundreds of digits.
struct Number(f64);

impl fmt::Display for Number {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let size = self.0.abs();
        if size >= 1e21 || (size > 0.0 && size < 1e-7) {
            write!(f, "{:e}", self.0)
        } else {
            write!(f, "{}", self.0)
        }
    }
}

fn load_dbc(path: &Path) -> Result<DbcDatabase> {
    let bytes = fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
    DbcDatabase::parse_bytes(&bytes).with_context(|| format!("failed to parse {}", path.display()))
}

fn run_inspect(out: &mut impl Write, dbc_path: &Path) -> Result<()> {
    let db = load_dbc(dbc_path)?;
    writeln!(
        out,
        "DBC version: {} ({} messages)",
        db.version.as_deref().unwrap_or("unspecified"),
        db.messages.len()
    )?;
    for msg in &db.messages {
        let kind = if msg.is_extended { "EXT" } else { "STD" };
        writeln!(
            out,
            "\nBO_ 0x{:X} ({kind}) {} — {} bytes, TX={}",
            msg.raw_id, msg.name, msg.dlc, msg.transmitter
        )?;
        for sig in &msg.signals {
            let order = match sig.byte_order {
                DbcByteOrder::Intel => "Intel@1",
                DbcByteOrder::Motorola => "Motorola@0",
            };
            let sign = match sig.value_type {
                DbcValueType::Unsigned => "u",
                DbcValueType::Signed => "i",
                DbcValueType::Float32 => "f32",
                DbcValueType::Float64 => "f64",
            };
            writeln!(
                out,
                "  {:<20} start={:<3} len={:<2} {:<10} ({sign}) scale={} offset={} [{}|{}] \"{}\"{}",
                sig.name,
                sig.start_bit,
                sig.length,
                order,
                Number(sig.factor),
                Number(sig.offset),
                Number(sig.min),
                Number(sig.max),
                sig.unit,
                describe_multiplexing(sig)
            )?;
        }
    }
    out.flush()?;
    Ok(())
}

/// For example ` selector` or ` if Mode=1,4-7`; nothing for a plain signal.
fn describe_multiplexing(sig: &DbcSignal) -> String {
    let selector = if sig.is_selector { " selector" } else { "" };
    let condition = sig.multiplexing.as_ref().map_or_else(String::new, |m| {
        format!(" if {}={}", m.selector, m.values("-", ","))
    });
    format!("{selector}{condition}")
}

fn run_decode(out: &mut impl Write, dbc_path: &Path, log_path: &Path, json: bool) -> Result<()> {
    let db = load_dbc(dbc_path)?;
    let failed_to_read = || format!("failed to read {}", log_path.display());
    let log = File::open(log_path).with_context(failed_to_read)?;
    let mut decoder = LogDecoder::new(&db, BufReader::new(log));
    if json {
        let mut serializer = serde_json::Serializer::pretty(&mut *out);
        let mut list = serializer.serialize_seq(None).map_err(io::Error::from)?;
        for frame in decoder.by_ref() {
            let frame = frame.with_context(failed_to_read)?;
            list.serialize_element(&frame).map_err(io::Error::from)?;
        }
        list.end().map_err(io::Error::from)?;
        writeln!(out)?;
    } else {
        for frame in decoder.by_ref() {
            write_frame(out, &frame.with_context(failed_to_read)?)?;
        }
    }
    out.flush()?;

    let skipped = decoder.skipped();
    if let Some(first) = skipped.first_unknown_line {
        let count = skipped.unknown_lines;
        eprintln!("note: lines that are no candump frame: {count}, the first is line {first}");
    }
    if skipped.unknown_ids > 0 {
        let count = skipped.unknown_ids;
        eprintln!("note: frames with an ID that is not in the DBC file: {count}");
    }
    Ok(())
}

fn write_frame(out: &mut impl Write, frame: &DecodedFrame) -> io::Result<()> {
    match frame.timestamp {
        Some(seconds) => write!(out, "{seconds:.6}")?,
        None => write!(out, "-")?,
    }
    let DecodedFrame {
        interface,
        id_hex,
        message,
        signals,
        ..
    } = frame;
    writeln!(out, " {interface} {message} ({id_hex})")?;
    for (name, value) in signals {
        writeln!(out, "  {name:<20} = {}", Number(*value))?;
    }
    Ok(())
}

fn run_codegen(out: &mut impl Write, dbc_path: &Path, out_path: Option<&Path>) -> Result<()> {
    let db = load_dbc(dbc_path)?;
    let code = generate_rust(&db);
    if let Some(path) = out_path {
        fs::write(path, code).with_context(|| format!("failed to write {}", path.display()))?;
        writeln!(out, "wrote {}", path.display())?;
    } else {
        out.write_all(code.as_bytes())?;
    }
    out.flush()?;
    Ok(())
}

#[allow(clippy::cast_precision_loss, clippy::too_many_lines)]
fn run_bench(out: &mut impl Write, frames: usize) -> io::Result<()> {
    let intel_specs = [
        SignalSpec {
            start_bit: 0,
            length: 16,
            byte_order: ByteOrder::Intel,
            value_type: ValueType::Signed,
            factor: 0.5,
            offset: 0.0,
            min: -16384.0,
            max: 16383.5,
        },
        SignalSpec {
            start_bit: 16,
            length: 12,
            byte_order: ByteOrder::Intel,
            value_type: ValueType::Signed,
            factor: 0.1,
            offset: 0.0,
            min: -204.8,
            max: 204.7,
        },
        SignalSpec {
            start_bit: 28,
            length: 8,
            byte_order: ByteOrder::Intel,
            value_type: ValueType::Unsigned,
            factor: 1.0,
            offset: -40.0,
            min: -40.0,
            max: 215.0,
        },
    ];

    let moto_specs = [
        SignalSpec {
            start_bit: 7,
            length: 16,
            byte_order: ByteOrder::Motorola,
            value_type: ValueType::Unsigned,
            factor: 0.01,
            offset: 0.0,
            min: 0.0,
            max: 655.35,
        },
        SignalSpec {
            start_bit: 23,
            length: 16,
            byte_order: ByteOrder::Motorola,
            value_type: ValueType::Signed,
            factor: 0.05,
            offset: 0.0,
            min: -1638.4,
            max: 1638.35,
        },
        SignalSpec {
            start_bit: 39,
            length: 8,
            byte_order: ByteOrder::Motorola,
            value_type: ValueType::Unsigned,
            factor: 0.5,
            offset: 0.0,
            min: 0.0,
            max: 100.0,
        },
    ];

    let fd_specs = [
        intel_specs[0],
        intel_specs[1],
        SignalSpec {
            start_bit: 160,
            length: 24,
            byte_order: ByteOrder::Intel,
            value_type: ValueType::Unsigned,
            factor: 0.001,
            offset: 0.0,
            min: 0.0,
            max: 16777.0,
        },
        SignalSpec {
            start_bit: 303,
            length: 16,
            byte_order: ByteOrder::Motorola,
            value_type: ValueType::Signed,
            factor: 0.1,
            offset: 0.0,
            min: -3276.8,
            max: 3276.7,
        },
        SignalSpec {
            start_bit: 480,
            length: 12,
            byte_order: ByteOrder::Intel,
            value_type: ValueType::Unsigned,
            factor: 0.25,
            offset: 0.0,
            min: 0.0,
            max: 1023.75,
        },
    ];

    writeln!(out, "canframe benchmark ({frames} frames per workload)")?;
    bench_profile(
        out,
        "Intel 8B (3 signals)",
        frames,
        &mut [0_u8; 8],
        &intel_specs,
        &[3000.0, -12.5, 55.0],
    )?;
    bench_profile(
        out,
        "Motorola 8B (3 signals)",
        frames,
        &mut [0_u8; 8],
        &moto_specs,
        &[48.25, -15.5, 82.0],
    )?;
    bench_profile(
        out,
        "CAN-FD 64B (5 mixed signals)",
        frames,
        &mut [0_u8; 64],
        &fd_specs,
        &[3000.0, -12.5, 123.456, -42.1, 250.5],
    )
}

#[allow(clippy::cast_precision_loss)]
fn bench_profile(
    out: &mut impl Write,
    label: &str,
    frames: usize,
    buf: &mut [u8],
    specs: &[SignalSpec],
    values: &[f64],
) -> io::Result<()> {
    let t_enc = Instant::now();
    for i in 0..frames {
        let delta = (i & 7) as f64;
        for (spec, &base) in specs.iter().zip(values.iter()) {
            let _ = encode_physical_clamped(
                black_box(&mut *buf),
                black_box(spec),
                black_box(base + delta * 0.1),
            );
        }
    }
    let enc_secs = t_enc.elapsed().as_secs_f64();
    let enc_millis = enc_secs * 1_000.0;
    let enc_fps = (frames as f64) / enc_secs.max(1e-9);
    let enc_nanos = (enc_secs * 1e9) / (frames as f64).max(1.0);

    let mut acc = 0.0_f64;
    let t_dec = Instant::now();
    for _ in 0..frames {
        for spec in specs {
            if let Ok(v) = decode_physical(black_box(&*buf), black_box(spec)) {
                acc += v;
            }
        }
    }
    let dec_secs = t_dec.elapsed().as_secs_f64();
    let dec_millis = dec_secs * 1_000.0;
    let dec_fps = (frames as f64) / dec_secs.max(1e-9);
    let dec_nanos = (dec_secs * 1e9) / (frames as f64).max(1.0);
    black_box(acc);

    writeln!(
        out,
        "  {label:<30} encode: {enc_millis:6.2} ms ({enc_fps:10.0} frames/s, {enc_nanos:6.1} ns/frame) | decode: {dec_millis:6.2} ms ({dec_fps:10.0} frames/s, {dec_nanos:6.1} ns/frame)"
    )?;
    out.flush()
}
