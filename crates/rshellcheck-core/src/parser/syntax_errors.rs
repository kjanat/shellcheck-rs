//! Turns the failure that ends a parse into a [`SyntaxError`].
//!
//! The productions name the cause with [`Parser::blame`] where they fail. A cause never changes
//! which failure the parser reports, or its comments. The rest follows from the open constructs.

use super::{AnnContext, ContextStack, Failure, PResult, Parser, Position, Severity};
use crate::ast::Annotation;
use crate::ast_lib;
use crate::syntax_error::{Construct, ErrorKind, OpenConstruct, SyntaxError};
use reblessive::Stk;
use std::ops::Range;

/// The cause that a production names for its own failure.
#[derive(Debug, Clone)]
pub(super) struct Blame {
    kind: ErrorKind,
    start: Position,
    /// Equal to `start` for the token that stands there.
    end: Position,
}

/// A syntax error in the positions of the parser, before it is resolved against the whole script.
#[derive(Clone)]
pub(super) struct PendingSyntaxError {
    blame: Option<Blame>,
    leading_operator: Option<(Position, &'static str)>,
    /// The code and text of the first comment on the construct that failed.
    explanation: Option<(i64, String, Position)>,
    /// The code for input past the last command, from `verifyEof`.
    unread_rest: Option<i64>,
    near_miss_code: Option<i64>,
    stop: Position,
    at_end: bool,
    open: Vec<(Construct, Position)>,
    annotations: Vec<AnnContext>,
    ends_the_script: bool,
}

impl PendingSyntaxError {
    /// The error of a sub-parse, such as the text between backticks. The shell parses that when it
    /// runs the command.
    pub(super) fn of_one_command(self) -> Self {
        Self {
            ends_the_script: false,
            ..self
        }
    }

    fn innermost(&self) -> Option<(Construct, Position)> {
        self.open.last().copied()
    }
}

/// The comments that repeat a failure, or that a [`Blame`] says better.
const COMMENTS_ABOUT_THE_FAILURE: [i64; 31] = [
    1009, 1039, 1040, 1041, 1042, 1043, 1044, 1046, 1047, 1048, 1049, 1050, 1055, 1056, 1057, 1058,
    1060, 1061, 1062, 1064, 1070, 1072, 1073, 1074, 1075, 1085, 1088, 1089, 1118, 1119, 1133,
];

const NEAR_MISSES_OF_A_HERE_DOCUMENT_END: [i64; 6] = [1039, 1040, 1119, 1120, 1121, 1122];

/// Characters of the script, as a range of indices.
type CharRange = Range<usize>;

impl Parser {
    /// Name the cause of the failure held now, which the production that calls this has just
    /// recorded. A cause from deeper inside stays, except a closing without an opening: a
    /// production that wanted something else there knows better.
    pub(super) fn blame(&mut self, kind: ErrorKind, start: Position, end: Position) {
        if self.committed {
            return;
        }
        if self.failure.is_none() {
            self.fail_implicitly();
        }
        if let Some(failure) = &mut self.failure
            && failure
                .blame
                .as_ref()
                .is_none_or(|blame| matches!(blame.kind, ErrorKind::Unopened { .. }))
        {
            failure.blame = Some(Blame { kind, start, end });
        }
    }

    pub(super) fn blame_unclosed(
        &mut self,
        start: Position,
        opening: &'static str,
        closing: &'static str,
    ) {
        self.blame_keyword(ErrorKind::Unclosed { opening, closing }, start, opening);
    }

    pub(super) fn blame_keyword(&mut self, kind: ErrorKind, start: Position, keyword: &str) {
        self.blame(kind, start, after(start, keyword));
    }

    /// The closing keyword or bracket at the cursor, which starts no command.
    pub(super) fn blame_unopened_closing(&mut self) {
        let start = self.pos();
        let rest: String = self.input[self.idx..].iter().take(4).collect();
        if let Some((closing, openings)) = openings_of(|closing| rest.starts_with(closing)) {
            self.blame(
                ErrorKind::Unopened { closing, openings },
                start,
                after(start, closing),
            );
        }
    }

    pub(super) fn blame_function_without_a_body(&mut self, start: Position) {
        self.blame(ErrorKind::Missing { expected: "{" }, start, start);
    }

    pub(super) fn blame_here_document(
        &mut self,
        start: Position,
        end_token: &str,
        near_miss: Option<(Position, Position)>,
    ) {
        let near_miss = near_miss.map(|(start, end)| self.index_of(start)..self.index_of(end));
        self.blame(
            ErrorKind::UnterminatedHereDocument {
                end_token: end_token.trim_end_matches('\r').to_string(),
                near_miss,
            },
            start,
            start,
        );
    }

