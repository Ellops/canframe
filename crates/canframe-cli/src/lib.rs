//! `DBC` parser, `#![no_std]` Rust code generator, and `SocketCAN` `candump` decoder library.

pub mod candump;
pub mod codegen;
pub mod dbc;

#[cfg(test)]
mod tests {
    use super::*;
    use canframe::CanId;

    const MOTOR_DBC: &str = include_str!("../../../examples/motor_drive.dbc");
    const SAMPLE_LOG: &str = include_str!("../../../examples/sample.candump");

    #[test]
    fn parses_motor_drive_dbc_with_intel_and_motorola_signals() {
        let db = dbc::DbcDatabase::parse(MOTOR_DBC).unwrap();
        assert_eq!(db.version.as_deref(), Some("1.0"));
        assert_eq!(db.messages.len(), 2);

        let motor = db.find_message(CanId::Standard(0x100)).unwrap();
        assert_eq!(motor.name, "MotorTelemetry");
        assert_eq!(motor.signals.len(), 5);
        assert!(motor.comment.is_some());

        let bms = db.find_message(CanId::Standard(0x200)).unwrap();
        assert_eq!(bms.name, "BmsStatus");
        assert_eq!(bms.signals.len(), 5);
        assert_eq!(
            bms.signals[2].comment.as_deref(),
            Some("Estimated pack state of charge.")
        );
    }

    #[test]
    fn overlap_detector_rejects_intel_and_motorola_collisions() {
        let intel_overlap = r#"
VERSION "1.0"
BO_ 100 CollisionIntel: 8 ECU
 SG_ SigA : 0|12@1+ (1,0) [0|4095] "" HOST
 SG_ SigB : 10|6@1+ (1,0) [0|63] "" HOST
"#;
        let err = dbc::DbcDatabase::parse(intel_overlap).unwrap_err();
        assert!(matches!(err, dbc::DbcError::BitOverlap { .. }));

        let moto_overlap = r#"
VERSION "1.0"
BO_ 200 CollisionMoto: 8 ECU
 SG_ SigA : 7|12@0+ (1,0) [0|4095] "" HOST
 SG_ SigB : 12|4@0+ (1,0) [0|15] "" HOST
"#;
        let err = dbc::DbcDatabase::parse(moto_overlap).unwrap_err();
        assert!(matches!(err, dbc::DbcError::BitOverlap { .. }));
    }

    #[test]
    fn rejects_signal_extending_past_frame_dlc() {
        let oob = r#"
VERSION "1.0"
BO_ 300 ShortFrame: 4 ECU
 SG_ TooWide : 28|8@1+ (1,0) [0|255] "" HOST
"#;
        let err = dbc::DbcDatabase::parse(oob).unwrap_err();
        assert!(matches!(err, dbc::DbcError::SignalOutOfFrame { .. }));
    }

    #[test]
    fn reads_windows_1252_utf_8_and_a_byte_order_mark() {
        let dbc = "VERSION \"1.0\"\nBO_ 5 Msg: 8 ECU\n SG_ T : 0|8@1+ (1,0) [0|255] \"°C\" HOST\n\
                   CM_ SG_ 5 T \"≤ 40\";\n";
        let utf8 = dbc::DbcDatabase::parse_bytes(dbc.as_bytes()).unwrap();
        let marked = dbc::DbcDatabase::parse_bytes(format!("\u{feff}{dbc}").as_bytes()).unwrap();
        for db in [&utf8, &marked] {
            assert_eq!(db.version.as_deref(), Some("1.0"));
            assert_eq!(db.messages[0].signals[0].unit, "°C");
        }
        // 0xB0 is the degree sign, 0x80 the euro sign, and neither is valid UTF-8 here.
        let mut old: Vec<u8> = Vec::new();
        for ch in dbc.replace('≤', "€").chars() {
            old.push(match ch {
                '€' => 0x80,
                other => u8::try_from(u32::from(other)).unwrap(),
            });
        }
        let signal = &dbc::DbcDatabase::parse_bytes(&old).unwrap().messages[0].signals[0];
        assert_eq!(signal.unit, "°C");
        assert_eq!(signal.comment.as_deref(), Some("€ 40"));
    }

