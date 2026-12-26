//! DBC files in unusual but valid shapes, and files that have to be refused.

use canframe_cli::candump::decode_candump;
use canframe_cli::codegen::generate_rust;
use canframe_cli::dbc::{DbcDatabase, DbcValueType};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::Index;

const PLAIN: &str = r#"VERSION "1.0"

NS_ :
	NS_DESC_
	CM_
	BA_
	FILTER
	SIG_VALTYPE_

BS_:

BU_: ECU HOST

BO_ 256 First: 8 ECU
 SG_ Mode M : 0|8@1+ (1,0) [0|255] "" HOST
 SG_ Speed m0 : 8|16@1- (0.5,-40) [-40|100] "km/h" HOST,ECU
 SG_ Load m1 : 15|16@0+ (1E-2,0) [0|100] "%" HOST

BO_ 2147483905 Second: 4 ECU
 SG_ Force : 0|32@1- (1,0) [0|0] "N" HOST

CM_ "About the file.";
CM_ BU_ ECU "About the sender.";
CM_ BO_ 256 "About the message.";
CM_ SG_ 256 Speed "About the signal.";
BA_DEF_ BO_ "GenMsgCycleTime" INT 0 65535;
BA_DEF_DEF_ "GenMsgCycleTime" 100;
BA_ "GenMsgCycleTime" BO_ 256 20;
BA_ "SystemSignalLongSymbol" SG_ 256 Load "The_Load";
VAL_ 256 Mode 0 "Speed" 1 "Load" ;
SIG_VALTYPE_ 2147483905 Force : 1;
SG_MUL_VAL_ 256 Load Mode 1-1, 5-9;
"#;

/// Everything that is known about the file, as text that can be compared.
fn read(dbc: &str) -> String {
    match DbcDatabase::parse_bytes(dbc.as_bytes()) {
        Ok(db) => serde_json::to_string_pretty(&db).unwrap(),
        Err(err) => panic!("{err}\n{dbc}"),
    }
}

fn error(dbc: &str) -> String {
    DbcDatabase::parse(dbc).unwrap_err().to_string()
}

fn outside_quotes(dbc: &str, change: impl Fn(&str) -> String) -> String {
    let parts = dbc.split('"').enumerate();
    let changed = parts.map(|(at, part)| match at % 2 {
        0 => change(part),
        _ => part.to_owned(),
    });
    changed.collect::<Vec<_>>().join("\"")
}

#[test]
fn spaces_and_line_ends_do_not_matter() {
    let plain = read(PLAIN);
    assert!(plain.contains("The_Load") && plain.contains("float32"));

    for line_end in ["\r\n", "\r", "\n\n", " // A note.\n", " "] {
        assert_eq!(read(&PLAIN.replace('\n', line_end)), plain, "{line_end:?}");
    }
    for space in ["\t", "  ", " \t "] {
        let dbc = outside_quotes(PLAIN, |part| part.replace(' ', space));
        assert_eq!(read(&dbc), plain, "{space:?}");
    }
    let wide = outside_quotes(PLAIN, |part| {
        let spaced = |symbol| format!(" {symbol} ");
        let symbols = [":", "|", "@", "(", ")", "[", "]", ",", ";"];
        let wide = symbols.iter().fold(part.to_owned(), |text, symbol| {
            text.replace(symbol, &spaced(*symbol))
        });
        wide.replace("1+", "1 +").replace("1-1", "1 - 1")
    });
    assert_eq!(read(&wide), plain);
    let narrow = outside_quotes(PLAIN, |part| {
        [" : ", ": ", " (", ") ", " [", "] ", ", "]
            .iter()
            .fold(part.to_owned(), |text, symbol| {
                text.replace(symbol, symbol.trim())
            })
    });
    assert_eq!(read(&narrow.replace("\" HOST", "\"HOST")), plain);
    // Line breaks inside a record, a node list over several lines, and needless semicolons.
    let broken = PLAIN
        .replace("1-1, 5-9", "1-1,\n  5-9")
        .replace("BU_: ECU HOST", "BU_:\n  ECU\n  HOST")
        .replace("8 ECU\n", "8 ECU;\n")
        .replace("[-40|100]", "\n   [-40|100]");
    assert_eq!(read(&broken), plain);
}

