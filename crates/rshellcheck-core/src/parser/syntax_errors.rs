//! Turns the failure that ends a parse into a syntax error.
//!
//! The productions name the cause with [`Parser::blame`] where they fail. A cause never changes
//! which failure the parser reports, or its comments. The rest follows from the open constructs.

use super::ContextStack;
use super::Dashed;
use super::Failure;
use super::FailureOrigin;
use super::PResult;
use super::Parser;
use super::Position;
use super::Severity;
use super::Shell;
use super::bash_refusals::after_continuations;
use super::bash_refusals::end_of_the_word;
use super::located_syntax_error::LocatedSyntaxError;
use super::located_syntax_error::NestedText;
use super::located_syntax_error::is_before;
use super::located_syntax_error::past;
use crate::ast_lib;
use crate::interface::NoExternalSources;
use crate::syntax_error::Construct;
use crate::syntax_error::ErrorKind;
use crate::syntax_error::SyntaxError;
use reblessive::Stk;
use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;

/// The cause that a production names for its own failure.
#[derive(Debug, Clone)]
pub(super) struct Blame {
    kind: ErrorKind,
    start: Position,
    /// Equal to `start` for the token that stands there.
    end: Position,
    near_miss: Option<(Position, Position)>,
    /// Whether the text of a here document holds the end of a construct around it.
    takes_a_closing: bool,
}

/// What the parser knows about a failure before it reads the text around it.
#[derive(Debug, Clone)]
pub(super) struct PendingSyntaxError {
    blame: Option<Box<Blame>>,
    /// `Failure::word`.
    word: Option<Position>,
    leading_operator: Option<(Position, &'static str)>,
    /// The code and text of the first comment on the construct that failed.
    explanation: Option<(i64, String, Position)>,
    /// The code for input past the last command, from `verifyEof`.
    unread_rest: Option<i64>,
    stop: Position,
    at_end: bool,
    open: Vec<(Construct, Position)>,
}

/// The syntax error behind a failure. To locate one, the parser reads the text around it again.
#[derive(Debug, Clone)]
pub(super) enum FailedSyntax {
    Located(Box<LocatedSyntaxError>),
    Pending(Box<PendingSyntaxError>),
}

impl PendingSyntaxError {
    /// SC1020, which also meets a word like `*\\]` before the closing bracket.
    const fn asks_for_a_space_before_the_closing(&self) -> bool {
        matches!(self.explanation, Some((1020, ..)))
    }
}

/// The comments that repeat a failure, or that a [`Blame`] says better.
const COMMENTS_ABOUT_THE_FAILURE: [i64; 31] = [
    1009, 1039, 1040, 1041, 1042, 1043, 1044, 1046, 1047, 1048, 1049, 1050, 1055, 1056, 1057, 1058,
    1060, 1061, 1062, 1064, 1070, 1072, 1073, 1074, 1075, 1085, 1088, 1089, 1118, 1119, 1133,
];

/// What the shell words after an opening lead to.
enum WordsAhead {
    ReachTheWord,
    EndBeforeIt,
    HaveAnOpenQuote {
        start: usize,
        opening: &'static str,
        closing: &'static str,
    },
    MeetAParenthesis(CharRange),
}

const NEAR_MISSES_OF_A_HERE_DOCUMENT_END: [i64; 6] = [1039, 1040, 1119, 1120, 1121, 1122];

/// Characters of the script, as a range of indices.
type CharRange = Range<usize>;

impl Parser {
    /// Name the cause of the failure held now, which the production that calls this has just
    /// recorded. A cause from deeper inside stays, except a closing without an opening: a
    /// production that wanted something else there knows better.
    pub(super) fn blame(&mut self, kind: ErrorKind, start: Position, end: Position) {
        self.blame_with(Blame {
            kind,
            start,
            end,
            near_miss: None,
            takes_a_closing: false,
        });
    }

    fn blame_with(&mut self, cause: Blame) {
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
            failure.blame = Some(Box::new(cause));
        }
    }

