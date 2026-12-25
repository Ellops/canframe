//! Multiplexed signals: which ones are in a frame, which layouts are refused, and generated code
//! that is compiled into this test and run.

use std::collections::BTreeMap;
use std::fmt::Write;

use canframe::{CanFrame, CanId};
use canframe_cli::candump::decode_candump;
use canframe_cli::codegen::generate_rust;
use canframe_cli::dbc::{DbcDatabase, DbcError};
use proptest::prelude::*;

/// Written by `canframe codegen --dbc examples/multiplexed.dbc`.
#[path = "generated/multiplexed.rs"]
#[rustfmt::skip]
mod generated;

use generated::SensorPage;

const EXAMPLE: &str = include_str!("../../../examples/multiplexed.dbc");

fn decode(dbc: &str, frame: &str) -> BTreeMap<String, f64> {
    let db = DbcDatabase::parse(dbc).unwrap();
    let mut frames = decode_candump(&db, &format!("(1.0) can0 {frame}\n"));
    assert_eq!(frames.len(), 1);
    frames.remove(0).signals
}

fn names(signals: &BTreeMap<String, f64>) -> Vec<&str> {
    signals.keys().map(String::as_str).collect()
}

/// A message with these signal lines, all 8 bits wide: `(name and mark, start bit)`.
fn message(signals: &[(&str, u8)], records: &str) -> String {
    let mut dbc = String::from("VERSION \"1.0\"\nBO_ 5 Msg: 8 ECU\n");
    for (name, start) in signals {
        let _ = writeln!(dbc, " SG_ {name} : {start}|8@1+ (1,0) [0|255] \"\" HOST");
    }
    dbc + records
}

fn error(dbc: &str) -> DbcError {
    DbcDatabase::parse(dbc).unwrap_err()
}

#[test]
fn a_frame_shows_only_the_signals_of_its_page() {
    let page0 = decode(EXAMPLE, "300#70E700A000000000");
    assert_eq!(
        names(&page0),
        ["Counter", "Humidity", "Page", "Temperature"]
    );
    assert!((page0["Temperature"] - 23.1).abs() < 1e-9);
    assert_eq!((page0["Humidity"], page0["Counter"]), (80.0, 7.0));

    let page1 = decode(EXAMPLE, "300#01018BCD00000000");
    assert_eq!(names(&page1), ["Counter", "Page", "Pressure"]);
    assert!((page1["Pressure"] - 1013.25).abs() < 1e-9);

    // SG_MUL_VAL_ gives Humidity a second range. Nothing belongs to page 9.
    assert_eq!(
        names(&decode(EXAMPLE, "300#0400000000000000")),
        ["Counter", "Humidity", "Page"]
    );
    assert_eq!(
        names(&decode(EXAMPLE, "300#0900000000000000")),
        ["Counter", "Page"]
    );
}

#[test]
fn a_selector_inside_a_page_counts_only_on_that_page() {
    let serial = decode(EXAMPLE, "300#020A785634120000");
    assert_eq!(
        names(&serial),
        ["Counter", "Detail", "Page", "SerialNumber"]
    );
    assert_eq!(serial["SerialNumber"], f64::from(0x1234_5678_u32));
    let uptime = decode(EXAMPLE, "300#0213100E00000000");
    assert_eq!(names(&uptime), ["Counter", "Detail", "Page", "Uptime"]);
    // Page 0 has the same byte 1, but there it is part of the temperature.
    assert_eq!(
        names(&decode(EXAMPLE, "300#000A785634120000")),
        ["Counter", "Humidity", "Page", "Temperature"]
    );
}

#[test]
fn pages_need_no_extra_record_with_a_single_selector() {
    let dbc = message(
        &[("Mode M", 0), ("A m0", 8), ("B m1", 8), ("C m255", 8)],
        "",
    );
    assert_eq!(names(&decode(&dbc, "005#00AA000000000000")), ["A", "Mode"]);
    assert_eq!(names(&decode(&dbc, "005#01AA000000000000")), ["B", "Mode"]);
    assert_eq!(names(&decode(&dbc, "005#FFAA000000000000")), ["C", "Mode"]);
}

