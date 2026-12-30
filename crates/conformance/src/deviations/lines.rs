//! The lines of a script, and its places in them.

use super::index_at_column;
use super::spellings::Place;
use super::spellings::Span;
use rshellcheck_core::interface::Position;

/// The lines of a script, to find the byte of a line and a column without reading the script
/// again for each.
pub struct Lines<'script> {
    pub script: &'script str,
    /// Where each line starts, and whether a column of it is a byte: no tab and only ASCII.
    starts: Vec<(usize, bool)>,
}

impl<'script> Lines<'script> {
    pub fn of(script: &'script str) -> Self {
        let mut starts = Vec::new();
        let mut start = 0;
        for line in script.split('\n') {
            starts.push((start, line.is_ascii() && !line.contains('\t')));
            start += line.len() + 1;
        }
        Self { script, starts }
    }

    /// Where a line starts, its text, and whether a column of it is a byte.
    fn line(&self, line: i64) -> Option<(usize, &'script str, bool)> {
        let index = usize::try_from(line).ok()?.checked_sub(1)?;
        let &(start, is_plain) = self.starts.get(index)?;
        let end = self
            .starts
            .get(index + 1)
            .map_or(self.script.len(), |next| next.0 - 1);
        Some((start, &self.script[start..end], is_plain))
    }

    /// The byte of the script at a line and a column of a report. A column past the end of its
    /// line is the end of that line.
    pub fn byte_at(&self, line: i64, column: i64) -> Option<usize> {
        let (start, text, is_plain) = self.line(line)?;
        let column = usize::try_from(column).ok()?.checked_sub(1)?;
        let in_the_line = if is_plain {
            column.min(text.len())
        } else {
            text.char_indices()
                .nth(column)
                .map_or(text.len(), |(at, _)| at)
        };
        Some(start + in_the_line)
    }

    /// The text of a place on one line.
    pub fn text_of(&self, (start, end): Span) -> Option<String> {
        let from = self.byte_at(start.0, start.1)?;
        let to = self.byte_at(end.0, end.1)?;
        (start.0 == end.0).then(|| self.script[from..to].to_string())
    }

    /// The line and column that a report gives for a position of the parser. A tab is one column
    /// there.
    pub fn reported_place(&self, position: &Position) -> Option<Place> {
        let (_, text, is_plain) = self.line(position.line)?;
        let index = if is_plain {
            usize::try_from(position.column.max(1))
                .ok()?
                .min(text.len() + 1)
                - 1
        } else {
            let characters: Vec<char> = text.chars().collect();
            index_at_column(&characters, position.column)
        };
        Some((position.line, i64::try_from(index).ok()? + 1))
    }

    /// The line and the column of a report for a byte of the script.
    pub fn place_at(&self, byte: usize) -> Option<(i64, i64)> {
        let line = self.starts.partition_point(|&(start, _)| start <= byte);
        let &(start, is_plain) = self.starts.get(line.checked_sub(1)?)?;
        let before = self.script.get(start..byte)?;
        let column = if is_plain {
            before.len()
        } else {
            before.chars().count()
        };
        Some((i64::try_from(line).ok()?, i64::try_from(column).ok()? + 1))
    }

    /// The byte of the script at a position of the parser, where a tab reaches to the next
    /// multiple of 8.
    pub fn byte_of(&self, position: &Position) -> Option<usize> {
        let (_, text, is_plain) = self.line(position.line)?;
        if is_plain {
            return self.byte_at(position.line, position.column.max(1));
        }
        let characters: Vec<char> = text.chars().collect();
        let column = i64::try_from(index_at_column(&characters, position.column)).ok()? + 1;
        self.byte_at(position.line, column)
    }
}
