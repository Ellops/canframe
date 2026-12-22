//! Pure-Rust Vector `DBC` parser supporting `VERSION`, `BO_`, `SG_`, `CM_`, and `SIG_VALTYPE_`
//! with overlap validation.

use std::collections::HashMap;

use canframe::{bit_position, ByteOrder, CanId, SignalSpec, ValueType};
use serde::Serialize;
use thiserror::Error;

/// Parsed `DBC` database.
#[derive(Debug, Clone, Default, Serialize)]
pub struct DbcDatabase {
    pub version: Option<String>,
    pub messages: Vec<DbcMessage>,
}

impl DbcDatabase {
    /// Looks up a message by arbitration ID (`raw` value and extended flag).
    #[must_use]
    pub fn find_message(&self, id: CanId) -> Option<&DbcMessage> {
        self.messages.iter().find(|m| m.can_id() == id)
    }

    /// Parses a `DBC` text document and validates signal bounds and bit-overlap collisions.
    ///
    /// # Errors
    /// Returns [`DbcError`] with 1-indexed line number on syntax or geometry errors.
    pub fn parse(input: &str) -> Result<Self, DbcError> {
        let mut db = Self::default();
        let mut current_msg_idx: Option<usize> = None;
        let mut value_types: Vec<ValueTypeEntry> = Vec::new();

        for (zero_idx, raw_line) in input.lines().enumerate() {
            let line_no = zero_idx + 1;
            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(rest) = line.strip_prefix("VERSION ") {
                db.version = Some(unquote(rest.trim()));
                continue;
            }
            if let Some(rest) = line.strip_prefix("BO_ ") {
                let msg = parse_message(rest.trim(), line_no)?;
                db.messages.push(msg);
                current_msg_idx = Some(db.messages.len() - 1);
                continue;
            }
            if let Some(rest) = line.strip_prefix("SG_ ") {
                let Some(idx) = current_msg_idx else {
                    return Err(DbcError::Syntax {
                        line: line_no,
                        message: "SG_ appeared before any BO_ message definition".to_owned(),
                    });
                };
                let signal = parse_signal(rest.trim(), line_no)?;
                db.messages[idx].signals.push(signal);
                continue;
            }
            if let Some(rest) = line.strip_prefix("CM_ ") {
                apply_comment(&mut db, rest.trim(), line_no)?;
                continue;
            }
            // The bare `SIG_VALTYPE_` keyword in the `NS_` list has no trailing space and is skipped.
            if let Some(rest) = line.strip_prefix("SIG_VALTYPE_ ") {
                value_types.push(parse_value_type(rest, line_no)?);
            }
        }

        for value_type in &value_types {
            db.apply_value_type(value_type)?;
        }
        db.validate_geometry()?;
        Ok(db)
    }

    /// Marks a signal as `float` / `double`. Entries naming a signal that does not exist are
    /// ignored: they cannot change how any frame decodes.
    fn apply_value_type(&mut self, entry: &ValueTypeEntry) -> Result<(), DbcError> {
        let Some(msg) = self
            .messages
            .iter_mut()
            .find(|m| m.raw_id == entry.raw_id && m.is_extended == entry.is_extended)
        else {
            return Ok(());
        };
        let Some(sig) = msg.signals.iter_mut().find(|s| s.name == entry.signal) else {
            return Ok(());
        };
        let (value_type, expected) = match entry.kind {
            ValueTypeKind::Integer => return Ok(()),
            ValueTypeKind::Float32 => (DbcValueType::Float32, 32),
            ValueTypeKind::Float64 => (DbcValueType::Float64, 64),
        };
        if sig.length != expected {
            return Err(DbcError::InvalidFloatLength {
                line: entry.line,
                message: msg.name.clone(),
                signal: sig.name.clone(),
                length: sig.length,
                expected,
            });
        }
        sig.value_type = value_type;
        Ok(())
    }