    /// The failure held now comes from the word at the cursor, which is not the keyword that belongs
    /// there.
    pub(super) const fn failure_is_in_the_word_here(&mut self) {
        let start = self.pos();
        if !self.committed
            && let Some(failure) = &mut self.failure
        {
            failure.word = Some(start);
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
        self.blame(kind, start, self.end_of_keyword(start, keyword));
    }

    /// Where the keyword at `start` ends. A line continuation can split it.
    pub(super) fn end_of_keyword(&self, start: Position, keyword: &str) -> Position {
        let mut keywords = self.keywords.iter();
        keywords
            .rfind(|(place, _)| *place == start)
            .map_or_else(|| after(start, keyword), |(_, end)| *end)
    }

    /// The closing keyword or bracket at the cursor, which starts no command.
    pub(super) fn blame_unopened_closing(&mut self) {
        if let Some((closing, openings, end)) = self.closing_at(self.idx) {
            let start = self.pos();
            let characters = self.input[self.idx..end].iter();
            let end = characters.fold(start, |here, character| past(here, *character));
            self.blame(ErrorKind::Unopened { closing, openings }, start, end);
        }
    }

    /// A directive that stands right before the end of the script or of a construct.
    pub(super) fn blame_directive_without_a_command(&mut self, directive: Position) {
        use Construct::BraceGroup;
        use Construct::CaseExpression;
        use Construct::CommandSubstitution;
        use Construct::ForLoop;
        use Construct::IfExpression;
        use Construct::ProcessSubstitution;
        use Construct::SelectLoop;
        use Construct::Subshell;
        use Construct::UntilLoop;
        use Construct::WhileLoop;
        let closed: &[Construct] = match self.closing_at(self.idx) {
            None if self.eof() => &[],
            None => return,
            Some((_, openings, _)) => match openings {
                ["if"] => &[IfExpression],
                ["case"] => &[CaseExpression],
                ["{"] => &[BraceGroup],
                ["("] => &[Subshell, CommandSubstitution, ProcessSubstitution],
                _ => &[ForLoop, WhileLoop, UntilLoop, SelectLoop],
            },
        };
        let closes_a_construct = self
            .contexts
            .iter()
            .filter_map(|context| context.construct)
            .any(|construct| closed.contains(&construct));
        if closed.is_empty() || closes_a_construct {
            let start = self.index_of(directive);
            let end = self.position_at(self.without_blanks(start..self.line_end(start)).end);
            self.blame(ErrorKind::DirectiveWithoutCommand, directive, end);
        }
    }

    /// Whether the text from an index on holds nothing but comments, up to a directive that no
    /// command follows.
    pub(super) fn holds_only_a_directive_from(&self, from: usize) -> bool {
        let blame = self
            .failure
            .as_ref()
            .and_then(|failure| failure.blame.as_ref());
        blame.is_some_and(|blame| {
            blame.kind == ErrorKind::DirectiveWithoutCommand
                && self
                    .input
                    .get(from..self.index_of(blame.start))
                    .is_some_and(|before| {
                        before.split(|character| *character == '\n').all(|line| {
                            line.iter()
                                .find(|character| !character.is_whitespace())
                                .is_none_or(|first| *first == '#')
                        })
                    })
        })
    }

    /// The shell reads the directive as a comment, so the body is empty for it.
    pub(super) fn blame_empty_body_after_all(&mut self, start: Position, opening: &'static str) {
        let end = self.end_of_keyword(start, opening);
        if let Some(failure) = &mut self.failure
            && let Some(blame) = &mut failure.blame
        {
            blame.kind = ErrorKind::EmptyBody { opening };
            blame.start = start;
            blame.end = end;
        }
    }

    pub(super) fn blame_function_without_a_body(&mut self, start: Position) {
        self.blame(ErrorKind::Missing { expected: "{" }, start, start);
    }

    /// The quote that keeps the word after `<<` open. The production that reads the word forgets its
    /// constructs.
    pub(super) fn blame_quote_in_a_here_document_word(&mut self) {
        let innermost = self
            .failure
            .as_ref()
            .filter(|failure| failure.at_end)
            .and_then(|failure| failure.contexts.back());
        if let Some(context) = innermost
            && let Some(construct) = context.construct
            && let [(opening, closing)] = delimiters(construct)
        {
            self.blame_unclosed(context.pos, opening, closing);
        }
    }

    pub(super) fn blame_here_document(
        &mut self,
        start: Position,
        end_token: &str,
        near_miss: Option<(Position, Position)>,
        contexts: &ContextStack,
        body: &[String],
        dashed: Dashed,
    ) {
        // The shell ends the document of `$(cat <<EOF` at a line `EOF)`.
        let ends_with_the_substitution = body.iter().any(|line| {
            let line = match dashed {
                Dashed::Dashed => line.trim_start_matches('\t'),
                Dashed::Undashed => line,
            };
            line.strip_prefix(end_token)
                .is_some_and(|rest| rest.trim_start().starts_with(')'))
        });
        let offsets = self.offsets();
        let open_starts: HashSet<usize> = self.open_starts.iter().copied().collect();
        let is_open = |start: Position| {
            !is_before(start, self.start) && open_starts.contains(&offsets.index_of(start))
        };
        let mut open_constructs = contexts
            .iter()
            .filter(|context| is_open(context.pos))
            .map(|context| context.construct);
        let takes_a_closing = open_constructs.any(|construct| match construct {
            Some(Construct::CommandSubstitution | Construct::ProcessSubstitution) => {
                !ends_with_the_substitution
            }
            Some(
                Construct::BraceGroup
                | Construct::CaseExpression
                | Construct::CommandSubstitutionInBraces
                | Construct::ForLoop
                | Construct::IfExpression
                | Construct::SelectLoop
                | Construct::Subshell
                | Construct::UntilLoop
                | Construct::WhileLoop,
            ) => true,
            _ => false,
        });
        self.blame_with(Blame {
            kind: ErrorKind::UnterminatedHereDocument {
                end_token: end_token.to_string(),
                near_miss: None,
            },
            start,
            end: start,
            near_miss,
            takes_a_closing,
        });
    }

    /// Input that no command could start with, from `verifyEof`.
    pub(super) async fn unread_rest(&self, stk: &mut Stk, code: i64) -> Option<LocatedSyntaxError> {
        let pending = PendingSyntaxError {
            unread_rest: Some(code),
            ..self.pending(self.pos(), self.eof(), &self.contexts)
        };
        let error = stk.run(|stk| self.located(stk, pending)).await;
        let error = self.with_a_code_in_use(error);
        (!self.code_is_disabled(error.code)).then_some(error)
    }

    fn pending_syntax_error(&self, failure: &Failure, stack: &ContextStack) -> PendingSyntaxError {
        let stop = Position {
            line: failure.pos.0,
            column: failure.pos.1,
        };
        PendingSyntaxError {
            blame: failure.blame.clone(),
            word: failure.word,
            ..self.pending(stop, failure.at_end, stack)
        }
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
            word: None,
            leading_operator: self.bad_break.filter(|(start, _)| *start == stop),
            explanation,
            unread_rest: None,
            stop,
            at_end,
            open,
        }
    }

