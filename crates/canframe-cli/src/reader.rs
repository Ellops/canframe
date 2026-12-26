//! Cuts the text of a `DBC` file into its records, and the records into their parts.

use std::str::FromStr;

use crate::dbc::DbcError;

/// All keywords that start a record.
const KEYWORDS: &[&str] = &[
    "BA_",
    "BA_DEF_",
    "BA_DEF_DEF_",
    "BA_DEF_DEF_REL_",
    "BA_DEF_REL_",
    "BA_DEF_SGTYPE_",
    "BA_REL_",
    "BA_SGTYPE_",
    "BO_",
    "BO_TX_BU_",
    "BS_",
    "BU_",
    "CAT_",
    "CAT_DEF_",
    "CM_",
    "ENVVAR_DATA_",
    "EV_",
    "EV_DATA_",
    "NS_",
    "SGTYPE_",
    "SGTYPE_VAL_",
    "SG_",
    "SG_MUL_VAL_",
    "SIGTYPE_VALTYPE_",
    "SIG_GROUP_",
    "SIG_TYPE_REF_",
    "SIG_VALTYPE_",
    "VAL_",
    "VAL_TABLE_",
    "VERSION",
];

/// Characters that end a word and stand for themselves.
const SYMBOLS: &str = ":;,|@()[]\"";