#[test]
fn text_in_quotes_is_never_a_record() {
    let comment =
        "Old version:\r\nBO_ 700 Old: 8 ECU\r\n SG_ Old : 0|8@1+ (1,0) [0|1] \\\"\\\" X;\r\n\
                   CM_ BO_ 256 none\r\nSIG_VALTYPE_ 256 Speed : 1;";
    let dbc = PLAIN.replace("About the signal.", comment);
    let db = DbcDatabase::parse(&dbc).unwrap();
    let read = "Old version:\nBO_ 700 Old: 8 ECU\n SG_ Old : 0|8@1+ (1,0) [0|1] \"\" X;\n\
                CM_ BO_ 256 none\nSIG_VALTYPE_ 256 Speed : 1;";
    assert_eq!(db.messages[0].signals[1].comment.as_deref(), Some(read));
    let read = PLAIN.replace("About the signal.", "");
    let mut without = DbcDatabase::parse(&read).unwrap();
    without.messages[0].signals[1]
        .comment
        .clone_from(&db.messages[0].signals[1].comment);
    assert_eq!(
        serde_json::to_string(&db).unwrap(),
        serde_json::to_string(&without).unwrap()
    );

    // An inch mark as the unit.
    let db = DbcDatabase::parse(&PLAIN.replace("km/h", "\\\"")).unwrap();
    assert_eq!(db.messages[0].signals[1].unit, "\"");
    assert_eq!(db.messages[0].signals[1].receivers, ["HOST", "ECU"]);
}

#[test]
fn records_that_do_not_change_the_decoding_may_be_wrong() {
    let plain = read(PLAIN);
    for (from, to) in [
        ("CM_ \"About the file.\";", "CM_ SG_ 256 \"No name.\";"),
        ("CM_ \"About the file.\";", "CM_ 256 \"No keyword.\";"),
        ("CM_ \"About the file.\";", "CM_ BO_ 256 About;"),
        ("1 \"Load\" ;", "1 \"Load\""),
        ("BA_DEF_ BO_ ", "BA_DEF_ "),
        ("BS_:", "BS_: 500:12,34"),
        ("BS_:\n", ""),
    ] {
        assert!(PLAIN.contains(from), "{from}");
        assert_eq!(read(&PLAIN.replace(from, to)), plain, "{to}");
    }
}

#[test]
fn a_missing_quote_is_found_and_swallows_no_message() {
    let end = "BO_ 7 Last: 8 ECU\n SG_ Unit : 0|8@1+ (1,0) [0|255] \"V\" HOST\n";
    let more = format!("{PLAIN}VAL_ 256 Mode 0 \"Off\" 1 \"On\" ;\n{end}");
    let expected = |line: usize, begin: usize| {
        format!(
            "line {line}: the text that begins on line {begin} has no end before the next record"
        )
    };
    // The number of quotes stays even, so the file ends outside of a text.
    for (from, to, line) in [
        ("1 \"Load\" ;", "1 \"Load ;", 30),
        ("\"About the file.\";", "\"About the file.;", 22),
        ("\"About the signal.\";", "\"About the signal.;", 25),
        ("20;\n", "\"20;\n", 28),
    ] {
        assert!(more.contains(from), "{from}");
        let dbc = more.replace(from, to).replace("\"V\"", "\"V");
        assert_eq!(error(&dbc), expected(line, line), "{to}");
    }
    let dbc = more.replace("\"km/h\"", "\"km/h").replace("\"V\"", "\"V");
    assert_eq!(
        error(&dbc),
        "line 17: expected a record such as BO_ or SG_, found a quoted text"
    );

    // Lines like these are fine in a text that ends where it should.
    let attribute = "BA_ \"History\" \"First:\nBO_ 5 is new\nVAL_ too\";\n";
    let comment = "CM_ BU_ ECU \"Sends\nBO_ 256\";\nCM_ \"See\nSG_ Mode\";\n";
    assert_eq!(read(&format!("{PLAIN}{attribute}{comment}")), read(PLAIN));
}