    /// The syntax error behind the failure that this parser holds. It asks no directive: that is
    /// for the caller, as it is for the comments on the failure.
    pub(super) async fn failure_as_syntax_error(
        &self,
        stk: &mut Stk,
    ) -> Option<LocatedSyntaxError> {
        let failed = self.failed_syntax()?;
        Some(self.locate(stk, failed).await)
    }

    /// What [`Parser::locate`] needs of the failure that this parser holds.
    pub(super) fn failed_syntax(&self) -> Option<FailedSyntax> {
        let failure = self.failure.as_ref()?;
        if let FailureOrigin::SubParse(error) = &failure.origin {
            return error.clone().map(FailedSyntax::Located);
        }
        let stack = self.frozen_contexts.as_ref().unwrap_or(&self.contexts);
        let pending = self.pending_syntax_error(failure, stack);
        Some(FailedSyntax::Pending(Box::new(pending)))
    }

    /// The error of `[ a ] b`, for a parser right behind that test.
    pub(super) fn words_after_a_test(&self) -> Option<FailedSyntax> {
        let pending = self.pending(self.after_single_bracket_test?, false, &self.contexts);
        Some(FailedSyntax::Pending(Box::new(pending)))
    }

    pub(super) async fn locate(&self, stk: &mut Stk, failed: FailedSyntax) -> LocatedSyntaxError {
        match failed {
            FailedSyntax::Located(error) => *error,
            FailedSyntax::Pending(pending) => stk.run(|stk| self.located(stk, *pending)).await,
        }
    }

    /// The syntax error behind a failure that [`Parser::report_sub_failure`] reports. No directive
    /// in scope hides SC1072 there.
    pub(super) async fn reported_sub_failure(&self, stk: &mut Stk) -> Option<LocatedSyntaxError> {
        let error = self.failure_as_syntax_error(stk).await?;
        Some(self.with_a_code_in_use(error))
    }

    /// The syntax error of a script without a tree. Where a directive hides the one that stopped the
    /// parser, an earlier one of a sub-parse or past its last command is still reported.
    pub(super) async fn fatal_syntax_error(&self, stk: &mut Stk) -> Option<SyntaxError> {
        let error = if self.code_is_disabled(1072) {
            None
        } else {
            self.reported_sub_failure(stk).await
        };
        let error = error.or_else(|| self.syntax_errors.first().cloned())?;
        Some(self.published(error))
    }

    /// The error with the code of the comment that every such error gets, where a directive
    /// disables the precise one.
    pub(super) fn with_a_code_in_use(&self, error: LocatedSyntaxError) -> LocatedSyntaxError {
        let code = if self.code_is_disabled(error.code) {
            error.comment()
        } else {
            error.code
        };
        LocatedSyntaxError { code, ..error }
    }

    /// Whether the first error to show can be one that is found now, past the last command or in a
    /// sub-parse that fails. A directive for the whole script hides the failures of all sub-parses
    /// or of none, and only the end of the parse tells which.
    pub(super) fn needs_error(&self, unread_rest: Option<i64>) -> bool {
        let known = &self.syntax_errors;
        let has_only_failures = known.iter().all(|error| error.unread_rest.is_none());
        !self.committed && has_only_failures && (known.is_empty() || unread_rest.is_some())
    }

