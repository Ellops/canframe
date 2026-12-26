//! Names of a DBC file that are no names in Rust or mean something else there, and names that
//! become the same. The generated code is compiled into this test.

use canframe::{CanFrame, CanId};
use canframe_cli::codegen::generate_rust;
use canframe_cli::dbc::DbcDatabase;

/// Written by `canframe codegen --dbc odd_names.dbc` in the folder of this file.
#[path = "generated/odd_names.rs"]
#[rustfmt::skip]
mod generated;

use generated::{
    _2ndAxle as SecondAxle, CanFrame_, CanId_, CodecError_, Option2, Option_, Result_, Wheel1,
    Wheel1_2,
};

#[test]
fn generated_code_is_up_to_date() {
    let db = DbcDatabase::parse(include_str!("generated/odd_names.dbc")).unwrap();
    let committed = include_str!("generated/odd_names.rs").replace("\r\n", "\n");
    assert!(
        generate_rust(&db) == committed,
        "run: canframe codegen --dbc odd_names.dbc --out odd_names.rs"
    );
}

#[test]
fn every_field_belongs_to_its_signal() {
    let bytes = [1, 2, 3, 4, 5, 6, 7, 8];
    let frame = CanFrame::new(CanId::Standard(0x100), &bytes, false).unwrap();
    let axle = SecondAxle::decode(&frame).unwrap();
    assert_eq!(axle._4_wd, 1.0);
    assert_eq!(axle.engine_speed, 2.0);
    // `engine_speed2` is the name of another signal.
    assert_eq!(axle.engine_speed3, 3.0);
    assert_eq!(axle.engine_speed2, 4.0);
    assert_eq!((axle.self_, axle.self2), (5.0, 6.0));
    assert_eq!(axle.flow_m_h, 7.0);
    assert_eq!(axle.r#type, 8.0);
    assert_eq!(SecondAxle::ENGINE_SPEED3_SPEC.start_bit, 16);
    assert_eq!(SecondAxle::SELF_SPEC.start_bit, 32);
    let mut out = [0; 8];
    axle.encode(&mut out).unwrap();
    assert_eq!(out, bytes);
}

#[test]
fn selectors_with_equal_names_stay_apart() {
    let wheel = |bytes: &[u8]| {
        let frame = CanFrame::new(CanId::Standard(0x101), bytes, false).unwrap();
        let wheel = Wheel1::decode(&frame).unwrap();
        let mut out = [0; 3];
        wheel.encode(&mut out).unwrap();
        assert_eq!(out, bytes);
        let speeds = (wheel.speed, wheel.speed2);
        (wheel.page, wheel.page2, wheel.page3, speeds)
    };
    assert_eq!(wheel(&[0, 9, 5]), (0.0, None, Some(9.0), (Some(5.0), None)));
    assert_eq!(wheel(&[1, 7, 5]), (1.0, Some(7.0), None, (None, Some(5.0))));
    assert_eq!(wheel(&[4, 7, 0]), (4.0, None, Some(7.0), (None, None)));
}

#[test]
fn messages_may_have_the_names_that_the_code_uses() {
    let ids = [
        Wheel1_2::ID,
        Result_::ID,
        Option_::ID,
        Option2::ID,
        CanFrame_::ID,
        CodecError_::ID,
    ];
    assert_eq!(ids, [0x102, 0x103, 0x104, 0x105, 0x106, 0x107]);
}

#[test]
fn an_extended_id_is_not_a_standard_one() {
    assert_eq!(CodecError_::CAN_ID, CanId::Standard(0x107));
    assert_eq!(CanId_::CAN_ID, CanId::Extended(0x107));
    assert_eq!(CodecError_::ID, CanId_::ID);
    // The constants can be patterns.
    let name = |id| match id {
        CodecError_::CAN_ID => "Codec-Error",
        CanId_::CAN_ID => "CanId",
        _ => "",
    };
    assert_eq!(name(CanId::Standard(0x107)), "Codec-Error");
    assert_eq!(name(CanId::Extended(0x107)), "CanId");
}