    #[test]
    fn long_names_replace_the_short_ones_everywhere() {
        let dbc = "VERSION \"1.0\"
BO_ 5 Short_Message: 8 ECU
 SG_ Short_Selector M : 0|8@1+ (1,0) [0|255] \"\" HOST
 SG_ Short_Value m1 : 8|32@1- (1,0) [0|0] \"\" HOST
CM_ SG_ 5 Short_Value \"A comment.\";
BA_ \"SystemMessageLongSymbol\" BO_ 5 \"The_Long_Message\";
BA_ \"SystemSignalLongSymbol\" SG_ 5 Short_Selector \"The_Long_Selector\";
BA_ \"SystemSignalLongSymbol\" SG_ 5 Short_Value \"The_Long_Value\";
BA_ \"SystemSignalLongSymbol\" SG_ 6 Short_Value \"Other_Message\";
BA_ \"GenMsgCycleTime\" BO_ 5 100;
SIG_VALTYPE_ 5 Short_Value : 1;
";
        let db = dbc::DbcDatabase::parse(dbc).unwrap();
        let msg = &db.messages[0];
        assert_eq!(msg.name, "The_Long_Message");
        let value = msg.find_signal("The_Long_Value").unwrap();
        assert_eq!(value.value_type, dbc::DbcValueType::Float32);
        assert_eq!(value.comment.as_deref(), Some("A comment."));
        let frames = candump::decode_candump(&db, "can0 005#010000C03F000000\n");
        assert_eq!(frames[0].signals["The_Long_Selector"], 1.0);
        assert_eq!(frames[0].signals["The_Long_Value"], 1.5);
    }

    #[test]
    fn refuses_message_ids_that_no_frame_can_have() {
        let parse =
            |id: u32| dbc::DbcDatabase::parse(&format!("VERSION \"1.0\"\nBO_ {id} Msg: 8 E\n"));
        assert!(parse(0x7FF).is_ok());
        assert!(parse(0x9FFF_FFFF).is_ok());
        // Cut to 11 bits, the first one would match frames with the ID 0.
        assert_eq!(
            parse(0x1063_0000).unwrap_err().to_string(),
            "line 2: ID 0x10630000 of message 'Msg' has more than 11 bits"
        );
        assert_eq!(
            parse(0xA000_0000).unwrap_err().to_string(),
            "line 2: ID 0x20000000 of message 'Msg' has more than 29 bits"
        );
    }

    #[test]
    fn a_comment_over_several_lines_keeps_its_first_line() {
        let dbc = "BO_ 5 Msg: 8 ECU\nCM_ BO_ 5 \"First line\nsecond line\";\n";
        let db = dbc::DbcDatabase::parse(dbc).unwrap();
        assert_eq!(db.messages[0].comment.as_deref(), Some("First line"));
    }

    #[test]
    fn skips_the_placeholder_message_for_unused_signals() {
        let dbc = "VERSION \"1.0\"
BO_ 3221225472 VECTOR__INDEPENDENT_SIG_MSG: 0 Vector__XXX
 SG_ Unused m3 : 0|8@1+ (1,0) [0|255] \"\" Vector__XXX
BO_ 5 Msg: 8 ECU
 SG_ Used : 0|8@1+ (1,0) [0|255] \"\" HOST
";
        let db = dbc::DbcDatabase::parse(dbc).unwrap();
        assert_eq!(db.messages.len(), 1);
        assert_eq!(db.messages[0].signals[0].name, "Used");
    }

    #[test]
    fn rejects_unknown_token_after_signal_name() {
        let dbc = r#"
VERSION "1.0"
BO_ 5 Status: 8 ECU
 SG_ Speed extra : 0|8@1+ (1,0) [0|255] "" HOST
"#;
        let err = dbc::DbcDatabase::parse(dbc).unwrap_err();
        assert!(matches!(err, dbc::DbcError::Syntax { line: 4, .. }));
    }

