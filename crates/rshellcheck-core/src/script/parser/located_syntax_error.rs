//! A syntax error in the positions of the parser that found it.
//!
//! A sub-parser may read text that the script writes in another way: the text between backticks
//! without its escapes, or the argument of `trap` without its quotes. [`TextInTheScript`] leads its
//! positions back to the characters of the script.

use super::Parser;
use super::Position;
use crate::script::syntax_error::Construct;
use crate::script::syntax_error::ErrorKind;
use crate::script::syntax_error::OpenConstruct;
use crate::script::syntax_error::SyntaxError;
use crate::shells::dialect::Dialect;
use std::ops::Range;

/// A syntax error that is ready to publish, except for its byte offsets.
#[derive(Debug, Clone)]
pub(super) struct LocatedSyntaxError {
    pub(super) kind: ErrorKind,
    pub(super) blamed: (Position, Position),
    pub(super) near_miss: Option<(Position, Position)>,
    pub(super) stop: Position,
    pub(super) open: Vec<(Construct, Position)>,
    pub(super) code: i64,
    /// The code of `verifyEof`, for text past the last command.
    pub(super) unread_rest: Option<i64>,
    pub(super) stops_the_shell: bool,
}

/// Where the script has the text that a sub-parser reads.
pub(super) enum TextInTheScript {
    /// The start and end of each character, and the end of the text.
    Characters(Vec<(Position, Position)>, Position),
    /// The start and end of the word that holds the text in a form without a match per character.
    Word(Position, Position),
}

/// Text of the script that some shells parse when they run the command that holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NestedText {
    /// The index of an assignment, whose array can be associative.
    AssignedIndex,
    /// The index of a variable in arithmetic.
    ArrayIndex,
    Backticks,
    HereDocument,
    TrapArgument,
}

impl NestedText {
    /// Whether an error in the text fails that one command. The others end there.
    const fn is_parsed_later(self, dialect: Dialect) -> bool {
        match self {
            Self::AssignedIndex | Self::ArrayIndex => dialect.goes_on_after_a_failed_expansion(),
            Self::Backticks => matches!(dialect, Dialect::Bash | Dialect::Brush | Dialect::Yash),
            Self::HereDocument => {
                !dialect.is_any_sh()
                    && !matches!(
                        dialect,
                        Dialect::Dash | Dialect::BusyboxSh | Dialect::Yash | Dialect::Osh
                    )
            }
            Self::TrapArgument => true,
        }
    }
}

impl LocatedSyntaxError {
    /// The code of the comment that every such error gets.
    pub(super) fn comment(&self) -> i64 {
        self.unread_rest.unwrap_or(1072)
    }

    /// The error as the script around the text has it.
    pub(super) fn in_nested_text(self, text: Option<NestedText>, dialect: Dialect) -> Self {
        let is_parsed_later = text.is_some_and(|text| text.is_parsed_later(dialect));
        Self {
            stops_the_shell: self.stops_the_shell && !is_parsed_later,
            ..self
        }
    }
}

/// Leads the positions of a sub-parser back to the script that its text was read from.
pub(super) struct PlacesInTheScript<'a> {
    offsets: Offsets,
    start: Position,
    text: &'a TextInTheScript,
}