    fn validate_geometry(&self) -> Result<(), DbcError> {
        for msg in &self.messages {
            if msg.dlc > 64 {
                return Err(DbcError::InvalidDlc {
                    message: msg.name.clone(),
                    dlc: msg.dlc,
                });
            }
            let max_bytes = usize::from(msg.dlc);
            let mut occupied: HashMap<(usize, u8), &str> = HashMap::new();
            for sig in &msg.signals {
                if sig.length == 0 || sig.length > 64 {
                    return Err(DbcError::InvalidSignalLength {
                        message: msg.name.clone(),
                        signal: sig.name.clone(),
                        length: sig.length,
                    });
                }
                for step in 0..sig.length {
                    let (byte_idx, bit_idx) =
                        bit_position(sig.start_bit, step, sig.spec().byte_order);
                    if byte_idx >= max_bytes {
                        return Err(DbcError::SignalOutOfFrame {
                            message: msg.name.clone(),
                            signal: sig.name.clone(),
                            byte: byte_idx,
                            dlc: msg.dlc,
                        });
                    }
                    if let Some(existing) = occupied.insert((byte_idx, bit_idx), &sig.name) {
                        return Err(DbcError::BitOverlap {
                            message: msg.name.clone(),
                            first: (*existing).to_owned(),
                            second: sig.name.clone(),
                            byte: byte_idx,
                            bit: bit_idx,
                        });
                    }
                }
            }
        }
        Ok(())
    }
}

/// Parsed `BO_` message record.
#[derive(Debug, Clone, Serialize)]
pub struct DbcMessage {
    pub raw_id: u32,
    pub is_extended: bool,
    pub name: String,
    pub dlc: u8,
    pub transmitter: String,
    pub comment: Option<String>,
    pub signals: Vec<DbcSignal>,
}

impl DbcMessage {
    /// Returns the typed [`CanId`] corresponding to this message.
    #[must_use]
    pub const fn can_id(&self) -> CanId {
        if self.is_extended {
            CanId::Extended(self.raw_id)
        } else {
            #[allow(clippy::cast_possible_truncation)]
            CanId::Standard(self.raw_id as u16)
        }
    }
}

/// Parsed `SG_` signal record.
#[derive(Debug, Clone, Serialize)]
pub struct DbcSignal {
    pub name: String,
    pub start_bit: u16,
    pub length: u8,
    pub byte_order: DbcByteOrder,
    pub value_type: DbcValueType,
    pub factor: f64,
    pub offset: f64,
    pub min: f64,
    pub max: f64,
    pub unit: String,
    pub receivers: Vec<String>,
    pub comment: Option<String>,
}

impl DbcSignal {
    /// Converts this signal record into a `no_std` [`SignalSpec`].
    #[must_use]
    pub const fn spec(&self) -> SignalSpec {
        SignalSpec {
            start_bit: self.start_bit,
            length: self.length,
            byte_order: match self.byte_order {
                DbcByteOrder::Intel => ByteOrder::Intel,
                DbcByteOrder::Motorola => ByteOrder::Motorola,
            },
            value_type: match self.value_type {
                DbcValueType::Unsigned => ValueType::Unsigned,
                DbcValueType::Signed => ValueType::Signed,
                DbcValueType::Float32 => ValueType::Float32,
                DbcValueType::Float64 => ValueType::Float64,
            },
            factor: self.factor,
            offset: self.offset,
            min: self.min,
            max: self.max,
        }
    }
}

/// Serializable mirror of [`ByteOrder`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DbcByteOrder {
    Intel,
    Motorola,
}

/// Serializable mirror of [`ValueType`]. The sign comes from `SG_`; `SIG_VALTYPE_` marks floats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DbcValueType {
    Unsigned,
    Signed,
    Float32,
    Float64,
}

/// One `SIG_VALTYPE_ <message id> <signal> : <0|1|2>;` line, applied after all signals are read.
struct ValueTypeEntry {
    line: usize,
    raw_id: u32,
    is_extended: bool,
    signal: String,
    kind: ValueTypeKind,
}

enum ValueTypeKind {
    Integer,
    Float32,
    Float64,
}