    /// Input that no command could start with, from `verifyEof`.
    pub(super) fn unread_rest(&self, code: i64) -> PendingSyntaxError {
        PendingSyntaxError {
            unread_rest: Some(code),
            ..self.pending(self.pos(), self.eof(), &self.contexts)
        }
    }

    pub(super) fn pending_syntax_error(
        &self,
        failure: &Failure,
        stack: &ContextStack,
    ) -> Option<PendingSyntaxError> {
        let stop = Position {
            line: failure.pos.0,
            column: failure.pos.1,
        };
        let pending = PendingSyntaxError {
            blame: failure.blame.clone(),
            ..self.pending(stop, failure.at_end, stack)
        };
        (!self.code_is_disabled(1072)).then_some(pending)
    }

    fn pending(&self, stop: Position, at_end: bool, stack: &ContextStack) -> PendingSyntaxError {
        let open: Vec<(Construct, Position)> = stack
            .iter()
            .filter_map(|context| Some((context.construct?, context.pos)))
            .collect();
        let innermost_start = open
            .last()
            .map_or_else(Position::default, |(_, start)| *start);
        let explanation = self
            .problems
            .iter()
            .filter(|note| {
                note.severity == Severity::ErrorC
                    && !COMMENTS_ABOUT_THE_FAILURE.contains(&note.code)
            })
            .map(|note| {
                (
                    note.code,
                    note.message.clone(),
                    Self::local_pos(&note.start),
                )
            })
            .find(|(_, _, start)| {
                (start.line, start.column) >= (innermost_start.line, innermost_start.column)
            });
        PendingSyntaxError {
            blame: None,
            leading_operator: self.bad_break.filter(|(start, _)| *start == stop),
            explanation,
            unread_rest: None,
            near_miss_code: self
                .problems
                .iter()
                .map(|note| note.code)
                .find(|code| NEAR_MISSES_OF_A_HERE_DOCUMENT_END.contains(code)),
            stop,
            at_end,
            open,
            annotations: self.ann_contexts.clone(),
            ends_the_script: true,
        }
    }

    /// The syntax error of a script without a tree.
    pub(super) async fn fatal_syntax_error(&self, stk: &mut Stk) -> Option<SyntaxError> {
        let stack = self.frozen_contexts.as_ref().unwrap_or(&self.contexts);
        let pending = self.pending_syntax_error(self.failure.as_ref()?, stack)?;
        self.resolved(stk, pending).await
    }

    /// The syntax error of a script that kept its tree.
    pub(super) async fn surviving_syntax_error(&self, stk: &mut Stk) -> Option<SyntaxError> {
        self.resolved(stk, self.syntax_error.clone()?).await
    }

    async fn resolved(&self, stk: &mut Stk, pending: PendingSyntaxError) -> Option<SyntaxError> {
        let (kind, blamed, code) = self.kind_place_and_code(stk, &pending).await;
        if pending
            .annotations
            .iter()
            .any(|context| disables(context, code))
        {
            return None;
        }
        let stops_the_shell = pending.ends_the_script
            && match &kind {
                ErrorKind::UnterminatedHereDocument { .. }
                | ErrorKind::UnreadableDirective
                | ErrorKind::UnreadableTest
                | ErrorKind::Unclosed { opening: "[", .. } => false,
                ErrorKind::Explained { .. } => !self.is_in_a_single_bracket_test(&pending),
                _ => true,
            };
        let kind = match kind {
            ErrorKind::UnterminatedHereDocument {
                end_token,
                near_miss,
            } => ErrorKind::UnterminatedHereDocument {
                end_token,
                near_miss: near_miss.map(|line| self.byte_range(&self.without_blanks(line))),
            },
            kind => kind,
        };
        Some(SyntaxError {
            kind,
            byte_range: self.byte_range(&blamed),
            stopped_at: self.byte_offset(self.index_of(pending.stop)),
            open_constructs: pending
                .open
                .iter()
                .map(|(construct, start)| OpenConstruct {
                    construct: *construct,
                    start: self.byte_offset(self.index_of(*start)),
                })
                .collect(),
            code,
            stops_the_shell,
        })
    }