#[test]
fn a_long_name_may_be_the_short_name_of_another_signal() {
    let names = "BA_ \"SystemSignalLongSymbol\" SG_ 256 Speed \"Mode\";
BA_ \"SystemSignalLongSymbol\" SG_ 256 Mode \"Page\";\n";
    let db = DbcDatabase::parse(&format!("{PLAIN}{names}")).unwrap();
    let signals = &db.messages[0].signals;
    let names: Vec<&str> = signals.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Page", "Mode", "The_Load"]);
    let selectors = signals.iter().filter_map(|s| s.multiplexing.as_ref());
    assert!(selectors.map(|m| m.selector.as_str()).eq(["Page", "Page"]));
}

#[test]
fn refuses_two_signals_or_messages_that_it_could_not_tell_apart() {
    assert_eq!(
        error(&PLAIN.replace("SG_ Load m1", "SG_ Mode m1")),
        "message 'First' has two signals with the name 'Mode'"
    );
    // The names count that are shown in the end.
    let long = "BA_ \"SystemSignalLongSymbol\" SG_ 256 Speed \"The_Load\";\n";
    assert_eq!(
        error(&format!("{PLAIN}{long}")),
        "message 'First' has two signals with the name 'The_Load'"
    );
    assert_eq!(
        error(&PLAIN.replace("BO_ 2147483905", "BO_ 256")),
        "messages 'First' and 'Second' have the same ID 0x100"
    );
    // An extended ID is another one.
    let dbc = PLAIN.replace("BO_ 2147483905", "BO_ 2147483904");
    assert_eq!(DbcDatabase::parse(&dbc).unwrap().messages.len(), 2);
}

#[test]
fn says_what_is_wrong_with_utf_16_and_empty_files() {
    let error = |bytes: &[u8]| DbcDatabase::parse_bytes(bytes).unwrap_err().to_string();
    // This is what `>` writes in Windows PowerShell.
    let mut utf16 = vec![0xFF, 0xFE];
    utf16.extend(PLAIN.encode_utf16().flat_map(u16::to_le_bytes));
    let expected = "line 1: the file is UTF-16; save it as UTF-8";
    assert_eq!(error(&utf16), expected);
    assert_eq!(error(&[0xFE, 0xFF, 0, b'V']), expected);
    for empty in ["", " \r\n\n", "\u{feff}", "// Nothing.\n"] {
        assert_eq!(error(empty.as_bytes()), "line 1: the file has no records");
    }
    assert!(DbcDatabase::parse("VERSION \"\"\n").is_ok());
}

#[test]
fn reads_messages_that_need_several_frames() {
    // J1939 sends messages of up to 1785 bytes in pieces. The rest of such a file is still of use.
    let dbc = PLAIN
        .replace("Second: 4", "Second: 1785")
        .replace("Force : 0|32", "Force : 14248|32");
    let db = DbcDatabase::parse(&dbc).unwrap();
    assert_eq!(db.messages[1].dlc, 1785);
    assert_eq!(
        error(&dbc.replace("14248|32", "14249|32")),
        "signal 'Second.Force' exceeds frame length 1785 at byte 1785"
    );
    let two = " SG_ Force : 14248|32@1- (1,0) [0|0] \"N\" HOST\n";
    assert!(dbc.contains(two));
    let twice = format!(
        "{two}{}",
        two.replace("Force : 14248|32", "Other : 14279|8")
    );
    assert_eq!(
        error(&dbc.replace(two, &twice.replace("14279|8@1", "14279|8@0"))),
        "bit overlap in 'Second': 'Force' and 'Other' both occupy byte 1784 bit 0"
    );
    assert!(DbcDatabase::parse(&dbc.replace(two, &twice.replace("14279", "14240"))).is_ok());
}

#[test]
fn names_may_start_with_a_digit() {
    let dbc = PLAIN.replace("First", "2017_1").replace("Speed", "5_SEC");
    let db = DbcDatabase::parse(&dbc).unwrap();
    assert_eq!(db.messages[0].name, "2017_1");
    assert_eq!(db.messages[0].signals[1].name, "5_SEC");
}

#[test]
fn a_record_is_only_about_the_exact_id() {
    // 536870917 is 5 with bit 29 set, and no frame has such an ID.
    let dbc = "BO_ 5 Msg: 8 ECU\n SG_ Value : 0|32@1- (1,0) [0|0] \"\" HOST\n\
               SIG_VALTYPE_ 536870917 Value : 1;\n";
    let db = DbcDatabase::parse(dbc).unwrap();
    assert_eq!(db.messages[0].signals[0].value_type, DbcValueType::Signed);
}