/// Errors produced when parsing or validating a `DBC` file.
#[derive(Debug, Error)]
pub enum DbcError {
    #[error("line {line}: {message}")]
    Syntax { line: usize, message: String },
    #[error(
        "line {line}: signal '{signal}' is multiplexed ('{indicator}'), which is not supported"
    )]
    MultiplexedSignal {
        line: usize,
        signal: String,
        indicator: String,
    },
    #[error(
        "line {line}: float signal '{message}.{signal}' must be {expected} bits long, not {length}"
    )]
    InvalidFloatLength {
        line: usize,
        message: String,
        signal: String,
        length: u8,
        expected: u8,
    },
    #[error("message '{message}' has invalid length {dlc} (max 64)")]
    InvalidDlc { message: String, dlc: u8 },
    #[error("signal '{message}.{signal}' has invalid bit length {length} (expected 1..=64)")]
    InvalidSignalLength {
        message: String,
        signal: String,
        length: u8,
    },
    #[error("signal '{message}.{signal}' exceeds frame length {dlc} at byte {byte}")]
    SignalOutOfFrame {
        message: String,
        signal: String,
        byte: usize,
        dlc: u8,
    },
    #[error(
        "bit overlap in '{message}': '{first}' and '{second}' both occupy byte {byte} bit {bit}"
    )]
    BitOverlap {
        message: String,
        first: String,
        second: String,
        byte: usize,
        bit: u8,
    },
}

fn parse_message(rest: &str, line: usize) -> Result<DbcMessage, DbcError> {
    // Format: <id> <name>: <dlc> <transmitter>
    let Some((left, right)) = rest.split_once(':') else {
        return Err(DbcError::Syntax {
            line,
            message: "expected ':' after message name in BO_".to_owned(),
        });
    };
    let mut left_parts = left.split_whitespace();
    let Some(id_str) = left_parts.next() else {
        return Err(DbcError::Syntax {
            line,
            message: "missing message ID in BO_".to_owned(),
        });
    };
    let Some(name) = left_parts.next() else {
        return Err(DbcError::Syntax {
            line,
            message: "missing message name in BO_".to_owned(),
        });
    };
    let raw_val: u32 = id_str.parse().map_err(|_| DbcError::Syntax {
        line,
        message: format!("invalid message ID '{id_str}'"),
    })?;
    let is_extended = (raw_val & 0x8000_0000) != 0;
    let raw_id = raw_val & 0x1FFF_FFFF;

    let mut right_parts = right.split_whitespace();
    let Some(dlc_str) = right_parts.next() else {
        return Err(DbcError::Syntax {
            line,
            message: "missing message length in BO_".to_owned(),
        });
    };
    let dlc: u8 = dlc_str.parse().map_err(|_| DbcError::Syntax {
        line,
        message: format!("invalid message length '{dlc_str}'"),
    })?;
    let transmitter = right_parts.next().unwrap_or("Vector__XXX").to_owned();

    Ok(DbcMessage {
        raw_id,
        is_extended,
        name: name.to_owned(),
        dlc,
        transmitter,
        comment: None,
        signals: Vec::new(),
    })
}

fn parse_signal(rest: &str, line: usize) -> Result<DbcSignal, DbcError> {
    // Format: <name> : <start>|<len>@<order><sign> (<factor>,<offset>) [<min>|<max>] "<unit>" <receivers>
    let Some((name_part, tail)) = rest.split_once(':') else {
        return Err(DbcError::Syntax {
            line,
            message: "expected ':' in SG_ definition".to_owned(),
        });
    };
    let mut name_parts = name_part.split_whitespace();
    let Some(name) = name_parts.next() else {
        return Err(DbcError::Syntax {
            line,
            message: "missing signal name in SG_".to_owned(),
        });
    };
    if let Some(token) = name_parts.next() {
        if is_multiplex_indicator(token) {
            return Err(DbcError::MultiplexedSignal {
                line,
                signal: name.to_owned(),
                indicator: token.to_owned(),
            });
        }
        return Err(DbcError::Syntax {
            line,
            message: format!("unexpected '{token}' after signal name '{name}' in SG_"),
        });
    }
    let tail = tail.trim();
    let mut parts = tail.split_whitespace();
    let Some(bit_spec) = parts.next() else {
        return Err(DbcError::Syntax {
            line,
            message: "missing bit specification in SG_".to_owned(),
        });
    };
    let (start_bit, length, byte_order, value_type) = parse_bit_spec(bit_spec, line)?;

    let Some(scale_tok) = parts.next() else {
        return Err(DbcError::Syntax {
            line,
            message: "missing (factor,offset) tuple in SG_".to_owned(),
        });
    };
    let (factor, offset) = parse_pair(scale_tok, '(', ')', ',', line, "factor,offset")?;

    let Some(range_tok) = parts.next() else {
        return Err(DbcError::Syntax {
            line,
            message: "missing [min|max] tuple in SG_".to_owned(),
        });
    };
    let (min, max) = parse_pair(range_tok, '[', ']', '|', line, "min|max")?;

    // Reconstruct remainder to parse quoted unit cleanly even when empty or containing spaces.
    let remainder = parts.collect::<Vec<_>>().join(" ");
    let (unit, receivers_raw) = parse_quoted_prefix(&remainder, line)?;
    let receivers: Vec<String> = receivers_raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();

    Ok(DbcSignal {
        name: name.to_owned(),
        start_bit,
        length,
        byte_order,
        value_type,
        factor,
        offset,
        min,
        max,
        unit,
        receivers,
        comment: None,
    })
}

