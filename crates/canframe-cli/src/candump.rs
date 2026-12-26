//! Linux `SocketCAN` `candump` log parser and physical-unit frame decoder.

use std::collections::BTreeMap;
use std::io::{self, BufRead};

use canframe::{decode_physical, CanFrame, CanId};
use serde::Serialize;

use crate::dbc::{DbcDatabase, DbcMessage};

/// Decoded single line from a `candump` capture.
#[derive(Debug, Clone, Serialize)]
pub struct DecodedFrame {
    pub timestamp: Option<f64>,
    pub interface: String,
    pub id_hex: String,
    pub message: String,
    pub signals: BTreeMap<String, f64>,
}

/// Timestamp, interface and frame of a line.
type LogFrame = (Option<f64>, String, CanFrame);

/// Why a line gives no frame.
enum NoFrame {
    /// There is nothing to decode: an empty line, a note, a remote frame or an error frame.
    NoData,
    /// It is no frame, is cut off or has a format that is not known here.
    Unknown,
}

/// Parses one `SocketCAN` `candump` line, from a log file (`(ts) can0 123#DEADBEEF`,
/// `can0 123##0DEADBEEF`) or from the screen (`can0  123   [4]  DE AD BE EF`).
#[must_use]
pub fn parse_candump_line(line: &str) -> Option<(Option<f64>, String, CanFrame)> {
    read_line(line).ok()
}

fn read_line(line: &str) -> Result<LogFrame, NoFrame> {
    // The option `-e` explains error frames in lines that begin with a tab.
    let is_error_text = line.starts_with('\t') && !line.contains(['#', '[']);
    let line = line.trim_start_matches('\u{feff}').trim();
    if line.is_empty() || line.starts_with('#') || is_error_text {
        return Err(NoFrame::NoData);
    }
    let mut words = line.split_whitespace();
    let mut interface = words.next().ok_or(NoFrame::Unknown)?;
    let mut timestamp = None;
    if let Some(time) = interface.strip_prefix('(') {
        let seconds = time.strip_suffix(')').and_then(|time| time.parse().ok());
        timestamp = seconds.filter(|seconds: &f64| seconds.is_finite());
        timestamp.ok_or(NoFrame::Unknown)?;
        interface = words.next().ok_or(NoFrame::Unknown)?;
    }
    // The option `-c` writes color codes, in front of the time or around the name.
    if interface.contains(char::is_control) {
        return Err(NoFrame::Unknown);
    }
    let words: Vec<&str> = words.collect();
    let first = words.first().ok_or(NoFrame::Unknown)?;
    let frame = match first.split_once('#') {
        Some((id, data)) => read_file_frame(id, data)?,
        None => read_screen_frame(&words)?,
    };
    Ok((timestamp, interface.to_owned(), frame))
}

/// Reads `<id>#<data>`, `<id>#R<length>` or `<id>##<flags><data>`. After 8 bytes of data there can be
/// `_<DLC>`, the length code of the frame if it was above 8.
fn read_file_frame(id: &str, data: &str) -> Result<CanFrame, NoFrame> {
    let id = read_id(id)?;
    if data.starts_with('R') {
        return Err(NoFrame::NoData);
    }
    let is_digit = |text: &str| text.len() == 1 && hex_nibble(text.as_bytes()[0]).is_some();
    let (is_fd, data) = if let Some(rest) = data.strip_prefix('#') {
        // Without a check of the flags, a line that was cut off gives wrong data.
        let flags = rest.get(..1).filter(|flags| is_digit(flags));
        flags.ok_or(NoFrame::Unknown)?;
        (true, &rest[1..])
    } else {
        match data.split_once('_') {
            Some((data, dlc)) if is_digit(dlc) => (false, data),
            _ => (false, data),
        }
    };
    new_frame(id, data, is_fd)
}

/// Reads the columns `<id> [<length>] <byte> <byte> ...`. Options put others before the ID and
/// after the data. The length has two digits for CAN FD; the option `-8` writes `{<DLC>}`.
fn read_screen_frame(words: &[&str]) -> Result<CanFrame, NoFrame> {
    let mut lengths = words.iter().enumerate().skip(1).filter_map(|(at, word)| {
        let digits = word.strip_prefix('[').and_then(|w| w.strip_suffix(']'));
        if let Some(digits) = digits {
            return Some((at, read_number(digits, 10)? as usize, digits.len() == 2));
        }
        let dlc = word.strip_prefix('{')?.strip_suffix('}')?;
        Some((at, read_number(dlc, 16)?.min(8) as usize, false))
    });
    let (at, length, is_fd) = lengths.next().ok_or(NoFrame::Unknown)?;
    let id = read_id(words[at - 1])?;
    let rest = &words[at + 1..];
    if rest.first() == Some(&"remote") {
        return Err(NoFrame::NoData);
    }
    let bytes = rest.get(..length).ok_or(NoFrame::Unknown)?;
    if bytes.iter().any(|byte| byte.len() != 2) {
        return Err(NoFrame::Unknown);
    }
    new_frame(id, &bytes.concat(), is_fd)
}

