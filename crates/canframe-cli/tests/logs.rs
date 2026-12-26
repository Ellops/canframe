//! What `candump` writes, line by line, and what is told about lines that are left out.

use canframe::CanId;
use canframe_cli::candump::{decode_candump, parse_candump_line, LogDecoder, Skipped};
use canframe_cli::dbc::DbcDatabase;
use proptest::prelude::*;

const DBC: &str = "VERSION \"\"
BO_ 291 Msg: 8 ECU
 SG_ First : 0|8@1+ (1,0) [0|255] \"\" HOST
 SG_ Last : 56|8@1+ (1,0) [0|255] \"\" HOST
BO_ 2147483939 Long: 12 ECU
 SG_ Last : 88|8@1+ (1,0) [0|255] \"\" HOST
";

/// Decodes a log that is not empty and returns what was left out.
fn skipped(log: &[u8]) -> Skipped {
    let db = DbcDatabase::parse(DBC).unwrap();
    let mut decoder = LogDecoder::new(&db, log);
    assert_eq!(decoder.by_ref().map(Result::unwrap).count(), 0);
    decoder.skipped()
}

#[test]
fn reads_log_files_and_screen_output() {
    let bytes = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
    for line in [
        "(1700000001.100000) can0 123#1122334455667788",
        "(1700000001.100000) can0 123#1122334455667788 R",
        "(1700000001.100000) can0 123#1122334455667788_E",
        " (1700000001.100000)  can0  123   [8]  11 22 33 44 55 66 77 88",
        " (1700000001.100000)  can0  123   {E}  11 22 33 44 55 66 77 88",
        " (1700000001.100000)  can0  RX - -  123   [8]  11 22 33 44 55 66 77 88   '.\"3DUfw.'",
        "\u{feff}(1700000001.100000) can0 123#1122334455667788\r\n",
    ] {
        let (time, interface, frame) = parse_candump_line(line).expect(line);
        assert_eq!((time, interface.as_str()), (Some(1_700_000_001.1), "can0"));
        assert_eq!(frame.id, CanId::Standard(0x123), "{line}");
        assert_eq!((frame.payload(), frame.is_fd), (&bytes[..], false));
    }
    for line in [
        "vcan0 00000123##5112233445566778899AABBCC",
        "  vcan0  00000123  [12]  11 22 33 44 55 66 77 88 99 AA BB CC",
    ] {
        let (time, interface, frame) = parse_candump_line(line).expect(line);
        assert_eq!((time, interface.as_str()), (None, "vcan0"));
        assert_eq!(frame.id, CanId::Extended(0x123));
        assert_eq!(
            (frame.payload()[11], frame.len, frame.is_fd),
            (0xCC, 12, true)
        );
    }
    for line in ["can0 123#", "can0 123##0", "  can0  123   [0]  "] {
        assert_eq!(parse_candump_line(line).expect(line).2.len, 0);
    }
}

#[test]
fn frames_without_data_are_no_mistake() {
    for line in [
        "",
        "# a note",
        "can0 123#R",
        "can0 123#R8",
        "can0  123   [8]  remote request",
        "can0 20000080#0000000000000000",
        "  can0  20000080   [8]  00 00 00 00 00 00 00 00       ERRORFRAME",
        // The option `-e` explains error frames.
        "\tlost-arbitration{at bit 5}",
        "\terror-counter-tx-rx{{128}{0}}",
    ] {
        assert!(parse_candump_line(line).is_none(), "{line}");
        assert_eq!(skipped(line.as_bytes()), Skipped::default(), "{line}");
    }
}

