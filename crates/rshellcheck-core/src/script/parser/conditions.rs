//! Test conditions `[ .. ]` and `[[ .. ]]` (`ShellCheck.Parser.readCondition`).
use super::Checkpoint;
use super::ConditionType;
use super::InnerToken;
use super::PResult;
use super::ParseNote;
use super::Parser;
use super::Position;
use super::Severity;
use super::Token;
use super::arithmetic::UNICODE_MINUSES;
use super::bash_refusals::after_continuations;
use super::bash_refusals::end_of_the_word;
use super::bash_refusals::goes_on_behind_an_operand;
use super::bash_refusals::is_a_unary_operator;
use super::columns;
use super::directives::BEHIND_THE_COMMANDS;
use super::syntax_errors::FailedSyntax;
use crate::script::keywords::BINARY_OPERATORS;
use crate::script::keywords::binary_test_ops;
use crate::script::keywords::is_binary_test_op;
use crate::script::literals::get_literal_string;
use crate::script::literals::get_trailing_unquoted_literal;
use crate::script::syntax_error::Construct;
use crate::shells::feature::Feature;
use crate::shells::known_commands::COMMON_COMMANDS;
use reblessive::Stk;

/// Whether a character is a dash, also one that a word processor makes of a `-`.
#[must_use]
pub fn is_a_dash(c: char) -> bool {
    c == '-' || UNICODE_MINUSES.contains(c)
}

/// Whether the words between `[` and `]` are tests, joined by `-a` and `-o`,
/// and the operator of at least one of them comes from an expansion.
fn has_unknown_operator(words: &[Token]) -> bool {
    let is_literal =
        |word: &Token, ops: &[&str]| literal(word).is_some_and(|text| ops.contains(&text));
    let mut is_unknown = false;
    let mut is_test = |test: &[Token]| {
        let negations = test.iter().take_while(|word| is_literal(word, &["!"]));
        match &test[negations.count()..] {
            [_] => true,
            [op, _] if may_be_an_operator(op) => {
                is_unknown = true;
                true
            }
            // A command between brackets, as in `[ grep $x file ]`.
            [a, op, _] if may_be_an_operator(op) && !is_literal(a, COMMON_COMMANDS) => {
                is_unknown = true;
                true
            }
            [op, _] => literal(op).is_some_and(|op| op.len() == 2 && op.starts_with('-')),
            [_, op, _] => literal(op).is_some_and(is_binary_test_op),
            _ => false,
        }
    };
    words
        .split(|word| is_literal(word, &["-a", "-o"]))
        .all(&mut is_test)
        && is_unknown
}

/// `$op`, `"$op"` and `-$op`. In `$dir/file` the text around the expansion
/// makes no operator.
fn may_be_an_operator(word: &Token) -> bool {
    let InnerToken::T_NormalWord(parts) = &*word.inner else {
        return false;
    };
    let parts = match parts.as_slice() {
        [part] if let InnerToken::T_DoubleQuoted(parts) = &*part.inner => parts,
        _ => parts,
    };
    let is_dash = |part: &Token| matches!(&*part.inner, InnerToken::T_Literal(s) if s == "-");
    let expansions = match parts.as_slice() {
        [dash, rest @ ..] if is_dash(dash) => rest,
        all => all,
    };
    !expansions.is_empty()
        && expansions.iter().all(|part| {
            matches!(
                &*part.inner,
                InnerToken::T_DollarBraced { .. }
                    | InnerToken::T_DollarExpansion(_)
                    | InnerToken::T_Backticked(_)
            )
        })
}

/// The text of a word without quotes and expansions.
fn literal(word: &Token) -> Option<&str> {
    match &*word.inner {
        InnerToken::T_NormalWord(parts) => match parts.as_slice() {
            [part] if let InnerToken::T_Literal(text) = &*part.inner => Some(text),
            _ => None,
        },
        _ => None,
    }
}

/// Whether the word that has been read up to `end` stops there.
fn is_the_end_of_a_word(text: &[char], end: usize) -> bool {
    text.get(after_continuations(text, end))
        .is_none_or(|next| next.is_whitespace() || "|&;()<>".contains(*next))
}

/// What is wrong with a test that is read as a plain command.
#[derive(Debug, Clone, Default)]
pub(super) struct TestError {
    notes: Vec<ParseNote>,
    failure: Option<FailedSyntax>,
}

/// The code for a dash of a word processor in the place of a minus.
pub(super) const UNICODE_DASH: i64 = 1100;

impl Parser {
    /// `readConditionCommand`: a condition plus optional redirects, wrapped in
    /// `T_Redirecting` like every other command. Returns Err (with full reset)
    /// on any failure so the caller can fall back to a simple command.
    pub(super) async fn read_condition_command(&mut self, stk: &mut Stk) -> PResult<Token> {
        let m = self.mark();
        if self.tests_by_word.contains_key(&m.idx) {
            return self.read_test_by_word(stk, m.idx).await;
        }
        let is_single = self.peek() == Some('[') && self.peek_at(1) != Some('[');
        // `if[` and `![` are other names.
        let is_a_word_start = m.idx == 0 || " \t\r\n;&|()<>`".contains(self.input[m.idx - 1]);
        if !is_single || !is_a_word_start || self.tests_without_end.contains(&m.idx) {
            return self
                .read_condition_and_redirections(stk)
                .await
                .map(|it| it.0);
        }
        let before = self.checkpoint();
        let read = self.read_condition_and_redirections(stk).await;
        if self.idx == m.idx {
            return read.map(|it| it.0);
        }
        let error = match read {
            Ok((test, false)) => return Ok(test),
            Ok((_, true)) => {
                // Behind any redirections.
                self.after_single_bracket_test = Some(self.pos());
                let failure = match self.words_after_a_test() {
                    Some(failure) => Some(self.locate(stk, failure).await),
                    None => None,
                };
                let mut notes = self.problems.split_off(before.problems);
                notes.extend(self.notes.split_off(before.notes));
                TestError {
                    notes,
                    failure: failure.map(|error| FailedSyntax::Located(Box::new(error))),
                }
            }
            Err(()) => self.error_of_a_test(stk, &before).await,
        };
        self.go_back_to(before);
        self.tests_by_word.insert(m.idx, error);
        if self.is_whole_command(stk).await {
            return self.read_test_by_word(stk, m.idx).await;
        }
        self.tests_by_word.remove(&m.idx);
        self.tests_without_end.insert(m.idx);
        self.read_condition_and_redirections(stk)
            .await
            .map(|it| it.0)
    }

    /// The error of the test that failed after `before`: none where the operator of the test comes
    /// from an expansion.
    async fn error_of_a_test(&mut self, stk: &mut Stk, before: &Checkpoint) -> TestError {
        let index = before.mark.idx;
        if self.unknown_test_operator.take() == Some(index) {
            let end = self.checkpoint();
            self.committed = before.committed;
            self.reset(before.mark);
            let is_test = self.is_test_with_an_unknown_operator(stk).await;
            self.go_back_to(end);
            if is_test {
                return TestError::default();
            }
        }
        self.commit();
        let failure = self.failed_syntax();
        let mut notes = self.problems.split_off(before.problems);
        notes.extend(self.failure_notes());
        TestError { notes, failure }
    }

    /// The name of the test here that is read as a command. SC1035 asks for a space behind the
    /// bracket of `[-f x]`, so the rest of that word is an argument.
    pub(super) fn read_bracket_of_a_test(&mut self) -> Option<Token> {
        if !self.tests_by_word.contains_key(&self.idx) || self.peek_at(1) == Some('#') {
            return None;
        }
        let start = self.pos();
        self.char('[').ok()?;
        let id = self.next_id_between(start, self.pos());
        let bracket = Token::new(id, InnerToken::T_Literal("[".to_string()));
        let id = self.next_id_between(start, self.pos());
        Some(Token::new(id, InnerToken::T_NormalWord(vec![bracket])))
    }

    /// Whether the test here is a whole command for the shell, to which `[` is a name as any other.
    /// `[ a (b) ]` is none.
    async fn is_whole_command(&mut self, stk: &mut Stk) -> bool {
        self.peek_ahead(stk, async |p, stk| {
            p.read_simple_command(stk).await?;
            p.is_end_of_a_command().then_some(()).ok_or(())
        })
        .await
        .is_some()
    }

    /// Whether no word of the command is next, behind the blanks.
    fn is_end_of_a_command(&self) -> bool {
        self.peek().is_none_or(|c| "\r\n;&|)`#".contains(c))
    }

    /// Report what is wrong with the test at `index`, and read it as a command with the name `[`.
    /// Upstream reads no further than such a test. See PARITY-NOTES.md, `read-on-after-a-test`.
    async fn read_test_by_word(&mut self, stk: &mut Stk, index: usize) -> PResult<Token> {
        let (start, start_of_notes) = (self.problems.len(), self.notes.len());
        let command = self.read_simple_command(stk).await?;
        if let Some(error) = self.tests_by_word.get(&index).cloned() {
            // The command reports again what is wrong inside its words.
            let mut notes = error.notes;
            notes.retain(|note| {
                !self.problems[start..].contains(note)
                    && !self.notes[start_of_notes..].contains(note)
            });
            self.problems.extend(notes);
            if let Some(failure) = error.failure
                && self.needs_error(None)
                && !self.code_is_disabled(1072)
            {
                let located = self.locate(stk, failure).await;
                self.syntax_errors
                    .push(self.with_a_code_in_use(located.clone()));
                if let Some(error) = self.tests_by_word.get_mut(&index) {
                    error.failure = Some(FailedSyntax::Located(Box::new(located)));
                }
            }
        }
        Ok(command)
    }

