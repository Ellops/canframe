//! Pure-Rust Vector `DBC` parser supporting `VERSION`, `BO_`, `SG_`, `CM_`, `SIG_VALTYPE_`,
//! `SG_MUL_VAL_` and the long names in `BA_`, with overlap validation.

use canframe::{bit_position, unpack_raw, ByteOrder, CanId, SignalSpec, ValueType};
use serde::Serialize;
use thiserror::Error;

/// The message that Vector's tools add for signals that belong to no message. It has no length and
/// is never sent.
const PLACEHOLDER: &str = "VECTOR__INDEPENDENT_SIG_MSG";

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

    /// Parses a `DBC` file as it is on disk: UTF-8, or Windows-1252 as Vector's tools write it.
    ///
    /// # Errors
    /// Returns [`DbcError`] like [`parse`](Self::parse).
    pub fn parse_bytes(input: &[u8]) -> Result<Self, DbcError> {
        match std::str::from_utf8(input) {
            Ok(text) => Self::parse(text),
            Err(_) => Self::parse(&windows_1252(input)),
        }
    }

    /// Parses a `DBC` text document and validates signal bounds and bit-overlap collisions.
    ///
    /// # Errors
    /// Returns [`DbcError`] with 1-indexed line number on syntax or geometry errors.
    pub fn parse(input: &str) -> Result<Self, DbcError> {
        let mut db = Self::default();
        let mut current_msg_idx: Option<usize> = None;
        let mut in_placeholder = false;
        let mut value_types: Vec<ValueTypeEntry> = Vec::new();
        let mut pages: Vec<PageEntry> = Vec::new();
        let mut selections: Vec<SelectionEntry> = Vec::new();
        let mut long_names: Vec<LongName> = Vec::new();

        let input = input.trim_start_matches('\u{feff}');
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
                in_placeholder = msg.name == PLACEHOLDER;
                if in_placeholder {
                    continue;
                }
                db.messages.push(msg);
                current_msg_idx = Some(db.messages.len() - 1);
                continue;
            }
            if let Some(rest) = line.strip_prefix("SG_ ") {
                if in_placeholder {
                    continue;
                }
                let Some(idx) = current_msg_idx else {
                    return Err(DbcError::Syntax {
                        line: line_no,
                        message: "SG_ appeared before any BO_ message definition".to_owned(),
                    });
                };
                let (signal, page) = parse_signal(rest.trim(), line_no)?;
                if let Some(value) = page {
                    pages.push(PageEntry {
                        line: line_no,
                        message: idx,
                        signal: db.messages[idx].signals.len(),
                        value,
                    });
                }
                db.messages[idx].signals.push(signal);
                continue;
            }
            if let Some(rest) = line.strip_prefix("CM_ ") {
                apply_comment(&mut db, rest.trim(), line_no)?;
                continue;
            }
            // The bare keywords in the `NS_` list have no trailing space and are skipped.
            if let Some(rest) = line.strip_prefix("SIG_VALTYPE_ ") {
                value_types.push(parse_value_type(rest, line_no)?);
                continue;
            }
            if let Some(rest) = line.strip_prefix("SG_MUL_VAL_ ") {
                selections.push(parse_selection(rest, line_no)?);
                continue;
            }
            if let Some(rest) = line.strip_prefix("BA_ ") {
                long_names.extend(parse_long_name(rest));
            }
        }

        for value_type in &value_types {
            db.apply_value_type(value_type)?;
        }
        for selection in selections {
            db.apply_selection(selection)?;
        }
        for page in &pages {
            db.apply_page(page)?;
        }
        for page in &pages {
            let msg = &db.messages[page.message];
            let sig = &msg.signals[page.signal];
            if msg.selector_chain(sig).is_none() {
                return Err(DbcError::InvalidMultiplexing {
                    line: page.line,
                    signal: sig.name.clone(),
                    reason: "its selectors select each other".to_owned(),
                });
            }
        }
        // Last, because all other records use the short names.
        for long_name in long_names {
            db.apply_long_name(long_name);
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

    fn apply_long_name(&mut self, entry: LongName) {
        let Some(msg) = self
            .messages
            .iter_mut()
            .find(|m| m.raw_id == entry.raw_id && m.is_extended == entry.is_extended)
        else {
            return;
        };
        let Some(short) = entry.signal else {
            msg.name = entry.name;
            return;
        };
        for sig in &mut msg.signals {
            if sig.name == short {
                sig.name.clone_from(&entry.name);
            }
            if let Some(multiplexing) = &mut sig.multiplexing {
                if multiplexing.selector == short {
                    multiplexing.selector.clone_from(&entry.name);
                }
            }
        }
    }

    /// Applies one `SG_MUL_VAL_` record, which names the selector of a signal and all values that
    /// select it. Records about a signal that does not exist are ignored.
    fn apply_selection(&mut self, entry: SelectionEntry) -> Result<(), DbcError> {
        let Some(msg) = self
            .messages
            .iter_mut()
            .find(|m| m.raw_id == entry.raw_id && m.is_extended == entry.is_extended)
        else {
            return Ok(());
        };
        let Some(at) = msg.signals.iter().position(|s| s.name == entry.signal) else {
            return Ok(());
        };
        let selector = msg
            .signals
            .iter_mut()
            .find(|s| s.name == entry.multiplexing.selector);
        let Some(selector) = selector else {
            return Err(DbcError::InvalidMultiplexing {
                line: entry.line,
                signal: entry.signal,
                reason: format!(
                    "its selector '{}' is not in the message",
                    entry.multiplexing.selector
                ),
            });
        };
        selector.is_selector = true;
        msg.signals[at].multiplexing = Some(entry.multiplexing);
        Ok(())
    }

    /// Connects a signal marked `m<N>` with the selector of its message, unless `SG_MUL_VAL_` has
    /// done so.
    fn apply_page(&mut self, page: &PageEntry) -> Result<(), DbcError> {
        let signals = &mut self.messages[page.message].signals;
        if signals[page.signal].multiplexing.is_some() {
            return Ok(());
        }
        let mut selectors = signals
            .iter()
            .enumerate()
            .filter(|(at, s)| s.is_selector && *at != page.signal);
        let reason = match (selectors.next(), selectors.next()) {
            (Some((_, selector)), None) => {
                let selector = selector.name.clone();
                signals[page.signal].multiplexing = Some(Multiplexing {
                    selector,
                    ranges: vec![(page.value, page.value)],
                });
                return Ok(());
            }
            (None, _) => "its message has no selector (M)",
            (Some(_), Some(_)) => {
                "its message has several selectors and no SG_MUL_VAL_ record says which one counts"
            }
        };
        Err(DbcError::InvalidMultiplexing {
            line: page.line,
            signal: signals[page.signal].name.clone(),
            reason: reason.to_owned(),
        })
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
            // The bits of every signal so far, one bit per bit of a 64-byte frame.
            let mut layouts: Vec<[u64; 8]> = Vec::with_capacity(msg.signals.len());
            for sig in &msg.signals {
                if sig.length == 0 || sig.length > 64 {
                    return Err(DbcError::InvalidSignalLength {
                        message: msg.name.clone(),
                        signal: sig.name.clone(),
                        length: sig.length,
                    });
                }
                let mut layout = [0_u64; 8];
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
                    layout[byte_idx / 8] |= 1 << (byte_idx % 8 * 8 + usize::from(bit_idx));
                }
                for (other, taken) in msg.signals.iter().zip(&layouts) {
                    let shared = (0..8).find(|&word| layout[word] & taken[word] != 0);
                    let Some(word) = shared else { continue };
                    if msg.exclude_each_other(other, sig) {
                        continue;
                    }
                    let bit = (layout[word] & taken[word]).trailing_zeros();
                    return Err(DbcError::BitOverlap {
                        message: msg.name.clone(),
                        first: other.name.clone(),
                        second: sig.name.clone(),
                        byte: word * 8 + bit as usize / 8,
                        bit: (bit % 8) as u8,
                    });
                }
                layouts.push(layout);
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

    /// Looks up a signal by name.
    #[must_use]
    pub fn find_signal(&self, name: &str) -> Option<&DbcSignal> {
        self.signals.iter().find(|s| s.name == name)
    }

    /// Whether `sig` is part of a frame with this `payload`: always for a plain signal, and for a
    /// multiplexed one if its selector is there too and has a value that selects it.
    ///
    /// Selectors are compared as the unsigned number in the frame, before sign and scaling.
    #[must_use]
    pub fn is_active(&self, sig: &DbcSignal, payload: &[u8]) -> bool {
        self.selector_chain(sig).is_some_and(|chain| {
            chain.iter().all(|(selector, multiplexing)| {
                let spec = selector.spec();
                unpack_raw(payload, spec.start_bit, spec.length, spec.byte_order)
                    .is_ok_and(|raw| multiplexing.selects(raw))
            })
        })
    }

    /// The selectors that decide about `sig`, nearest first, each with the values it needs. `None`
    /// if a selector is missing or they form a circle.
    pub(crate) fn selector_chain<'a>(
        &'a self,
        sig: &'a DbcSignal,
    ) -> Option<Vec<(&'a DbcSignal, &'a Multiplexing)>> {
        let mut chain = Vec::new();
        let mut current = sig;
        while let Some(multiplexing) = &current.multiplexing {
            if chain.len() == self.signals.len() {
                return None;
            }
            current = self.find_signal(&multiplexing.selector)?;
            chain.push((current, multiplexing));
        }
        Some(chain)
    }

    /// Whether no frame can hold both signals, because they need different values of one selector.
    fn exclude_each_other(&self, a: &DbcSignal, b: &DbcSignal) -> bool {
        let (Some(a), Some(b)) = (self.selector_chain(a), self.selector_chain(b)) else {
            return false;
        };
        a.iter().any(|(selector_a, need_a)| {
            b.iter().any(|(selector_b, need_b)| {
                selector_a.name == selector_b.name && !need_a.shares_a_value_with(need_b)
            })
        })
    }
}

