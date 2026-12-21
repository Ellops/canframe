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
    }
}
