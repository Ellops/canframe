#![no_std]
//! Zero-allocation `CAN` 2.0B / `CAN-FD` Intel and Motorola bit-packing signal codec.
//!
//! # Example
//!
//! ```
//! use canframe::{pack_raw, unpack_raw, ByteOrder};
//!
//! let mut buf = [0_u8; 8];
//! pack_raw(&mut buf, 0, 16, ByteOrder::Intel, 0x1234).unwrap();
//! pack_raw(&mut buf, 23, 12, ByteOrder::Motorola, 0xABC).unwrap();
//! assert_eq!(unpack_raw(&buf, 0, 16, ByteOrder::Intel).unwrap(), 0x1234);
//! assert_eq!(unpack_raw(&buf, 23, 12, ByteOrder::Motorola).unwrap(), 0xABC);
//! ```

pub mod bits;
pub mod frame;

pub use bits::{
    bit_position, decode_physical, encode_physical, encode_physical_clamped, pack_raw, unpack_raw,
    unpack_signed,
};
pub use frame::{
    dlc_to_len, len_to_dlc, sign_extend, ByteOrder, CanFrame, CanId, CodecError, SignalSpec,
    ValueType,
};

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use proptest::prelude::*;

    #[test]
    fn motorola_and_intel_known_vectors() {
        // Intel 16-bit LE at bit 0: [0x34, 0x12] -> 0x1234.
        let mut buf = [0_u8; 8];
        pack_raw(&mut buf, 0, 16, ByteOrder::Intel, 0x1234).unwrap();
        assert_eq!(&buf[..2], &[0x34, 0x12]);
        assert_eq!(unpack_raw(&buf, 0, 16, ByteOrder::Intel).unwrap(), 0x1234);

        // Motorola 16-bit BE at start_bit 7: [0x12, 0x34] -> 0x1234.
        buf = [0_u8; 8];
        pack_raw(&mut buf, 7, 16, ByteOrder::Motorola, 0x1234).unwrap();
        assert_eq!(&buf[..2], &[0x12, 0x34]);
        assert_eq!(
            unpack_raw(&buf, 7, 16, ByteOrder::Motorola).unwrap(),
            0x1234
        );

        // Motorola cross-byte 12-bit at start_bit 3: high nibble in byte 0[3..0], low byte in byte 1.
        buf = [0_u8; 8];
        pack_raw(&mut buf, 3, 12, ByteOrder::Motorola, 0xABC).unwrap();
        assert_eq!(&buf[..2], &[0x0A, 0xBC]);
        assert_eq!(unpack_raw(&buf, 3, 12, ByteOrder::Motorola).unwrap(), 0xABC);
    }

    #[test]
    fn motorola_steps_go_down_and_then_to_the_next_byte() {
        for start_bit in 0_u16..512 {
            let (mut byte, mut bit) = bit_position(start_bit, 0, ByteOrder::Intel);
            for step in 0..=u8::MAX {
                let position = bit_position(start_bit, step, ByteOrder::Motorola);
                assert_eq!(position, (byte, bit), "start {start_bit}, step {step}");
                (byte, bit) = if bit == 0 {
                    (byte + 1, 7)
                } else {
                    (byte, bit - 1)
                };
            }
        }
    }

    #[test]
    fn can_fd_64_byte_physical_roundtrip_and_signed() {
        let mut buf = [0_u8; 64];
        let spec = SignalSpec {
            start_bit: 400,
            length: 12,
            byte_order: ByteOrder::Intel,
            value_type: ValueType::Signed,
            factor: 0.25,
            offset: 10.0,
            min: -502.0,
            max: 521.75,
        };
        encode_physical(&mut buf, &spec, -15.5).unwrap();
        let decoded = decode_physical(&buf, &spec).unwrap();
        assert!((decoded - (-15.5)).abs() < 1e-9);
    }

    fn float_spec(start_bit: u16, byte_order: ByteOrder, value_type: ValueType) -> SignalSpec {
        SignalSpec {
            start_bit,
            length: value_type.float_bits().unwrap(),
            byte_order,
            value_type,
            factor: 1.0,
            offset: 0.0,
            min: 0.0,
            max: 0.0,
        }
    }

    #[test]
    fn float_signals_decode_ieee754_bits_not_integers() {
        // 1.5_f32 is 0x3FC0_0000; Intel puts its low byte first, at bit 32.
        let spec = float_spec(32, ByteOrder::Intel, ValueType::Float32);
        let buf = [0, 0, 0, 0, 0x00, 0x00, 0xC0, 0x3F];
        assert_eq!(decode_physical(&buf, &spec).unwrap(), 1.5);

        // Motorola float with scaling: 2.0_f32 (0x4000_0000) * 0.5 + 10 = 11.
        let spec = SignalSpec {
            factor: 0.5,
            offset: 10.0,
            ..float_spec(7, ByteOrder::Motorola, ValueType::Float32)
        };
        let buf = [0x40, 0x00, 0x00, 0x00, 0, 0, 0, 0];
        assert_eq!(decode_physical(&buf, &spec).unwrap(), 11.0);

        // Doubles keep every bit: -0.1 comes back exactly.
        let spec = float_spec(0, ByteOrder::Intel, ValueType::Float64);
        assert_eq!(
            decode_physical(&(-0.1_f64).to_le_bytes(), &spec).unwrap(),
            -0.1
        );
    }

    #[test]
    fn float_signals_encode_without_rounding_and_check_range() {
        let spec = float_spec(0, ByteOrder::Intel, ValueType::Float32);
        let mut buf = [0_u8; 8];
        encode_physical(&mut buf, &spec, 3.25).unwrap();
        assert_eq!(&buf[..4], &3.25_f32.to_le_bytes());

        assert_eq!(
            encode_physical(&mut buf, &spec, 1e39),
            Err(CodecError::ValueOutOfRange)
        );
        encode_physical_clamped(&mut buf, &spec, 1e39).unwrap();
        assert_eq!(decode_physical(&buf, &spec).unwrap(), f64::from(f32::MAX));

        // A Motorola double fills the frame: MSB at byte 0 bit 7, LSB at byte 7 bit 0.
        let spec = float_spec(7, ByteOrder::Motorola, ValueType::Float64);
        encode_physical(&mut buf, &spec, 0.1).unwrap();
        assert_eq!(buf, 0.1_f64.to_be_bytes());
        assert_eq!(decode_physical(&buf, &spec).unwrap(), 0.1);
    }

    #[test]
    fn float_signals_must_be_exactly_32_or_64_bits() {
        let half = SignalSpec {
            length: 16,
            ..float_spec(0, ByteOrder::Intel, ValueType::Float32)
        };
        let expected = CodecError::InvalidFloatLength {
            length: 16,
            expected: 32,
        };
        assert_eq!(decode_physical(&[0_u8; 8], &half), Err(expected));
        assert_eq!(encode_physical(&mut [0_u8; 8], &half, 1.0), Err(expected));
        assert_eq!(
            encode_physical_clamped(&mut [0_u8; 8], &half, 1.0),
            Err(expected)
        );

        let short_double = SignalSpec {
            length: 32,
            ..float_spec(0, ByteOrder::Intel, ValueType::Float64)
        };
        assert_eq!(
            decode_physical(&[0_u8; 8], &short_double),
            Err(CodecError::InvalidFloatLength {
                length: 32,
                expected: 64
            })
        );
    }

    fn integer_spec(length: u8, value_type: ValueType) -> SignalSpec {
        SignalSpec {
            start_bit: 0,
            length,
            byte_order: ByteOrder::Intel,
            value_type,
            factor: 1.0,
            offset: 0.0,
            min: 0.0,
            max: 0.0,
        }
    }

    #[test]
    fn strict_encoding_refuses_the_first_value_past_the_end() {
        for length in 1_u8..=64 {
            for (value_type, bits) in [
                (ValueType::Unsigned, length),
                (ValueType::Signed, length - 1),
            ] {
                let spec = integer_spec(length, value_type);
                let past_the_end = 2_f64.powi(i32::from(bits));
                let mut buf = [0_u8; 8];
                assert_eq!(
                    encode_physical(&mut buf, &spec, past_the_end),
                    Err(CodecError::ValueOutOfRange),
                    "{length} bits, {value_type:?}"
                );
                // Clamped, it becomes the largest value: `bits` ones.
                encode_physical_clamped(&mut buf, &spec, past_the_end).unwrap();
                let largest = u64::MAX.checked_shr(64 - u32::from(bits)).unwrap_or(0);
                assert_eq!(unpack_raw(&buf, 0, length, ByteOrder::Intel), Ok(largest));
            }
            // The other end, -2^(length - 1), belongs to a signed signal.
            let spec = integer_spec(length, ValueType::Signed);
            let mut buf = [0_u8; 8];
            let lowest = -(2_f64.powi(i32::from(length) - 1));
            encode_physical(&mut buf, &spec, lowest).unwrap();
            assert_eq!(decode_physical(&buf, &spec), Ok(lowest));
        }
    }

    #[test]
    fn nan_and_infinity_are_refused_with_the_right_error() {
        for value_type in [ValueType::Unsigned, ValueType::Signed, ValueType::Float32] {
            let good = integer_spec(32, value_type);
            let mut buf = [0x55_u8; 8];
            for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                let error = Err(CodecError::ValueOutOfRange);
                assert_eq!(encode_physical(&mut buf, &good, value), error);
                assert_eq!(encode_physical_clamped(&mut buf, &good, value), error);
            }
            for (factor, offset) in [
                (0.0, 0.0),
                (f64::NAN, 0.0),
                (f64::INFINITY, 0.0),
                (1.0, f64::NAN),
                (1.0, f64::INFINITY),
            ] {
                let spec = SignalSpec {
                    factor,
                    offset,
                    ..good
                };
                let error = Err(CodecError::ZeroScaleFactor);
                assert_eq!(encode_physical(&mut buf, &spec, 1.0), error);
                assert_eq!(encode_physical_clamped(&mut buf, &spec, 1.0), error);
            }
            assert_eq!(buf, [0x55; 8]);
        }
    }

    #[test]
    fn a_signal_that_does_not_fit_changes_nothing() {
        for (order, start_bit) in [(ByteOrder::Intel, 8), (ByteOrder::Motorola, 15)] {
            let mut buf = [0x55_u8; 2];
            assert_eq!(
                pack_raw(&mut buf, start_bit, 12, order, 0xFFF),
                Err(CodecError::OutOfBounds {
                    byte: 2,
                    payload_len: 2
                })
            );
            assert_eq!(buf, [0x55; 2], "{order:?}");
            // Eight bits do fit.
            pack_raw(&mut buf, start_bit, 8, order, 0xFF).unwrap();
            assert_eq!(buf, [0x55, 0xFF], "{order:?}");
        }
        assert_eq!(
            pack_raw(&mut [0_u8; 2], 40, 1, ByteOrder::Intel, 1),
            Err(CodecError::OutOfBounds {
                byte: 5,
                payload_len: 2
            })
        );
    }

    #[test]
    fn a_wrong_length_field_does_not_panic() {
        let mut frame = CanFrame::new(CanId::Standard(5), &[1, 2, 3], false).unwrap();
        assert_eq!(frame.payload(), [1, 2, 3]);
        frame.len = 200;
        assert_eq!(frame.payload().len(), 64);
        assert_eq!(frame.payload_mut().len(), 64);
    }

    #[test]
    fn adjacent_signals_do_not_clobber_each_other() {
        let mut buf = [0_u8; 8];
        pack_raw(&mut buf, 0, 5, ByteOrder::Intel, 0x15).unwrap();
        pack_raw(&mut buf, 5, 7, ByteOrder::Intel, 0x5A).unwrap();
        pack_raw(&mut buf, 12, 4, ByteOrder::Intel, 0x0C).unwrap();
        assert_eq!(unpack_raw(&buf, 0, 5, ByteOrder::Intel).unwrap(), 0x15);
        assert_eq!(unpack_raw(&buf, 5, 7, ByteOrder::Intel).unwrap(), 0x5A);
        assert_eq!(unpack_raw(&buf, 12, 4, ByteOrder::Intel).unwrap(), 0x0C);
        // Overwriting middle signal keeps neighbors intact.
        pack_raw(&mut buf, 5, 7, ByteOrder::Intel, 0x23).unwrap();
        assert_eq!(unpack_raw(&buf, 0, 5, ByteOrder::Intel).unwrap(), 0x15);
        assert_eq!(unpack_raw(&buf, 5, 7, ByteOrder::Intel).unwrap(), 0x23);
        assert_eq!(unpack_raw(&buf, 12, 4, ByteOrder::Intel).unwrap(), 0x0C);
    }

    #[test]
    fn dlc_mapping_roundtrips() {
        for dlc in 0_u8..=15 {
            let len = dlc_to_len(dlc).unwrap();
            assert_eq!(len_to_dlc(len), Some(dlc));
        }
        assert_eq!(dlc_to_len(16), None);
        assert_eq!(len_to_dlc(13), None);
    }

    proptest! {
        #[test]
        fn intel_roundtrip_arbitrary_bit_geometry(
            start_bit in 0_u16..512,
            length in 1_u8..=64,
            value in any::<u64>(),
            fill in any::<u8>(),
        ) {
            prop_assume!((start_bit as usize) + (length as usize) <= 512);
            let mut buf = [fill; 64];
            let mask = if length == 64 { u64::MAX } else { (1_u64 << length) - 1 };
            let masked = value & mask;
            pack_raw(&mut buf, start_bit, length, ByteOrder::Intel, masked).unwrap();
            prop_assert_eq!(unpack_raw(&buf, start_bit, length, ByteOrder::Intel).unwrap(), masked);
            let expected_signed = sign_extend(masked, length);
            prop_assert_eq!(unpack_signed(&buf, start_bit, length, ByteOrder::Intel).unwrap(), expected_signed);
        }

        #[test]
        fn motorola_roundtrip_arbitrary_bit_geometry(
            start_bit in 0_u16..512,
            length in 1_u8..=64,
            value in any::<u64>(),
            fill in any::<u8>(),
        ) {
            let (last_byte, _) = bit_position(start_bit, length - 1, ByteOrder::Motorola);
            prop_assume!(last_byte < 64);
            let mut buf = [fill; 64];
            let mask = if length == 64 { u64::MAX } else { (1_u64 << length) - 1 };
            let masked = value & mask;
            pack_raw(&mut buf, start_bit, length, ByteOrder::Motorola, masked).unwrap();
            prop_assert_eq!(unpack_raw(&buf, start_bit, length, ByteOrder::Motorola).unwrap(), masked);
            let expected_signed = sign_extend(masked, length);
            prop_assert_eq!(unpack_signed(&buf, start_bit, length, ByteOrder::Motorola).unwrap(), expected_signed);
        }

        #[test]
        #[allow(clippy::float_cmp)] // The round trip must be exact, not approximately right.
        fn float32_roundtrip_keeps_every_finite_value(
            bits in any::<u32>(),
            start_bit in 0_u16..256,
            motorola in any::<bool>(),
            fill in any::<u8>(),
        ) {
            let value = f32::from_bits(bits);
            prop_assume!(value.is_finite());
            let order = if motorola { ByteOrder::Motorola } else { ByteOrder::Intel };
            let spec = float_spec(start_bit, order, ValueType::Float32);
            let mut buf = [fill; 64];
            encode_physical(&mut buf, &spec, f64::from(value)).unwrap();
            prop_assert_eq!(unpack_raw(&buf, start_bit, 32, order).unwrap(), u64::from(bits));
            // `==` rather than bits: `-0.0 * 1 + 0` decodes as `+0.0`, which equals `-0.0`.
            prop_assert_eq!(decode_physical(&buf, &spec).unwrap(), f64::from(value));
        }
    }
}