    async fn kind_place_and_code(
        &self,
        stk: &mut Stk,
        pending: &PendingSyntaxError,
    ) -> (ErrorKind, CharRange, i64) {
        let stop = self.index_of(pending.stop);
        if let Some((start, operator)) = pending.leading_operator {
            let start = self.index_of(start);
            let place = start..start + operator.len();
            return (ErrorKind::LeadingOperator { operator }, place, 1133);
        }
        if let Some(blame) = &pending.blame {
            return self.blamed(stk, pending, blame).await;
        }
        if let Some(code) = pending.unread_rest {
            let place = self.token_at(stop);
            let text = self.text(&place);
            let kind = openings_of(|closing| closing == text).map_or_else(
                || ErrorKind::Unexpected { text: text.clone() },
                |(closing, openings)| ErrorKind::Unopened { closing, openings },
            );
            return (kind, place, code);
        }
        let innermost = pending
            .innermost()
            .map(|(construct, start)| (construct, self.index_of(start)));
        if let Some((Construct::ShellCheckDirective, start)) = innermost {
            let line = start..self.line_end(start);
            let place = self.without_blanks(line);
            return (ErrorKind::UnreadableDirective, place, 1072);
        }
        if let Some((code, message, start)) = &pending.explanation {
            let place = self.token_or_last_character(self.index_of(*start));
            let message = message.strip_suffix('.').unwrap_or(message).to_string();
            return (ErrorKind::Explained { message }, place, *code);
        }
        if let Some((Construct::TestExpression, start)) = innermost {
            return self.unfinished_test(stk, start).await;
        }
        let nothing_left = pending.at_end || self.is_blank_from(stop);
        if let Some((construct, start)) = innermost
            && (nothing_left || construct == Construct::RegularExpressionGroup)
            && let Some((opening, closing)) = delimiters(construct)
                .iter()
                .find(|(opening, _)| self.starts_with(start, opening))
        {
            let start = if construct == Construct::DoubleQuotedString {
                self.suspect_quote
                    .map_or(start, |quote| self.index_of(quote))
            } else {
                start
            };
            let place = start..start + opening.len();
            return (ErrorKind::Unclosed { opening, closing }, place, 1073);
        }
        if let Some((Construct::Redirection, start)) = innermost {
            let place = self.token_at(start);
            let operator = self.text(&place);
            let kind = ErrorKind::MissingRedirectionTarget { operator };
            return (kind, place, 1073);
        }
        let token = self.token_at(stop);
        let text = self.text(&token);
        if nothing_left || ["\n", ")", "`"].contains(&text.as_str()) {
            let place = innermost.map_or_else(
                || self.token_or_last_character(stop),
                |(_, start)| self.token_at(start),
            );
            return (ErrorKind::Incomplete, place, 1073);
        }
        (ErrorKind::Unexpected { text }, token, 1072)
    }

    async fn blamed(
        &self,
        stk: &mut Stk,
        pending: &PendingSyntaxError,
        blame: &Blame,
    ) -> (ErrorKind, CharRange, i64) {
        let start = self.index_of(blame.start);
        let place = if blame.start == blame.end {
            self.token_or_last_character(start)
        } else {
            start..self.index_of(blame.end)
        };
        let code = match &blame.kind {
            ErrorKind::Missing { expected: ")" } => {
                let case = pending
                    .open
                    .iter()
                    .rev()
                    .find(|(construct, _)| *construct == Construct::CaseExpression)
                    .map(|(_, start)| self.index_of(*start));
                if let Some(case) = case
                    && !self.has_a_word_ahead(stk, start, "esac").await
                {
                    let (opening, closing) = ("case", "esac");
                    let place = case..case + opening.len();
                    return (ErrorKind::Unclosed { opening, closing }, place, 1073);
                }
                1085
            }
            ErrorKind::Unclosed { opening: "if", .. } => 1046,
            ErrorKind::Unclosed { opening: "do", .. } => 1061,
            ErrorKind::Unclosed { opening: "{", .. } => 1056,
            ErrorKind::Missing { expected: "then" } => 1049,
            ErrorKind::Missing { expected: "do" } => 1058,
            ErrorKind::Missing { expected: "{" } => 1064,
            ErrorKind::Missing { expected: ";;" } => 1074,
            ErrorKind::EmptyBody { opening: "do" } => 1060,
            ErrorKind::EmptyBody { opening: "{" } => 1055,
            ErrorKind::EmptyBody { .. } => 1048,
            ErrorKind::ElseIf => 1075,
            ErrorKind::UnterminatedHereDocument { .. } => pending.near_miss_code.unwrap_or(1044),
            ErrorKind::MissingCommand { .. } | ErrorKind::Unopened { .. } => 1072,
            _ => 1073,
        };
        (blame.kind.clone(), place, code)
    }