    /// The test here with its redirections, and whether words of the same command follow it.
    async fn read_condition_and_redirections(&mut self, stk: &mut Stk) -> PResult<(Token, bool)> {
        let m = self.mark();
        let start = self.pos();
        let cond = self.read_condition(stk).await;
        let Ok(cond) = cond else {
            // As in `readCommand`'s `choice`: once the test expression has
            // consumed input there is no falling back to a simple command.
            if self.idx != m.idx {
                self.commit();
                return Err(());
            }
            self.reset(m);
            return Err(());
        };
        // The ones between the brackets come first in the text.
        let mut redirs = self.take_test_redirections(m.idx);
        redirs.extend(self.read_redirect_list(stk).await?);
        self.skip_misplaced_directive(BEHIND_THE_COMMANDS);
        let id = self.next_id_between(start, self.pos());
        let pos = self.pos();
        let has_dash_ao = ["-o", "-a", "or", "and"]
            .into_iter()
            .find(|s| self.string_peek(s));
        if let Some(c) = has_dash_ao {
            let mut end = pos;
            end.column += columns(c.len());
            let alt = match c {
                "or" | "-o" => "||",
                _ => "&&",
            };
            self.problem_at(
                pos,
                end,
                Severity::ErrorC,
                1139,
                &format!("Use {alt} instead of '{c}' between test commands."),
            );
        }
        // A keyword here is reported by readNormalWord instead, and `-o`/`and`
        // already got SC1139; anything else is a stray parameter.
        // `isFollowedBy readKeyword`, and a `lookAhead` that succeeds replies
        // with an unknown error at its own position: the errors the keyword
        // attempts left -- `g_Else` reading the `e` of `esac` -- are given up
        // with it, so what the parse reports is the missing `)` after them.
        let keyword_failure = self.failure.clone();
        let has_keyword = self.keyword_len(stk).await.is_some();
        if has_keyword {
            self.failure = keyword_failure;
        }
        // `isFollowedBy p = (lookAhead . try $ p $> True) <|> return False`: the
        // `try` catches a word that fails after consuming, so an unterminated
        // backtick after the condition is not a parse error here.
        let has_word = {
            let w = self.mark();
            let failure = self.failure.clone();
            let ok = self
                .try_parse(stk, async |p, stk| {
                    p.read_normal_word(stk).await.map(|_| ())
                })
                .await
                .is_ok();
            if ok {
                // `lookAhead` replies with an unknown error at its own position
                // when `p` succeeds, which loses the merge against whatever
                // stood before: the failures the word ran into finding its
                // end -- past the `$` in `]]$ do` -- are not the furthest one.
                self.failure = failure;
            }
            self.reset(w);
            ok
        };
        if has_word && !has_keyword && has_dash_ao.is_none() {
            let pos_end = self.pos();
            self.problem_at(
                pos,
                pos_end,
                Severity::ErrorC,
                1140,
                "Unexpected parameters after condition. Missing &&/||, or bad expression?",
            );
        }
        let test = Token::new(id, InnerToken::T_Redirecting { redirs, cmd: cond });
        Ok((test, has_word && !has_keyword))
    }

    /// Read the redirections that stand between the words of `[ .. ]`. `[` is an
    /// ordinary command, so `[ "$n" -gt 0 2>/dev/null ]` sends the errors of the
    /// test away. Upstream refuses the script. See PARITY-NOTES.md,
    /// `upstream-false-parse-error`.
    ///
    /// A lone `<` or `>` behind an operand is taken for a comparison, as upstream
    /// does. It is only a redirection where `comparison_is_complete`.
    async fn read_test_redirections(
        &mut self,
        stk: &mut Stk,
        single: bool,
        comparison_is_complete: bool,
    ) -> PResult<()> {
        while single && self.test_redirection_ahead(comparison_is_complete) {
            let index = self.idx;
            let redirection = self.read_io_redirect(stk).await?;
            // What a rewound attempt read from here is read again.
            self.test_redirections.retain(|&(at, _)| at < index);
            self.test_redirections.push((index, redirection));
            self.cond_spacing_checked(stk, single, false).await;
        }
        Ok(())
    }

    /// Whether the only word of `[ .. ]` is a `!`, however it is quoted. The test is
    /// then about that text, and succeeds. A `!` only negates what follows it.
    async fn is_lone_exclamation_mark(&mut self, stk: &mut Stk, single: bool) -> bool {
        if !single || !matches!(self.peek(), Some('!' | '\\' | '\'' | '"')) {
            return false;
        }
        let before = self.checkpoint();
        let is_mark = self.read_cond_escaped_lit("!").is_some() || self.char('!').is_ok();
        let end = self.idx;
        let is_alone = is_mark && {
            self.cond_spacing(stk).await;
            self.idx != end
                && self.read_test_redirections(stk, single, true).await.is_ok()
                && !self.has_a_bracket_as_operand(stk, single).await
                && self.closing_bracket_ahead(stk, single).await.is_some()
        };
        self.go_back_to(before);
        is_alone
    }

    /// The `!` where [`Self::is_lone_exclamation_mark`]. Nothing is compared with it,
    /// so a `>` behind it is a redirection.
    async fn read_exclamation_mark(&mut self, stk: &mut Stk, single: bool) -> PResult<Token> {
        let start = self.pos();
        let word = self.read_normal_word(stk).await?;
        let id = self.next_id_between(start, self.pos());
        self.cond_spacing_checked(stk, single, false).await;
        self.read_test_redirections(stk, single, true).await?;
        let typ = Self::cond_typ(single);
        Ok(Token::new(id, InnerToken::TC_Nullary { typ, token: word }))
    }

    fn test_redirection_ahead(&self, comparison_is_complete: bool) -> bool {
        let run_from = |start: usize, belongs: fn(char) -> bool| {
            let is_past = |at: &usize| !self.peek_at(*at).is_some_and(belongs);
            (start..self.input.len()).find(is_past).unwrap_or(start)
        };
        let offset = match self.peek() {
            Some('&') => 1,
            Some('{') => {
                let end = run_from(1, |c| c.is_ascii_alphanumeric() || c == '_');
                let is_name = self.peek_at(1).is_some_and(|c| !c.is_ascii_digit());
                if end == 1 || !is_name || self.peek_at(end) != Some('}') {
                    return false;
                }
                end + 1
            }
            _ => run_from(0, |c| c.is_ascii_digit()),
        };
        // The shell would open a file named `]`, and the test would lack its end.
        let target = run_from(offset, |c| matches!(c, '<' | '>' | '&' | '|' | ' ' | '\t'));
        if self.peek_at(target) == Some(']') {
            return false;
        }
        let names_a_descriptor = offset > 0;
        match (self.peek_at(offset), self.peek_at(offset + 1)) {
            // `<(..)` is a word.
            (Some('<' | '>'), Some('(')) => false,
            (Some('<' | '>'), _) if names_a_descriptor || comparison_is_complete => true,
            (Some('<' | '>'), Some('&')) | (Some('<'), Some('<')) | (Some('>'), Some('>')) => true,
            _ => false,
        }
    }

    /// The redirections that were read since `start`, the index of the `[`.
    fn take_test_redirections(&mut self, start: usize) -> Vec<Token> {
        let first = self
            .test_redirections
            .partition_point(|&(index, _)| index < start);
        self.test_redirections
            .drain(first..)
            .map(|(_, redirection)| redirection)
            .collect()
    }

    /// Whether `[ $a $op $b ]` is next: a test whose operator the shell learns
    /// when it runs it. Upstream needs to read the operator, and refuses the
    /// script. `[` is an ordinary command, so the test is then read as one. See
    /// PARITY-NOTES.md, `upstream-false-parse-error`.
    async fn is_test_with_an_unknown_operator(&mut self, stk: &mut Stk) -> bool {
        self.peek_ahead(stk, async |p, stk| {
            let command = p.read_simple_command(stk).await?;
            let InnerToken::T_Redirecting { cmd, .. } = &*command.inner else {
                return Err(());
            };
            let InnerToken::T_SimpleCommand { words, .. } = &*cmd.inner else {
                return Err(());
            };
            let [bracket, operands @ .., end] = words.as_slice() else {
                return Err(());
            };
            // `[$a` is another command.
            let is_test = literal(bracket) == Some("[")
                && get_literal_string(end).as_deref() == Some("]")
                && has_unknown_operator(operands);
            is_test.then_some(()).ok_or(())
        })
        .await
        .is_some()
    }

    /// Remember the innermost `[` where a word with an expansion stands in the
    /// place of an operator: the next word, or `x` before another word.
    fn note_unknown_test_operator(&mut self, x: &Token) {
        let is_followed = !matches!(self.peek(), None | Some(']' | ')' | '\\' | '\n'));
        if is_followed && (may_be_an_operator(x) || self.expansion_ahead()) {
            self.unknown_test_operator = self.open_starts.last().copied();
        }
    }

    /// `$op`, `"$op"` or `-$op`.
    fn expansion_ahead(&self) -> bool {
        let mut offset = usize::from(self.peek() == Some('"'));
        offset += usize::from(self.peek_at(offset) == Some('-'));
        matches!(self.peek_at(offset), Some('$' | '`'))
    }

    pub(super) async fn read_condition(&mut self, stk: &mut Stk) -> PResult<Token> {
        let open_test_groups = std::mem::take(&mut self.open_test_groups);
        let test = self
            .called(stk, Construct::TestExpression, async |p, stk| {
                p.read_condition_body(stk).await
            })
            .await;
        self.open_test_groups = open_test_groups;
        test
    }