    #[test]
    fn decodes_sample_candump_into_exact_physical_units() {
        let db = dbc::DbcDatabase::parse(MOTOR_DBC).unwrap();
        let frames = candump::decode_candump(&db, SAMPLE_LOG);
        assert_eq!(frames.len(), 2);

        let m = &frames[0];
        assert_eq!(m.message, "MotorTelemetry");
        assert!((m.signals["MotorSpeedRpm"] - 3000.0).abs() < 1e-9);
        assert!((m.signals["PhaseCurrentA"] - (-12.5)).abs() < 1e-9);
        assert!((m.signals["ControllerTempC"] - 55.0).abs() < 1e-9);
        assert!((m.signals["FaultCode"] - 2.0).abs() < 1e-9);
        assert!((m.signals["Enabled"] - 1.0).abs() < 1e-9);

        let b = &frames[1];
        assert_eq!(b.message, "BmsStatus");
        assert!((b.signals["PackVoltageV"] - 48.25).abs() < 1e-9);
        assert!((b.signals["PackCurrentA"] - (-15.5)).abs() < 1e-9);
        assert!((b.signals["StateOfChargePct"] - 82.0).abs() < 1e-9);
        assert!((b.signals["CellMaxTempC"] - 34.0).abs() < 1e-9);
        assert!((b.signals["BalancingActive"] - 1.0).abs() < 1e-9);
    }

    const FLOAT_DBC: &str = "VERSION \"1.0\"
NS_ :
\tSIG_VALTYPE_
BO_ 1024 Doubles: 8 ECU
 SG_ Energy : 0|64@1- (1,0) [0|0] \"J\" HOST
BO_ 2147483905 Floats: 8 ECU
 SG_ Temp : 7|32@0- (0.5,10) [0|0] \"degC\" HOST
 SG_ Count : 32|32@1- (1,0) [0|0] \"\" HOST
SIG_VALTYPE_ 1024 Energy : 2;
SIG_VALTYPE_ 2147483905 Temp : 1;
";

