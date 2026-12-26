//! The program itself: what it writes where, and how it ends.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use canframe_cli::candump::decode_candump;
use canframe_cli::dbc::DbcDatabase;

const DBC: &str = "VERSION \"\"
BO_ 256 Motor: 8 ECU
 SG_ Speed : 0|16@1+ (0.5,0) [0|100] \"rpm\" HOST
 SG_ Heat : 16|8@1- (1,-40) [0|0] \"\" HOST
BO_ 257 Wide: 8 ECU
 SG_ Value : 0|64@1- (1,0) [-1.7976931348623157E+308|1.7976931348623157E+308] \"\" HOST
SIG_VALTYPE_ 257 Value : 2;
";
const LOG: &str = "(1.5) can0 100#10270A
can0 101#9C7500883CE4377E
";

/// Writes a file into the directory that cargo has for this test.
fn file(name: &str, content: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    fs::write(&path, content).unwrap();
    path
}

fn canframe(command: &str, options: &[(&str, &Path)]) -> Command {
    let mut program = Command::new(env!("CARGO_BIN_EXE_canframe"));
    program.arg(command);
    for (name, path) in options {
        program.arg(name).arg(path);
    }
    program
}

/// Runs the program and returns its output and its notes.
fn run(program: &mut Command) -> (String, String) {
    let Output {
        status,
        stdout,
        stderr,
    } = program.output().unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    let (stdout, stderr) = (text(stdout), text(stderr));
    assert!(status.success(), "{status}: {stderr}");
    (stdout, stderr)
}

#[test]
fn decode_writes_text_or_json() {
    let dbc = file("plain.dbc", DBC);
    let log = file("plain.log", LOG);
    let options: [(&str, &Path); 2] = [("--dbc", &dbc), ("--log", &log)];
    let text = "1.500000 can0 Motor (0x100)
  Heat                 = -30
  Speed                = 5000
- can0 Wide (0x101)
  Value                = 1e300
";
    let no_notes = String::new();
    assert_eq!(
        run(&mut canframe("decode", &options)),
        (text.to_owned(), no_notes.clone())
    );

    let db = DbcDatabase::parse(DBC).unwrap();
    for content in [LOG, "", "# Only a note.\n"] {
        fs::write(&log, content).unwrap();
        let frames = decode_candump(&db, content);
        let json = serde_json::to_string_pretty(&frames).unwrap() + "\n";
        let output = run(canframe("decode", &options).arg("--json"));
        assert_eq!(output, (json, no_notes.clone()));
    }
}

#[test]
fn decode_says_what_it_left_out() {
    let dbc = file("notes.dbc", DBC);
    let log = file(
        "notes.log",
        "# Two frames that nobody knows.\ncan0 222#11\ncan0 100#\ncan0 333#11\ncan0 100#1\ncan0\n",
    );
    let (stdout, notes) = run(&mut canframe("decode", &[("--dbc", &dbc), ("--log", &log)]));
    assert_eq!(stdout, "- can0 Motor (0x100)\n");
    assert_eq!(
        notes,
        "note: lines that are no candump frame: 2, the first is line 5
note: frames with an ID that is not in the DBC file: 2\n"
    );
}

#[test]
fn inspect_shows_large_and_small_numbers_with_an_exponent() {
    let dbc = DBC.replace("(0.5,0) [0|100]", "(1E-9,0.0000001) [0|1E21]");
    let dbc = file("numbers.dbc", &dbc);
    let (stdout, _) = run(&mut canframe("inspect", &[("--dbc", &dbc)]));
    assert!(
        stdout.contains("scale=1e-9 offset=0.0000001 [0|1e21] \"rpm\""),
        "{stdout}"
    );
    let limits = "[-1.7976931348623157e308|1.7976931348623157e308]";
    assert!(stdout.contains(limits), "{stdout}");
}

#[test]
fn a_reader_that_has_seen_enough_is_no_error() {
    // More than the buffer of a pipe can hold.
    let mut dbc = DBC.to_owned();
    for id in 300..1500 {
        let _ = write!(
            dbc,
            "BO_ {id} Msg{id}: 8 ECU\n SG_ Speed : 0|16@1+ (0.5,0) [0|100] \"rpm\" HOST\n"
        );
    }
    let dbc = file("pipe.dbc", &dbc);
    let log = file("pipe.log", &LOG.repeat(3000));
    let log: (&str, &Path) = ("--log", &log);
    for (command, option) in [
        ("inspect", None),
        ("codegen", None),
        ("decode", Some("--text")),
        ("decode", Some("--json")),
    ] {
        let mut options: Vec<(&str, &Path)> = vec![("--dbc", &dbc)];
        options.extend(option.map(|_| log));
        let mut program = canframe(command, &options);
        program.args(option.filter(|&option| option == "--json"));
        let mut child = program
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stdout.take());
        let Output { status, stderr, .. } = child.wait_with_output().unwrap();
        let notes = String::from_utf8_lossy(&stderr);
        assert!(
            status.success() && notes.is_empty(),
            "{command} {status}: {notes}"
        );
    }
}

#[test]
fn a_file_that_is_not_there_is_an_error() {
    let dbc = file("there.dbc", DBC);
    let missing = Path::new("not/there");
    for options in [
        vec![("--dbc", missing), ("--log", missing)],
        vec![("--dbc", &*dbc), ("--log", missing)],
    ] {
        let output = canframe("decode", &options).output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(output.stdout, b"");
        let notes = String::from_utf8_lossy(&output.stderr);
        assert!(notes.contains("failed to read not/there"), "{notes}");
    }
}
