//! Zero-allocation Intel and Motorola sawtooth bit-packing primitives.

use crate::frame::{sign_extend, ByteOrder, CodecError, SignalSpec, ValueType};

/// Returns the `(byte_index, bit_in_byte)` position for bit step `step` (`0..length`)
/// of a signal starting at `start_bit`.
///
/// - For [`ByteOrder::Intel`], `step = 0` is the signal's LSB at `start_bit`.
/// - For [`ByteOrder::Motorola`], `step = 0` is the signal's MSB at `start_bit` and steps
///   follow Vector `DBC` sawtooth ordering (`bit 0` jumps to `byte + 1, bit 7`).
#[allow(clippy::cast_possible_truncation)]
#[must_use]
pub const fn bit_position(start_bit: u16, step: u8, order: ByteOrder) -> (usize, u8) {
    match order {
        ByteOrder::Intel => {
            let pos = start_bit as usize + step as usize;
            (pos / 8, (pos % 8) as u8)
        }
        ByteOrder::Motorola => {
            let mut byte = (start_bit / 8) as usize;
            let mut bit = (start_bit % 8) as u8;
            let mut remaining = step;
            while remaining > 0 {
                if bit == 0 {
                    byte += 1;
                    bit = 7;
                } else {
                    bit -= 1;
                }
                remaining -= 1;
            }
            (byte, bit)
        }
    }
}

/// Extracts an unsigned raw integer (`1..=64` bits) from `data` without heap allocation.
///
/// # Errors
/// Returns [`CodecError::InvalidBitLength`] when `length` is outside `1..=64`, or
/// [`CodecError::OutOfBounds`] when any signal bit lies outside `data`.
pub fn unpack_raw(
    data: &[u8],
    start_bit: u16,
    length: u8,
    order: ByteOrder,
) -> Result<u64, CodecError> {
    if length == 0 || length > 64 {
        return Err(CodecError::InvalidBitLength { length });
    }
    let mut out = 0_u64;
    for step in 0..length {
        let (byte_idx, bit_idx) = bit_position(start_bit, step, order);
        let byte = *data.get(byte_idx).ok_or(CodecError::OutOfBounds {
            byte: byte_idx,
            payload_len: data.len(),
        })?;
        let bit_val = u64::from((byte >> bit_idx) & 1);
        let target_shift = match order {
            ByteOrder::Intel => step,
            ByteOrder::Motorola => length - 1 - step,
        };
        out |= bit_val << target_shift;
    }
    Ok(out)
}

/// Extracts a sign-extended `i64` raw integer (`1..=64` bits) from `data`.
///
/// # Errors
/// Returns [`CodecError::InvalidBitLength`] or [`CodecError::OutOfBounds`] on invalid geometry.
pub fn unpack_signed(
    data: &[u8],
    start_bit: u16,
    length: u8,
    order: ByteOrder,
) -> Result<i64, CodecError> {
    let raw = unpack_raw(data, start_bit, length, order)?;
    Ok(sign_extend(raw, length))
}

/// Packs the lower `length` bits of `raw` into `data`, preserving all unrelated bits.
///
/// # Errors
/// Returns [`CodecError::InvalidBitLength`] when `length` is outside `1..=64`, or
/// [`CodecError::OutOfBounds`] when any signal bit lies outside `data`, which then stays as it is.
pub fn pack_raw(
    data: &mut [u8],
    start_bit: u16,
    length: u8,
    order: ByteOrder,
    raw: u64,
) -> Result<(), CodecError> {
    if length == 0 || length > 64 {
        return Err(CodecError::InvalidBitLength { length });
    }
    let payload_len = data.len();
    let outside = |byte| CodecError::OutOfBounds { byte, payload_len };
    // Checked before the first write, so that a signal is written as a whole or not at all.
    let (last_byte, _) = bit_position(start_bit, length - 1, order);
    if last_byte >= payload_len {
        return Err(outside(payload_len.max(usize::from(start_bit / 8))));
    }
    for step in 0..length {
        let (byte_idx, bit_idx) = bit_position(start_bit, step, order);
        let byte = data.get_mut(byte_idx).ok_or(outside(byte_idx))?;
        let src_shift = match order {
            ByteOrder::Intel => step,
            ByteOrder::Motorola => length - 1 - step,
        };
        let mask = 1_u8 << bit_idx;
        if ((raw >> src_shift) & 1) != 0 {
            *byte |= mask;
        } else {
            *byte &= !mask;
        }
    }
    Ok(())
}

/// Decodes `spec` from `data` into a physical `f64` value (`raw * factor + offset`).
///
/// Integer signals are read as unsigned or two's-complement; float signals as IEEE 754 bits.
///
/// # Errors
/// Returns [`CodecError`] when signal geometry is invalid or out of bounds, or when a float
/// signal is not exactly 32 ([`ValueType::Float32`]) or 64 ([`ValueType::Float64`]) bits long.
pub fn decode_physical(data: &[u8], spec: &SignalSpec) -> Result<f64, CodecError> {
    spec.check_length()?;
    let raw = unpack_raw(data, spec.start_bit, spec.length, spec.byte_order)?;
    Ok(spec.raw_to_physical(raw))
}