    /// `[ .. ]` and `[[ .. ]]` that the parser gave up on. Whether the closing bracket is there
    /// decides who is at fault.
    async fn unfinished_test(&self, stk: &mut Stk, start: usize) -> (ErrorKind, CharRange, i64) {
        let (opening, closing) = if self.starts_with(start, "[[") {
            ("[[", "]]")
        } else {
            ("[", "]")
        };
        let place = start..start + opening.len();
        if self.has_a_word_ahead(stk, place.end, closing).await {
            (ErrorKind::UnreadableTest, place, 1072)
        } else {
            (ErrorKind::Unclosed { opening, closing }, place, 1073)
        }
    }

    /// Whether the shell words from `from` on reach `wanted`: `]` on the same command, `]]` before
    /// the next `then` or `do`, and `esac` anywhere.
    async fn has_a_word_ahead(&self, stk: &mut Stk, from: usize, wanted: &str) -> bool {
        let rest: String = self.input[from..].iter().collect();
        let mut words = self.sub_parser(&rest, &Position::default());
        loop {
            if wanted == "]" {
                words.spacing();
            } else {
                words.allspacing(stk).await;
            }
            let Some(next) = words.peek() else {
                return false;
            };
            if wanted == "]" && "\n;&|".contains(next) {
                return false;
            }
            if words.word_matches_exactly(wanted) {
                return true;
            }
            if wanted == "]]"
                && ["[[", "then", "do"]
                    .iter()
                    .any(|keyword| words.word_matches_exactly(keyword))
            {
                return false;
            }
            let before = words.idx;
            let word: PResult<_> = words.read_normal_word(stk).await;
            if wanted == "]"
                && word
                    .is_ok_and(|word| ast_lib::get_literal_string(&word).as_deref() == Some(wanted))
            {
                return true;
            }
            if words.committed {
                return false;
            }
            if words.idx == before {
                words.bump();
            }
        }
    }

    fn word_matches_exactly(&self, word: &str) -> bool {
        self.starts_with(self.idx, word)
            && self
                .input
                .get(self.idx + word.len())
                .is_none_or(|next| next.is_whitespace() || ";&|()".contains(*next))
    }

    fn is_in_a_single_bracket_test(&self, pending: &PendingSyntaxError) -> bool {
        pending.innermost().is_some_and(|(construct, start)| {
            construct == Construct::TestExpression && !self.starts_with(self.index_of(start), "[[")
        })
    }

    /// The character at a position. A tab reaches to the next multiple of 8.
    fn index_of(&self, position: Position) -> usize {
        let line_start = if position.line <= 1 {
            0
        } else {
            self.input
                .iter()
                .enumerate()
                .filter(|(_, character)| **character == '\n')
                .nth(usize::try_from(position.line - 2).unwrap_or(usize::MAX))
                .map_or(self.input.len(), |(index, _)| index + 1)
        };
        let mut column = 1;
        let mut index = line_start;
        while column < position.column
            && let Some(character) = self
                .input
                .get(index)
                .filter(|character| **character != '\n')
        {
            column += if *character == '\t' {
                8 - ((column - 1) % 8)
            } else {
                1
            };
            index += 1;
        }
        index
    }

    fn byte_offset(&self, index: usize) -> usize {
        self.input
            .iter()
            .take(index)
            .map(|character| character.len_utf8())
            .sum()
    }

    fn byte_range(&self, range: &CharRange) -> Range<usize> {
        self.byte_offset(range.start)..self.byte_offset(range.end)
    }

    fn text(&self, range: &CharRange) -> String {
        self.input
            .get(range.clone())
            .unwrap_or_default()
            .iter()
            .collect()
    }

    fn starts_with(&self, index: usize, text: &str) -> bool {
        text.chars()
            .enumerate()
            .all(|(offset, character)| self.input.get(index + offset) == Some(&character))
    }

    fn is_blank_from(&self, index: usize) -> bool {
        self.input
            .iter()
            .skip(index)
            .all(|character| character.is_whitespace())
    }

    fn line_end(&self, index: usize) -> usize {
        self.input
            .iter()
            .skip(index)
            .position(|character| *character == '\n')
            .map_or(self.input.len(), |length| index + length)
    }

