//! `CAN` 2.0B / `CAN-FD` frame representation and signal metadata descriptors (`no_std`, zero-alloc).

use core::fmt;

/// Byte order of a signal inside a `CAN` payload (`Vector DBC` conventions).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteOrder {
    /// Little-endian (`DBC` `@1`): `start_bit` is the LSB; bit index increments monotonically.
    Intel,
    /// Big-endian (`DBC` `@0`): `start_bit` is the MSB; bit index follows sawtooth byte order.
    Motorola,
}

/// How a signal's raw bits are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueType {
    /// Unsigned integer (`DBC` `+`).
    Unsigned,
    /// Two's-complement signed integer (`DBC` `-`).
    Signed,
    /// IEEE 754 single-precision float, 32 bits (`DBC` `SIG_VALTYPE_ ... : 1`).
    Float32,
    /// IEEE 754 double-precision float, 64 bits (`DBC` `SIG_VALTYPE_ ... : 2`).
    Float64,
}

impl ValueType {
    /// Bit length a float signal must have (`32` or `64`); `None` for integer types.
    #[must_use]
    pub const fn float_bits(self) -> Option<u8> {
        match self {
            Self::Unsigned | Self::Signed => None,
            Self::Float32 => Some(32),
            Self::Float64 => Some(64),
        }
    }
}

/// `CAN` arbitration identifier (11-bit standard or 29-bit extended).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CanId {
    /// 11-bit base frame format identifier (`0x000..=0x7FF`).
    Standard(u16),
    /// 29-bit extended frame format identifier (`0x0000_0000..=0x1FFF_FFFF`).
    Extended(u32),
}

impl CanId {
    /// Constructs a validated 11-bit standard identifier.
    ///
    /// # Errors
    /// Returns [`CodecError::InvalidCanId`] if `raw > 0x7FF`.
    pub const fn standard(raw: u16) -> Result<Self, CodecError> {
        if raw <= 0x7FF {
            Ok(Self::Standard(raw))
        } else {
            Err(CodecError::InvalidCanId { raw: raw as u32 })
        }
    }

    /// Constructs a validated 29-bit extended identifier.
    ///
    /// # Errors
    /// Returns [`CodecError::InvalidCanId`] if `raw > 0x1FFF_FFFF`.
    pub const fn extended(raw: u32) -> Result<Self, CodecError> {
        if raw <= 0x1FFF_FFFF {
            Ok(Self::Extended(raw))
        } else {
            Err(CodecError::InvalidCanId { raw })
        }
    }

    /// Returns the numeric arbitration ID value without the extended flag bit.
    #[must_use]
    pub const fn raw(self) -> u32 {
        match self {
            Self::Standard(id) => id as u32,
            Self::Extended(id) => id,
        }
    }

    /// Returns `true` for 29-bit extended identifiers.
    #[must_use]
    pub const fn is_extended(self) -> bool {
        matches!(self, Self::Extended(_))
    }
}

/// Fixed-capacity `CAN` 2.0B (up to 8 B) or `CAN-FD` (up to 64 B) frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CanFrame {
    pub id: CanId,
    pub len: u8,
    pub is_fd: bool,
    pub data: [u8; 64],
}

impl CanFrame {
    /// Creates a frame from a payload slice (up to 8 B for classic `CAN`, 64 B for `CAN-FD`).
    ///
    /// `CAN-FD` has no frames of some lengths, such as 13 B. They are accepted here;
    /// [`len_to_dlc`] tells whether a length can be sent.
    ///
    /// # Errors
    /// Returns [`CodecError::InvalidFrameLength`] if `payload` exceeds the frame format limit.
    pub fn new(id: CanId, payload: &[u8], is_fd: bool) -> Result<Self, CodecError> {
        let max_len = if is_fd { 64 } else { 8 };
        if payload.len() > max_len {
            return Err(CodecError::InvalidFrameLength {
                len: payload.len(),
                max: max_len,
            });
        }
        let mut data = [0_u8; 64];
        data[..payload.len()].copy_from_slice(payload);
        let len = u8::try_from(payload.len()).map_err(|_| CodecError::InvalidFrameLength {
            len: payload.len(),
            max: max_len,
        })?;
        Ok(Self {
            id,
            len,
            is_fd,
            data,
        })
    }

    /// Returns the active payload slice: the first `len` bytes, or all 64 if `len` is larger.
    #[must_use]
    pub fn payload(&self) -> &[u8] {
        &self.data[..usize::from(self.len).min(64)]
    }

    /// Returns the mutable active payload slice, as long as [`payload`](Self::payload).
    #[must_use]
    pub fn payload_mut(&mut self) -> &mut [u8] {
        &mut self.data[..usize::from(self.len).min(64)]
    }
}

/// Static descriptor matching a `DBC` `SG_` signal definition.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SignalSpec {
    pub start_bit: u16,
    pub length: u8,
    pub byte_order: ByteOrder,
    pub value_type: ValueType,
    pub factor: f64,
    pub offset: f64,
    pub min: f64,
    pub max: f64,
}