    /// SC1014: mirror Parser.hs `readConditionContents`'s `attempting`
    /// lookahead — peek a variable name followed by whitespace; if it names a
    /// common command, warn that a command is being used as a test operand.
    /// Non-consuming (lookAhead), so the cursor is always restored.
    fn warn_command_as_condition(&mut self) {
        let m = self.mark();
        let pos = self.pos();
        if let Ok(name) = self.read_variable_name()
            && self.spacing1().is_ok()
            && COMMON_COMMANDS.contains(&name.as_str())
        {
            self.problem_at(
                pos,
                pos,
                Severity::WarningC,
                1014,
                "Use 'if cmd; then ..' to check exit code, or 'if [[ $(cmd) == .. ]]' to check output.",
            );
        }
        self.reset(m);
    }

    async fn read_condition_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        if self.peek() != Some('[') {
            return Err(());
        }
        let start = self.pos();
        let dbl = self.peek_at(1) == Some('[');
        if dbl {
            self.string("[[")?;
        } else {
            self.char('[')?;
        }
        let single = !dbl;
        let typ = Self::cond_typ(single);

        // required space after the bracket
        let space_pos = self.pos();
        let space = self.cond_spacing(stk).await;
        if space.is_empty() {
            self.problem_at(
                start,
                space_pos,
                Severity::ErrorC,
                1035,
                if single {
                    "You need a space after the [ and before the ]."
                } else {
                    "You need a space after the [[ and before the ]]."
                },
            );
        }
        if single && space.contains('\n') {
            self.problem_at(
                space_pos,
                space_pos,
                Severity::ErrorC,
                1080,
                "You need \\ before line feeds to break lines in [ ].",
            );
        }

        self.warn_command_as_condition();

