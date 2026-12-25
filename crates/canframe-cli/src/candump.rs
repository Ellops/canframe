//! Linux `SocketCAN` `candump` log parser and physical-unit frame decoder.

use std::collections::BTreeMap;

use canframe::{decode_physical, CanFrame, CanId};
use serde::Serialize;

use crate::dbc::DbcDatabase;

/// Decoded single line from a `candump` capture.
#[derive(Debug, Clone, Serialize)]
pub struct DecodedFrame {
    pub timestamp: Option<f64>,
    pub interface: String,
    pub id_hex: String,
    pub message: String,
    pub signals: BTreeMap<String, f64>,
}

/// Parses one `SocketCAN` `candump` line (`(ts) can0 123#DEADBEEF` or `can0 123##0DEADBEEF`).
#[must_use]
pub fn parse_candump_line(line: &str) -> Option<(Option<f64>, String, CanFrame)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let mut parts = trimmed.split_whitespace();
    let first = parts.next()?;
    let (timestamp, iface) =
        if let Some(ts_inner) = first.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
            let ts = ts_inner.parse::<f64>().ok()?;
            let iface = parts.next()?;
            (Some(ts), iface.to_owned())
        } else {
            (None, first.to_owned())
        };
    let frame_tok = parts.next()?;
    let (id_str, rest_hex) = frame_tok.split_once('#')?;
    let (is_fd, payload_hex) = if let Some(fd_rest) = rest_hex.strip_prefix('#') {
        // CAN-FD format: id##<flags_nibble><hex_bytes>
        let trimmed_fd = if fd_rest.len() % 2 == 1 {
            &fd_rest[1..]
        } else {
            fd_rest
        };
        (true, trimmed_fd)
    } else {
        (false, rest_hex)
    };

    let raw_id = u32::from_str_radix(id_str, 16).ok()?;
    let can_id = if id_str.len() > 3 || raw_id > 0x7FF {
        CanId::extended(raw_id).ok()?
    } else {
        #[allow(clippy::cast_possible_truncation)]
        CanId::standard(raw_id as u16).ok()?
    };
    let payload = decode_hex(payload_hex)?;
    let frame = CanFrame::new(can_id, &payload, is_fd).ok()?;
    Some((timestamp, iface, frame))
}

/// Decodes all recognized frames from `candump` text using `db`. Of multiplexed signals, only
/// those that the selector of the frame chooses are in the result.
#[must_use]
pub fn decode_candump(db: &DbcDatabase, input: &str) -> Vec<DecodedFrame> {
    let mut decoded = Vec::new();
    for line in input.lines() {
        let Some((timestamp, interface, frame)) = parse_candump_line(line) else {
            continue;
        };
        let Some(msg) = db.find_message(frame.id) else {
            continue;
        };
        let mut signals = BTreeMap::new();
        for sig in &msg.signals {
            if !msg.is_active(sig, frame.payload()) {
                continue;
            }
            if let Ok(val) = decode_physical(frame.payload(), &sig.spec()) {
                signals.insert(sig.name.clone(), val);
            }
        }
        decoded.push(DecodedFrame {
            timestamp,
            interface,
            id_hex: format!("0x{:X}", frame.id.raw()),
            message: msg.name.clone(),
            signals,
        });
    }
    decoded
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