impl SignalSpec {
    /// Converts a raw bitfield into a scaled physical value (`value * factor + offset`).
    ///
    /// Float types read `raw` as IEEE 754 bits (the low 32 bits for [`ValueType::Float32`]).
    /// This does not check that `length` matches the float width; [`check_length`](Self::check_length)
    /// does, and `decode_physical` calls it.
    #[must_use]
    pub fn raw_to_physical(&self, raw: u64) -> f64 {
        let numeric = match self.value_type {
            ValueType::Unsigned => raw_to_f64_unsigned(raw),
            ValueType::Signed => raw_to_f64_signed(sign_extend(raw, self.length)),
            ValueType::Float32 => f64::from(f32::from_bits(low_32_bits(raw))),
            ValueType::Float64 => f64::from_bits(raw),
        };
        numeric * self.factor + self.offset
    }

    /// Checks that `length` is `1..=64` and, for float types, exactly the IEEE 754 width.
    ///
    /// # Errors
    /// Returns [`CodecError::InvalidBitLength`] or [`CodecError::InvalidFloatLength`].
    pub const fn check_length(&self) -> Result<(), CodecError> {
        if self.length == 0 || self.length > 64 {
            return Err(CodecError::InvalidBitLength {
                length: self.length,
            });
        }
        if let Some(expected) = self.value_type.float_bits() {
            if self.length != expected {
                return Err(CodecError::InvalidFloatLength {
                    length: self.length,
                    expected,
                });
            }
        }
        Ok(())
    }
}

/// Errors returned by `canframe` validation, packing, and unpacking routines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecError {
    InvalidCanId {
        raw: u32,
    },
    InvalidFrameLength {
        len: usize,
        max: usize,
    },
    InvalidBitLength {
        length: u8,
    },
    InvalidFloatLength {
        length: u8,
        expected: u8,
    },
    OutOfBounds {
        byte: usize,
        payload_len: usize,
    },
    /// The factor is zero, or factor or offset is NaN or infinite.
    ZeroScaleFactor,
    ValueOutOfRange,
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidCanId { raw } => write!(f, "invalid CAN ID: 0x{raw:X}"),
            Self::InvalidFrameLength { len, max } => {
                write!(f, "frame length {len} exceeds format limit {max}")
            }
            Self::InvalidBitLength { length } => {
                write!(f, "signal bit length {length} must be within 1..=64")
            }
            Self::InvalidFloatLength { length, expected } => {
                write!(f, "float signal must be {expected} bits long, not {length}")
            }
            Self::OutOfBounds { byte, payload_len } => {
                write!(
                    f,
                    "signal accesses byte index {byte} outside {payload_len}-byte payload"
                )
            }
            Self::ZeroScaleFactor => {
                write!(
                    f,
                    "signal factor must be nonzero, and factor and offset finite"
                )
            }
            Self::ValueOutOfRange => write!(f, "physical value is outside the range of the signal"),
        }
    }
}

impl core::error::Error for CodecError {}

/// Converts a `CAN-FD` Data Length Code (`0..=15`) to payload byte count (`0..=64`).
#[must_use]
pub const fn dlc_to_len(dlc: u8) -> Option<usize> {
    match dlc {
        0..=8 => Some(dlc as usize),
        9 => Some(12),
        10 => Some(16),
        11 => Some(20),
        12 => Some(24),
        13 => Some(32),
        14 => Some(48),
        15 => Some(64),
        _ => None,
    }
}

/// Converts an exact `CAN` / `CAN-FD` payload length to its `DLC` nibble (`0..=15`).
#[must_use]
pub const fn len_to_dlc(len: usize) -> Option<u8> {
    match len {
        0 => Some(0),
        1 => Some(1),
        2 => Some(2),
        3 => Some(3),
        4 => Some(4),
        5 => Some(5),
        6 => Some(6),
        7 => Some(7),
        8 => Some(8),
        12 => Some(9),
        16 => Some(10),
        20 => Some(11),
        24 => Some(12),
        32 => Some(13),
        48 => Some(14),
        64 => Some(15),
        _ => None,
    }
}

/// Sign-extends the lower `length` bits (`1..=64`) of `raw` to an `i64`.
#[must_use]
pub const fn sign_extend(raw: u64, length: u8) -> i64 {
    if length == 0 || length >= 64 {
        return i64::from_le_bytes(raw.to_le_bytes());
    }
    let sign_bit = 1_u64 << (length - 1);
    let mask = (1_u64 << length) - 1;
    let masked = raw & mask;
    let extended = if (masked & sign_bit) != 0 {
        masked | !mask
    } else {
        masked
    };
    i64::from_le_bytes(extended.to_le_bytes())
}

#[allow(clippy::cast_precision_loss)]
const fn raw_to_f64_unsigned(raw: u64) -> f64 {
    raw as f64
}

#[allow(clippy::cast_precision_loss)]
const fn raw_to_f64_signed(raw: i64) -> f64 {
    raw as f64
}

#[allow(clippy::cast_possible_truncation)]
const fn low_32_bits(raw: u64) -> u32 {
    raw as u32
}