#[test]
fn the_selector_is_compared_before_sign_and_scale() {
    let dbc = "VERSION \"1.0\"
BO_ 5 Msg: 2 ECU
 SG_ Mode M : 0|8@1- (2,100) [0|0] \"\" HOST
 SG_ A m200 : 8|8@1+ (1,0) [0|255] \"\" HOST
";
    // 200 as a signed byte is -56, and -56 * 2 + 100 = -12.
    let signals = decode(dbc, "005#C805");
    assert_eq!((signals["Mode"], signals["A"]), (-12.0, 5.0));
}

#[test]
fn signals_may_share_bits_only_if_they_are_never_together() {
    let ok = |dbc: &str| assert!(DbcDatabase::parse(dbc).is_ok(), "{dbc}");
    let overlap = |dbc: &str, first: &str, second: &str| {
        let err = error(dbc);
        assert!(
            matches!(&err, DbcError::BitOverlap { first: a, second: b, byte: 1, bit: 0, .. }
                if a == first && b == second),
            "{err}\n{dbc}"
        );
    };
    let mode = ("Mode M", 0);
    ok(&message(&[mode, ("A m0", 8), ("B m1", 8)], ""));
    overlap(&message(&[mode, ("A m0", 8), ("B m0", 8)], ""), "A", "B");
    overlap(&message(&[mode, ("A m0", 8), ("B", 8)], ""), "A", "B");
    // Ranges that meet in one value.
    let ranges = "SG_MUL_VAL_ 5 A Mode 0-4;\nSG_MUL_VAL_ 5 B Mode 6-9, 4-4;\n";
    overlap(
        &message(&[mode, ("A m0", 8), ("B m6", 8)], ranges),
        "A",
        "B",
    );
    ok(&message(
        &[mode, ("A m0", 8), ("B m6", 8)],
        &ranges.replace("4-4", "5-5"),
    ));
    // Two independent selectors can have their values at the same time.
    let two = "SG_MUL_VAL_ 5 A Mode 0-0;\nSG_MUL_VAL_ 5 B Other 1-1;\n";
    let signals = [mode, ("Other M", 16), ("A m0", 8), ("B m1", 8)];
    overlap(&message(&signals, two), "A", "B");
}

#[test]
fn refuses_multiplexing_that_it_would_have_to_guess() {
    let reason =
        |signals: &[(&str, u8)], records: &str| error(&message(signals, records)).to_string();
    assert_eq!(
        reason(&[("A m0", 8)], ""),
        "line 3: signal 'A' is multiplexed, but its message has no selector (M)"
    );
    assert_eq!(
        reason(&[("X M", 0), ("Y M", 8), ("A m0", 16)], ""),
        "line 5: signal 'A' is multiplexed, but its message has several selectors and no \
         SG_MUL_VAL_ record says which one counts"
    );
    assert_eq!(
        reason(&[("X M", 0), ("A m0", 8)], "SG_MUL_VAL_ 5 A Y 0-0;\n"),
        "line 5: signal 'A' is multiplexed, but its selector 'Y' is not in the message"
    );
    assert_eq!(
        reason(
            &[("X m0M", 0), ("Y m0M", 8)],
            "SG_MUL_VAL_ 5 X Y 0-0;\nSG_MUL_VAL_ 5 Y X 0-0;\n"
        ),
        "line 3: signal 'X' is multiplexed, but its selectors select each other"
    );
    for record in [
        "5 A X",
        "5 A X 0",
        "5 A X 3-1;",
        "5 A X 0-0,;",
        "x A X 0-0;",
        "5 A X +1-2;x",
    ] {
        let err = error(&message(
            &[("X M", 0), ("A m0", 8)],
            &format!("SG_MUL_VAL_ {record}\n"),
        ));
        assert!(
            matches!(err, DbcError::Syntax { line: 5, .. }),
            "{record}: {err}"
        );
    }
    for mark in [
        "m",
        "mM",
        "m+1",
        "m1x",
        "M0",
        "m99999999999999999999",
        "m0 M",
    ] {
        let err = error(&message(&[("X M", 0), (&format!("A {mark}"), 8)], ""));
        assert!(
            matches!(err, DbcError::Syntax { line: 4, .. }),
            "{mark}: {err}"
        );
    }
}