/// When a multiplexed signal is in a frame: the raw value of `selector` is in one of `ranges`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Multiplexing {
    /// Name of the selector signal in the same message.
    pub selector: String,
    /// First and last value of each range.
    pub ranges: Vec<(u64, u64)>,
}

impl Multiplexing {
    /// Whether the raw selector value `raw` selects the signal.
    #[must_use]
    pub fn selects(&self, raw: u64) -> bool {
        self.ranges
            .iter()
            .any(|&(first, last)| (first..=last).contains(&raw))
    }

    /// All values as text, for example `1,4-7` for `to` = `-` and `or` = `,`.
    #[must_use]
    pub fn values(&self, to: &str, or: &str) -> String {
        let ranges: Vec<String> = self
            .ranges
            .iter()
            .map(|(first, last)| {
                if first == last {
                    first.to_string()
                } else {
                    format!("{first}{to}{last}")
                }
            })
            .collect();
        ranges.join(or)
    }

    fn shares_a_value_with(&self, other: &Self) -> bool {
        self.ranges.iter().any(|&(first, last)| {
            other
                .ranges
                .iter()
                .any(|&(from, to)| first <= to && from <= last)
        })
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
    /// The value of this signal decides which multiplexed signals are in the frame (`M`).
    pub is_selector: bool,
    /// Set for a signal that is only in some frames (`m<N>`).
    pub multiplexing: Option<Multiplexing>,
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

/// The `m<value>` mark of signal number `signal` in message number `message`.
struct PageEntry {
    line: usize,
    message: usize,
    signal: usize,
    value: u64,
}

/// One `SG_MUL_VAL_ <message id> <signal> <selector> <first>-<last>, ...;` line.
struct SelectionEntry {
    line: usize,
    raw_id: u32,
    is_extended: bool,
    signal: String,
    multiplexing: Multiplexing,
}

/// The full name of a message, or of the signal with the short name `signal`. `BO_` and `SG_` hold
/// 32 characters at most.
struct LongName {
    raw_id: u32,
    is_extended: bool,
    signal: Option<String>,
    name: String,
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
    #[error("line {line}: signal '{signal}' is multiplexed, but {reason}")]
    InvalidMultiplexing {
        line: usize,
        signal: String,
        reason: String,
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
    // Bit 31 marks an extended ID; the rest has to fit, or frames of another ID would match.
    let is_extended = (raw_val & 0x8000_0000) != 0;
    let raw_id = raw_val & 0x7FFF_FFFF;
    let bits = if is_extended { 29 } else { 11 };
    if raw_id >> bits != 0 && name != PLACEHOLDER {
        return Err(DbcError::Syntax {
            line,
            message: format!("ID 0x{raw_id:X} of message '{name}' has more than {bits} bits"),
        });
    }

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

/// Parses a signal and, if it is marked `m<N>`, the selector value N.
fn parse_signal(rest: &str, line: usize) -> Result<(DbcSignal, Option<u64>), DbcError> {
    // Format: <name> [M|m<N>|m<N>M] : <start>|<len>@<order><sign> (<factor>,<offset>) [<min>|<max>] "<unit>" <receivers>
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
    let indicator = name_parts.next();
    let parsed = indicator.map_or(Some((false, None)), parse_multiplex_indicator);
    let (Some((is_selector, page)), None) = (parsed, name_parts.next()) else {
        return Err(DbcError::Syntax {
            line,
            message: format!(
                "unexpected '{}' after signal name '{name}' in SG_",
                name_part.trim()[name.len()..].trim()
            ),
        });
    };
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

    let signal = DbcSignal {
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
        is_selector,
        multiplexing: None,
    };
    Ok((signal, page))
}

/// Reads the `SG_` multiplexing indicators `M` (selector), `m<N>` (multiplexed) and `m<N>M`
/// (both) as whether the signal is a selector, and N.
fn parse_multiplex_indicator(token: &str) -> Option<(bool, Option<u64>)> {
    if token == "M" {
        return Some((true, None));
    }
    let rest = token.strip_prefix('m')?;
    let (digits, is_selector) = rest
        .strip_suffix('M')
        .map_or((rest, false), |digits| (digits, true));
    // `parse` alone would also take "+5".
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((is_selector, Some(digits.parse().ok()?)))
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

fn parse_selection(rest: &str, line: usize) -> Result<SelectionEntry, DbcError> {
    // Format: <message id> <signal> <selector> <first>-<last>, <first>-<last>, ...;
    let parsed = (|| {
        let (id, rest) = rest.trim().split_once(' ')?;
        let (signal, rest) = rest.trim_start().split_once(' ')?;
        let (selector, rest) = rest.trim_start().split_once(' ')?;
        let raw_val: u32 = id.parse().ok()?;
        let ranges = rest
            .trim_end_matches(|c: char| c == ';' || c.is_whitespace())
            .split(',')
            .map(|range| {
                let (first, last) = range.split_once('-')?;
                let range: (u64, u64) = (first.trim().parse().ok()?, last.trim().parse().ok()?);
                (range.0 <= range.1).then_some(range)
            })
            .collect::<Option<Vec<_>>>()?;
        Some(SelectionEntry {
            line,
            raw_id: raw_val & 0x1FFF_FFFF,
            is_extended: (raw_val & 0x8000_0000) != 0,
            signal: signal.to_owned(),
            multiplexing: Multiplexing {
                selector: selector.to_owned(),
                ranges,
            },
        })
    })();
    parsed.ok_or_else(|| DbcError::Syntax {
        line,
        message: "expected 'SG_MUL_VAL_ <message id> <signal> <selector> <first>-<last>, ...;'"
            .to_owned(),
    })
}

/// Reads the two `BA_` attributes that hold long names. All others give `None`.
fn parse_long_name(rest: &str) -> Option<LongName> {
    let rest = rest.trim();
    let (signal_name, rest) = if let Some(rest) = rest.strip_prefix("\"SystemMessageLongSymbol\"") {
        (false, rest.trim_start().strip_prefix("BO_ ")?)
    } else {
        let rest = rest.strip_prefix("\"SystemSignalLongSymbol\"")?;
        (true, rest.trim_start().strip_prefix("SG_ ")?)
    };
    let (id, mut rest) = rest.trim_start().split_once(' ')?;
    let raw_val: u32 = id.parse().ok()?;
    let mut signal = None;
    if signal_name {
        let (short, after) = rest.trim_start().split_once(' ')?;
        signal = Some(short.to_owned());
        rest = after;
    }
    let name = unquote(rest.trim().trim_end_matches(';').trim_end());
    (!name.is_empty()).then_some(LongName {
        raw_id: raw_val & 0x1FFF_FFFF,
        is_extended: (raw_val & 0x8000_0000) != 0,
        signal,
        name,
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

/// Decodes Windows-1252, which is Latin-1 except for 0x80 to 0x9F.
fn windows_1252(input: &[u8]) -> String {
    const FROM_0X80: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8D}', 'Ž',
        '\u{8F}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9D}',
        'ž', 'Ÿ',
    ];
    input
        .iter()
        .map(|&byte| match byte {
            0x80..=0x9F => FROM_0X80[usize::from(byte - 0x80)],
            _ => char::from(byte),
        })
        .collect()
}

fn unquote(raw: &str) -> String {
    // The closing quote is missing on the first line of a comment that runs over several lines.
    let text = raw.strip_prefix('"').unwrap_or(raw);
    text.strip_suffix('"').unwrap_or(text).to_owned()
}