/// Extended IDs have eight digits, the others three. Error frames have bit 29 set.
fn read_id(digits: &str) -> Result<CanId, NoFrame> {
    let raw = read_number(digits, 16).ok_or(NoFrame::Unknown)?;
    if (0x2000_0000..0x4000_0000).contains(&raw) {
        return Err(NoFrame::NoData);
    }
    let id = match u16::try_from(raw) {
        Ok(raw) if digits.len() <= 3 => CanId::standard(raw),
        _ => CanId::extended(raw),
    };
    id.map_err(|_| NoFrame::Unknown)
}

fn read_number(digits: &str, radix: u32) -> Option<u32> {
    // `from_str_radix` takes a sign.
    let digits = Some(digits).filter(|digits| !digits.starts_with('+'))?;
    u32::from_str_radix(digits, radix).ok()
}

fn new_frame(id: CanId, hex: &str, is_fd: bool) -> Result<CanFrame, NoFrame> {
    let payload = decode_hex(hex).ok_or(NoFrame::Unknown)?;
    CanFrame::new(id, &payload, is_fd).map_err(|_| NoFrame::Unknown)
}

/// Decodes a log of any size, one line after the other.
pub struct LogDecoder<'a, R> {
    db: &'a DbcDatabase,
    log: R,
    line: Vec<u8>,
    line_number: u64,
    skipped: Skipped,
}

/// What [`LogDecoder`] left out so far. Remote frames and error frames are not counted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Skipped {
    /// Frames with an ID that is not in the database.
    pub unknown_ids: u64,
    /// Lines that are no frame, are cut off or have a format that this decoder does not know.
    pub unknown_lines: u64,
    /// The first of these lines, counted from 1.
    pub first_unknown_line: Option<u64>,
}

impl<'a, R: BufRead> LogDecoder<'a, R> {
    pub const fn new(db: &'a DbcDatabase, log: R) -> Self {
        Self {
            db,
            log,
            line: Vec::new(),
            line_number: 0,
            skipped: Skipped {
                unknown_ids: 0,
                unknown_lines: 0,
                first_unknown_line: None,
            },
        }
    }

    #[must_use]
    pub const fn skipped(&self) -> Skipped {
        self.skipped
    }
}

/// Gives all frames whose ID is in the database.
impl<R: BufRead> Iterator for LogDecoder<'_, R> {
    type Item = io::Result<DecodedFrame>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            self.line.clear();
            match self.log.read_until(b'\n', &mut self.line) {
                Ok(0) => return None,
                Ok(_) => self.line_number += 1,
                Err(error) => return Some(Err(error)),
            }
            match read_line(&String::from_utf8_lossy(&self.line)) {
                Ok((timestamp, interface, frame)) => match self.db.find_message(frame.id) {
                    Some(msg) => {
                        return Some(Ok(decode_frame(msg, timestamp, interface, &frame)));
                    }
                    None => self.skipped.unknown_ids += 1,
                },
                Err(NoFrame::NoData) => {}
                Err(NoFrame::Unknown) => {
                    self.skipped.unknown_lines += 1;
                    let first = &mut self.skipped.first_unknown_line;
                    first.get_or_insert(self.line_number);
                }
            }
        }
    }
}

fn decode_frame(
    msg: &DbcMessage,
    timestamp: Option<f64>,
    interface: String,
    frame: &CanFrame,
) -> DecodedFrame {
    let mut signals = BTreeMap::new();
    for sig in &msg.signals {
        if !msg.is_active(sig, frame.payload()) {
            continue;
        }
        if let Ok(val) = decode_physical(frame.payload(), &sig.spec()) {
            signals.insert(sig.name.clone(), val);
        }
    }
    DecodedFrame {
        timestamp,
        interface,
        id_hex: format!("0x{:X}", frame.id.raw()),
        message: msg.name.clone(),
        signals,
    }
}

/// Decodes all recognized frames from `candump` text using `db`. Of multiplexed signals, only
/// those that the selector of the frame chooses are in the result.
#[must_use]
pub fn decode_candump(db: &DbcDatabase, input: &str) -> Vec<DecodedFrame> {
    // Reading from memory cannot fail.
    LogDecoder::new(db, input.as_bytes()).flatten().collect()
}

fn decode_hex(input: &str) -> Option<Vec<u8>> {
    if !input.len().is_multiple_of(2) {
        return None;
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.as_chunks::<2>().0 {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