        // `[ 1>2 ]` gets no operand: the `1` is a descriptor.
        self.read_test_redirections(stk, single, false).await?;
        let contents_start = self.mark();
        let contents = if self.is_lone_exclamation_mark(stk, single).await {
            self.read_exclamation_mark(stk, single).await
        } else {
            self.read_cond_contents(stk, single).await
        };
        let contents = contents.ok();
        if contents.is_none() && self.idx != contents_start.idx {
            // The contents committed before failing, so the `<|>` that would
            // have made this an empty condition is never reached.
            return Err(());
        }
        let token = if let Some(c) = contents {
            c
        } else {
            // `guard (not (null space)); lookAhead (string "]")`: an empty
            // condition is one whose closing bracket comes next. With
            // anything else there this alternative fails too, and so does
            // the whole `readCondition` -- the line that would have asked
            // for the bracket, message and all, is never reached.
            if space.is_empty() || self.closing_bracket_ahead(stk, single).await.is_none() {
                self.fail_implicitly();
                return Err(());
            }
            let id = self.next_id_between(start, self.pos());
            Token::new(id, InnerToken::TC_Empty { typ })
        };
        // `try (string "]]") <|> string "]"`: whichever bracket is actually
        // there, so a mismatched pair still parses and gets reported.
        let close_pos = self.pos();
        let double = end_of_the_word(&self.input[self.idx..], "]]");
        let close = if let Some(length) = double {
            self.bump_by(length);
            ConditionType::DoubleBracket
        } else if let Some(length) = self.closing_bracket_ahead(stk, single).await {
            self.bump_by(length);
            ConditionType::SingleBracket
        } else {
            return self.fail_with("Expected test to end here (don't wrap commands in []/[[]])");
        };
        if dbl && close != ConditionType::DoubleBracket {
            self.problem_at(
                close_pos,
                close_pos,
                Severity::ErrorC,
                1033,
                "Test expression was opened with double [[ but closed with single ]. Make sure they match.",
            );
        }
        if single && close != ConditionType::SingleBracket {
            self.problem_at(
                start,
                start,
                Severity::ErrorC,
                1034,
                "Test expression was opened with single [ but closed with double ]]. Make sure they match.",
            );
        }
        let id = self.next_id_between(start, self.pos());
        // `endSpan` before the trailing `spacing`, so the span ends at the
        // closing bracket.
        self.spacing();
        if single {
            self.after_single_bracket_test = Some(self.pos());
        }
        Ok(Token::new(
            id,
            InnerToken::T_Condition { typ, close, token },
        ))
    }

    /// `condSpacing`: spacing within a condition, where the shell needs it and
    /// where a bare line feed inside `[ ]` does not continue the expression.
    pub(super) async fn cond_spacing_checked(
        &mut self,
        stk: &mut Stk,
        single: bool,
        required: bool,
    ) -> String {
        let pos = self.pos();
        let space = self.cond_spacing(stk).await;
        if required && space.is_empty() {
            self.problem_at(
                pos,
                pos,
                Severity::ErrorC,
                1035,
                "You are missing a required space here.",
            );
        }
        if single && space.contains('\n') {
            self.problem_at(
                pos,
                pos,
                Severity::ErrorC,
                1080,
                "When breaking lines in [ ], you need \\ before the linefeed.",
            );
        }
        space
    }

    /// Spacing within a condition: `condSpacing`'s `space <- allspacing`, so a
    /// comment counts as spacing here as it does anywhere else -- `[ -x# ]`
    /// has no argument for the `-x` rather than a word beginning with `#`.
    pub(super) async fn cond_spacing(&mut self, stk: &mut Stk) -> String {
        let mut space = self.allspacing(stk).await;
        while self.skip_misplaced_directive(BEHIND_THE_COMMANDS) {
            space.push_str(&self.allspacing(stk).await);
        }
        space
    }

    // contents = or-level (chained by && / -a → TC_And)
    pub(super) async fn read_cond_contents(
        &mut self,
        stk: &mut Stk,
        single: bool,
    ) -> PResult<Token> {
        self.read_cond_or(stk, single).await
    }

    pub(super) async fn read_cond_or(&mut self, stk: &mut Stk, single: bool) -> PResult<Token> {
        let joined = |typ, op, lhs, rhs| InnerToken::TC_And { typ, op, lhs, rhs };
        self.read_joined_tests(
            stk,
            single,
            Self::read_cond_and,
            Self::read_cond_and_op,
            joined,
        )
        .await
    }

    pub(super) async fn read_cond_and(&mut self, stk: &mut Stk, single: bool) -> PResult<Token> {
        let read_op = |p: &mut Self| {
            // `readCondOrOp` opens with `optional guardArithmetic`.
            p.guard_arithmetic(single);
            p.read_cond_or_op()
        };
        let joined = |typ, op, lhs, rhs| InnerToken::TC_Or { typ, op, lhs, rhs };
        self.read_joined_tests(stk, single, Self::read_cond_term, read_op, joined)
            .await
    }

    /// `chainl1`: the tests that `read_test` reads, with an operator between them.
    async fn read_joined_tests(
        &mut self,
        stk: &mut Stk,
        single: bool,
        mut read_test: impl AsyncFnMut(&mut Self, &mut Stk, bool) -> PResult<Token>,
        read_op: impl Fn(&mut Self) -> Option<String>,
        joined: fn(ConditionType, String, Token, Token) -> InnerToken,
    ) -> PResult<Token> {
        let mut left = read_test(self, stk, single).await?;
        loop {
            let m = self.mark();
            let op_start = self.pos();
            let Some(op) = read_op(self) else {
                self.reset(m);
                return Ok(left);
            };
            let op_end = self.pos();
            // `readAndOrOp .. requiresSpacing`: only the word forms need it.
            self.cond_spacing_checked(stk, single, op.starts_with('-'))
                .await;
            let Ok(right) = read_test(self, stk, single).await else {
                self.reset(m);
                return Ok(left);
            };
            let id = self.next_id_between(op_start, op_end);
            left = Token::new(id, joined(Self::cond_typ(single), op, left, right));
        }
    }

    pub(super) const fn cond_typ(single: bool) -> ConditionType {
        if single {
            ConditionType::SingleBracket
        } else {
            ConditionType::DoubleBracket
        }
    }

    pub(super) fn read_cond_and_op(&mut self) -> Option<String> {
        let op = self
            .read_symbol_op("&&")
            .or_else(|| self.read_cond_joining_op("a"));
        // `optional $ lookAhead weirdDash`: no other operator between two tests starts with that dash.
        if op.is_none() && self.peek().is_some_and(is_a_dash) {
            self.note_unicode_dash(self.idx, self.pos());
        }
        op
    }

    pub(super) fn read_cond_or_op(&mut self) -> Option<String> {
        self.read_symbol_op("||")
            .or_else(|| self.read_cond_joining_op("o"))
    }

    fn read_symbol_op(&mut self, op: &str) -> Option<String> {
        self.string_peek(op).then(|| {
            self.string(op).ok();
            op.to_string()
        })
    }

    /// Reads a `-a` or `-o` whose letter is one of `letters`, with any dash.
    ///
    /// `readAndOrOp node "-a" True` is `try $ string op`: no word boundary is asked for, since
    /// `condSpacing True` is what reports a missing one (SC1035) once the operator has been read.
    fn read_cond_joining_op(&mut self, letters: &str) -> Option<String> {
        let (dash, letter) = (self.peek().filter(|c| is_a_dash(*c))?, self.peek_at(1)?);
        let goes_on = self.peek_at(2).is_some_and(char::is_alphabetic);
        if !letters.contains(letter) || (dash != '-' && goes_on) {
            return None;
        }
        self.note_unicode_dash(self.idx, self.pos());
        self.bump();
        self.bump();
        Some(format!("-{letter}"))
    }

    pub(super) async fn read_cond_term(&mut self, stk: &mut Stk, single: bool) -> PResult<Token> {
        // `readCondNot <|> readCondExpr`: a `!` is a negation, whatever
        // follows it -- `[ != x ]` is `!` with a missing space and then the
        // word `=`, which is what upstream reports (SC1035, then SC1108).
        // In `[ ]` the `!` may also be escaped or quoted. A negation that
        // fails without consuming leaves the expression to `readCondExpr`.
        self.read_test_redirections(stk, single, false).await?;
        let m = self.mark();
        let t = match self.read_cond_not(stk, single).await {
            Ok(t) => t,
            Err(()) if self.idx != m.idx => return Err(()),
            Err(()) => self.read_cond_expr(stk, single).await?,
        };
        self.cond_spacing_checked(stk, single, false).await;
        self.read_test_redirections(stk, single, true).await?;
        Ok(t)
    }

    pub(super) async fn read_cond_not(&mut self, stk: &mut Stk, single: bool) -> PResult<Token> {
        // `notFollowedBy2`: an escaped `!` followed by a binary operator is
        // the left operand of a comparison, as in `[ '!' = "$x" ]`. The
        // lookahead rewinds, and a missing space it reported stays reported.
        {
            let m = self.mark();
            let saved = self.failure.clone();
            let is_operand = if self.read_cond_escaped_lit("!").is_some() {
                self.cond_spacing_checked(stk, single, true).await;
                binary_test_ops().any(|op| self.string(op).is_ok())
            } else {
                false
            };
            self.reset(m);
            self.restore_failure(saved);
            if is_operand {
                self.fail_implicitly();
                return Err(());
            }
        }
        let start = self.pos();
        // `[ ]` hands `test` the argument `!` however it is quoted. `[[ ]]`
        // takes the bare keyword only.
        if !(single && self.read_cond_escaped_lit("!").is_some()) {
            self.char('!')?;
        }
        // `readCondNot`: the TC_Unary id spans the `!` alone (`endSpan start`
        // immediately after `char '!'`), not the whole negated expression.
        let id = self.next_id_between(start, self.pos());
        self.cond_spacing_checked(stk, single, true).await;
        self.read_test_redirections(stk, single, false).await?;
        let expr = stk.run(|stk| self.read_cond_expr(stk, single)).await?;
        let typ = Self::cond_typ(single);
        Ok(Token::new(
            id,
            InnerToken::TC_Unary {
                typ,
                op: "!".to_string(),
                token: expr,
            },
        ))
    }

    pub(super) async fn read_cond_expr(&mut self, stk: &mut Stk, single: bool) -> PResult<Token> {
        // `readCondGroup <|> readCondUnaryExp <|> readCondNullaryOrBinary`:
        // bare alternations, so an alternative that consumed before failing
        // leaves the others out of reach.
        let m = self.mark();
        match self.read_cond_group(stk, single).await {
            Ok(g) => return Ok(g),
            Err(()) => {
                if self.idx != m.idx {
                    return Err(());
                }
            }
        }
        match self.read_cond_unary(stk, single).await {
            Ok(u) => return Ok(u),
            Err(()) => {
                if self.idx != m.idx {
                    return Err(());
                }
            }
        }
        self.read_cond_nullary_or_binary(stk, single).await
    }

    pub(super) async fn read_cond_group(&mut self, stk: &mut Stk, single: bool) -> PResult<Token> {
        let m = self.mark();
        let start = self.pos();
        // `readRegularOrEscaped (string "(")`: `\(`, `'('` and `"("` all read as
        // an escaped paren -- the quotes are a way of writing one without
        // reading a whole shell word -- and the wrong form for this bracket
        // type is reported rather than rejected.
        let lparen = if let Some(s) = self.read_cond_escaped_lit("(") {
            s
        } else if self.char('(').is_ok() {
            "(".to_string()
        } else {
            self.reset(m);
            return Err(());
        };
        self.warn_cond_paren(single, lparen == "(", &start);
        // Only the opening paren is inside the `try`: past it the contents and
        // the closing paren have consumed, so `[ \( ]` is a group with nothing
        // in it rather than a word that happens to look like one.
        self.cond_spacing_checked(stk, single, single).await;
        self.open_test_groups += 1;
        let inner = stk.run(|stk| self.read_cond_contents(stk, single)).await;
        self.open_test_groups -= 1;
        let inner = inner?;
        let cpos = self.pos();
        let rparen = if let Some(s) = self.read_cond_escaped_lit(")") {
            s
        } else if self.char(')').is_ok() {
            ")".to_string()
        } else {
            return Err(());
        };
        self.cond_spacing_checked(stk, single, single).await;
        self.warn_cond_paren(single, rparen == ")", &cpos);
        let typ = Self::cond_typ(single);
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::TC_Group { typ, token: inner }))
    }

    /// `readEscaped (string lit)`: the literal behind a backslash or inside a
    /// pair of quotes, with the backslash put back by `escaped`.
    fn read_cond_escaped_lit(&mut self, lit: &str) -> Option<String> {
        let m = self.mark();
        // `readEscaped` is a `try`: when it fails, its error merges with the one
        // standing before it rather than replacing it, so the quote it read
        // on the way must not take that one down -- for `[(z "` the message
        // the operator attempt left at the same position is what upstream
        // reports.
        let saved = self.failure.clone();
        match self.peek() {
            Some('\\') => {
                self.bump();
                if self.string(lit).is_ok() {
                    return Some(Self::escape_cond_op(lit));
                }
            }
            Some(q @ ('\'' | '"')) => {
                self.bump();
                if self.string(lit).is_ok() {
                    if self.peek() == Some(q) {
                        self.bump();
                        return Some(Self::escape_cond_op(lit));
                    }
                    self.fail_implicitly();
                }
            }
            _ => return None,
        }
        self.reset(m);
        self.restore_failure(saved);
        None
    }

    /// `singleWarning` / `doubleWarning`: `[ ]` needs the parens escaped and
    /// `[[ ]]` needs them bare.
    fn warn_cond_paren(&mut self, single: bool, bare: bool, pos: &Position) {
        let (code, msg) = if single && bare {
            (
                1028,
                "In [..] you have to escape \\( \\) or preferably combine [..] expressions.",
            )
        } else if !single && !bare {
            (1029, "In [[..]] you shouldn't escape ( or ).")
        } else {
            return;
        };
        self.problem_at(*pos, *pos, Severity::ErrorC, code, msg);
    }

    pub(super) async fn read_cond_unary(&mut self, stk: &mut Stk, single: bool) -> PResult<Token> {
        if self.peek().is_some_and(is_a_dash) && !self.has_a_unary_operator_ahead(stk, single).await
        {
            return Err(());
        }
        let start = self.pos();
        // ShellCheck's `readCondUnaryOp` uses `readOp` with NO exclusion of
        // `-a`/`-o`: at a term (expression) position `-a`/`-o` are the unary
        // "file exists"/"option set" tests. Their AND/OR meaning is only reached
        // by `readCondAndOp`/`readCondOrOp` in the chainl1 layer, i.e. between two
        // already-parsed operands — so a left operand must exist first.
        let operator = self
            .try_parse(stk, async |p, stk| {
                let idx = p.idx;
                let op = p.read_cond_op_flag().ok_or(())?;
                p.note_unicode_dash(idx, start);
                // `readCondUnaryOp`: the TC_Unary id spans the OPERATOR ALONE
                // (`startSpan .. endSpan` around `readOp`, before the trailing spacing),
                // mirroring TC_Binary's operator-only span.
                let op_end = p.pos();
                // must be followed by spacing then a word. `spacingOrLf` reports the
                // missing space; the `try` that rewinds the operator does not take the
                // problem back with it.
                // `spacingOrLf` reports the missing space and carries on, so `-v=` is
                // still a unary operator with a bad argument rather than one long word.
                p.cond_spacing_checked(stk, single, true).await;
                Ok((op, op_end))
            })
            .await;
        let (op, op_end) = operator?;
        // `pos` is taken before `readCondWord`, so a missing argument is
        // reported where it should have been -- not wherever the attempt to
        // read one gave up.
        let arg_pos = self.pos();
        // `orFail = try parser <|> ..`: the attempt runs inside a `try`, so an
        // argument that fails *after consuming* (`[ -n $(`) rewinds like any
        // other -- commitment included. Without that, the point of no return
        // set inside the argument would silence the SC1019 below.
        if let Ok(word) = self
            .try_parse(stk, async |p, stk| p.read_cond_word(stk, single).await)
            .await
        {
            let typ = Self::cond_typ(single);
            let id = self.next_id_between(start, op_end);
            Ok(Token::new(
                id,
                InnerToken::TC_Unary {
                    typ,
                    op,
                    token: word,
                },
            ))
        } else {
            self.problem_at(
                arg_pos,
                arg_pos,
                Severity::ErrorC,
                1019,
                "Expected this to be an argument to the unary condition.",
            );
            self.fail_with("Expected an argument for the unary operator")
        }
    }

    /// Whether the next word, a dash and letters, stands where the shell looks for an operator, as
    /// in `[ -f "$x" ]`. It is a text in `[ -f = "$x" ]` and `[ -f -a "$x" ]`. `[[ .. ]]` reads
    /// no text there but where bash has no such operator, as in `[[ -foo == "$x" ]]`.
    ///
    /// ShellCheck takes each of them for an operator. See PARITY-NOTES.md,
    /// `upstream-false-parse-error`. It has an error for `[ -f ]`, which is always true. The dash of
    /// a word processor makes no operator, so `[ –f ]` is a text.
    ///
    /// Nothing is read for good here, so that no finding of a refused reading stays.
    async fn has_a_unary_operator_ahead(&mut self, stk: &mut Stk, single: bool) -> bool {
        let failure = self.failure.clone();
        let is_one = self
            .peek_ahead(stk, async |p, stk| {
                let start = p.idx;
                let operator = p.read_cond_op_flag().ok_or(())?;
                let is_ascii = p.input[start..p.idx].iter().all(char::is_ascii);
                if !p.has_an_operand_ahead(stk, single).await {
                    return Ok(is_ascii);
                }
                if !single && is_ascii && is_a_unary_operator(&operator) {
                    return Ok(true);
                }
                let is_before_an_operand = p.reads_a_text_before_a_joining_op(single)
                    || p.read_quoted_or_plain_op()
                        .is_some_and(|op| p.is_an_operator_of_the_shell(&op, single));
                Ok(!(is_before_an_operand && p.has_an_operand_ahead(stk, single).await))
            })
            .await;
        self.failure = failure;
        is_one.unwrap_or(true)
    }

    /// Reads the `-a` or `-o` of `[ -f -a "$x" ]`. Some shells want an operand for the `-f`.
    fn reads_a_text_before_a_joining_op(&mut self, single: bool) -> bool {
        let is_a_word = (self.parse_dialect).has(Feature::OperatorAsAWordInATest);
        single && is_a_word && self.read_cond_joining_op("ao").is_some()
    }

    fn is_an_operator_of_the_shell(&self, op: &str, single: bool) -> bool {
        let knows_it = self.parse_dialect.has(Feature::RegexInSingleBrackets);
        BINARY_OPERATORS.contains(&op.trim_start_matches('\\'))
            && (op != "=~" || !single || knows_it)
    }

    /// Reads the blanks before an operand, and answers whether there is one.
    async fn has_an_operand_ahead(&mut self, stk: &mut Stk, single: bool) -> bool {
        // `[[ a <b ]]` needs none.
        let follows_an_operator =
            self.input[..self.idx].ends_with(&['<']) || self.input[..self.idx].ends_with(&['>']);
        let has_blanks = self.skip_to_operand(stk, single).await;
        (has_blanks || follows_an_operator)
            && !self.lacks_operand(stk, single).await
            && !(single && self.closes_a_test_group(stk).await)
    }

    /// Skips the blanks and the redirections before an operand. `false` where the word goes on, and
    /// at a line feed in `[[ .. ]]`, which no shell but zsh reads there.
    async fn skip_to_operand(&mut self, stk: &mut Stk, single: bool) -> bool {
        let before = self.idx;
        let blanks = self.cond_spacing(stk).await;
        self.idx != before
            && (single || !blanks.contains('\n'))
            && self
                .read_test_redirections(stk, single, false)
                .await
                .is_ok()
    }

    /// The length of the bracket that ends the test, where it is next. `[` is a command that takes its
    /// last word for the closing bracket, also when that is `"]"`, `']'` or `\]`. In `[ "$a" = "]" ]`
    /// the quoted one is an operand. See PARITY-NOTES.md, `upstream-false-parse-error`.
    async fn closing_bracket_ahead(&mut self, stk: &mut Stk, single: bool) -> Option<usize> {
        if self.peek() == Some(']') {
            return Some(1);
        }
        let text = &self.input[self.idx..];
        // Between single quotes and behind another backslash, one before a line feed is text.
        let length = [&['\'', ']', '\''][..], &['\\', ']']]
            .into_iter()
            .find_map(|word| text.starts_with(word).then_some(word.len()))
            .or_else(|| end_of_the_word(text, "\"]\""))?;
        if !single || !is_the_end_of_a_word(text, length) {
            return None;
        }
        self.peek_ahead(stk, async |p, stk| {
            p.bump_by(length);
            p.spacing();
            stk.run(|stk| p.read_redirect_list(stk)).await?;
            p.is_end_of_a_command().then_some(length).ok_or(())
        })
        .await
    }

    /// Whether a word is next that starts with a plain `]` and is an operand, as in `[ "$a" = ] ]`:
    /// the bracket that ends the test still comes.
    async fn has_a_bracket_as_operand(&mut self, stk: &mut Stk, single: bool) -> bool {
        single
            && self.is_behind_a_space(self.idx)
            && self.peek() == Some(']')
            && self
                .peek_at(1)
                .is_some_and(|next| !"\r\n;&|)".contains(next))
            && self.has_the_closing_bracket_later(stk, single).await
    }

    /// Whether no word is next, but the end of the test or an operator of the shell itself.
    async fn lacks_operand(&mut self, stk: &mut Stk, single: bool) -> bool {
        if self.has_a_bracket_as_operand(stk, single).await {
            return false;
        }
        if single && self.closing_bracket_ahead(stk, single).await.is_some() {
            return true;
        }
        match self.peek() {
            None => true,
            Some(']') => !self.is_word_after_brackets(),
            // `<(..)` is a word.
            Some('<' | '>') => self.peek_at(1) != Some('('),
            Some(c) => ";&|()".contains(c),
        }
    }

    /// Reads a binary operator, also one in quotes or behind a backslash.
    fn read_quoted_or_plain_op(&mut self) -> Option<String> {
        self.read_escaped_op().or_else(|| self.read_cond_any_op())
    }

    /// Whether `\)`, `")"` or `')'` is next.
    fn is_closing_paren(&mut self) -> bool {
        let m = self.mark();
        let is_one = self.read_cond_escaped_lit(")").is_some();
        self.reset(m);
        is_one
    }

    /// Whether the end of a group in `[ .. ]` is next. The parenthesis is a text where no group is
    /// open, and also with another word behind it: `[ \( "$a" = \) \) ]` is right.
    async fn closes_a_test_group(&mut self, stk: &mut Stk) -> bool {
        self.open_test_groups > 0
            && self.is_closing_paren()
            && self
                .peek_ahead(stk, async |p, stk| {
                    p.read_cond_escaped_lit(")").ok_or(())?;
                    p.skip_to_operand(stk, true).await;
                    Ok(p.lacks_operand(stk, true).await)
                })
                .await
                .unwrap_or(true)
    }

    /// Read a dash followed by letters, as a test operator with a `-`. `note_unicode_dash` reports
    /// another dash.
    pub(super) fn read_cond_op_flag(&mut self) -> Option<String> {
        if !self.peek().is_some_and(is_a_dash) {
            return None;
        }
        let m = self.mark();
        self.bump();
        let mut s = String::from("-");
        while let Some(c) = self.peek().filter(|c| c.is_alphabetic()) {
            self.bump();
            s.push(c);
        }
        if s.len() < 2 {
            // `many1 letter <|> fail "Expected a test operator"`, from past the
            // dash. `readOp` is a `try`, so the failure is caught -- only its
            // message and position carry.
            let _: PResult<()> = self.fail_recoverable("Expected a test operator");
            self.reset(m);
            return None;
        }
        Some(s)
    }

    /// Reports the dash of an operator that starts at `idx` and `pos`, unless it is a `-`.
    fn note_unicode_dash(&mut self, idx: usize, pos: Position) {
        if self.input[idx] != '-' {
            self.report_unicode_dash(pos, pos);
        }
    }

    pub(super) fn report_unicode_dash(&mut self, start: Position, end: Position) {
        self.problem_at(
            start,
            end,
            Severity::ErrorC,
            UNICODE_DASH,
            "This is a unicode dash. Delete and retype as ASCII minus.",
        );
    }

    pub(super) async fn read_cond_nullary_or_binary(
        &mut self,
        stk: &mut Stk,
        single: bool,
    ) -> PResult<Token> {
        let start = self.pos();
        // `attempting`: the branch runs first, so a `[` where an operand
        // belongs is flagged as a grouping attempt with the wrong brackets
        // whether or not the word itself reads.
        if self.peek() == Some('[') {
            let pos = self.pos();
            self.problem_at(
                pos,
                pos,
                Severity::ErrorC,
                1026,
                if single {
                    "If grouping expressions inside [..], use \\( ..\\)."
                } else {
                    "If grouping expressions inside [[..]], use ( .. )."
                },
            );
        }
        let x = self.read_cond_word(stk, single).await?;
        // try binary op
        let m = self.mark();
        let op_start = self.pos();
        // `regexOperatorAhead`: a lookahead (non-consuming) for `=~`/`~=`. When
        // true the RHS is read as a regex rather than a normal condition word.
        let is_regex = self.regex_operator_ahead();
        if let Some((op, op_end)) = self.read_cond_binary_op(stk, single).await {
            // TC_Binary inherits the operator token's span (ShellCheck's
            // `getOp`: `startSpan .. endSpan`), so checks emit on the operator.
            let ym = self.mark();
            let y = if is_regex {
                self.read_regex(stk).await
            } else {
                self.read_cond_word(stk, single).await
            };
            if let Ok(y) = y {
                let typ = Self::cond_typ(single);
                let id = self.next_id_between(op_start, op_end);
                return Ok(Token::new(
                    id,
                    InnerToken::TC_Binary {
                        typ,
                        op,
                        lhs: x,
                        rhs: y,
                    },
                ));
            }
            // The operand consumed before failing, so neither the
            // `<|>` that reports SC1027 nor the one that would fall
            // back to a nullary expression can recover.
            if self.idx != ym.idx {
                return Err(());
            }
            if !is_regex {
                // The operator was there, so there is no falling back to
                // a nullary expression: what is missing is its argument.
                self.problem_at(
                    op_start,
                    op_start,
                    Severity::ErrorC,
                    1027,
                    "Expected another argument for this operator.",
                );
                return Err(());
            }
        }
        self.reset(m);
        // `checkTrailingOp`: a word ending in a test operator ran into it.
        if let Some(lit) = get_trailing_unquoted_literal(&x)
            && let InnerToken::T_Literal(s) = lit.inner()
            && let Some(op) = binary_test_ops().find(|op| s.ends_with(op))
        {
            let (ls, le) = self.span_for(lit.id());
            self.problem_at(
                ls,
                le,
                Severity::ErrorC,
                1108,
                &format!("You need a space before and after the {op} ."),
            );
        }
        if single {
            self.note_unknown_test_operator(&x);
        }
        let typ = Self::cond_typ(single);
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::TC_Nullary { typ, token: x }))
    }

    /// `regexOperatorAhead`: lookahead for `=~` (or the quirky `~=`) without
    /// consuming input.
    pub(super) fn regex_operator_ahead(&self) -> bool {
        self.string_peek("=~") || self.string_peek("~=")
    }

    /// `guardArithmetic`: an arithmetic operator where a test operand belongs.
    /// A `lookAhead`, so it only reports.
    fn guard_arithmetic(&mut self, single: bool) {
        let ahead = match self.peek() {
            Some(c) if "+*/%".contains(c) => true,
            Some('-') => self.peek_at(1) == Some(' '),
            _ => false,
        };
        if !ahead {
            return;
        }
        let pos = self.pos();
        self.problem_at(
            pos,
            pos,
            Severity::ErrorC,
            1076,
            if single {
                "Trying to do math? Use e.g. [ $((i/2+7)) -ge 18 ]."
            } else {
                "Trying to do math? Use e.g. [[ $((i/2+7)) -ge 18 ]]."
            },
        );
    }

    /// `readCondBinaryOp`: `readRegularOrEscaped anyOp`, then trailing spacing.
    /// Returns the operator string (with a leading `\` re-added for
    /// escaped/quoted `<`/`>`/`(`/`)`, matching `escaped`) and the position just
    /// after the operator (before spacing), used for the `TC_Binary` span.
    pub(super) async fn read_cond_binary_op(
        &mut self,
        stk: &mut Stk,
        single: bool,
    ) -> Option<(String, Position)> {
        self.try_parse(stk, async |p, stk| {
            let m = p.mark();
            // `optional guardArithmetic`
            p.guard_arithmetic(single);
            // readEscaped anyOp  (\op  or  'op' / "op")
            let mut op = p.read_cond_escaped_op(stk).await;
            if op.is_none() {
                p.reset(m);
                // plain anyOp
                op = p.read_cond_any_op();
            }
            let op = op.ok_or(())?;
            let end = p.pos();
            p.cond_spacing_checked(stk, single, true).await;
            Ok((op, end))
        })
        .await
        .ok()
    }

    /// `anyOp = flagOp <|> flaglessOp`. flagOp is a `-`+letters test operator
    /// that is not `-a`/`-o`; flaglessOp is one of the symbolic comparisons.
    pub(super) fn read_cond_any_op(&mut self) -> Option<String> {
        let m = self.mark();
        let (idx, start) = (self.idx, self.pos());
        if let Some(o) = self.read_cond_op_flag() {
            if o != "-a" && o != "-o" {
                self.note_unicode_dash(idx, start);
                return Some(o);
            }
            // `when (s == "-a" || s == "-o") $ fail "Unexpected operator"`,
            // inside `flagOp`'s own `try`: the cursor comes back, but the
            // message stays where the operator ended.
            let _: PResult<()> = self.fail_recoverable("Unexpected operator");
        }
        self.reset(m);
        // flaglessOps
        for op in binary_test_ops().filter(|op| !op.starts_with(['-', '\\'])) {
            if self.string_peek(op) {
                self.string(op).ok();
                return Some(op.to_string());
            }
        }
        // `anyOp = flagOp <|> flaglessOp <|> fail ..`: the message is recorded
        // wherever the operator was expected -- inside the quotes of a
        // `readEscaped` attempt, that is past the opening quote.
        let _: PResult<()> =
            self.fail_recoverable("Expected comparison operator (don't wrap commands in []/[[]])");
        None
    }

    /// `readEscaped anyOp`: `\op` or a quote-wrapped `'op'` / `"op"`. Per
    /// ShellCheck's `escaped`, if the operator contains any of `<>()` a leading
    /// backslash is re-added to the returned string.
    fn read_escaped_op(&mut self) -> Option<String> {
        let m = self.mark();
        // A `try`, as `read_cond_escaped_lit` is: what stood before it merges
        // with what it leaves.
        let saved = self.failure.clone();
        match self.peek() {
            Some('\\') => {
                self.bump();
                if let Some(s) = self.read_cond_any_op() {
                    return Some(Self::escape_cond_op(&s));
                }
            }
            Some(q @ ('\'' | '"')) => {
                self.bump();
                if let Some(s) = self.read_cond_any_op() {
                    if self.peek() == Some(q) {
                        self.bump();
                        return Some(Self::escape_cond_op(&s));
                    }
                    // `char c` on something else: `readEscaped` is a `try`, so
                    // the cursor comes back, but the error was recorded past
                    // the operator -- for `[x '>` the end of the input, and
                    // the furthest the parse ever gets.
                    self.fail_implicitly();
                }
            }
            _ => return None,
        }
        self.reset(m);
        self.restore_failure(saved);
        None
    }

    /// [`Self::read_escaped_op`], and the error of a quoted word that has no end.
    pub(super) async fn read_cond_escaped_op(&mut self, stk: &mut Stk) -> Option<String> {
        let op = self.read_escaped_op();
        if op.is_some() {
            return op;
        }
        // A quoted operator attempt can hide the real error in an unfinished
        // quoted word. Let the word parser diagnose it without consuming input.
        if matches!(self.peek(), Some('\'' | '"')) {
            let operator_failure = self.failure.clone();
            self.peek_ahead(stk, async |p, stk| p.read_normal_word(stk).await)
                .await;
            if !self.failure.as_ref().is_some_and(|f| {
                matches!(
                    f.message.as_str(),
                    "Expected end of single quoted string" | "Expected end of double quoted string"
                )
            }) {
                self.failure = operator_failure;
            }
        }
        None
    }

    pub(super) fn escape_cond_op(s: &str) -> String {
        if s.chars().any(|c| "<>()".contains(c)) {
            format!("\\{s}")
        } else {
            s.to_string()
        }
    }

    pub(super) fn string_peek(&self, s: &str) -> bool {
        for (i, c) in s.chars().enumerate() {
            if self.peek_at(i) != Some(c) {
                return false;
            }
        }
        true
    }

    /// A condition word: a normal word, not the closing bracket. Stops at
    /// whitespace/operators/brackets like the normal word reader.
    pub(super) async fn read_cond_word(&mut self, stk: &mut Stk, single: bool) -> PResult<Token> {
        self.read_test_redirections(stk, single, false).await?;
        // `notFollowedBy2 (try (spacing >> string "]"))`: the closing bracket is
        // not a word. The error is recorded from past it, where the `fail`
        // inside the lookahead happens.
        let starts_with_brackets = !single && self.is_word_after_brackets();
        if !starts_with_brackets && !self.has_a_bracket_as_operand(stk, single).await {
            let m = self.mark();
            self.spacing();
            if self.closing_bracket_ahead(stk, single).await.is_some() {
                self.bump();
                let r = self.fail_recoverable("Unexpected ");
                self.reset(m);
                return r;
            }
            self.reset(m);
        }
        // `[ "$a" = \) ]` compares with a parenthesis.
        let is_a_paren = single && self.is_closing_paren() && !self.closes_a_test_group(stk).await;
        let start = self.idx;
        let w = self.read_normal_word(stk).await?;
        if starts_with_brackets && !self.has_a_place_in_a_test(start) {
            // Bash refuses the test too.
            return Err(());
        }
        let pos = self.pos();
        // A word ending in the closing bracket swallowed it, unless it is an
        // array index (`$x[1]`) — which starts with a literal `[` — or the
        // bracket still comes, as in `[[ a[b[0]] -gt 1 ]]`.
        let tail = match w.inner() {
            InnerToken::T_NormalWord(parts) => match parts.last().map(Token::inner) {
                Some(InnerToken::T_Literal(s)) => s.clone(),
                _ => String::new(),
            },
            _ => String::new(),
        };
        let is_array_index = match w.inner() {
            InnerToken::T_NormalWord(parts) => {
                matches!(parts.get(1).map(Token::inner), Some(InnerToken::T_Literal(t)) if t == "[")
            }
            _ => false,
        };
        let contains_open_bracket = match w.inner() {
            InnerToken::T_NormalWord(parts) => parts
                .iter()
                .any(|p| matches!(p.inner(), InnerToken::T_Literal(s) if s.contains('['))),
            _ => false,
        };
        if !is_array_index
            && tail.ends_with(']')
            && !contains_open_bracket
            && !self.has_the_closing_bracket_later(stk, single).await
        {
            let bracket = if single { "]" } else { "]]" };
            self.problem_at(
                pos,
                pos,
                Severity::ErrorC,
                1020,
                &format!("You need a space before the {bracket}."),
            );
            return self.fail_with("Missing space before ]");
        }
        if self.open_test_groups > 0 && single && tail.ends_with(')') && !is_a_paren {
            self.problem_at(
                pos,
                pos,
                Severity::ErrorC,
                1021,
                "You need a space before the \\)",
            );
            return self.fail_with("Missing space before )");
        }
        self.spacing();
        self.read_test_redirections(stk, single, false).await?;
        Ok(w)
    }

    fn is_behind_a_space(&self, at: usize) -> bool {
        let mut before = &self.input[..at];
        while let [rest @ .., '\\', '\n'] = before {
            before = rest;
        }
        matches!(before, [.., ' ' | '\t'])
    }

    /// Whether the `]` or `]]` that ends the test still comes on this line, as a word of its own.
    async fn has_the_closing_bracket_later(&mut self, stk: &mut Stk, single: bool) -> bool {
        let is_the_word = |text: &[char], word: &str| {
            end_of_the_word(text, word).is_some_and(|end| is_the_end_of_a_word(text, end))
        };
        let mut quote = None;
        let mut substitutions = 0;
        let mut redirected_file = None;
        // The word here is not a later one.
        let mut at = self.idx + usize::from(self.peek() == Some(']'));
        while let Some(&character) = self.input.get(at) {
            let starts_a_word = quote.is_none()
                && substitutions == 0
                && redirected_file != Some(at)
                && self.is_behind_a_space(at);
            if starts_a_word && ['\\', '"', '\''].contains(&character) {
                let offset = at - self.idx;
                let closes_the_test = self.peek_ahead(stk, async |p, stk| {
                    p.bump_by(offset);
                    Ok(p.closing_bracket_ahead(stk, single).await.is_some())
                });
                if closes_the_test.await == Some(true) {
                    return true;
                }
            }
            let text = &self.input[at..];
            match character {
                _ if quote == Some(character) => quote = None,
                '\\' if quote != Some('\'') => at += 1,
                _ if quote.is_some() => {}
                '"' | '\'' => quote = Some(character),
                '$' | '<' | '>' if text.get(1) == Some(&'(') => {
                    substitutions += 1;
                    at += 1;
                }
                '(' if substitutions > 0 => substitutions += 1,
                ')' if substitutions > 0 => substitutions -= 1,
                _ if substitutions > 0 => {}
                '\n' | ';' => return false,
                // The file is no argument of `[`.
                '<' | '>' if single => {
                    let skipped = text.iter().take_while(|c| "<>&|- \t".contains(**c));
                    at += skipped.count();
                    redirected_file = Some(at);
                    continue;
                }
                // Between `[[` and `]]` these belong to the test.
                ')' | '&' | '|' if single => return false,
                '#' if starts_a_word => return false,
                // The next test, with a closing bracket of its own.
                '[' if starts_a_word && is_the_word(text, if single { "[" } else { "[[" }) => {
                    return false;
                }
                ']' if starts_a_word && is_the_word(text, if single { "]" } else { "]]" }) => {
                    return true;
                }
                _ => {}
            }
            at += 1;
        }
        false
    }

    /// Whether a word is next that starts with `]` or `]]`, as in `[[ $a == ]]b ]]`. For the shell only
    /// a whole word `]]` ends the test. See PARITY-NOTES.md, `upstream-false-parse-error`.
    fn is_word_after_brackets(&self) -> bool {
        let text = &self.input[self.idx..];
        let ends = ["]", "]]"].map(|brackets| end_of_the_word(text, brackets));
        let Some(end) = ends.into_iter().flatten().next_back() else {
            return false;
        };
        self.parse_dialect.has(Feature::DoubleBrackets) && !is_the_end_of_a_word(text, end)
    }

    /// Whether bash takes a word of a `[[ .. ]]` that has just been read, from `start`: as the operand
    /// of an operator that it knows, or as the first word of a test. Bash reads no line feed before
    /// an operand, and none after a first word.
    fn has_a_place_in_a_test(&self, start: usize) -> bool {
        fn word_before(mut text: &[char]) -> (&[char], String) {
            while let [rest @ .., ' ' | '\t'] | [rest @ .., '\\', '\n'] = text {
                text = rest;
            }
            let start = text.iter().rposition(|c| c.is_whitespace());
            let (rest, word) = text.split_at(start.map_or(0, |at| at + 1));
            (rest, word.iter().collect())
        }
        let starts_a_test = |word: &str| {
            let mut openings = ["[[", "!", "(", "&&", "||"].iter();
            openings.any(|opening| word.ends_with(opening))
        };
        let (rest, word) = word_before(&self.input[..start]);
        if starts_a_test(&word) {
            return goes_on_behind_an_operand(&self.input[self.idx..]);
        }
        if starts_a_test(&word_before(rest).1) {
            is_a_unary_operator(&word)
        } else {
            BINARY_OPERATORS.contains(&word.as_str())
        }
    }

    /// `readRegex`: the RHS of `=~`. `many1 readPart`, then trailing spacing.
    /// The parts absorb regex syntax (groups, glob chars, `|`) so that an
    /// unquoted `]]`/`)` inside a `( .. )` group does not terminate the
    /// condition, while unquoted whitespace outside a group ends the regex.
    pub(super) async fn read_regex(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::RegularExpression, async |p, stk| {
            p.read_regex_body(stk).await
        })
        .await
    }

    async fn read_regex_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        let mut parts = Vec::new();
        loop {
            let before = self.idx;
            match self.read_regex_part(stk).await {
                Ok(p) => {
                    // guard against a zero-width part looping forever
                    if self.idx == before {
                        break;
                    }
                    parts.push(p);
                }
                // `many1 readPart`: a part that failed having consumed takes
                // the whole regex down, so an unterminated group or quote
                // inside it is the failure reported rather than the condition
                // complaining that the test did not end here.
                Err(()) if self.idx != before => return Err(()),
                Err(()) => break,
            }
        }
        if parts.is_empty() {
            return Err(());
        }
        let id = self.next_id_between(start, self.pos());
        self.spacing();
        Ok(Token::new(id, InnerToken::T_NormalWord(parts)))
    }

    /// One `readPart` of a regex: group, quoted string, `$`-expression, a normal
    /// literal (stopping at `(`/space), a literal `|`, or a glob literal char.
    pub(super) async fn read_regex_part(&mut self, stk: &mut Stk) -> PResult<Token> {
        match self.peek() {
            Some('(') => return self.read_regex_group(stk).await,
            Some('\'') => return self.read_single_quoted(stk).await,
            Some('"') => return self.read_double_quoted(stk).await,
            // Upstream has no backticks here. The shells run them, as they run a `$(..)`.
            Some('`') => return self.read_backticked(stk, false).await,
            Some('$') => {
                // `readDollarExpression`, not `readNormalDollar`: there is no
                // `$'..'`, `$".."` or lone `$` among its alternatives, so in a
                // regex `$"e"` is the glob literal `$` and then a double quoted
                // string, with the diagnostics a double quoted string gets.
                let m = self.mark();
                match self.read_dollar_exp(stk).await {
                    Ok(t) => return Ok(t),
                    Err(()) if self.idx != m.idx => return Err(()),
                    Err(()) => self.reset(m),
                }
                // fall through: bare `$` becomes a glob literal below
            }
            _ => {}
        }
        // readLiteralForParser (readNormalLiteral "( ")
        if let Ok(t) = self.read_literal_for_parser_normal(stk, "( ").await {
            return Ok(t);
        }
        // readLiteralString "|"
        if self.peek() == Some('|') {
            let start = self.pos();
            self.bump();
            let id = self.next_id_between(start, self.pos());
            return Ok(Token::new(id, InnerToken::T_Literal("|".to_string())));
        }
        // readGlobLiteral: extglobStart <|> oneOf "{}[]$"
        if let Some(c) = self.peek()
            && ("?*@!+".contains(c) || "{}[]$".contains(c))
        {
            let start = self.pos();
            self.bump();
            let id = self.next_id_between(start, self.pos());
            return Ok(Token::new(id, InnerToken::T_Literal(c.to_string())));
        }
        Err(())
    }

    /// `readLiteralForParser (readNormalLiteral end)`: unlike `readNormalLiteral`
    /// on its own, `readLiteralForParser` runs the inner parser only as a
    /// lookahead to discover the END position, then reads the RAW characters up
    /// to it (`readStringForParser`/`readUntil`). This preserves backslash
    /// escapes verbatim (e.g. a regex RHS `\*` stays `\*`, not `*`), and drops
    /// any notes the lookahead would have produced.
    pub(super) async fn read_literal_for_parser_normal(
        &mut self,
        stk: &mut Stk,
        custom_end: &str,
    ) -> PResult<Token> {
        let start = self.pos();
        let s = self
            .read_string_for_parser(stk, async |p, stk| {
                p.read_normal_literal(stk, custom_end).await.map(|_| ())
            })
            .await?;
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_Literal(s)))
    }

    /// `readGroup`: `( .. )` inside a regex. Inside, `readRegexLiteral` swallows
    /// runs of chars (including spaces and `]]`) until a `` '"$`() `` boundary.
    pub(super) async fn read_regex_group(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::RegularExpressionGroup, async |p, stk| {
            p.read_regex_group_body(stk).await
        })
        .await
    }

    async fn read_regex_group_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        let p1_start = self.pos();
        self.char('(')?;
        let p1 = Token::new(
            self.next_id_between(p1_start, self.pos()),
            InnerToken::T_Literal("(".to_string()),
        );
        let mut parts = vec![p1];
        // `many (readPart <|> readRegexLiteral)`: neither `<|>` nor `many`
        // recovers from an alternative that consumed before failing.
        loop {
            let m = self.mark();
            let before = self.idx;
            match stk.run(|stk| self.read_regex_part(stk)).await {
                Ok(p) if self.idx != before => {
                    parts.push(p);
                    continue;
                }
                Err(()) if self.idx != before => return Err(()),
                Ok(_) | Err(()) => self.reset(m),
            }
            match self.read_regex_literal() {
                Ok(p) => parts.push(p),
                Err(()) if self.idx != before => return Err(()),
                Err(()) => break,
            }
        }
        if self.peek() != Some(')') {
            // `p2 <- readLiteralString ")"`: a `string` that does not match
            // records an error where it stood, and here that is the furthest
            // the regex ever reached.
            self.fail_implicitly();
            return Err(());
        }
        let p2_start = self.pos();
        self.char(')')?;
        let p2 = Token::new(
            self.next_id_between(p2_start, self.pos()),
            InnerToken::T_Literal(")".to_string()),
        );
        parts.push(p2);
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_NormalWord(parts)))
    }

    /// `readRegexLiteral = readGenericLiteral1 (singleQuote <|> doubleQuotable
    /// <|> oneOf "()")`, and `doubleQuotable` is one of `\"$` and the
    /// backtick -- the backslash included, so `readGenericEscaped` is never
    /// reached and an escape is left for `readPart`'s normal literal.
    pub(super) fn read_regex_literal(&mut self) -> PResult<Token> {
        const END: &str = "'\\\"$`()";
        let start = self.pos();
        // `reluctantlyTill1` begins with `notFollowedBy2 end`, and `unexpecting`
        // runs `try end` -- which reads the character it matches -- before it
        // fails, all inside another `try`: on one of its own terminators the
        // literal fails one past it, with "Unexpected " as the message, and
        // the cursor comes back so the group can go on to its `)`.
        if let Some(c) = self.peek()
            && END.contains(c)
        {
            self.fail_past(1, "Unexpected ");
            return Err(());
        }
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if END.contains(c) {
                break;
            }
            self.bump();
            s.push(c);
        }
        if s.is_empty() {
            // `anyChar` at the end of the input.
            self.fail_implicitly();
            return Err(());
        }
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_Literal(s)))
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::super::tests::is_ok;
    use super::super::tests::is_warning;
    use super::*;

    #[test]
    fn prop_readCondition() {
        assert!(is_ok(
            "[ \\( a = b \\) -a \\( c = d \\) ]",
            Parser::read_condition
        ));
    }
    #[test]
    fn prop_readCondition2() {
        assert!(is_ok("[[ (a = b) || (c = d) ]]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition3() {
        assert!(is_ok("[[ $c = [[:alpha:].~-] ]]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition4() {
        assert!(is_ok("[[ $c =~ *foo* ]]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition5() {
        assert!(is_ok("[[ $c =~ f( ]] )* ]]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition5a() {
        assert!(is_ok("[[ $c =~ a(b) ]]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition5b() {
        assert!(is_ok("[[ $c =~ f( ($var ]]) )* ]]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition6() {
        assert!(is_ok("[[ $c =~ ^[yY]$ ]]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition7() {
        assert!(is_ok(
            "[[ ${line} =~ ^[[:space:]]*# ]]",
            Parser::read_condition
        ));
    }
    #[test]
    fn prop_readCondition8() {
        assert!(is_ok("[[ $l =~ ogg|flac ]]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition9() {
        assert!(is_ok("[ foo -a -f bar ]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition10() {
        assert!(is_ok("[[\na == b\n||\nc == d ]]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition10a() {
        assert!(is_ok("[[\na == b  ||\nc == d ]]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition10b() {
        assert!(is_ok("[[ a == b\n||\nc == d ]]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition11() {
        assert!(is_ok("[[ a == b ||\n c == d ]]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition12() {
        assert!(is_warning(
            "[ a == b \n -o c == d ]",
            Parser::read_condition
        ));
    }
    #[test]
    fn prop_readCondition13() {
        assert!(is_ok("[[ foo =~ ^fo{1,3}$ ]]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition14() {
        assert!(is_ok("[ foo '>' bar ]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition15() {
        assert!(is_ok("[ foo \">=\" bar ]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition16() {
        assert!(is_ok("[ foo \\< bar ]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition17() {
        assert!(is_ok(
            "[[ ${file::1} = [-.\\|/\\\\] ]]",
            Parser::read_condition
        ));
    }
    #[test]
    fn prop_readCondition18() {
        assert!(is_ok("[ ]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition19() {
        assert!(is_ok("[ '(' x \")\" ]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition20() {
        assert!(is_ok("[[ echo_rc -eq 0 ]]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition21() {
        assert!(is_ok("[[ $1 =~ ^(a\\ b)$ ]]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition22() {
        assert!(is_ok(
            "[[ $1 =~ \\.a\\.(\\.b\\.)\\.c\\. ]]",
            Parser::read_condition
        ));
    }
    #[test]
    fn prop_readCondition23() {
        assert!(is_ok("[[ -v arr[$var] ]]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition25() {
        assert!(is_ok(
            "[[ lex.yy.c -ot program.l ]]",
            Parser::read_condition
        ));
    }
    #[test]
    fn prop_readCondition27() {
        assert!(!is_ok("[[ x ]] foo", Parser::read_condition_command));
    }
    #[test]
    fn prop_readCondition28() {
        assert!(is_ok("[[ x = [\"$1\"] ]]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition29() {
        assert!(is_ok("[[ x = [*] ]]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition30() {
        assert!(is_ok(
            "[ \\! \\( -e foo -a -e bar \\) ]",
            Parser::read_condition
        ));
    }
    #[test]
    fn prop_readCondition31() {
        assert!(is_ok("[ '!' = $x ]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition32() {
        assert!(is_ok("[ \"!\" = $x ]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition33() {
        assert!(is_ok("[ \\! = $x ]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition34() {
        assert!(is_warning("[ !x = $x ]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition35() {
        assert!(is_warning("[ \\!x = $x ]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition36() {
        assert!(is_warning("[ '!'x = $x ]", Parser::read_condition));
    }
    #[test]
    fn prop_readCondition37() {
        assert!(is_ok("[ '!' x = $x ]", Parser::read_condition));
    }

    #[test]
    fn a_quoted_last_word_closes_the_test() {
        for script in [
            r#"[ "$a" = b "]""#,
            "[ -n $a ']'",
            r"[ ! \( $a = b \) \]",
            r#"[ -f = "]""#,
            r#"[ "]""#,
            r#"[ ! "]""#,
            r#"[ "$a" = b "]" >/dev/null 2>&1"#,
            r#"[ "$a" = b 2>/dev/null "]""#,
            r#"[ -n a] "]""#,
            r#"[ -n a] "]" >/dev/null"#,
        ] {
            assert!(is_ok(script, Parser::read_condition_command), "{script}");
        }
    }

    #[test]
    fn a_quoted_bracket_before_the_last_word_is_an_operand() {
        for script in [
            r#"[ "$a" = "]" ]"#,
            r#"[ "]" = "$a" ]"#,
            r#"[ -n "]" ]"#,
            r#"[ "$a" = "]" "]""#,
        ] {
            assert!(is_ok(script, Parser::read_condition), "{script}");
        }
    }

    #[test]
    fn a_continued_line_in_double_quotes_does_not_change_the_last_word() {
        assert!(is_ok("[ -n $a \"\\\n]\"", Parser::read_condition));
    }

    #[test]
    fn a_backslash_and_a_line_feed_in_single_quotes_are_part_of_the_last_word() {
        for script in ["[ -n $a '\\\n]'", "[ -n $a ']\\\n'"] {
            assert!(!is_ok(script, Parser::read_condition), "{script}");
        }
    }

    #[test]
    fn a_plain_bracket_before_the_last_word_is_an_operand() {
        for script in [
            r#"[ "$a" = ] ]"#,
            r#"[ "$a" = ]b ]"#,
            r#"[ "$a" = ] "]""#,
            "[ -n ] ]",
            "[ ! ] ]",
            r#"[ ] = "$a" ]"#,
            r#"[ "$a" = ] -o "$a" = b ]"#,
            r#"[ "$a" = ] ] >/dev/null"#,
            "[ \"$a\" = ] \\\n]",
            "[ \"$a\" = \\\n] ]",
        ] {
            assert!(is_ok(script, Parser::read_condition_command), "{script}");
        }
    }

    #[test]
    fn a_bracket_behind_an_operator_or_the_opening_one_is_no_operand() {
        for script in ["[-n] $c ]", "[]] -e o ]"] {
            assert!(!is_ok(script, Parser::read_condition), "{script}");
        }
    }

    #[test]
    fn a_bracket_without_a_space_needs_a_closing_one_at_the_end() {
        assert!(!is_ok(r#"[ -n a] "]" x"#, Parser::read_condition));
    }

    #[test]
    fn a_word_that_starts_with_a_quoted_bracket_closes_no_test() {
        assert!(!is_ok(r#"[ "$a" = b "]"x"#, Parser::read_condition));
    }

    #[test]
    fn double_brackets_need_an_unquoted_end() {
        assert!(!is_ok(r#"[[ $a = b "]]""#, Parser::read_condition));
    }

    #[test]
    fn prop_readConditionCommand() {
        assert!(is_ok("[[ x ]] > foo 2>&1", Parser::read_condition_command));
    }
}