    #[test]
    fn sig_valtype_signals_decode_as_ieee754_floats() {
        let db = dbc::DbcDatabase::parse(FLOAT_DBC).unwrap();
        let doubles = db.find_message(CanId::Standard(0x400)).unwrap();
        assert_eq!(doubles.signals[0].value_type, dbc::DbcValueType::Float64);
        let floats = db.find_message(CanId::Extended(0x101)).unwrap();
        assert_eq!(floats.signals[0].value_type, dbc::DbcValueType::Float32);
        assert_eq!(floats.signals[1].value_type, dbc::DbcValueType::Signed);

        // Energy holds -0.1_f64 (0xBFB9_9999_9999_999A, Intel). Temp holds 2.0_f32 (Motorola);
        // Count holds the bits of 1.5_f32 but is an integer.
        let log = "(1.000000) can0 400#9A9999999999B9BF\n\
                   (2.000000) can0 00000101#400000000000C03F\n";
        let frames = candump::decode_candump(&db, log);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].signals["Energy"], -0.1);
        assert_eq!(frames[1].signals["Temp"], 2.0 * 0.5 + 10.0);
        assert_eq!(frames[1].signals["Count"], 1_069_547_520.0);
    }

    #[test]
    fn sig_valtype_rejects_floats_that_are_not_32_or_64_bits() {
        let dbc = "VERSION \"1.0\"
BO_ 5 Bad: 8 ECU
 SG_ Half : 0|16@1- (1,0) [0|0] \"\" HOST
SIG_VALTYPE_ 5 Half : 1;
";
        let err = dbc::DbcDatabase::parse(dbc).unwrap_err();
        assert_eq!(
            err.to_string(),
            "line 4: float signal 'Bad.Half' must be 32 bits long, not 16"
        );
    }

    #[test]
    fn sig_valtype_grammar_variants_and_unknown_entries() {
        let base =
            "VERSION \"1.0\"\nBO_ 5 Msg: 8 ECU\n SG_ Value : 0|32@1- (1,0) [0|0] \"\" HOST\n";
        // The DBC grammar has no colon; tools add one. Both mark the signal.
        for entry in ["SIG_VALTYPE_ 5 Value : 1;", "SIG_VALTYPE_ 5 Value 1;"] {
            let db = dbc::DbcDatabase::parse(&format!("{base}{entry}\n")).unwrap();
            assert_eq!(
                db.messages[0].signals[0].value_type,
                dbc::DbcValueType::Float32
            );
        }
        // Type 0 keeps the integer sign from SG_; unknown signals cannot be misdecoded, so skip.
        for entry in ["SIG_VALTYPE_ 5 Value : 0;", "SIG_VALTYPE_ 5 Missing : 1;"] {
            let db = dbc::DbcDatabase::parse(&format!("{base}{entry}\n")).unwrap();
            assert_eq!(
                db.messages[0].signals[0].value_type,
                dbc::DbcValueType::Signed
            );
        }
        let err =
            dbc::DbcDatabase::parse(&format!("{base}SIG_VALTYPE_ 5 Value : 3;\n")).unwrap_err();
        assert!(
            matches!(err, dbc::DbcError::Syntax { line: 4, .. }),
            "{err}"
        );
    }

    #[test]
    fn codegen_emits_float_value_types() {
        let db = dbc::DbcDatabase::parse(FLOAT_DBC).unwrap();
        let rust_src = codegen::generate_rust(&db);
        assert!(rust_src.contains("value_type: ValueType::Float64,"));
        assert!(rust_src.contains("value_type: ValueType::Float32,"));
    }

    #[test]
    fn codegen_emits_no_std_structs_and_methods() {
        let db = dbc::DbcDatabase::parse(MOTOR_DBC).unwrap();
        let rust_src = codegen::generate_rust(&db);
        assert!(rust_src.contains("pub struct MotorTelemetry"));
        assert!(rust_src.contains("pub struct BmsStatus"));
        assert!(rust_src.contains("pub const ID: u32 = 0x100;"));
        assert!(rust_src.contains("pub const ID: u32 = 0x200;"));
        assert!(rust_src.contains("pub fn decode(frame: &CanFrame)"));
        assert!(rust_src.contains("pub fn encode(&self, out: &mut [u8])"));
        assert!(rust_src.contains("ByteOrder::Motorola"));
        assert!(rust_src.contains("ByteOrder::Intel"));
    }

    #[test]
    fn codegen_escapes_names_that_are_rust_keywords() {
        let dbc = r#"
VERSION "1.0"
BO_ 100 Self: 8 ECU
 SG_ Type : 0|8@1+ (1,0) [0|255] "" HOST
 SG_ Self : 8|8@1+ (1,0) [0|255] "" HOST
 SG_ TypeCode : 16|8@1+ (1,0) [0|255] "" HOST
"#;
        let db = dbc::DbcDatabase::parse(dbc).unwrap();
        let rust_src = codegen::generate_rust(&db);
        assert!(rust_src.contains("pub struct Self_ {"));
        assert!(rust_src.contains("impl Self_ {"));
        assert!(rust_src.contains("pub r#type: f64,"));
        assert!(rust_src.contains("r#type: decode_physical(data, &Self::TYPE_SPEC)?,"));
        assert!(rust_src.contains("&Self::TYPE_SPEC, self.r#type)?;"));
        // `self` cannot be a raw identifier, so it gets a suffix instead.
        assert!(rust_src.contains("pub self_: f64,"));
        assert!(rust_src.contains("&Self::SELF_SPEC, self.self_)?;"));
        // Names that only start with a keyword stay as they are.
        assert!(rust_src.contains("pub type_code: f64,"));
    }
}