/// Matches the `SG_` multiplexing indicators: `M` (selector), `m<N>` (multiplexed), `m<N>M` (both).
fn is_multiplex_indicator(token: &str) -> bool {
    token == "M"
        || token
            .strip_prefix('m')
            .map(|rest| rest.strip_suffix('M').unwrap_or(rest))
            .is_some_and(|num| !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit()))
}

fn parse_bit_spec(
    spec: &str,
    line: usize,
) -> Result<(u16, u8, DbcByteOrder, DbcValueType), DbcError> {
    let Some((start_str, after_pipe)) = spec.split_once('|') else {
        return Err(DbcError::Syntax {
            line,
            message: format!("invalid bit spec '{spec}' (expected start|len@order±)"),
        });
    };
    let Some((len_str, order_sign)) = after_pipe.split_once('@') else {
        return Err(DbcError::Syntax {
            line,
            message: format!("missing '@' in bit spec '{spec}'"),
        });
    };
    let start_bit: u16 = start_str.parse().map_err(|_| DbcError::Syntax {
        line,
        message: format!("invalid start bit '{start_str}'"),
    })?;
    let length: u8 = len_str.parse().map_err(|_| DbcError::Syntax {
        line,
        message: format!("invalid signal length '{len_str}'"),
    })?;
    let mut chars = order_sign.chars();
    let byte_order = match chars.next() {
        Some('1') => DbcByteOrder::Intel,
        Some('0') => DbcByteOrder::Motorola,
        _ => {
            return Err(DbcError::Syntax {
                line,
                message: format!("invalid byte order in '{spec}' (expected 0 or 1)"),
            })
        }
    };
    let value_type = match chars.next() {
        Some('+') => DbcValueType::Unsigned,
        Some('-') => DbcValueType::Signed,
        _ => {
            return Err(DbcError::Syntax {
                line,
                message: format!("invalid sign indicator in '{spec}' (expected + or -)"),
            })
        }
    };
    Ok((start_bit, length, byte_order, value_type))
}

fn parse_pair(
    token: &str,
    open: char,
    close: char,
    sep: char,
    line: usize,
    label: &str,
) -> Result<(f64, f64), DbcError> {
    let inner = token
        .strip_prefix(open)
        .and_then(|s| s.strip_suffix(close))
        .ok_or_else(|| DbcError::Syntax {
            line,
            message: format!("invalid {label} token '{token}'"),
        })?;
    let (a, b) = inner.split_once(sep).ok_or_else(|| DbcError::Syntax {
        line,
        message: format!("expected '{sep}' in {label} token '{token}'"),
    })?;
    let first: f64 = a.trim().parse().map_err(|_| DbcError::Syntax {
        line,
        message: format!("invalid float '{a}' in {label}"),
    })?;
    let second: f64 = b.trim().parse().map_err(|_| DbcError::Syntax {
        line,
        message: format!("invalid float '{b}' in {label}"),
    })?;
    Ok((first, second))
}