impl PlacesInTheScript<'_> {
    fn of_a_start(&self, position: Position) -> Position {
        if is_before(position, self.start) {
            return position;
        }
        match self.text {
            TextInTheScript::Characters(characters, end) => characters
                .get(self.offsets.index_of(position))
                .map_or(*end, |(start, _)| *start),
            TextInTheScript::Word(start, _) => *start,
        }
    }

    fn of_an_end(&self, position: Position) -> Position {
        match self.text {
            TextInTheScript::Characters(characters, _) => self
                .offsets
                .index_of(position)
                .checked_sub(1)
                .and_then(|last| characters.get(last))
                .map_or_else(|| self.of_a_start(position), |(_, end)| *end),
            TextInTheScript::Word(_, end) => *end,
        }
    }

    pub(super) fn of_a_range(&self, (start, end): (Position, Position)) -> (Position, Position) {
        if start == end {
            let place = self.of_a_start(start);
            return (place, place);
        }
        (self.of_a_start(start), self.of_an_end(end))
    }

    pub(super) fn of_an_error(&self, error: LocatedSyntaxError) -> LocatedSyntaxError {
        LocatedSyntaxError {
            blamed: self.of_a_range(error.blamed),
            near_miss: error.near_miss.map(|range| self.of_a_range(range)),
            stop: self.of_a_start(error.stop),
            open: error
                .open
                .into_iter()
                .map(|(construct, start)| (construct, self.of_a_start(start)))
                .collect(),
            ..error
        }
    }
}

impl Parser {
    /// Where the script has what this sub-parser read, whose text is `text`.
    pub(super) fn places_in_the_script<'a>(
        &self,
        text: &'a TextInTheScript,
    ) -> PlacesInTheScript<'a> {
        PlacesInTheScript {
            offsets: self.offsets(),
            start: self.start,
            text,
        }
    }

    /// The characters of this script that a sub-parser reads, given as ranges of the text that
    /// starts at `start`, in their order. That text ends after `length` characters.
    pub(super) fn characters_in_the_script(
        &self,
        start: Position,
        read: impl IntoIterator<Item = Range<usize>>,
        length: usize,
    ) -> TextInTheScript {
        let mut here = start;
        let mut index = 0;
        let mut rest = self.input[self.index_of(start)..].iter();
        let mut position_at = |wanted: usize| {
            for character in rest.by_ref().take(wanted - index) {
                here = past(here, *character);
            }
            index = wanted;
            here
        };
        let characters = read
            .into_iter()
            .map(|range| (position_at(range.start), position_at(range.end)))
            .collect();
        TextInTheScript::Characters(characters, position_at(length))
    }

    /// Where the word from `start` to `end` holds the characters of `text`, its text without
    /// quotes.
    pub(super) fn word_in_the_script(
        &self,
        start: Position,
        end: Position,
        text: &str,
    ) -> TextInTheScript {
        let word = &self.input[self.index_of(start)..self.index_of(end)];
        let read = without_quotes(word, self.has_dollar_quotes());
        let has_a_range_per_character = read.iter().all(|(_, range)| !range.is_empty());
        if has_a_range_per_character
            && read
                .iter()
                .map(|(character, _)| *character)
                .eq(text.chars().map(Some))
        {
            let length = read.last().map_or(0, |(_, range)| range.end);
            self.characters_in_the_script(start, read.into_iter().map(|(_, range)| range), length)
        } else {
            TextInTheScript::Word(start, end)
        }
    }

    pub(super) fn published(&self, error: LocatedSyntaxError) -> SyntaxError {
        let offsets = self.offsets();
        let byte = |position: Position| offsets.byte_at(offsets.index_of(position));
        let byte_range = |(start, end): (Position, Position)| byte(start)..byte(end);
        SyntaxError {
            kind: match error.kind {
                ErrorKind::UnterminatedHereDocument { end_token, .. } => {
                    ErrorKind::UnterminatedHereDocument {
                        end_token,
                        near_miss: error.near_miss.map(byte_range),
                    }
                }
                kind => kind,
            },
            byte_range: byte_range(error.blamed),
            stopped_at: byte(error.stop),
            open_constructs: error
                .open
                .iter()
                .map(|(construct, start)| OpenConstruct {
                    construct: *construct,
                    start: byte(*start),
                })
                .collect(),
            code: error.code,
            stops_the_shell: error.stops_the_shell,
        }
    }

    /// The index of the character at a position.
    pub(super) fn index_of(&self, position: Position) -> usize {
        let mut here = self.start;
        self.input
            .iter()
            .position(|character| {
                let is_there = !is_before(here, position);
                here = past(here, *character);
                is_there
            })
            .unwrap_or(self.input.len())
    }

    pub(super) fn position_at(&self, index: usize) -> Position {
        self.input
            .iter()
            .take(index)
            .fold(self.start, |here, character| past(here, *character))
    }

    pub(super) fn offsets(&self) -> Offsets {
        Offsets::of(&self.input, self.start)
    }
}