    async fn located(&self, stk: &mut Stk, pending: PendingSyntaxError) -> LocatedSyntaxError {
        let (kind, blamed, code) = self.kind_place_and_code(stk, &pending).await;
        let positions_of =
            |range: CharRange| (self.position_at(range.start), self.position_at(range.end));
        LocatedSyntaxError {
            stops_the_shell: self.shell_refuses(&kind, &blamed, &pending),
            kind,
            blamed: positions_of(blamed),
            near_miss: pending
                .blame
                .and_then(|blame| blame.near_miss)
                .map(|(start, end)| {
                    positions_of(self.without_blanks(self.index_of(start)..self.index_of(end)))
                }),
            stop: pending.stop,
            open: pending.open,
            code,
            unread_rest: pending.unread_rest,
        }
    }

    /// The innermost construct in the text of this parser. Those around a sub-parse stand outside.
    fn innermost(&self, pending: &PendingSyntaxError) -> Option<(Construct, usize)> {
        let (construct, start) = pending.open.last()?;
        (!is_before(*start, self.start)).then(|| (*construct, self.index_of(*start)))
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
        if self.has_more_words_after_a_test(pending) {
            let place = self.token_at(stop);
            let text = self.text(&place);
            return (ErrorKind::Unexpected { text }, place, 1072);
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
        let innermost = self.innermost(pending);
        if let Some((Construct::ShellCheckDirective, start)) = innermost {
            let line = start..self.line_end(start);
            let place = self.without_blanks(line);
            return (ErrorKind::UnreadableDirective, place, 1072);
        }
        if let Some((Construct::TestExpression, start)) = innermost
            && pending.asks_for_a_space_before_the_closing()
            && let (ErrorKind::UnreadableTest, place, code) =
                self.unfinished_test(stk, start, false).await
        {
            return (ErrorKind::UnreadableTest, place, code);
        }
        if let Some((code, message, start)) = &pending.explanation {
            let place = self.token_or_last_character(self.index_of(*start));
            let message = message.strip_suffix('.').unwrap_or(message).to_string();
            return (ErrorKind::Explained { message }, place, *code);
        }
        if let Some((Construct::TestExpression, start)) = innermost {
            let is_in_parentheses = pending.open.iter().any(|(construct, _)| {
                matches!(
                    construct,
                    Construct::Subshell
                        | Construct::CommandSubstitution
                        | Construct::ProcessSubstitution
                )
            });
            return self.unfinished_test(stk, start, is_in_parentheses).await;
        }
        if let Some((Construct::ArithmeticCommand | Construct::ArithmeticExpansion, start)) =
            innermost
            && !self.parentheses_close(start)
        {
            let opening = if self.starts_with(start, "$") {
                "$(("
            } else {
                "(("
            };
            let closing = "))";
            let place = start..start + opening.len();
            return (ErrorKind::Unclosed { opening, closing }, place, 1073);
        }
        self.cut_off_or_unexpected(pending, innermost)
    }

    /// The first suspect quote of the command that holds the innermost construct.
    fn first_suspect_quote(&self, pending: &PendingSyntaxError) -> Option<usize> {
        let (_, around) = pending.open.iter().rev().nth(1)?;
        self.suspect_quotes
            .iter()
            .find(|quote| !is_before(**quote, *around))
            .map(|quote| self.index_of(*quote))
    }

    /// A construct that the end of the script cuts off, or else the text where the parser stopped.
    fn cut_off_or_unexpected(
        &self,
        pending: &PendingSyntaxError,
        innermost: Option<(Construct, usize)>,
    ) -> (ErrorKind, CharRange, i64) {
        let mut stop = self.index_of(pending.stop);
        if pending.word.is_some() {
            stop = after_continuations(&self.input, stop);
        }
        let nothing_left = pending.at_end || self.is_blank_from(stop);
        if let Some((construct, start)) = innermost
            && (nothing_left || construct == Construct::RegularExpressionGroup)
            && let Some((opening, closing)) = delimiters(construct)
                .iter()
                .find(|(opening, _)| self.starts_with(start, opening))
        {
            let start = if construct == Construct::DoubleQuotedString {
                self.first_suspect_quote(pending).unwrap_or(start)
            } else {
                start
            };
            let place = start..start + opening.len();
            return (ErrorKind::Unclosed { opening, closing }, place, 1073);
        }
        if let Some((
            Construct::Redirection | Construct::HereDocument | Construct::HereString,
            start,
        )) = innermost
        {
            let place = self.token_at(start);
            let operator = self.text(&place);
            let kind = ErrorKind::MissingRedirectionTarget { operator };
            return (kind, place, 1073);
        }
        let mut token = self.token_at(stop);
        let word = pending.word.map(|word| self.token_at(self.index_of(word)));
        // An operator or a bracket right behind the word is a token of its own.
        let is_in_the_word = |word: &CharRange| {
            let end = after_continuations(&self.input, word.end);
            word.contains(&stop) || token.is_empty() && end == stop
        };
        if let Some(word) = word.filter(is_in_the_word) {
            token = word;
        } else if token.is_empty() {
            token = self.word_before(stop);
        } else if !self.input[token.start..]
            .first()
            .copied()
            .is_some_and(ends_a_word)
        {
            token.start -= self.length_of_the_word_before(token.start);
        }
        let text = self.text(&token);
        if nothing_left || ["\n", ")", "`"].contains(&text.as_str()) {
            let place = innermost.map_or_else(
                || self.token_or_last_character(stop),
                |(construct, start)| {
                    delimiters(construct)
                        .iter()
                        .find(|(opening, _)| self.starts_with(start, opening))
                        .map_or_else(
                            || self.token_at(start),
                            |(opening, _)| start..start + opening.len(),
                        )
                },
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
                    .map(|(_, start)| *start);
                if let Some(case) = case
                    && !matches!(
                        self.words_up_to(stk, start, "esac").await,
                        WordsAhead::ReachTheWord
                    )
                {
                    let (opening, closing) = ("case", "esac");
                    let end = self.end_of_keyword(case, opening);
                    let place = self.index_of(case)..self.index_of(end);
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
            ErrorKind::UnterminatedHereDocument { .. } => blame
                .near_miss
                .and_then(|(line, _)| self.near_miss_code(line))
                .unwrap_or(1044),
            ErrorKind::MissingCommand { .. }
            | ErrorKind::Unopened { .. }
            | ErrorKind::DirectiveWithoutCommand => 1072,
            _ => 1073,
        };
        (blame.kind.clone(), place, code)
    }

    /// The code of the comment on a line that nearly ends a here document.
    fn near_miss_code(&self, near_miss: Position) -> Option<i64> {
        self.problems
            .iter()
            .filter(|note| note.start.line == near_miss.line)
            .map(|note| note.code)
            .find(|code| NEAR_MISSES_OF_A_HERE_DOCUMENT_END.contains(code))
    }

    /// `[ .. ]` and `[[ .. ]]` that the parser gave up on. Whether the closing bracket is there
    /// decides who is at fault.
    async fn unfinished_test(
        &self,
        stk: &mut Stk,
        start: usize,
        is_in_parentheses: bool,
    ) -> (ErrorKind, CharRange, i64) {
        let (opening, closing) = if self.starts_with(start, "[[") {
            ("[[", "]]")
        } else {
            ("[", "]")
        };
        let place = start..start + opening.len();
        match self.words_up_to(stk, place.end, closing).await {
            WordsAhead::ReachTheWord => (ErrorKind::UnreadableTest, place, 1072),
            WordsAhead::EndBeforeIt => (ErrorKind::Unclosed { opening, closing }, place, 1073),
            WordsAhead::HaveAnOpenQuote {
                start,
                opening,
                closing,
            } => {
                let place = start..start + opening.len();
                (ErrorKind::Unclosed { opening, closing }, place, 1073)
            }
            WordsAhead::MeetAParenthesis(parenthesis)
                if is_in_parentheses && self.text(&parenthesis) == ")" =>
            {
                (ErrorKind::Unclosed { opening, closing }, place, 1073)
            }
            WordsAhead::MeetAParenthesis(place) => {
                let text = self.text(&place);
                (ErrorKind::Unexpected { text }, place, 1072)
            }
        }
    }

    /// Read the shell words from `from` on until `wanted`: `]` on the same command, `]]` before the
    /// next `then` or `do`, and `esac` anywhere.
    async fn words_up_to(&self, stk: &mut Stk, from: usize, wanted: &str) -> WordsAhead {
        let rest: String = self.input[from..].iter().collect();
        let mut words = self.sub_parser(&rest, &self.position_at(from));
        words.sys = Rc::new(NoExternalSources);
        loop {
            if wanted == "]" {
                words.spacing();
            } else {
                words.allspacing(stk).await;
            }
            let Some(next) = words.peek() else {
                return WordsAhead::EndBeforeIt;
            };
            if wanted == "]" && "\n;&|".contains(next) {
                return WordsAhead::EndBeforeIt;
            }
            if wanted == "]" && "()".contains(next) {
                let start = from + words.idx;
                return WordsAhead::MeetAParenthesis(start..start + 1);
            }
            if words.word_matches_exactly(wanted) {
                return WordsAhead::ReachTheWord;
            }
            if wanted == "]]"
                && ["[[", "then", "do"]
                    .iter()
                    .any(|keyword| words.word_matches_exactly(keyword))
            {
                return WordsAhead::EndBeforeIt;
            }
            let before = words.idx;
            let word: PResult<_> = words.read_normal_word(stk).await;
            let is_cut_off = words.committed || word.is_err() && words.eof();
            if wanted == "]"
                && word
                    .is_ok_and(|word| ast_lib::get_literal_string(&word).as_deref() == Some(wanted))
            {
                return WordsAhead::ReachTheWord;
            }
            if is_cut_off {
                return words.open_quote(from).unwrap_or(WordsAhead::EndBeforeIt);
            }
            if words.idx == before {
                words.bump();
            }
        }
    }

    fn open_quote(&self, from: usize) -> Option<WordsAhead> {
        let failure = self.failure.as_ref().filter(|failure| failure.at_end)?;
        let contexts = self.frozen_contexts.as_ref().unwrap_or(&failure.contexts);
        let context = contexts.back()?;
        let [(opening, closing)] = delimiters(context.construct?) else {
            return None;
        };
        Some(WordsAhead::HaveAnOpenQuote {
            start: from + self.index_of(context.pos),
            opening,
            closing,
        })
    }

    /// Whether each parenthesis from `((` on has its closing one, as the shell counts them before it
    /// reads the arithmetic.
    fn parentheses_close(&self, start: usize) -> bool {
        let mut depth = 0;
        for character in self.unquoted_from(start) {
            match character {
                '(' => depth += 1,
                ')' if depth == 1 => return true,
                ')' => depth -= 1,
                _ => {}
            }
        }
        false
    }

    /// The characters from an index on that stand outside quotes and have no backslash.
    fn unquoted_from(&self, start: usize) -> impl Iterator<Item = char> {
        let mut quote = None;
        let mut characters = self.input[start..].iter().copied();
        std::iter::from_fn(move || {
            loop {
                let character = characters.next()?;
                match (quote, character) {
                    (None | Some('"'), '\\') => {
                        characters.next();
                    }
                    (Some(open), _) if open == character => quote = None,
                    (Some(_), _) => {}
                    (None, '\'' | '"') => quote = Some(character),
                    (None, _) => return Some(character),
                }
            }
        })
    }

    fn word_matches_exactly(&self, word: &str) -> bool {
        self.end_of_the_word_at(self.idx, word)
            .is_some_and(|end| !self.word_goes_on_at(end))
    }

    /// Whether the character at an index belongs to the word before it. The shell removes a
    /// backslash and the line feed after it first.
    fn word_goes_on_at(&self, index: usize) -> bool {
        let mut index = index;
        while self.starts_with(index, "\\\n") {
            index += 2;
        }
        self.input
            .get(index)
            .is_some_and(|next| !next.is_whitespace() && !"|&;<>()".contains(*next))
    }

    /// Whether the shell reports this error when it reads the script. It reads some of the text
    /// that this parser refuses as plain words, and some of it only when the command runs.
    fn shell_refuses(
        &self,
        kind: &ErrorKind,
        blamed: &CharRange,
        pending: &PendingSyntaxError,
    ) -> bool {
        let stop = self.index_of(pending.stop);
        // dash and busybox skip what no command starts with between backticks.
        if pending.unread_rest.is_some()
            && self.nested_text == Some(NestedText::Backticks)
            && !self.knows_double_brackets_and_parentheses()
        {
            return false;
        }
        match kind {
            ErrorKind::UnreadableDirective
            | ErrorKind::DirectiveWithoutCommand
            | ErrorKind::Unclosed { opening: "[", .. } => false,
            ErrorKind::Unclosed { opening: "[[", .. } => {
                self.knows_double_brackets_and_parentheses()
            }
            ErrorKind::UnterminatedHereDocument { .. } => pending
                .blame
                .as_ref()
                .is_some_and(|blame| blame.takes_a_closing),
            ErrorKind::UnreadableTest => {
                self.knows_double_brackets_and_parentheses()
                    && self.starts_with(blamed.start, "[[")
                    && !pending.asks_for_a_space_before_the_closing()
                    && !self.has_an_operator_after_a_line_continuation(stop)
            }
            ErrorKind::Explained { .. } => {
                !self.is_in_a_test_command(pending) || self.starts_with(blamed.start, "(")
            }
            ErrorKind::Unclosed { opening: "{", .. } | ErrorKind::EmptyBody { opening: "{" } => {
                !self.word_goes_on_at(blamed.start + "{".len())
            }
            ErrorKind::Unopened { .. } if self.starts_a_longer_word(blamed.start) => false,
            ErrorKind::MissingCommand { .. }
                if self.starts_a_longer_word(self.after_blanks(blamed.end)) =>
            {
                false
            }
            ErrorKind::Unclosed { .. } => true,
            _ => {
                let nothing_left = pending.at_end || self.is_blank_from(stop);
                // The shell drops a backslash at the end of the script, and times nothing for
                // `time -p`.
                let is_complete_in_the_shell = matches!(kind, ErrorKind::Incomplete)
                    && match self.text(blamed).as_str() {
                        "\\" => self.is_blank_from(blamed.end),
                        text => text == "time",
                    };
                !(is_complete_in_the_shell
                    || self.is_the_name_of_a_loop(kind, blamed, pending)
                    || self.goes_on_after_the_arithmetic(pending, nothing_left)
                    || self.has_more_words_after_a_test(pending))
            }
        }
    }

    /// Whether the shell goes on after an error in arithmetic. POSIX 2.8.1 ends the shell at an
    /// expansion error, which ends a subshell or command substitution around it alone. Bash outside
    /// POSIX mode only drops the command.
    fn goes_on_after_the_arithmetic(
        &self,
        pending: &PendingSyntaxError,
        nothing_left: bool,
    ) -> bool {
        use Construct::ArithmeticArrayIndex;
        use Construct::ArithmeticCommand;
        use Construct::ArithmeticExpansion;
        use Construct::AssociativeArrayIndex;
        use Construct::BacktickExpansion;
        use Construct::CommandSubstitution;
        use Construct::HereDocument;
        use Construct::LegacyArithmeticExpansion;
        use Construct::ProcessSubstitution;
        use Construct::Subshell;
        let Some(innermost) = pending.open.iter().rposition(|(construct, _)| {
            matches!(
                construct,
                ArithmeticArrayIndex
                    | ArithmeticCommand
                    | ArithmeticExpansion
                    | AssociativeArrayIndex
                    | LegacyArithmeticExpansion
            )
        }) else {
            return false;
        };
        let (construct, start) = pending.open[innermost];
        let has_its_own_process = |(construct, _): &(Construct, Position)| {
            matches!(
                construct,
                BacktickExpansion
                    | CommandSubstitution
                    | HereDocument
                    | ProcessSubstitution
                    | Subshell
            )
        };
        if pending.open[innermost + 1..]
            .iter()
            .any(has_its_own_process)
        {
            return false;
        }
        if self.parse_shell_type() == Shell::Bash {
            return !nothing_left;
        }
        let is_apart = pending.open[..innermost].iter().any(has_its_own_process);
        let is_ksh = self.knows_double_brackets_and_parentheses();
        match construct {
            ArithmeticExpansion => is_apart && !nothing_left,
            ArithmeticCommand => is_ksh && is_apart && !nothing_left,
            ArithmeticArrayIndex if is_ksh && !is_apart => false,
            _ => !self.has_a_bare_parenthesis(self.index_of(start)),
        }
    }

    /// Whether `a[..]` or `$[..]` has a parenthesis that is no word in a shell that reads the text
    /// as plain words.
    fn has_a_bare_parenthesis(&self, start: usize) -> bool {
        let is_the_whole_input = matches!(
            self.nested_text,
            Some(NestedText::AssignedIndex | NestedText::ArrayIndex)
        );
        let mut depth = 0;
        let mut before = None;
        for character in self.unquoted_from(start) {
            match character {
                '(' if depth == 0 && before != Some('$') => return true,
                '(' => depth += 1,
                ')' if depth == 0 => return true,
                ')' => depth -= 1,
                ']' if depth == 0 && !is_the_whole_input => return false,
                _ => {}
            }
            before = Some(character);
        }
        false
    }

    /// `for @f in a`, whose name bash refuses when it runs the loop. POSIX mode ends there.
    fn is_the_name_of_a_loop(
        &self,
        kind: &ErrorKind,
        blamed: &CharRange,
        pending: &PendingSyntaxError,
    ) -> bool {
        let (start, keyword) = match self.innermost(pending) {
            Some((Construct::ForLoop, start)) => (start, "for"),
            Some((Construct::SelectLoop, start)) => (start, "select"),
            _ => return false,
        };
        let end = self.end_of_keyword(self.position_at(start), keyword);
        self.parse_shell_type() == Shell::Bash
            && matches!(kind, ErrorKind::Unexpected { text } if !text.starts_with(['(', ')']))
            && self.after_blanks(self.index_of(end)) == blamed.start
    }

    fn after_blanks(&self, mut index: usize) -> usize {
        loop {
            index = after_continuations(&self.input, index);
            if self.input.get(index).is_none_or(|c| !c.is_whitespace()) {
                return index;
            }
            index += 1;
        }
    }

    /// The closing keyword or bracket at an index, what opens it, and where it ends.
    fn closing_at(&self, index: usize) -> Option<(&'static str, &'static [&'static str], usize)> {
        let (closing, openings) =
            openings_of(|closing| self.end_of_the_word_at(index, closing).is_some())?;
        Some((closing, openings, self.end_of_the_word_at(index, closing)?))
    }

    fn end_of_the_word_at(&self, index: usize, word: &str) -> Option<usize> {
        let length = end_of_the_word(self.input.get(index..)?, word)?;
        Some(index + length)
    }

    /// Whether a word like `}foo` or `fi[0]` stands at an index. The shell reads a closing keyword
    /// or `}` only as a word of its own.
    fn starts_a_longer_word(&self, index: usize) -> bool {
        self.closing_at(index).is_some_and(|(closing, _, end)| {
            closing != ")" && !closing.starts_with(';') && self.word_goes_on_at(end)
        })
    }

    /// `[ a ] b`, where the shell passes `]` and `b` to `[` as arguments.
    fn has_more_words_after_a_test(&self, pending: &PendingSyntaxError) -> bool {
        self.after_single_bracket_test == Some(pending.stop)
            && self
                .input
                .get(self.index_of(pending.stop))
                .is_some_and(|next| !next.is_whitespace() && !"|&;<>()#".contains(*next))
    }

    /// Bash continues a `[[ .. ]]` after a backslash and a line feed. This parser does not.
    fn has_an_operator_after_a_line_continuation(&self, stop: usize) -> bool {
        const PUNCTUATION: [&str; 5] = ["<", ">", "&&", "||", ")"];
        const WORDS: [&str; 14] = [
            "==", "=~", "=", "!=", "]]", "-eq", "-ne", "-lt", "-le", "-gt", "-ge", "-nt", "-ot",
            "-ef",
        ];
        let gap = self.input[..stop]
            .iter()
            .rev()
            .take_while(|before| " \t\\\n".contains(**before))
            .count();
        let mut index = stop - gap;
        let mut is_continued = false;
        loop {
            if self.starts_with(index, "\\\n") {
                is_continued = true;
                index += 2;
            } else if self
                .input
                .get(index)
                .is_some_and(|next| " \t".contains(*next))
            {
                index += 1;
            } else {
                break;
            }
        }
        is_continued
            && (PUNCTUATION
                .iter()
                .any(|operator| self.starts_with(index, operator))
                || WORDS.iter().any(|operator| {
                    self.starts_with(index, operator)
                        && !self.word_goes_on_at(index + operator.len())
                }))
    }

    /// Whether `$'..'` and `$".."` are quotes. The dollar is text elsewhere.
    pub(super) const fn has_dollar_quotes(&self) -> bool {
        matches!(self.parse_shell_type(), Shell::Bash | Shell::Ksh)
    }

    /// Whether `[[` is part of the grammar. It is an ordinary command elsewhere.
    const fn knows_double_brackets_and_parentheses(&self) -> bool {
        matches!(self.parse_shell_type(), Shell::Bash | Shell::Ksh)
    }

    /// `[[` opens a test only as a word of its own.
    fn is_in_a_test_command(&self, pending: &PendingSyntaxError) -> bool {
        self.innermost(pending).is_some_and(|(construct, start)| {
            let is_double = self.knows_double_brackets_and_parentheses()
                && self.starts_with(start, "[[")
                && self
                    .input
                    .get(start + 2)
                    .is_none_or(|next| next.is_whitespace());
            construct == Construct::TestExpression && !is_double
        })
    }

    fn text(&self, range: &CharRange) -> String {
        let text: String = self
            .input
            .get(range.clone())
            .unwrap_or_default()
            .iter()
            .collect();
        text.replace("\\\n", "")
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
        if let Some(operator) = OPERATORS
            .iter()
            .find(|operator| self.starts_with(start, operator))
        {
            return start..start + operator.len();
        }
        if self
            .input
            .get(start)
            .is_some_and(|first| PUNCTUATION.contains(*first))
        {
            return start..start + 1;
        }
        let mut end = start;
        let mut next = start;
        let mut is_escape = false;
        while let Some(character) = self.input.get(next)
            && !ends_a_word(*character)
        {
            is_escape = *character == '\\' && !is_escape;
            end = next + 1;
            next = if is_escape {
                end
            } else {
                after_continuations(&self.input, end)
            };
        }
        start..end
    }

    fn length_of_the_word_before(&self, end: usize) -> usize {
        self.input[..end]
            .iter()
            .rev()
            .take_while(|character| !ends_a_word(**character))
            .count()
    }

    /// The word that ends before the blanks before an index.
    fn word_before(&self, index: usize) -> CharRange {
        let end = self.token_or_last_character(index).end;
        let word = self.length_of_the_word_before(end);
        let start = if word > 0 {
            end - word
        } else {
            (end.saturating_sub(3)..end)
                .find(|start| self.token_at(*start).end == end)
                .unwrap_or(end)
        };
        start..end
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

const PUNCTUATION: &str = "(){}[];'\"`\n";

fn ends_a_word(character: char) -> bool {
    character.is_whitespace() || "&|<>".contains(character) || PUNCTUATION.contains(character)
}

/// The position after `text`, which holds no tab and no line feed.
pub(super) fn after(start: Position, text: &str) -> Position {
    Position {
        line: start.line,
        column: start.column + crate::interface::columns(text.len()),
    }
}

pub(super) fn openings_of(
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