fn parse_quoted_prefix(s: &str, line: usize) -> Result<(String, &str), DbcError> {
    let trimmed = s.trim();
    if let Some(after_open) = trimmed.strip_prefix('"') {
        let Some(end_quote) = after_open.find('"') else {
            return Err(DbcError::Syntax {
                line,
                message: "unterminated quoted unit string in SG_".to_owned(),
            });
        };
        let unit = after_open[..end_quote].to_owned();
        let rest = after_open[end_quote + 1..].trim();
        Ok((unit, rest))
    } else {
        Err(DbcError::Syntax {
            line,
            message: "expected quoted unit string in SG_".to_owned(),
        })
    }
}

fn parse_value_type(rest: &str, line: usize) -> Result<ValueTypeEntry, DbcError> {
    // Tools write `1024 Signal1 : 1;`; the DBC grammar itself has no colon, so accept both.
    let body = rest.trim().trim_end_matches(';').replace(':', " ");
    let tokens: Vec<&str> = body.split_whitespace().collect();
    let &[id_str, signal, kind_str] = tokens.as_slice() else {
        return Err(DbcError::Syntax {
            line,
            message: "expected 'SIG_VALTYPE_ <message id> <signal> : <0|1|2>;'".to_owned(),
        });
    };
    let raw_val: u32 = id_str.parse().map_err(|_| DbcError::Syntax {
        line,
        message: format!("invalid SIG_VALTYPE_ message ID '{id_str}'"),
    })?;
    let kind = match kind_str {
        "0" => ValueTypeKind::Integer,
        "1" => ValueTypeKind::Float32,
        "2" => ValueTypeKind::Float64,
        other => {
            return Err(DbcError::Syntax {
                line,
                message: format!(
                    "unknown SIG_VALTYPE_ type '{other}' for '{signal}' (expected 0, 1 or 2)"
                ),
            })
        }
    };
    Ok(ValueTypeEntry {
        line,
        raw_id: raw_val & 0x1FFF_FFFF,
        is_extended: (raw_val & 0x8000_0000) != 0,
        signal: signal.to_owned(),
        kind,
    })
}

fn apply_comment(db: &mut DbcDatabase, rest: &str, line: usize) -> Result<(), DbcError> {
    if let Some(after_bo) = rest.strip_prefix("BO_ ") {
        let Some((id_str, comment_raw)) = after_bo.split_once(' ') else {
            return Ok(());
        };
        let raw_val: u32 = id_str.parse().map_err(|_| DbcError::Syntax {
            line,
            message: format!("invalid CM_ BO_ ID '{id_str}'"),
        })?;
        let raw_id = raw_val & 0x1FFF_FFFF;
        let is_ext = (raw_val & 0x8000_0000) != 0;
        let text = unquote(comment_raw.trim().trim_end_matches(';').trim());
        if let Some(msg) = db
            .messages
            .iter_mut()
            .find(|m| m.raw_id == raw_id && m.is_extended == is_ext)
        {
            msg.comment = Some(text);
        }
    } else if let Some(after_sg) = rest.strip_prefix("SG_ ") {
        let mut parts = after_sg.splitn(3, ' ');
        let (Some(id_str), Some(sig_name), Some(comment_raw)) =
            (parts.next(), parts.next(), parts.next())
        else {
            return Ok(());
        };
        let raw_val: u32 = id_str.parse().map_err(|_| DbcError::Syntax {
            line,
            message: format!("invalid CM_ SG_ ID '{id_str}'"),
        })?;
        let raw_id = raw_val & 0x1FFF_FFFF;
        let is_ext = (raw_val & 0x8000_0000) != 0;
        let text = unquote(comment_raw.trim().trim_end_matches(';').trim());
        if let Some(msg) = db
            .messages
            .iter_mut()
            .find(|m| m.raw_id == raw_id && m.is_extended == is_ext)
        {
            if let Some(sig) = msg.signals.iter_mut().find(|s| s.name == sig_name) {
                sig.comment = Some(text);
            }
        }
    }
    Ok(())
}

fn unquote(raw: &str) -> String {
    raw.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(raw)
        .to_owned()
}