/// The position and the byte offset of each character, for more than a few lookups.
pub(super) struct Offsets {
    /// Both have one more entry than there are characters, for the end of the text.
    positions: Vec<Position>,
    bytes: Vec<usize>,
}

impl Offsets {
    pub(super) fn of(text: &[char], start: Position) -> Self {
        let mut positions = Vec::with_capacity(text.len() + 1);
        let mut bytes = Vec::with_capacity(text.len() + 1);
        let mut here = start;
        let mut byte = 0;
        for character in text {
            positions.push(here);
            bytes.push(byte);
            here = past(here, *character);
            byte += character.len_utf8();
        }
        positions.push(here);
        bytes.push(byte);
        Self { positions, bytes }
    }

    /// The index of the character at a position.
    pub(super) fn index_of(&self, position: Position) -> usize {
        self.positions
            .partition_point(|here| is_before(*here, position))
            .min(self.bytes.len() - 1)
    }

    pub(super) fn position_at(&self, index: usize) -> Position {
        self.positions[index]
    }

    /// The end of the text.
    pub(super) fn last(&self) -> Position {
        self.positions[self.positions.len() - 1]
    }

    pub(super) fn byte_at(&self, index: usize) -> usize {
        self.bytes[index]
    }
}

pub(super) fn is_before(position: Position, other: Position) -> bool {
    (position.line, position.column) < (other.line, other.column)
}

/// The position after a character. A tab reaches to the next multiple of 8.
pub(super) const fn past(position: Position, character: char) -> Position {
    match character {
        '\n' => Position {
            line: position.line + 1,
            column: 1,
        },
        '\t' => Position {
            line: position.line,
            column: position.column + 8 - (position.column - 1) % 8,
        },
        _ => Position {
            line: position.line,
            column: position.column + 1,
        },
    }
}

/// The characters of a word that remain without its quotes and escapes, with the range that writes
/// each of them. `None` stands for a byte that is part of no character. The first character of a
/// `$'..'` with escapes has the range of the whole text, and the others have an empty one.
pub(super) fn without_quotes(
    word: &[char],
    has_dollar_quotes: bool,
) -> Vec<(Option<char>, Range<usize>)> {
    let mut read = Vec::new();
    let mut quote = None;
    let mut index = 0;
    while let Some(character) = word.get(index) {
        let next = word.get(index + 1);
        if quote.is_none() && has_dollar_quotes && *character == '$' {
            if next == Some(&'\'') {
                let start = index + 2;
                let end = end_of_the_ansi_c_text(word, start);
                let text: String = word[start..end].iter().collect();
                if text.contains('\\') {
                    let ranges = std::iter::once(start..end).chain(std::iter::repeat(end..end));
                    read.extend(ansi_c_text(&text).into_iter().zip(ranges));
                } else {
                    read.extend(
                        text.chars()
                            .map(Some)
                            .zip((start..end).map(|at| at..at + 1)),
                    );
                }
                index = end + 1;
                continue;
            }
            if next == Some(&'"') {
                index += 1;
                continue;
            }
        }
        let escaped = next.filter(|next| match quote {
            None => true,
            Some('"') => "\"\\$`\n".contains(**next),
            Some(_) => false,
        });
        match (quote, character, escaped) {
            (_, '\\', Some(escaped)) => {
                if *escaped != '\n' {
                    read.push((Some(*escaped), index..index + 2));
                }
                index += 1;
            }
            (Some(open), _, _) if open == *character => quote = None,
            (None, '\'' | '"', _) => quote = Some(*character),
            _ => read.push((Some(*character), index..index + 1)),
        }
        index += 1;
    }
    read
}

