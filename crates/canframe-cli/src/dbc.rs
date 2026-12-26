//! Pure-Rust Vector `DBC` parser supporting `VERSION`, `BO_`, `SG_`, `CM_`, `SIG_VALTYPE_`,
//! `SG_MUL_VAL_` and the long names in `BA_`, with overlap validation.

use std::collections::{HashMap, HashSet};

use canframe::{bit_position, unpack_raw, ByteOrder, CanId, SignalSpec, ValueType};
use serde::Serialize;
use thiserror::Error;

use crate::reader::Reader;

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
        if input.starts_with(&[0xFF, 0xFE]) || input.starts_with(&[0xFE, 0xFF]) {
            return Err(DbcError::Syntax {
                line: 1,
                message: "the file is UTF-16; save it as UTF-8".to_owned(),
            });
        }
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
        let mut in_placeholder = false;
        let mut pages: Vec<PageEntry> = Vec::new();
        let mut comments: Vec<Comment> = Vec::new();
        let mut value_types: Vec<ValueTypeEntry> = Vec::new();
        let mut selections: Vec<SelectionEntry> = Vec::new();
        let mut long_names: Vec<LongName> = Vec::new();

        let mut reader = Reader::new(input);
        if reader.peek().is_none() {
            return Err(reader.error("the file has no records".to_owned()));
        }
        while let Some(keyword) = reader.next_record()? {
            match keyword {
                "VERSION" => db.version = reader.read_or_skip(|r| r.text("a quoted version"))?,
                "NS_" => reader.skip_new_symbols(),
                "BS_" => reader.skip_bit_timing(),
                "BU_" => reader.skip_nodes(),
                "BO_" => {
                    let msg = read_message(&mut reader)?;
                    in_placeholder = msg.name == PLACEHOLDER;
                    if !in_placeholder {
                        db.messages.push(msg);
                    }
                }
                "SG_" => {
                    let (signal, page) = read_signal(&mut reader)?;
                    if in_placeholder {
                        continue;
                    }
                    let message = db.messages.len().wrapping_sub(1);
                    let Some(msg) = db.messages.last_mut() else {
                        let message = "SG_ appeared before any BO_ message definition";
                        return Err(reader.error(message.to_owned()));
                    };
                    if let Some(value) = page {
                        pages.push(PageEntry {
                            line: reader.record_line(),
                            message,
                            signal: msg.signals.len(),
                            value,
                        });
                    }
                    msg.signals.push(signal);
                }
                "CM_" => comments.extend(reader.read_or_skip(read_comment)?.flatten()),
                "SIG_VALTYPE_" => value_types.push(read_value_type(&mut reader)?),
                "SG_MUL_VAL_" => selections.push(read_selection(&mut reader)?),
                "BA_" => long_names.extend(reader.read_or_skip(read_long_name)?.flatten()),
                // The others don't change how a frame is decoded.
                _ => reader.skip_record()?,
            }
        }

        for comment in comments {
            db.apply_comment(comment);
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
        db.apply_long_names(long_names);
        db.validate_names()?;
        db.validate_geometry()?;
        Ok(db)
    }

    /// The message that other records mean by `id`.
    fn message_mut(&mut self, id: u32) -> Option<&mut DbcMessage> {
        self.messages.iter_mut().find(|m| m.id_in_file() == id)
    }

    /// Comments, like all other records, are ignored if they are about something that does not
    /// exist.
    fn apply_comment(&mut self, entry: Comment) {
        let Some(msg) = self.message_mut(entry.id) else {
            return;
        };
        let Some(name) = entry.signal else {
            msg.comment = Some(entry.text);
            return;
        };
        if let Some(sig) = msg.signals.iter_mut().find(|s| s.name == name) {
            sig.comment = Some(entry.text);
        }
    }

    /// Marks a signal as `float` / `double`. Entries naming a signal that does not exist are
    /// ignored: they cannot change how any frame decodes.
    fn apply_value_type(&mut self, entry: &ValueTypeEntry) -> Result<(), DbcError> {
        let Some(msg) = self.message_mut(entry.id) else {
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

    /// Renames everything in one go, because the long name of one signal can be the short name of
    /// another.
    fn apply_long_names(&mut self, entries: Vec<LongName>) {
        let long_names: HashMap<(u32, Option<String>), String> = entries
            .into_iter()
            .map(|entry| ((entry.id, entry.signal), entry.name))
            .collect();
        for msg in &mut self.messages {
            let id = msg.id_in_file();
            if let Some(long) = long_names.get(&(id, None)) {
                msg.name.clone_from(long);
            }
            let rename = |name: &mut String| {
                if let Some(long) = long_names.get(&(id, Some(name.clone()))) {
                    name.clone_from(long);
                }
            };
            for sig in &mut msg.signals {
                rename(&mut sig.name);
                if let Some(multiplexing) = &mut sig.multiplexing {
                    rename(&mut multiplexing.selector);
                }
            }
        }
    }

    /// Applies one `SG_MUL_VAL_` record, which names the selector of a signal and all values that
    /// select it. Records about a signal that does not exist are ignored.
    fn apply_selection(&mut self, entry: SelectionEntry) -> Result<(), DbcError> {
        let Some(msg) = self.message_mut(entry.id) else {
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

    /// Nobody could tell which of two messages with one ID a frame belongs to, and a decoded frame
    /// has room for one value per name.
    fn validate_names(&self) -> Result<(), DbcError> {
        let mut by_id: HashMap<u32, &DbcMessage> = HashMap::new();
        for msg in &self.messages {
            if let Some(first) = by_id.insert(msg.id_in_file(), msg) {
                return Err(DbcError::DuplicateId {
                    id: msg.raw_id,
                    first: first.name.clone(),
                    second: msg.name.clone(),
                });
            }
            let mut names = HashSet::new();
            if let Some(sig) = msg.signals.iter().find(|s| !names.insert(&s.name)) {
                return Err(DbcError::DuplicateSignal {
                    message: msg.name.clone(),
                    signal: sig.name.clone(),
                });
            }
        }
        Ok(())
    }

    fn validate_geometry(&self) -> Result<(), DbcError> {
        for msg in &self.messages {
            let max_bytes = usize::from(msg.dlc);
            let mut layouts: Vec<Layout> = Vec::with_capacity(msg.signals.len());
            for sig in &msg.signals {
                if sig.length == 0 || sig.length > 64 {
                    return Err(DbcError::InvalidSignalLength {
                        message: msg.name.clone(),
                        signal: sig.name.clone(),
                        length: sig.length,
                    });
                }
                let mut layout = Layout {
                    first_byte: usize::from(sig.start_bit / 8),
                    bits: [0; 9],
                };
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
                    layout.bits[byte_idx - layout.first_byte] |= 1 << bit_idx;
                }
                for (other, taken) in msg.signals.iter().zip(&layouts) {
                    let Some((byte, bit)) = layout.shared_bit(taken) else {
                        continue;
                    };
                    if msg.exclude_each_other(other, sig) {
                        continue;
                    }
                    return Err(DbcError::BitOverlap {
                        message: msg.name.clone(),
                        first: other.name.clone(),
                        second: sig.name.clone(),
                        byte,
                        bit,
                    });
                }
                layouts.push(layout);
            }
        }
        Ok(())
    }
}

/// The bits of a signal in the bytes from `first_byte` on. 64 bits touch nine bytes at most.
struct Layout {
    first_byte: usize,
    bits: [u8; 9],
}

impl Layout {
    /// Byte and bit of the first place that belongs to both signals.
    fn shared_bit(&self, other: &Self) -> Option<(usize, u8)> {
        let bits_of_other = |byte: usize| other.bits.get(byte.checked_sub(other.first_byte)?);
        self.bits.iter().enumerate().find_map(|(at, bits)| {
            let byte = self.first_byte + at;
            let shared = bits & bits_of_other(byte)?;
            (shared != 0).then(|| (byte, (shared.trailing_zeros() % 8) as u8))
        })
    }
}

/// Parsed `BO_` message record.
#[derive(Debug, Clone, Serialize)]
pub struct DbcMessage {
    pub raw_id: u32,
    pub is_extended: bool,
    pub name: String,
    /// Length in bytes. More than 64 is possible: J1939 sends such messages in several frames.
    pub dlc: u16,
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

    /// The ID as the file writes it: bit 31 marks an extended one.
    fn id_in_file(&self) -> u32 {
        self.raw_id | (u32::from(self.is_extended) << 31)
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

/// A `CM_` record about the message with this ID, or about one of its signals.
struct Comment {
    id: u32,
    signal: Option<String>,
    text: String,
}

/// One `SIG_VALTYPE_ <message id> <signal> : <0|1|2>;` record, applied after all signals are read.
struct ValueTypeEntry {
    line: usize,
    id: u32,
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

/// One `SG_MUL_VAL_ <message id> <signal> <selector> <first>-<last>, ...;` record.
struct SelectionEntry {
    line: usize,
    id: u32,
    signal: String,
    multiplexing: Multiplexing,
}

/// The full name of a message, or of the signal with the short name `signal`. `BO_` and `SG_` hold
/// 32 characters at most.
struct LongName {
    id: u32,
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
    #[error("messages '{first}' and '{second}' have the same ID 0x{id:X}")]
    DuplicateId {
        id: u32,
        first: String,
        second: String,
    },
    #[error("message '{message}' has two signals with the name '{signal}'")]
    DuplicateSignal { message: String, signal: String },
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
        dlc: u16,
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

/// Reads `<id> <name> : <length> <transmitter>`.
fn read_message(reader: &mut Reader) -> Result<DbcMessage, DbcError> {
    let id: u32 = reader.integer("a message ID")?;
    let name = reader.name("a message name")?;
    // Bit 31 marks an extended ID; the rest has to fit, or frames of another ID would match.
    let is_extended = (id & 0x8000_0000) != 0;
    let raw_id = id & 0x7FFF_FFFF;
    let bits = if is_extended { 29 } else { 11 };
    if raw_id >> bits != 0 && name != PLACEHOLDER {
        return Err(reader.error(format!(
            "ID 0x{raw_id:X} of message '{name}' has more than {bits} bits"
        )));
    }
    reader.expect(':')?;
    let dlc = reader.integer("a message length")?;
    let transmitter = if reader.at_keyword() || reader.next_word().is_empty() {
        "Vector__XXX"
    } else {
        reader.word()
    };

    Ok(DbcMessage {
        raw_id,
        is_extended,
        name: name.to_owned(),
        dlc,
        transmitter: transmitter.to_owned(),
        comment: None,
        signals: Vec::new(),
    })
}

/// Reads a signal and, if it is marked `m<N>`, the selector value N:
/// `<name> [M|m<N>|m<N>M] : <start>|<length>@<order><sign> (<factor>,<offset>) [<min>|<max>]
/// "<unit>" <receiver>,<receiver>`.
fn read_signal(reader: &mut Reader) -> Result<(DbcSignal, Option<u64>), DbcError> {
    let name = reader.name("a signal name")?;
    let mark = reader.next_word();
    let (is_selector, page) = if mark.is_empty() {
        (false, None)
    } else {
        let Some(meaning) = parse_multiplex_indicator(mark) else {
            return Err(reader.error(format!(
                "unexpected '{mark}' after signal name '{name}' in SG_"
            )));
        };
        reader.word();
        meaning
    };
    reader.expect(':')?;

    let start_bit = reader.integer("a start bit")?;
    reader.expect('|')?;
    let length = reader.integer("a signal length")?;
    reader.expect('@')?;
    let byte_order = if reader.take('1') {
        DbcByteOrder::Intel
    } else if reader.take('0') {
        DbcByteOrder::Motorola
    } else {
        return Err(reader.unexpected("the byte order 0 or 1"));
    };
    let value_type = if reader.take('+') {
        DbcValueType::Unsigned
    } else if reader.take('-') {
        DbcValueType::Signed
    } else {
        return Err(reader.unexpected("the sign + or -"));
    };

    reader.expect('(')?;
    let factor = reader.decimal("a factor")?;
    reader.expect(',')?;
    let offset = reader.decimal("an offset")?;
    reader.expect(')')?;
    if !factor.is_finite() || !offset.is_finite() {
        return Err(reader.error(format!("factor or offset of '{name}' is too large")));
    }
    reader.expect('[')?;
    let min = reader.decimal("a minimum")?;
    reader.expect('|')?;
    let max = reader.decimal("a maximum")?;
    reader.expect(']')?;

    let unit = reader.text("a quoted unit")?;
    let mut receivers = Vec::new();
    while !reader.at_keyword() && !reader.next_word().is_empty() {
        receivers.push(reader.word().to_owned());
        if !reader.take(',') {
            break;
        }
    }

    let signal = DbcSignal {
        name: name.to_owned(),
        start_bit,
        length,
        byte_order,
        value_type,
        factor,
        offset,
        // `double.MaxValue`, as .NET programs write it, is rounded up and would become infinite.
        min: min.clamp(f64::MIN, f64::MAX),
        max: max.clamp(f64::MIN, f64::MAX),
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

/// Reads what a comment or an attribute is about: `BO_ <id>` or `SG_ <id> <signal>`. `None` for a
/// node, an environment variable and the whole file.
fn read_target(reader: &mut Reader) -> Result<Option<(u32, Option<String>)>, DbcError> {
    let keyword = reader.next_word();
    if !["BO_", "SG_", "BU_", "EV_"].contains(&keyword) {
        return Ok(None);
    }
    reader.word();
    if keyword == "BU_" || keyword == "EV_" {
        reader.name("a name")?;
        return Ok(None);
    }
    let id = reader.integer("a message ID")?;
    let signal = if keyword == "SG_" {
        Some(reader.name("a signal name")?.to_owned())
    } else {
        None
    };
    Ok(Some((id, signal)))
}

/// Reads `[<target>] "<text>";`. `None` if the comment is not about a message or a signal.
fn read_comment(reader: &mut Reader) -> Result<Option<Comment>, DbcError> {
    let target = read_target(reader)?;
    let text = reader.text("a quoted comment")?;
    reader.end_record()?;
    Ok(target.map(|(id, signal)| Comment { id, signal, text }))
}

fn read_value_type(reader: &mut Reader) -> Result<ValueTypeEntry, DbcError> {
    let id = reader.integer("a message ID")?;
    let signal = reader.name("a signal name")?.to_owned();
    // Tools write `1024 Signal1 : 1;`; the DBC grammar itself has no colon, so accept both.
    reader.take(':');
    let kind = match reader.next_word() {
        "0" => ValueTypeKind::Integer,
        "1" => ValueTypeKind::Float32,
        "2" => ValueTypeKind::Float64,
        _ => return Err(reader.unexpected("the type 0, 1 or 2")),
    };
    reader.word();
    reader.end_record()?;
    Ok(ValueTypeEntry {
        line: reader.record_line(),
        id,
        signal,
        kind,
    })
}

fn read_selection(reader: &mut Reader) -> Result<SelectionEntry, DbcError> {
    let id = reader.integer("a message ID")?;
    let signal = reader.name("a signal name")?.to_owned();
    let selector = reader.name("the name of its selector")?.to_owned();
    let mut ranges = vec![reader.range()?];
    while reader.take(',') {
        ranges.push(reader.range()?);
    }
    reader.end_record()?;
    Ok(SelectionEntry {
        line: reader.record_line(),
        id,
        signal,
        multiplexing: Multiplexing { selector, ranges },
    })
}

/// Reads the attribute `"<name>" [<target>] <value>;`. `None` if it is not one of the two that hold
/// long names.
fn read_long_name(reader: &mut Reader) -> Result<Option<LongName>, DbcError> {
    let attribute = reader.text("a quoted attribute name")?;
    let target = read_target(reader)?;
    let name = if reader.peek() == Some('"') {
        reader.text("a quoted value")?
    } else {
        reader.name("a value")?;
        String::new()
    };
    reader.end_record()?;
    let Some((id, signal)) = target else {
        return Ok(None);
    };
    let expected = match signal {
        Some(_) => "SystemSignalLongSymbol",
        None => "SystemMessageLongSymbol",
    };
    let is_long_name = attribute == expected && !name.is_empty();
    Ok(is_long_name.then_some(LongName { id, signal, name }))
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