#[test]
fn limits_that_are_rounded_up_stay_finite() {
    // This is how .NET programs write `double.MaxValue`.
    let dbc = PLAIN.replace(
        "[-40|100]",
        "[-1.79769313486232E+308|1.79769313486232E+308]",
    );
    let db = DbcDatabase::parse(&dbc).unwrap();
    let speed = &db.messages[0].signals[1];
    assert_eq!((speed.min, speed.max), (f64::MIN, f64::MAX));
}

#[test]
fn refuses_what_it_does_not_understand() {
    for (from, to, message) in [
        (
            " SG_ Load",
            " SG Load",
            "line 17: expected a record such as BO_ or SG_, found 'SG'",
        ),
        (
            "BO_ 2147483905",
            "BO 2147483905",
            "line 19: expected a record such as BO_ or SG_, found 'BO'",
        ),
        (
            "BO_ 256 First:",
            "BO_ 0x100 First:",
            "line 14: expected a message ID in BO_, found '0x100'",
        ),
        (
            "First: 8",
            "First 8",
            "line 14: expected ':' in BO_, found '8'",
        ),
        (
            "0|8@1+",
            "0|8@2+",
            "line 15: expected the byte order 0 or 1 in SG_, found '2+'",
        ),
        (
            "0|8@1+",
            "0|8@1",
            "line 15: expected the sign + or - in SG_, found '('",
        ),
        (
            "(0.5,-40)",
            "(nan,-40)",
            "line 16: expected a factor in SG_, found 'nan'",
        ),
        (
            "(0.5,-40)",
            "(0.5,1e999)",
            "line 16: factor or offset of 'Speed' is too large",
        ),
        (
            "\"km/h\"",
            "km/h",
            "line 16: expected a quoted unit in SG_, found 'km/h'",
        ),
        (
            "Force : 1;",
            "Force : 1 2;",
            "line 31: expected ';' in SIG_VALTYPE_, found '2'",
        ),
        ("5-9;", "9-5;", "line 32: the range 9-5 goes backwards"),
        (
            "\"Load\" ;",
            "\"Load ;",
            "line 30: the text that begins on line 30 has no end",
        ),
    ] {
        assert!(PLAIN.contains(from), "{from}");
        assert_eq!(error(&PLAIN.replacen(from, to, 1)), message, "{to}");
    }
    assert_eq!(
        error("Dear customer,\nplease find attached\n"),
        "line 1: expected a record such as BO_ or SG_, found 'Dear'"
    );
    assert_eq!(
        error("BO_ 256 First: 8 ECU\n SG_ Mode"),
        "line 2: expected ':' in SG_, found the end of the file"
    );
}

#[test]
fn a_comment_over_several_lines_stays_a_comment_in_generated_code() {
    let dbc = PLAIN
        .replace("About the message.", "First.\n\n    Second;")
        .replace("About the signal.", "One\r\nTwo\r");
    let code = generate_rust(&DbcDatabase::parse(&dbc).unwrap());
    assert!(code.contains("\n/// First.\n///\n/// Second;\n#[derive("));
    assert!(code.contains("\n    /// One\n    /// Two\n    pub speed: "));
}

proptest! {
    /// A damaged file is read or refused. Nothing panics, also not when the result is used.
    #[test]
    fn damaged_files_do_not_panic(
        edits in vec((any::<Index>(), 0_usize..30, "[ -~\n\r\t€]{0,3}"), 1..5),
        frame in "[0-9A-F]{0,16}",
    ) {
        let mut dbc: Vec<char> = PLAIN.chars().collect();
        for (at, len, text) in edits {
            let at = at.index(dbc.len());
            let end = dbc.len().min(at + len);
            dbc.splice(at..end, text.chars());
        }
        let dbc: String = dbc.into_iter().collect();
        if let Ok(db) = DbcDatabase::parse(&dbc) {
            let _ = decode_candump(&db, &format!("can0 100#{frame}\ncan0 00000101#{frame}\n"));
            let _ = generate_rust(&db);
        }
    }
}