/// Encodes a physical `f64` value into `data` after strict range checking against `spec.length`.
///
/// Integer signals round to the nearest raw step; float signals store the scaled value as is
/// (narrowed to `f32` for [`ValueType::Float32`]).
///
/// # Errors
/// Returns [`CodecError::ZeroScaleFactor`] if `spec` has no usable scale,
/// [`CodecError::ValueOutOfRange`] if the signal cannot hold `value`, or geometry errors. NaN and
/// infinity are always out of range, also for float signals.
pub fn encode_physical(data: &mut [u8], spec: &SignalSpec, value: f64) -> Result<(), CodecError> {
    let scaled = to_raw_scale(spec, value)?;
    let raw = encode_raw_checked(scaled, spec.length, spec.value_type)?;
    pack_raw(data, spec.start_bit, spec.length, spec.byte_order, raw)
}

/// Encodes a physical `f64` value into `data`, saturating to the signal's representable range.
///
/// # Errors
/// Returns [`CodecError::ZeroScaleFactor`] if `spec` has no usable scale,
/// [`CodecError::ValueOutOfRange`] if `value` is NaN or infinite, or geometry errors.
pub fn encode_physical_clamped(
    data: &mut [u8],
    spec: &SignalSpec,
    value: f64,
) -> Result<(), CodecError> {
    let scaled = to_raw_scale(spec, value)?;
    let raw = encode_raw_clamped(scaled, spec.length, spec.value_type);
    pack_raw(data, spec.start_bit, spec.length, spec.byte_order, raw)
}

/// Undoes factor and offset. The result is not rounded yet.
fn to_raw_scale(spec: &SignalSpec, value: f64) -> Result<f64, CodecError> {
    spec.check_length()?;
    if spec.factor == 0.0 || !spec.factor.is_finite() || !spec.offset.is_finite() {
        return Err(CodecError::ZeroScaleFactor);
    }
    if !value.is_finite() {
        return Err(CodecError::ValueOutOfRange);
    }
    Ok((value - spec.offset) / spec.factor)
}

/// `no_std`-compatible round-to-nearest (ties away from zero), matching `f64::round`.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn round_nearest(x: f64) -> f64 {
    if x >= 0.0 {
        let floor = x as i128 as f64;
        if x - floor >= 0.5 {
            floor + 1.0
        } else {
            floor
        }
    } else {
        let ceil = x as i128 as f64;
        if ceil - x >= 0.5 {
            ceil - 1.0
        } else {
            ceil
        }
    }
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]
fn encode_raw_checked(scaled: f64, length: u8, value_type: ValueType) -> Result<u64, CodecError> {
    match value_type {
        ValueType::Unsigned => {
            let scaled = round_nearest(scaled);
            if scaled < 0.0 {
                return Err(CodecError::ValueOutOfRange);
            }
            let max_u = if length == 64 {
                u64::MAX
            } else {
                (1_u64 << length) - 1
            };
            let v = scaled as u128;
            if v > u128::from(max_u) {
                return Err(CodecError::ValueOutOfRange);
            }
            Ok(v as u64)
        }
        ValueType::Signed => {
            let scaled = round_nearest(scaled);
            // An `f64` holds 2^(length - 1) exactly. The largest value is one less, and from 55 bits
            // on it would be rounded up to that number.
            let limit = (1_u64 << (length - 1)) as f64;
            if !(-limit..limit).contains(&scaled) {
                return Err(CodecError::ValueOutOfRange);
            }
            let v = scaled as i64;
            Ok(u64::from_le_bytes(v.to_le_bytes()) & width_mask(length))
        }
        ValueType::Float32 => {
            // `as f32` rounds to the nearest `f32`; anything past `f32::MAX` becomes infinite.
            let narrowed = scaled as f32;
            if !narrowed.is_finite() {
                return Err(CodecError::ValueOutOfRange);
            }
            Ok(u64::from(narrowed.to_bits()))
        }
        ValueType::Float64 => {
            if !scaled.is_finite() {
                return Err(CodecError::ValueOutOfRange);
            }
            Ok(scaled.to_bits())
        }
    }
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]
fn encode_raw_clamped(scaled: f64, length: u8, value_type: ValueType) -> u64 {
    match value_type {
        ValueType::Unsigned => {
            let scaled = round_nearest(scaled);
            let max_u = width_mask(length);
            if scaled <= 0.0 {
                0
            } else if scaled >= max_u as f64 {
                max_u
            } else {
                scaled as u64
            }
        }
        ValueType::Signed => {
            let scaled = round_nearest(scaled);
            let (min_i, max_i) = signed_bounds(length);
            let clamped = if scaled <= min_i as f64 {
                min_i
            } else if scaled >= max_i as f64 {
                max_i
            } else {
                scaled as i64
            };
            u64::from_le_bytes(clamped.to_le_bytes()) & width_mask(length)
        }
        ValueType::Float32 => {
            let narrowed = scaled.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32;
            u64::from(narrowed.to_bits())
        }
        ValueType::Float64 => scaled.clamp(f64::MIN, f64::MAX).to_bits(),
    }
}

const fn width_mask(length: u8) -> u64 {
    if length >= 64 {
        u64::MAX
    } else {
        (1_u64 << length) - 1
    }
}

const fn signed_bounds(length: u8) -> (i64, i64) {
    if length >= 64 {
        (i64::MIN, i64::MAX)
    } else {
        let half = 1_i64 << (length - 1);
        (-half, half - 1)
    }
}