#[test]
fn counts_the_lines_that_it_does_not_understand() {
    for line in [
        "can0 123##\u{20ac}",
        "can0 123##",
        "can0 123##G11",
        // The end is missing: 0 are the flags, 11 the first byte, 2 half of the next one.
        "can0 123##0112",
        "can0 123#112",
        "can0 123#1122_",
        "can0 123#112233445566778899",
        "can0 40000000#11",
        "can0 xyz#11",
        "(noon) can0 123#11",
        "(nan) can0 123#11",
        "(1e999) can0 123#11",
        "can0 +12#11",
        "can0  123   [+1]  11",
        "can0  123   {+1}  11",
        "(1700000001.1 can0 123#11",
        "can0  123   [8]  11 22 33",
        "can0  123   [2]  1 122",
        "can0  123   [2]  00010001 00100010",
        // The options `-tA`, `-c` and `-S`, and a frame of CAN XL.
        " (2026-12-26 10:00:00.100000)  can0  123   [1]  11",
        " \u{1b}[31m(1700000001.100000)  can0  123   [1]  11\u{1b}[0m",
        " (1700000001.100000)  \u{1b}[31mcan0\u{1b}[0m  123   [1]  11",
        "  can0  123   [2]  22`11",
        "can0 45123#81:00:12345678#1122",
        "  can0  123 [0002] (45|81:00:12345678)  11 22",
        "DROPCOUNT: dropped 5 CAN frames on 'can0' socket (total drops 12)",
        "\tcan0 123#1",
        "[8]",
        "123#11",
        "Dear customer,",
    ] {
        assert!(parse_candump_line(line).is_none(), "{line}");
        let expected = Skipped {
            unknown_lines: 1,
            first_unknown_line: Some(3),
            unknown_ids: 0,
        };
        let log = format!("# note\n\n{line}\n");
        assert_eq!(skipped(log.as_bytes()), expected, "{line}");
    }
    let log = b"can0 555#11\ncan0 666#11\ncan0 00000124#11\n";
    let expected = Skipped {
        unknown_ids: 3,
        ..Skipped::default()
    };
    assert_eq!(skipped(log), expected);
}

#[test]
fn one_broken_line_does_not_stop_the_others() {
    let db = DbcDatabase::parse(DBC).unwrap();
    let log = b"(1.0) can0 123#1122334455667788\n(2.0) can0 12\xFF\xFE\n\0\0\n(3.0) can0 123#99\n(4.0) can0 123#1";
    let mut decoder = LogDecoder::new(&db, &log[..]);
    let frames: Vec<_> = decoder.by_ref().map(Result::unwrap).collect();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].signals["Last"], 136.0);
    // A short frame has only the signals that are in it.
    assert_eq!(frames[1].signals.keys().collect::<Vec<_>>(), ["First"]);
    let expected = Skipped {
        unknown_lines: 3,
        first_unknown_line: Some(2),
        unknown_ids: 0,
    };
    assert_eq!(decoder.skipped(), expected);
}

proptest! {
    #[test]
    fn no_line_makes_it_panic(
        line in "(\\([0-9.]{0,6}\\) )?[a-z]{0,4}[0-9]{0,1} {0,2}[0-9A-F]{0,9}[#\\[{]{0,2}[0-9A-FR_€\\]} ]{0,20}",
        bytes in any::<Vec<u8>>(),
    ) {
        let db = DbcDatabase::parse(DBC).unwrap();
        let _ = parse_candump_line(&line);
        let _ = decode_candump(&db, &line);
        prop_assert!(LogDecoder::new(&db, &bytes[..]).all(|frame| frame.is_ok()));
    }

    /// All forms of a line give the same frame.
    #[test]
    fn a_frame_reads_the_same_from_file_and_screen(
        id in 0_u32..0x2000_0000,
        extended in any::<bool>(),
        fd in any::<bool>(),
        mut data in proptest::collection::vec(any::<u8>(), 0..=64),
    ) {
        if !fd {
            data.truncate(8);
        }
        let hex = |separator: &str| {
            let bytes: Vec<String> = data.iter().map(|b| format!("{b:02X}")).collect();
            bytes.join(separator)
        };
        let id = if extended { format!("{id:08X}") } else { format!("{:03X}", id & 0x7FF) };
        let (flags, length) = if fd {
            ("#1", format!("[{:02}]", data.len()))
        } else {
            ("", format!(" [{}]", data.len()))
        };
        let file = parse_candump_line(&format!("(12.5) can1 {id}#{flags}{}", hex("")));
        let screen = parse_candump_line(&format!(" (12.5)  can1  {id}  {length}  {}", hex(" ")));
        prop_assert!(file.is_some());
        prop_assert_eq!(&file, &screen);
        let (_, _, frame) = file.unwrap();
        prop_assert_eq!(frame.payload(), &data[..]);
        prop_assert_eq!((frame.id.is_extended(), frame.is_fd), (extended, fd));
    }
}