#[test]
fn records_about_unknown_signals_are_ignored() {
    let records = "SG_MUL_VAL_ 5 Gone Mode 1-1;\nSG_MUL_VAL_ 6 A Mode 1-1;\n";
    let dbc = message(&[("Mode M", 0), ("A m0", 8)], records);
    assert_eq!(names(&decode(&dbc, "005#0000000000000000")), ["A", "Mode"]);
}

#[test]
fn generated_code_is_up_to_date() {
    let db = DbcDatabase::parse(EXAMPLE).unwrap();
    let committed = include_str!("generated/multiplexed.rs").replace("\r\n", "\n");
    assert!(
        generate_rust(&db) == committed,
        "run: canframe codegen --dbc examples/multiplexed.dbc --out <this file's folder>/generated/multiplexed.rs"
    );
}

#[test]
fn generated_encode_writes_the_chosen_page_and_nothing_else() {
    let page1 = SensorPage {
        page: 1.0,
        counter: 7.0,
        temperature: Some(99.9),
        humidity: Some(50.0),
        pressure: Some(1013.25),
        detail: Some(10.0),
        serial_number: Some(1.0),
        uptime: None,
    };
    let mut data = [0; 8];
    page1.encode(&mut data).unwrap();
    assert_eq!(data, [0x71, 0x01, 0x8B, 0xCD, 0, 0, 0, 0]);

    // A signal of the page without a value leaves its bits as they are.
    let mut data = [0xFF; 8];
    let empty = SensorPage {
        pressure: None,
        ..page1
    };
    empty.encode(&mut data).unwrap();
    assert_eq!(data, [0x71, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
}

proptest! {
    /// The generated code finds the same signals as the decoder, and encoding them again gives
    /// the same bits, except for those that belong to no signal of the page.
    #[test]
    fn generated_code_agrees_with_the_decoder(mut data in any::<[u8; 8]>(), page in 0u8..6, detail in 8u8..21) {
        data[0] = data[0] & 0xF0 | page;
        if page == 2 {
            data[1] = detail;
        }
        let frame = CanFrame::new(CanId::Standard(0x300), &data, false).unwrap();
        let decoded = SensorPage::decode(&frame).unwrap();
        let mut signals = decode(EXAMPLE, &format!("300#{:016X}", u64::from_be_bytes(data)));
        for (name, value) in [
            ("Page", Some(decoded.page)),
            ("Counter", Some(decoded.counter)),
            ("Temperature", decoded.temperature),
            ("Humidity", decoded.humidity),
            ("Pressure", decoded.pressure),
            ("Detail", decoded.detail),
            ("SerialNumber", decoded.serial_number),
            ("Uptime", decoded.uptime),
        ] {
            prop_assert_eq!(value, signals.remove(name), "{}", name);
        }
        prop_assert!(signals.is_empty());

        let in_range = decoded.temperature.is_none_or(|t| (-40.0..=125.0).contains(&t))
            && decoded.humidity.is_none_or(|h| h <= 100.0)
            && decoded.pressure.is_none_or(|p| p <= 1100.0);
        if in_range {
            let mut again = data;
            decoded.encode(&mut again).unwrap();
            prop_assert_eq!(again, data);
            let mut from_zero = [0; 8];
            decoded.encode(&mut from_zero).unwrap();
            let frame = CanFrame::new(CanId::Standard(0x300), &from_zero, false).unwrap();
            prop_assert_eq!(SensorPage::decode(&frame).unwrap(), decoded);
        }
    }
}