/// Reads a `DBC` text from front to back. A line end is a space like any other, as in the grammar
/// of the format: a record may go over several lines, and a line may hold several records.
#[derive(Clone)]
pub(crate) struct Reader<'a> {
    rest: &'a str,
    line: usize,
    /// `rest` is the first part of its line.
    at_line_start: bool,
    /// Keyword and first line of the current record, for error messages.
    record: &'a str,
    record_line: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        Self {
            rest: text.trim_start_matches('\u{feff}'),
            line: 1,
            at_line_start: true,
            record: "",
            record_line: 1,
        }
    }

    /// Takes the keyword of the next record; `None` at the end of the file.
    pub(crate) fn next_record(&mut self) -> Result<Option<&'a str>, DbcError> {
        // Some files also end `BO_` and `SG_` with one.
        while self.take(';') {}
        if self.peek().is_none() {
            return Ok(None);
        }
        self.record = "";
        self.record_line = self.line;
        if !self.at_keyword() {
            return Err(self.unexpected("a record such as BO_ or SG_"));
        }
        self.record = self.word();
        Ok(Some(self.record))
    }

    pub(crate) fn record_line(&self) -> usize {
        self.record_line
    }

    /// Goes to the next part and returns its first character.
    pub(crate) fn peek(&mut self) -> Option<char> {
        loop {
            if self.rest.starts_with("//") {
                let end = self.rest.find(['\n', '\r']);
                self.rest = &self.rest[end.unwrap_or(self.rest.len())..];
            }
            let next = self.rest.trim_start_matches(is_space);
            let spaces = &self.rest[..self.rest.len() - next.len()];
            if spaces.is_empty() {
                return next.chars().next();
            }
            let ends = line_ends(spaces);
            self.line += ends;
            self.at_line_start |= ends > 0;
            self.rest = next;
        }
    }

    /// The next word, which stays where it is. Empty before a symbol and at the end of the file.
    pub(crate) fn next_word(&mut self) -> &'a str {
        self.peek();
        let end = self
            .rest
            .find(|c| is_space(c) || SYMBOLS.contains(c))
            .unwrap_or(self.rest.len());
        &self.rest[..end]
    }

    pub(crate) fn at_keyword(&mut self) -> bool {
        KEYWORDS.contains(&self.next_word())
    }

    fn advance(&mut self, len: usize) -> &'a str {
        let (part, rest) = self.rest.split_at(len);
        self.line += line_ends(part);
        self.at_line_start = false;
        self.rest = rest;
        part
    }

    pub(crate) fn word(&mut self) -> &'a str {
        let word = self.next_word();
        self.advance(word.len())
    }

    /// Takes a name. Not only identifiers: real files have messages such as `2017_1`.
    pub(crate) fn name(&mut self, what: &str) -> Result<&'a str, DbcError> {
        if self.next_word().is_empty() {
            return Err(self.unexpected(what));
        }
        Ok(self.word())
    }

    pub(crate) fn integer<T: FromStr>(&mut self, what: &str) -> Result<T, DbcError> {
        let Ok(number) = self.next_word().parse() else {
            return Err(self.unexpected(what));
        };
        self.word();
        Ok(number)
    }

    /// Takes a decimal number. `f64::from_str` alone would also read `nan` and `infinity`.
    pub(crate) fn decimal(&mut self, what: &str) -> Result<f64, DbcError> {
        let word = self.next_word();
        let is_number = word
            .bytes()
            .all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b));
        match word.parse() {
            Ok(number) if is_number => {
                self.word();
                Ok(number)
            }
            _ => Err(self.unexpected(what)),
        }
    }

    /// Takes `<first>-<last>`.
    pub(crate) fn range(&mut self) -> Result<(u64, u64), DbcError> {
        let first = self.digits()?;
        self.expect('-')?;
        let last = self.digits()?;
        if first > last {
            return Err(self.error(format!("the range {first}-{last} goes backwards")));
        }
        Ok((first, last))
    }

    /// Takes the number at the beginning of the next word, such as the 0 of `0-4`.
    fn digits(&mut self) -> Result<u64, DbcError> {
        let word = self.next_word();
        let rest = word.trim_start_matches(|c: char| c.is_ascii_digit());
        let digits = &word[..word.len() - rest.len()];
        let Ok(number) = digits.parse() else {
            return Err(self.unexpected("a range such as 0-4"));
        };
        self.advance(digits.len());
        Ok(number)
    }

    /// Takes a quoted text, in which `\"` is a quote and every line end becomes `\n`.
    pub(crate) fn text(&mut self, what: &str) -> Result<String, DbcError> {
        if self.peek() != Some('"') {
            return Err(self.unexpected(what));
        }
        let mut end = 1;
        while let Some(quote) = self.rest[end..].find('"') {
            end += quote + 1;
            if !self.rest[..end - 1].ends_with('\\') {
                let quoted = self.advance(end);
                let text = quoted[1..end - 1].replace("\\\"", "\"");
                return Ok(text.replace("\r\n", "\n").replace('\r', "\n"));
            }
        }
        let line = self.line;
        Err(self.error(format!("the text that begins on line {line} has no end")))
    }

    /// Takes `symbol` if it comes next.
    pub(crate) fn take(&mut self, symbol: char) -> bool {
        let found = self.peek() == Some(symbol);
        if found {
            self.advance(symbol.len_utf8());
        }
        found
    }

    pub(crate) fn expect(&mut self, symbol: char) -> Result<(), DbcError> {
        if self.take(symbol) {
            Ok(())
        } else {
            Err(self.unexpected(&format!("'{symbol}'")))
        }
    }

    /// Takes the `;` after a record. Some files leave it out at the end of a line.
    pub(crate) fn end_record(&mut self) -> Result<(), DbcError> {
        if self.take(';') || self.at_line_start || self.rest.is_empty() {
            Ok(())
        } else {
            Err(self.unexpected("';'"))
        }
    }

    /// Reads a record that has no effect on decoding. If it is wrong, it is skipped: real files have
    /// comments about signals without a name.
    pub(crate) fn read_or_skip<T>(
        &mut self,
        read: impl FnOnce(&mut Self) -> Result<T, DbcError>,
    ) -> Result<Option<T>, DbcError> {
        let mut attempt = self.clone();
        if let Ok(found) = read(&mut attempt) {
            *self = attempt;
            return Ok(Some(found));
        }
        self.skip_record()?;
        Ok(None)
    }

    /// Skips the rest of a record that ends with `;`, or without it before a line that starts with
    /// a keyword.
    pub(crate) fn skip_record(&mut self) -> Result<(), DbcError> {
        while let Some(next) = self.peek() {
            if self.at_line_start && self.at_keyword() {
                break;
            }
            match next {
                '"' => {
                    let line = self.line;
                    let text = self.text("a text")?;
                    // The next quote after a missing one, with whole records in between.
                    let mut lines = text.lines().skip(1);
                    if lines.any(|line| Reader::new(line).at_keyword()) {
                        return Err(self.error(format!(
                            "the text that begins on line {line} has no end before the next record"
                        )));
                    }
                }
                ';' => {
                    self.advance(1);
                    break;
                }
                symbol if SYMBOLS.contains(symbol) => drop(self.advance(1)),
                _ => drop(self.word()),
            }
        }
        Ok(())
    }

    /// Skips the list after `NS_ :`. It holds only keywords, so it ends before the first one that
    /// has its own content, such as `BS_:` or `BO_ 5`.
    pub(crate) fn skip_new_symbols(&mut self) {
        self.take(':');
        while !self.next_word().is_empty() {
            let mut after = self.clone();
            after.word();
            if after.peek().is_some_and(|c| c != '_' && !c.is_alphabetic()) {
                break;
            }
            *self = after;
        }
    }

    /// Skips the bit rate in `BS_: 500:1,2`. Nearly all files have only `BS_:`.
    pub(crate) fn skip_bit_timing(&mut self) {
        while let Some('0'..='9' | ':' | ',') = self.peek() {
            self.advance(1);
        }
    }

    /// Skips the names after `BU_:`, on one line or many.
    pub(crate) fn skip_nodes(&mut self) {
        self.take(':');
        while !self.next_word().is_empty() && !self.at_keyword() {
            self.word();
        }
    }

    /// An error in the current record.
    pub(crate) fn error(&self, message: String) -> DbcError {
        DbcError::Syntax {
            line: self.record_line,
            message,
        }
    }

    /// The error for a part that is not what has to come next.
    pub(crate) fn unexpected(&mut self, expected: &str) -> DbcError {
        let found = match self.peek() {
            None => "the end of the file".to_owned(),
            Some('"') => "a quoted text".to_owned(),
            Some(symbol) if SYMBOLS.contains(symbol) => format!("'{symbol}'"),
            Some(_) => {
                let word: String = self.next_word().chars().take(40).collect();
                format!("'{word}'")
            }
        };
        let place = if self.record.is_empty() {
            String::new()
        } else {
            format!(" in {}", self.record)
        };
        self.error(format!("expected {expected}{place}, found {found}"))
    }
}

/// Control characters count as spaces: old files can end with 0x1A.
fn is_space(c: char) -> bool {
    c.is_whitespace() || c.is_control()
}

/// Counts `\n`, `\r\n`, and `\r` alone.
fn line_ends(text: &str) -> usize {
    let bytes = text.as_bytes();
    let ends = |&at: &usize| {
        bytes[at] == b'\n' || (bytes[at] == b'\r' && bytes.get(at + 1) != Some(&b'\n'))
    };
    (0..bytes.len()).filter(ends).count()
}