    fn without_blanks(&self, range: CharRange) -> CharRange {
        let is_blank = |index: &usize| self.input.get(*index).is_none_or(|c| c.is_whitespace());
        let start = range
            .clone()
            .find(|index| !is_blank(index))
            .unwrap_or(range.start);
        let end = range
            .rev()
            .find(|index| !is_blank(index))
            .map_or(start, |last| last + 1);
        start..end
    }

    /// The operator, the punctuation character or the word at an index.
    fn token_at(&self, start: usize) -> CharRange {
        const OPERATORS: [&str; 21] = [
            "&>>", "<<<", "<<-", ";;&", "&&", "||", "|&", ";;", ";&", "&>", ">>", "<<", ">&", "<&",
            ">|", "<>", "((", "<", ">", "|", "&",
        ];
        const PUNCTUATION: &str = "(){}[];'\"`\n";
        if let Some(operator) = OPERATORS
            .iter()
            .find(|operator| self.starts_with(start, operator))
        {
            return start..start + operator.len();
        }
        let ends_a_word =
            |c: &char| c.is_whitespace() || "&|<>".contains(*c) || PUNCTUATION.contains(*c);
        if self
            .input
            .get(start)
            .is_some_and(|first| PUNCTUATION.contains(*first))
        {
            return start..start + 1;
        }
        let length = self
            .input
            .iter()
            .skip(start)
            .take_while(|c| !ends_a_word(c))
            .count();
        start..start + length
    }

    /// The token at an index, or the last character before it where only blanks follow.
    fn token_or_last_character(&self, index: usize) -> CharRange {
        if self
            .input
            .get(index)
            .is_some_and(|character| !character.is_whitespace())
        {
            return self.token_at(index);
        }
        self.input
            .iter()
            .take(index)
            .rposition(|character| !character.is_whitespace())
            .map_or(index..index, |last| last..last + 1)
    }
}

/// The position after `text`, which holds no tab and no line feed.
pub(super) fn after(start: Position, text: &str) -> Position {
    Position {
        line: start.line,
        column: start.column + crate::interface::columns(text.len()),
    }
}

/// The start of the keyword that ends at `end`.
pub(super) fn keyword_before(end: Position, keyword: &str) -> Position {
    Position {
        line: end.line,
        column: end.column - crate::interface::columns(keyword.len()),
    }
}

fn disables(context: &AnnContext, code: i64) -> bool {
    match context {
        AnnContext::Annotations(annotations) => annotations.iter().any(|annotation| {
            matches!(annotation, Annotation::DisableComment(from, to) if (*from..*to).contains(&code))
        }),
        AnnContext::Source(_) => false,
    }
}

fn openings_of(
    is_the_closing: impl Fn(&str) -> bool,
) -> Option<(&'static str, &'static [&'static str])> {
    const LOOPS: &[&str] = &["for", "while", "until", "select"];
    const CLOSINGS: [(&str, &[&str]); 12] = [
        ("then", &["if"]),
        ("else", &["if"]),
        ("elif", &["if"]),
        ("fi", &["if"]),
        ("done", LOOPS),
        ("do", LOOPS),
        ("esac", &["case"]),
        (";;&", &["case"]),
        (";;", &["case"]),
        (";&", &["case"]),
        ("}", &["{"]),
        (")", &["("]),
    ];
    CLOSINGS
        .into_iter()
        .find(|(closing, _)| is_the_closing(closing))
}

const fn delimiters(construct: Construct) -> &'static [(&'static str, &'static str)] {
    match construct {
        Construct::AnsiCQuotedString => &[("$'", "'")],
        Construct::ArithmeticExpansion => &[("$((", "))")],
        Construct::ArithmeticCommand => &[("((", "))")],
        Construct::LegacyArithmeticExpansion => &[("$[", "]")],
        Construct::ArrayAssignment | Construct::RegularExpressionGroup | Construct::Subshell => {
            &[("(", ")")]
        }
        Construct::BacktickExpansion => &[("`", "`")],
        Construct::BraceGroup => &[("{", "}")],
        Construct::CommandSubstitution => &[("$(", ")")],
        Construct::CommandSubstitutionInBraces | Construct::ParameterExpansion => &[("${", "}")],
        Construct::DoubleQuotedString => &[("\"", "\"")],
        Construct::ExtendedGlob => &[
            ("@(", ")"),
            ("?(", ")"),
            ("*(", ")"),
            ("+(", ")"),
            ("!(", ")"),
        ],
        Construct::ProcessSubstitution => &[("<(", ")"), (">(", ")")],
        Construct::SingleQuotedString => &[("'", "'")],
        _ => &[],
    }
}