/// The text of a `$'..'` as `ansicstr` of bash decodes it, with `None` for a byte that is part of
/// no character. A NUL ends it.
fn ansi_c_text(text: &str) -> Vec<Option<char>> {
    let mut rest = text.as_bytes();
    let mut decoded = Vec::new();
    while let Some((byte, after)) = rest.split_first() {
        rest = after;
        let (true, Some((escape, after))) = (*byte == b'\\', rest.split_first()) else {
            decoded.push(*byte);
            continue;
        };
        rest = after;
        let value = match escape {
            b'a' => 0x07,
            b'b' => 0x08,
            b'e' | b'E' => 0x1B,
            b'f' => 0x0C,
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'v' => 0x0B,
            b'\\' | b'\'' | b'"' | b'?' => *escape,
            b'0'..=b'7' => {
                rest = &text.as_bytes()[text.len() - rest.len() - 1..];
                low_byte(take_number(&mut rest, 8, 3).unwrap_or_default())
            }
            b'x' if rest.first() == Some(&b'{') => {
                rest = &rest[1..];
                let value = take_number(&mut rest, 16, usize::MAX).unwrap_or_default();
                rest = rest.strip_prefix(b"}").unwrap_or(rest);
                low_byte(value)
            }
            b'x' | b'u' | b'U' => {
                let most_digits = match escape {
                    b'x' => 2,
                    b'u' => 4,
                    _ => 8,
                };
                match take_number(&mut rest, 16, most_digits) {
                    None => {
                        decoded.extend([b'\\', *escape]);
                        continue;
                    }
                    Some(value) if *escape == b'x' || value < 0x80 => low_byte(value),
                    Some(value) => {
                        // bash writes a number that is no character as bytes that are not UTF-8.
                        match char::from_u32(value) {
                            Some(c) => decoded.extend(c.encode_utf8(&mut [0; 4]).bytes()),
                            None => decoded.push(0xFF),
                        }
                        continue;
                    }
                }
            }
            b'c' if !rest.is_empty() => {
                let control = rest[0];
                let length = if rest.starts_with(b"\\\\") { 2 } else { 1 };
                rest = &rest[length..];
                match control {
                    b'?' => 0x7F,
                    _ => control.to_ascii_uppercase() & 0x1F,
                }
            }
            _ => {
                decoded.extend([b'\\', *escape]);
                continue;
            }
        };
        if value == 0 {
            break;
        }
        decoded.push(value);
    }
    let mut read = Vec::new();
    for chunk in decoded.utf8_chunks() {
        read.extend(chunk.valid().chars().map(Some));
        read.extend((!chunk.invalid().is_empty()).then_some(None));
    }
    read
}

const fn low_byte(value: u32) -> u8 {
    value.to_le_bytes()[0]
}

/// Read a number of at most so many digits. The high bits of a longer one drop out.
fn take_number(text: &mut &[u8], radix: u32, most_digits: usize) -> Option<u32> {
    let digits = text
        .iter()
        .take(most_digits)
        .map_while(|digit| char::from(*digit).to_digit(radix));
    let length = digits.clone().count();
    let value = digits.fold(0_u32, |value, digit| {
        value.wrapping_mul(radix).wrapping_add(digit)
    });
    *text = &text[length..];
    (length > 0).then_some(value)
}

/// The index of the quote that ends a `$'..'`, or the end of the word.
fn end_of_the_ansi_c_text(word: &[char], start: usize) -> usize {
    let mut index = start;
    while let Some(character) = word.get(index) {
        match character {
            '\'' => return index,
            '\\' => index += 2,
            _ => index += 1,
        }
    }
    word.len()
}
