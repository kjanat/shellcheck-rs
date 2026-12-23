//! A syntax error in the positions of the parser that found it.
//!
//! A sub-parser may read text that the script writes in another way: the text between backticks
//! without its escapes, or the argument of `trap` without its quotes. [`TextInTheScript`] leads its
//! positions back to the characters of the script.

use super::{Parser, Position};
use crate::ast_lib;
use crate::interface::Shell;
use crate::syntax_error::{Construct, ErrorKind, OpenConstruct, SyntaxError};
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
    ArrayIndex,
    Backticks,
    HereDocument,
    TrapArgument,
}

impl NestedText {
    /// Whether an error in the text fails that one command. dash, busybox and ksh parse more of it
    /// with the script than bash does.
    const fn is_parsed_later(self, shell: Shell) -> bool {
        match self {
            Self::ArrayIndex | Self::Backticks => matches!(shell, Shell::Bash),
            Self::HereDocument => matches!(shell, Shell::Bash | Shell::Ksh),
            Self::TrapArgument => true,
        }
    }
}

impl LocatedSyntaxError {
    /// The error as the script around the text has it.
    pub(super) fn in_nested_text(self, text: Option<NestedText>, shell: Shell) -> Self {
        let is_parsed_later = text.is_some_and(|text| text.is_parsed_later(shell));
        Self {
            stops_the_shell: self.stops_the_shell && !is_parsed_later,
            ..self
        }
    }
}

impl Parser {
    /// An error of this sub-parser in the positions of the script that `text` was read from.
    pub(super) fn located_in_the_script(
        &self,
        error: LocatedSyntaxError,
        text: &TextInTheScript,
    ) -> LocatedSyntaxError {
        let start_of = |position: Position| {
            if is_before(position, self.start) {
                return position;
            }
            match text {
                TextInTheScript::Characters(characters, end) => characters
                    .get(self.index_of(position))
                    .map_or(*end, |(start, _)| *start),
                TextInTheScript::Word(start, _) => *start,
            }
        };
        let end_of = |position: Position| match text {
            TextInTheScript::Characters(characters, _) => self
                .index_of(position)
                .checked_sub(1)
                .and_then(|last| characters.get(last))
                .map_or_else(|| start_of(position), |(_, end)| *end),
            TextInTheScript::Word(_, end) => *end,
        };
        let range_of = |(start, end): (Position, Position)| (start_of(start), end_of(end));
        LocatedSyntaxError {
            blamed: range_of(error.blamed),
            near_miss: error.near_miss.map(range_of),
            stop: start_of(error.stop),
            open: error
                .open
                .into_iter()
                .map(|(construct, start)| (construct, start_of(start)))
                .collect(),
            ..error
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
                .eq(text.chars())
        {
            let length = read.last().map_or(0, |(_, range)| range.end);
            self.characters_in_the_script(start, read.into_iter().map(|(_, range)| range), length)
        } else {
            TextInTheScript::Word(start, end)
        }
    }

    pub(super) fn published(&self, error: LocatedSyntaxError) -> SyntaxError {
        let byte = |position: Position| self.byte_offset(self.index_of(position));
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

    fn byte_offset(&self, index: usize) -> usize {
        self.input
            .iter()
            .take(index)
            .map(|character| character.len_utf8())
            .sum()
    }
}

pub(super) fn is_before(position: Position, other: Position) -> bool {
    (position.line, position.column) < (other.line, other.column)
}

/// The position after a character. A tab reaches to the next multiple of 8.
const fn past(position: Position, character: char) -> Position {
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
/// each of them. The first character of a `$'..'` with escapes has the range of the whole text, and
/// the others have an empty one. A NUL ends that text, as in bash.
pub(super) fn without_quotes(word: &[char], has_dollar_quotes: bool) -> Vec<(char, Range<usize>)> {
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
                    let decoded = ast_lib::decode_escapes(&text);
                    read.extend(decoded.chars().take_while(|read| *read != '\0').zip(ranges));
                } else {
                    read.extend(text.chars().zip((start..end).map(|at| at..at + 1)));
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
                    read.push((*escaped, index..index + 2));
                }
                index += 1;
            }
            (Some(open), _, _) if open == *character => quote = None,
            (None, '\'' | '"', _) => quote = Some(*character),
            _ => read.push((*character, index..index + 1)),
        }
        index += 1;
    }
    read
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
