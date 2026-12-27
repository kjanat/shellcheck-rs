//! Lists, pipelines, simple commands, redirections, here-docs and the script entry (`ShellCheck.Parser` readScript / readSimpleCommand family).
use super::Annotation;
use super::AssignmentMode;
use super::Dashed;
use super::Dialect;
use super::EndInTheShell;
use super::EndOfUpstream;
use super::Failure;
use super::FailureOrigin;
use super::HereDocBody;
use super::Id;
use super::InnerToken;
use super::PResult;
use super::ParseNote;
use super::Parser;
use super::PendingHereDoc;
use super::Position;
use super::QUOTABLE_CHARS;
use super::Quoted;
use super::ReadingOfTheShell;
use super::Severity;
use super::Shell;
use super::Token;
use super::ast_lib;
use super::directives::BEFORE_HALF_A_COMMAND;
use super::directives::BEHIND_THE_COMMANDS;
use super::is_cased_letter_outside_ascii;
use super::is_upstream_variable_char;
use super::located_syntax_error::NestedText;
use super::located_syntax_error::past;
use super::located_syntax_error::without_quotes;
use crate::interface::ErrorMessage;
use crate::syntax_error::Construct;
use crate::syntax_error::ErrorKind;
use reblessive::Stk;

/// Which `readCmdSuffix` variant a command's arguments get: the plain one,
/// `readModifierSuffix` (assignments stay assignments) or `readEvalSuffix`
/// (a bare `(` is warned about before it fails).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CmdSuffix {
    Plain,
    Modifier,
    Eval,
}

/// `readSeparator`'s `Maybe BackgroundOperator`: `;` or a newline, `&`, or
/// a ksh `|&`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Separator {
    Sequential,
    Ampersand,
    Coprocess,
}

impl Parser {
    pub(super) fn empty_literal(&mut self) -> Token {
        let p = self.pos();
        let id = self.next_id_between(p, p);
        Token::new(id, InnerToken::T_Literal(String::new()))
    }

    /// `readShebang`: the first line, in any of the forms people get wrong.
    pub(super) fn read_shebang(&mut self) -> Option<Token> {
        let start = self.pos();
        let m = self.mark();
        // `anyShebang <|> try readMissingBang <|> try withHeader`
        if !(self.any_shebang() || self.read_missing_bang() || self.shebang_with_header()) {
            self.reset(m);
            return None;
        }
        while self.line_whitespace().is_ok() {}
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if c == '\r' || c == '\n' {
                break;
            }
            self.bump();
            s.push(c);
        }
        let id = self.next_id_between(start, self.pos());
        let _ = self.carriage_return();
        let _ = self.char('\n');
        Some(Token::new(id, InnerToken::T_Literal(s)))
    }

    /// `anyShebang`: `#!`, or one of the three near misses, each behind a `try`.
    fn any_shebang(&mut self) -> bool {
        if self.string("#!").is_ok() {
            return true;
        }
        // `readSwapped`
        let m = self.mark();
        let start = self.pos();
        if self.string("!#").is_ok() {
            let end = self.pos();
            self.problem_at(
                start,
                end,
                Severity::ErrorC,
                1084,
                "Use #!, not !#, for the shebang.",
            );
            return true;
        }
        self.reset(m);
        // `readTooManySpaces`
        let start_pos = self.pos();
        let start_spaces = self.skip_line_whitespace();
        if self.char('#').is_ok() {
            let middle_pos = self.pos();
            let middle_spaces = self.skip_line_whitespace();
            // Don't consider a comment like "#  ! Note" a shebang unless a path follows
            if self.char('!').is_ok() && (!middle_spaces || self.ensure_path_ahead()) {
                if start_spaces {
                    self.problem_at(
                        start_pos,
                        start_pos,
                        Severity::ErrorC,
                        1114,
                        "Remove leading spaces before the shebang.",
                    );
                }
                if middle_spaces {
                    self.problem_at(
                        middle_pos,
                        middle_pos,
                        Severity::ErrorC,
                        1115,
                        "Remove spaces between # and ! in the shebang.",
                    );
                }
                return true;
            }
        }
        self.reset(m);
        // `readMissingHash`
        let pos = self.pos();
        if self.char('!').is_ok() && self.ensure_path_ahead() {
            self.problem_at(
                pos,
                pos,
                Severity::ErrorC,
                1104,
                "Use #!, not just !, for the shebang.",
            );
            return true;
        }
        self.reset(m);
        false
    }

    /// `readMissingBang`: a `#` where a `#!` was meant, path and all. It
    /// warns, but always fails: the problem outlives the backtrack.
    fn read_missing_bang(&mut self) -> bool {
        let m = self.mark();
        if self.char('#').is_ok() {
            let pos = self.pos();
            if self.ensure_path_ahead() {
                self.problem_at(
                    pos,
                    pos,
                    Severity::ErrorC,
                    1113,
                    "Use #!, not just #, for the shebang.",
                );
                // Emit a warning, but don't consider a leading comment a valid shebang
            }
        }
        self.reset(m);
        false
    }

    /// `withHeader`: a shebang below a block of comments and blank lines.
    fn shebang_with_header(&mut self) -> bool {
        let m = self.mark();
        if !self.shebang_header_line() {
            self.reset(m);
            return false;
        }
        while self.shebang_header_line() {}
        let pos = self.pos();
        if self.any_shebang() {
            self.problem_at(
                pos,
                pos,
                Severity::ErrorC,
                1128,
                "The shebang must be on the first line. Delete blanks and move comments.",
            );
            return true;
        }
        self.reset(m);
        false
    }

    /// `headerLine`: whitespace and at most a comment, ending in a linefeed —
    /// and not itself a shebang.
    fn shebang_header_line(&mut self) -> bool {
        let m = self.mark();
        // `notFollowedBy2 anyShebang`. What it reports on the way is not rolled
        // back (problems live outside Parsec), but `anyShebang` runs again once
        // the header ends, and `nub` collapses the repeat.
        let sm = self.mark();
        if self.any_shebang() {
            self.reset(sm);
            self.reset(m);
            return false;
        }
        self.reset(sm);
        self.skip_line_whitespace();
        let is_a_directive = self.at_annotation_prefix();
        let _ = self.read_any_comment();
        // `linefeed`, with no here document to read yet. What it reports for a
        // carriage return outlives the backtrack.
        if is_a_directive {
            // The directive itself reports the other ones, if they are not part of a value.
            let first = self.problems.len() + 1;
            self.end_of_directive_line();
            self.problems.truncate(first);
        }
        let _ = self.carriage_return();
        if self.char('\n').is_ok() {
            return true;
        }
        self.reset(m);
        false
    }

    /// `skipSpaces`: true when there was whitespace to skip.
    fn skip_line_whitespace(&mut self) -> bool {
        let mut any = false;
        while self.line_whitespace().is_ok() {
            any = true;
        }
        any
    }

    /// `ensurePathAhead`: a `/` after optional whitespace, not consumed.
    fn ensure_path_ahead(&mut self) -> bool {
        let m = self.mark();
        self.skip_line_whitespace();
        let ok = self.peek() == Some('/');
        self.reset(m);
        ok
    }

    // separators

    /// `g_Semi = notFollowedBy2 g_DSEMI >> tryToken ";" T_Semi`: a single `;`,
    /// and never the first half of a `;;`.
    pub(super) fn g_semi(&mut self) -> PResult<()> {
        if self.peek() == Some(';') && self.peek_at(1) == Some(';') {
            // `unexpecting ""` reads `g_DSEMI` before failing, and `tryToken`
            // takes the spacing after its string too, so the error sits past
            // both characters and whatever followed them; the `try` keeps the
            // cursor here.
            self.fail_after("Unexpected ", |p| {
                p.bump();
                p.bump();
                p.spacing();
            });
            return Err(());
        }
        self.char(';')?;
        self.spacing();
        Ok(())
    }

    /// `readKshCoprocessOp`, as a lookahead: in Ksh, `|&` terminates the
    /// preceding and-or list, like `&`.
    fn ksh_coprocess_op_ahead(&self) -> bool {
        self.parse_shell_type() == Shell::Ksh
            && self.peek() == Some('|')
            && self.peek_at(1) == Some('&')
    }

    pub(super) async fn read_separator_op(&mut self, stk: &mut Stk) -> Option<Separator> {
        // `notFollowedBy2 (void g_AND_IF <|> void readCaseSeparator)`, whose
        // last arm is `lookAhead (readLineBreak >> g_Esac)`: `g_Esac` reads as
        // much of `esac` as matches before it fails, so a command that ends
        // in `e` (`function f{(c)e`) leaves Parsec's error one past it, with
        // nothing to say, and that is what its failure reports.
        //
        // `unexpecting` wraps it in `try`, and the whole attempt is bound to
        // fail here, so the `try` is what puts everything back: the cursor,
        // the notes, the here documents `readLineBreak` read on the way and
        // the commitment an unterminated one of them made. The error it got
        // to stays, merged into the `<|> return ()` that follows -- which is
        // how an unparsable here document ends the parse where the *body*
        // gave up rather than at the line feed.
        let _: PResult<()> = self
            .try_parse(stk, async |p, stk| {
                p.line_break(stk).await;
                p.keyword_attempt_failure(stk, "esac").await;
                Err(())
            })
            .await;
        // `notFollowedBy2 (string "&>")`: a `&` before a `>` belongs to a
        // redirection. Where none could be read, as in `a &>(b)`, it still
        // ends no command.
        if self.peek() == Some('&') && self.peek_at(1) == Some('>') {
            self.fail_past(2, "Unexpected ");
            return None;
        }
        // `(Just Coprocess <$ readKshCoprocessOp) <|> ...`
        if self.ksh_coprocess_op_ahead() {
            self.bump();
            self.bump();
            return Some(Separator::Coprocess);
        }
        match self.peek() {
            Some('&') if self.peek_at(1) != Some('&') => {
                let pos = self.pos();
                self.bump();
                // What follows a `&` usually means it was not meant to background anything.
                if ["amp;", "gt;", "lt;"].iter().any(|s| self.string_peek(s)) {
                    self.problem_at(
                        pos,
                        pos,
                        Severity::ErrorC,
                        1109,
                        "This is an unquoted HTML entity. Replace with corresponding character.",
                    );
                } else if matches!(self.peek(), Some(c)
                    if c == '_' || c.is_ascii_alphabetic() || is_cased_letter_outside_ascii(c))
                {
                    // `variableStart`
                    self.problem_at(
                        pos,
                        pos,
                        Severity::WarningC,
                        1132,
                        "This & terminates the command. Escape it or add space after & to silence.",
                    );
                }
                // `a &; b` is a `&` with a stray `;` after it.
                let m = self.mark();
                self.spacing();
                let semi = self.pos();
                if self.char(';').is_ok() && self.peek() != Some(';') {
                    self.problem_at(
                        semi,
                        semi,
                        Severity::ErrorC,
                        1045,
                        "It's not 'foo &; bar', just 'foo & bar'.",
                    );
                } else {
                    self.reset(m);
                }
                Some(Separator::Ampersand)
            }
            Some(';') if matches!(self.peek_at(1), Some(';' | '&')) => {
                // `notFollowedBy2 (void g_AND_IF <|> void readCaseSeparator)`,
                // and `notFollowedBy2` is `unexpecting ""`: it reads the case
                // separator -- `;;&`, `;&` or `;;`, and the spacing after it,
                // as `tryToken` does -- and then fails with "Unexpected ",
                // which is where Parsec's error ends up.
                let m = self.mark();
                let dsemi = self.peek_at(1) == Some(';');
                self.bump();
                self.bump();
                if dsemi && self.peek() == Some('&') {
                    self.bump();
                }
                self.spacing();
                let _: PResult<()> = self.fail_recoverable("Unexpected ");
                self.reset(m);
                None
            }
            Some(';') => {
                self.bump();
                Some(Separator::Sequential)
            }
            _ => None,
        }
    }

    /// Returns (separator, (start,end)) or None.
    pub(super) async fn read_separator(
        &mut self,
        stk: &mut Stk,
    ) -> Option<(Separator, (Position, Position))> {
        let start = self.pos();
        if let Some(op) = self.read_separator_op(stk).await {
            let end = self.pos();
            self.line_break(stk).await;
            Some((op, (start, end)))
        } else {
            // newline separator
            let m = self.mark();
            self.spacing();
            if self.peek() == Some('\n') || self.peek() == Some('\r') {
                let s2 = self.pos();
                self.newline_list(stk).await;
                let e2 = self.pos();
                Some((Separator::Sequential, (s2, e2)))
            } else {
                self.reset(m);
                None
            }
        }
    }

    pub(super) async fn newline_list(&mut self, stk: &mut Stk) {
        // `many1 ((linefeed <|> carriageReturn) `thenSkip` spacing) <*
        // checkBadBreak`: the spacing comes after each newline, so it takes a
        // comment on the following line with it, and the check only runs once
        // at least one newline was consumed (`many1`).
        let mut any = false;
        loop {
            let m = self.mark();
            if self.linefeed_or_carriage_return(stk).await.is_err() {
                if self.idx != m.idx {
                    self.commit();
                    return;
                }
                self.reset(m);
                break;
            }
            any = true;
            self.spacing();
        }
        if any {
            self.check_bad_break();
        }
    }

    // terms / and-or / pipelines

    pub(super) async fn read_compound_list_or_empty(&mut self, stk: &mut Stk) -> Vec<Token> {
        self.read_compound_list(stk, false).await
    }

    async fn read_compound_list(&mut self, stk: &mut Stk, top_level: bool) -> Vec<Token> {
        self.allspacing(stk).await;
        let m = self.mark();
        let term = self.read_term_inner(stk, top_level).await;
        // `readTerm <|> return []` only recovers a failure that consumed
        // nothing.
        if term.is_none() && !self.read_no_command_from(m) {
            self.commit();
        }
        term.unwrap_or_default()
    }

    pub(super) async fn read_term(&mut self, stk: &mut Stk) -> Option<Vec<Token>> {
        self.read_term_inner(stk, false).await
    }

    async fn read_term_inner(&mut self, stk: &mut Stk, top_level: bool) -> Option<Vec<Token>> {
        // Every nested command list starts here, and `stk.run` puts each one
        // on the heap stack.
        stk.run(|stk| self.read_term_inner_body(stk, top_level))
            .await
    }

    async fn read_term_inner_body(&mut self, stk: &mut Stk, top_level: bool) -> Option<Vec<Token>> {
        self.allspacing(stk).await;
        let first = self.read_and_or(stk).await.ok()?;
        self.read_term_more_inner(stk, first, top_level).await.ok()
    }

    pub(super) async fn read_term_more(
        &mut self,
        stk: &mut Stk,
        current: Token,
    ) -> PResult<Vec<Token>> {
        self.read_term_more_inner(stk, current, false).await
    }

    async fn read_term_more_inner(
        &mut self,
        stk: &mut Stk,
        mut current: Token,
        top_level: bool,
    ) -> PResult<Vec<Token>> {
        let mut terms = Vec::new();
        loop {
            let Some((sep, (start, end))) = self.read_separator(stk).await else {
                terms.push(current);
                return Ok(terms);
            };
            let id = self.next_id_between(start, end);
            // `transformWithSeparator`
            let node = match sep {
                Separator::Ampersand => Token::new(id, InnerToken::T_Backgrounded(current)),
                Separator::Coprocess => Token::new(id, InnerToken::T_KshCoprocess(current)),
                Separator::Sequential => current,
            };
            // Only complete root statements are safe to retain after a fatal error.
            // Nested/unfinished compounds and unread here-documents are not committed.
            if top_level && !self.committed && self.pending_heredocs.is_empty() {
                self.completed_notes = self.notes.len();
            }
            // try to read another and-or
            let m = self.mark();
            terms.push(node);
            if let Ok(next) = self.read_and_or(stk).await {
                current = next;
            } else {
                // `option (T_EOF id) readAndOr`: a failure that consumed
                // input is out of reach of that `option`, and of the
                // `<|> return [current]` around it.
                if !self.read_no_command_from(m) {
                    return Err(());
                }
                return Ok(terms);
            }
        }
    }

    pub(super) async fn read_and_or(&mut self, stk: &mut Stk) -> PResult<Token> {
        let ann_start = self.pos();
        let start = self.idx;
        let (mut annotations, places) = self.read_annotations(stk).await;
        // The parse failed before `withAnnotations`, so none of them covers the
        // error.
        if self.committed {
            return Err(());
        }
        self.allspacing_no_newline();
        if self.are_idle_directives(stk, start, &places).await {
            self.end_of_idle_directives = Some(self.idx);
            annotations.clear();
        }
        // `withAnnotations annotations $ chainl1 readPipeline ..`: the
        // directives cover the command they precede, and what it reports.
        // `unless (null annotations) $ optional $ do { try . lookAhead $
        // readKeyword; SC1123 }`: a directive in front of a keyword is in front
        // of half a compound command.
        if !annotations.is_empty() && self.keyword_len(stk).await.is_some() {
            self.warn_of_a_misplaced_directive(ann_start, BEFORE_HALF_A_COMMAND);
        }
        let before = self.idx;
        let Ok(left) = self
            .with_annotations(stk, &annotations, async |p, stk| {
                p.read_and_or_chain(stk).await
            })
            .await
        else {
            if !annotations.is_empty() && self.idx == before {
                self.blame_directive_without_a_command(ann_start);
            }
            return Err(());
        };
        if annotations.is_empty() {
            Ok(left)
        } else {
            let end = self.span_for(left.id()).1;
            let id = self.next_id_between(ann_start, end);
            Ok(Token::new(
                id,
                InnerToken::T_Annotation {
                    annotations,
                    token: left,
                },
            ))
        }
    }

    /// `chainl1 readPipeline (g_AND_IF <|> g_OR_IF)`.
    async fn read_and_or_chain(&mut self, stk: &mut Stk) -> PResult<Token> {
        let mut left = self.read_pipeline(stk).await?;
        loop {
            let m = self.mark();
            self.spacing();
            let op_start = self.pos();
            let op = if self.peek() == Some('&') && self.peek_at(1) == Some('&') {
                self.bump();
                self.bump();
                Some(true)
            } else if self.peek() == Some('|') && self.peek_at(1) == Some('|') {
                self.bump();
                self.bump();
                Some(false)
            } else {
                None
            };
            if let Some(is_and) = op {
                // T_AndIf/T_OrIf inherit the operator token's span (matching
                // ShellCheck's g_AND_IF / g_OR_IF ids), so checks that emit on
                // the node land on the `&&` / `||`.
                let op_end = self.pos();
                self.line_break_and_directives(stk).await;
                let after_operator = self.idx;
                let Ok(right) = self.read_pipeline(stk).await else {
                    if self.idx == after_operator {
                        let operator = if is_and { "&&" } else { "||" };
                        self.blame(ErrorKind::MissingCommand { operator }, op_start, op_end);
                    }
                    return Err(());
                };
                let id = self.next_id_between(op_start, op_end);
                left = if is_and {
                    Token::new(
                        id,
                        InnerToken::T_AndIf {
                            lhs: left,
                            rhs: right,
                        },
                    )
                } else {
                    Token::new(
                        id,
                        InnerToken::T_OrIf {
                            lhs: left,
                            rhs: right,
                        },
                    )
                };
            } else {
                self.reset(m);
                break;
            }
        }
        Ok(left)
    }

    pub(super) fn allspacing_no_newline(&mut self) {
        self.spacing();
    }

    pub(super) async fn read_pipeline(&mut self, stk: &mut Stk) -> PResult<Token> {
        // `unexpecting "keyword/token" readKeyword`: a word that closes a
        // compound command cannot start one. The keyword is read and then
        // rejected, so the error lands past it, and the whole thing sits in a
        // `try`, so an enclosing alternative can still take over.
        if let Some(n) = self.keyword_end(stk).await {
            let m = self.mark();
            // The `fail` inside the inner `try` happens from where the keyword
            // token left off -- before the outer one rewinds -- so that is
            // where the error lands.
            let takes_spacing = self.peek() != Some('}');
            for _ in 0..n {
                self.bump();
            }
            // The comment that the spacing behind the keyword can end with is no directive.
            if takes_spacing && self.at_annotation_prefix() {
                let _ = self.read_comment();
            }
            let r = self.fail_recoverable("Unexpected keyword/token");
            self.reset(m);
            self.blame_unopened_closing();
            return r;
        }
        self.read_banged(stk).await
    }

    /// How far past the closing keyword ahead `readKeyword` leaves the cursor:
    /// its length, and then the spacing after it for every one of them but
    /// `}`. `tryToken` and `tryWordToken` both end `spacing`; `g_Rbrace` is a
    /// bare `char '}'`, handled specially so ksh's `${ foo; }bar` closes where
    /// it should. A caller that reads the keyword only to reject it still has
    /// to stop where Parsec would, since that is where the error is reported.
    pub(super) async fn keyword_end(&mut self, stk: &mut Stk) -> Option<usize> {
        let n = self.keyword_len(stk).await?;
        let takes_spacing = self.peek() != Some('}');
        let m = self.mark();
        for _ in 0..n {
            self.bump();
        }
        if takes_spacing {
            self.spacing();
        }
        let end = self.idx;
        self.reset(m);
        Some(end - m.idx)
    }

    /// `readKeyword`: how long the closing keyword ahead is, plus the
    /// missing-space warning each word token leaves behind even when the
    /// lookahead that called it goes on to reject the keyword.
    /// What a `tryWordToken w` that does not match leaves behind. `anycaseString`
    /// reads the keyword a character at a time, so a prefix that matches -- the
    /// `e` of `ex` against `esac` -- is read before the mismatch fails, and a
    /// full match still has `lookAhead keywordSeparator` to fail on past the
    /// word. Parsec's error sits there either way, and the `try` around the
    /// token keeps that position.
    pub(super) async fn keyword_attempt_failure(&mut self, stk: &mut Stk, w: &str) {
        let prefix = w
            .chars()
            .enumerate()
            .take_while(|(i, ch)| matches!(self.peek_at(*i), Some(c) if c.eq_ignore_ascii_case(ch)))
            .count();
        if prefix == 0 {
            return;
        }
        if prefix < w.chars().count() {
            self.fail_past(prefix, "");
        } else if self.split_keyword(w).is_none() && !self.at_keyword_separator(stk, prefix).await {
            // The whole word is there and what refused is `keywordSeparator`,
            // whose `allspacingOrFail` is the only alternative in it with
            // anything to say.
            self.fail_past(prefix, "Expected whitespace");
        }
    }

    pub(super) async fn keyword_len(&mut self, stk: &mut Stk) -> Option<usize> {
        const WORDS: [&str; 7] = ["then", "else", "elif", "fi", "do", "done", "esac"];
        // Every alternative in the `choice` is attempted, so a longer keyword
        // sharing a prefix with a shorter one still gets its own warning.
        let mut found = None;
        for w in WORDS {
            if let Some(length) = self.split_keyword(w) {
                found = found.or(Some(length));
                continue;
            }
            if !self.word_matches(w) {
                self.keyword_attempt_failure(stk, w).await;
                continue;
            }
            self.warn_keyword_needs_space(w);
            if !self.at_keyword_separator(stk, w.len()).await {
                // `lookAhead keywordSeparator` fails past the word.
                self.fail_past(w.len(), "Expected whitespace");
            } else if found.is_none() {
                found = Some(w.len());
            }
        }
        for w in WORDS {
            self.miscased_keyword(stk, w).await;
        }
        if found.is_some() {
            return found;
        }
        match self.peek() {
            // `g_Rbrace` is a bare `char '}'` with no word boundary, so that
            // ksh's `${ foo; }bar` closes where it should.
            Some('}' | ')') => Some(1),
            Some(';') if self.peek_at(1) == Some(';') => Some(2),
            _ => None,
        }
    }

    /// `g_Bang`: a `!` in command position. The space after it is required, so
    /// a missing one is a problem rather than a reason to read `!` as a word.
    fn g_bang(&mut self) -> PResult<Id> {
        let start = self.pos();
        self.char('!')?;
        let id = self.next_id_between(start, self.pos());
        let m = self.mark();
        if self.spacing1().is_err() {
            // `void spacing1 <|> parseProblemAt ..`: the alternative is only
            // reachable while nothing was consumed. `!#` reads the comment and
            // still has no whitespace to show for it, so the `!` is fatal.
            if self.idx != m.idx {
                return Err(());
            }
            let pos = self.pos();
            self.problem_at(
                pos,
                pos,
                Severity::ErrorC,
                1035,
                "You are missing a required space after the !.",
            );
        }
        self.skip_misplaced_directive(BEHIND_THE_COMMANDS);
        Ok(id)
    }

    pub(super) async fn read_banged(&mut self, stk: &mut Stk) -> PResult<Token> {
        // `readBanged parser = (g_Bang >> readBanged parser) <|> parser`: past
        // the `!` there is no alternative left.
        if self.peek() == Some('!') {
            let bang_id = self.g_bang()?;
            let m = self.mark();
            if let Ok(inner) = stk.run(|stk| self.read_banged(stk)).await {
                return Ok(Token::new(bang_id, InnerToken::T_Banged(inner)));
            }
            if self.idx != m.idx || self.has_committed_failure() || !self.empty_negation_ok() {
                if self.idx == m.idx {
                    let (start, end) = self.span_for(bang_id);
                    self.blame(ErrorKind::MissingCommand { operator: "!" }, start, end);
                }
                return Err(());
            }
            // A deliberate deviation from upstream, which rejects this
            // for every dialect and so throws away the whole file's
            // analysis over a line bash runs. See PARITY-NOTES.md,
            // `upstream-false-parse-error`.
            self.reading_of_the_shell = ReadingOfTheShell::Taken;
            let here = self.pos();
            let id = self.next_id_between(here, here);
            let nothing = Token::new(
                id,
                InnerToken::T_Pipeline {
                    separators: Vec::new(),
                    commands: Vec::new(),
                },
            );
            return Ok(Token::new(bang_id, InnerToken::T_Banged(nothing)));
        }
        self.read_pipe_sequence(stk).await
    }

    /// May a `!` stand with nothing to negate here?
    ///
    /// bash takes it — `!` negates the null command, so `! ; echo $?` prints 1
    /// — while dash and the other POSIX shells reject it. The shells only allow
    /// it before the end of a line or a single `;`: `! &`, `! ;;`, `! | x`,
    /// `! && x` and `( ! )` are syntax errors in bash too.
    ///
    /// `!#` is not this case at all: `#` opens a comment only at the start of a
    /// word, so `!#` is one word and every shell treats it as a command name.
    /// That keeps upstream's reading, and its error.
    fn empty_negation_ok(&self) -> bool {
        if self.reading_of_the_shell.is_refused() || self.parse_shell_type() != Shell::Bash {
            return false;
        }
        match self.peek() {
            // End of input only ends the list when nothing is still open:
            // `(!` is a syntax error in bash as much as anywhere, because the
            // subshell never closes, and upstream's reading of it is right. The
            // frame of a directive is not such a construct.
            None => self.contexts.iter().all(|c| c.construct.is_none()),
            Some('\n' | '\r') => true,
            Some(';') => self.peek_at(1) != Some(';'),
            _ => false,
        }
    }

    /// `readBanged readCommand`: a single pipeline stage, which may itself be
    /// prefixed by one or more `!` (e.g. `true | ! true`, `! ! true`). Unlike
    /// `read_banged`, the fallback reads a single command, not a whole pipe
    /// sequence, so it can be used per-stage inside `read_pipe_sequence`.
    pub(super) async fn read_banged_command(&mut self, stk: &mut Stk) -> PResult<Token> {
        if self.peek() == Some('!') {
            let bang_id = self.g_bang()?;
            let inner = stk.run(|stk| self.read_banged_command(stk)).await?;
            return Ok(Token::new(bang_id, InnerToken::T_Banged(inner)));
        }
        self.read_command(stk).await
    }

    pub(super) async fn read_pipe_sequence(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        let mut cmds = Vec::new();
        let mut pipes = Vec::new();
        let first = self.read_banged_command(stk).await?;
        cmds.push(first);
        loop {
            let m = self.mark();
            self.spacing();
            // `notFollowedBy2 g_OR_IF`, `notFollowedBy2 readKshCoprocessOp`
            if self.peek() == Some('|')
                && self.peek_at(1) != Some('|')
                && !self.ksh_coprocess_op_ahead()
            {
                let pstart = self.pos();
                self.bump();
                let mut op = String::from("|");
                if self.char('&').is_ok() {
                    op.push('&');
                }
                let operator = if op == "|" { "|" } else { "|&" };
                let pend = self.pos();
                let pid = self.next_id_between(pstart, pend);
                pipes.push(Token::new(pid, InnerToken::T_Pipe(op)));
                self.spacing();
                self.line_break_and_directives(stk).await;
                // `chainl1`: the separator has consumed, so a command that
                // fails after it takes the pipeline down with it (`d|`).
                let after_operator = self.idx;
                let Ok(command) = self.read_banged_command(stk).await else {
                    if self.idx == after_operator {
                        self.blame(ErrorKind::MissingCommand { operator }, pstart, pend);
                    }
                    return Err(());
                };
                cmds.push(command);
            } else {
                self.reset(m);
                break;
            }
        }
        self.spacing();
        if cmds.len() == 1 && pipes.is_empty() {
            // Still wrap in a pipeline for uniformity? ShellCheck wraps single
            // command in T_Pipeline [] [cmd]. Yes.
        }
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(
            id,
            InnerToken::T_Pipeline {
                separators: pipes,
                commands: cmds,
            },
        ))
    }

    pub(super) async fn read_command(&mut self, stk: &mut Stk) -> PResult<Token> {
        // `choice` is a fold of bare `<|>`: once a compound command has
        // consumed input there is no going back to a simple one, so `((`
        // reports an unfinished arithmetic command rather than quietly
        // becoming a word.
        let m = self.mark();
        match self.read_compound_command(stk).await {
            Ok(t) => return Ok(t),
            Err(()) => {
                if self.idx != m.idx {
                    self.commit();
                    return Err(());
                }
            }
        }
        // Only a `[` starts the large future for a test.
        if self.peek() == Some('[') {
            match stk.run(|stk| self.read_condition_command(stk)).await {
                Ok(t) => return Ok(t),
                Err(()) => {
                    if self.idx != m.idx {
                        self.commit();
                        return Err(());
                    }
                }
            }
        }
        match self.read_coproc(stk).await {
            Ok(t) => return Ok(t),
            Err(()) => {
                if self.idx != m.idx {
                    self.commit();
                    return Err(());
                }
            }
        }
        // The last alternative in the `choice`: nothing can take over from a
        // simple command that failed after consuming input.
        let r = self.read_simple_command(stk).await;
        if r.is_err() && self.idx != m.idx {
            self.commit();
        }
        r
    }

    /// Faithful port of `readCoProc` (Parser.hs). `coproc` + spacing, then either
    /// a compound form (optional name word + compound command body) or a simple
    /// form (a simple-command body). The body is wrapped in `T_CoProcBody`.
    pub(super) async fn read_coproc(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::Coprocess, async |p, stk| {
            p.read_coproc_inner(stk).await
        })
        .await
    }

    async fn read_coproc_inner(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        let m = self.mark();
        // try { string "coproc"; spacing1 }
        let split = self.split_coproc();
        if let Some(length) = split {
            for _ in 0..length {
                self.bump();
            }
        } else if self.string("coproc").is_err() {
            self.reset(m);
            return Err(());
        }
        let end = self.pos();
        if self.spacing1().is_err() {
            self.reset(m);
            return Err(());
        }
        if split.is_some() {
            self.reading_of_the_shell = ReadingOfTheShell::Taken;
        }
        self.keywords.push((start, end));
        // Every command tries `coproc` first. Only one that has the keyword
        // starts the large future for the rest.
        stk.run(|stk| self.read_coproc_rest(stk, start)).await
    }

    async fn read_coproc_rest(&mut self, stk: &mut Stk, start: Position) -> PResult<Token> {
        // choice [ try readCompoundCoProc, readSimpleCoProc ]
        if let Ok(t) = self
            .try_parse(stk, async |p, stk| p.read_compound_coproc(stk, start).await)
            .await
        {
            return Ok(t);
        }
        self.read_simple_coproc(stk, start).await
    }

    pub(super) async fn read_compound_coproc(
        &mut self,
        stk: &mut Stk,
        start: Position,
    ) -> PResult<Token> {
        // notFollowedBy2 readAssignmentWord
        let ma = self.mark();
        let is_assign = self.read_assignment_word(stk).await.is_ok();
        self.reset(ma);
        if is_assign {
            return Err(());
        }
        // choice [ try (body only, no name), try (name word + body) ]
        if let Ok(body) = self
            .try_parse(stk, async |p, stk| p.read_coproc_body(stk, true).await)
            .await
        {
            let id = self.next_id_between(start, self.pos());
            return Ok(Token::new(id, InnerToken::T_CoProc { name: None, body }));
        }
        self.try_parse(stk, async |p, stk| {
            let var = p.read_normal_word(stk).await?;
            p.spacing();
            let body = p.read_coproc_body(stk, true).await?;
            let id = p.next_id_between(start, p.pos());
            Ok(Token::new(
                id,
                InnerToken::T_CoProc {
                    name: Some(var),
                    body,
                },
            ))
        })
        .await
    }

    pub(super) async fn read_simple_coproc(
        &mut self,
        stk: &mut Stk,
        start: Position,
    ) -> PResult<Token> {
        let body = self.read_coproc_body(stk, false).await?;
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_CoProc { name: None, body }))
    }

    /// `readBody parser`: run `parser`, wrap its result in `T_CoProcBody`.
    pub(super) async fn read_coproc_body(
        &mut self,
        stk: &mut Stk,
        compound: bool,
    ) -> PResult<Token> {
        let start = self.pos();
        self.coproc_body = Some(start);
        let body = if compound {
            self.read_compound_command(stk).await?
        } else {
            self.read_simple_command(stk).await?
        };
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_CoProcBody(body)))
    }

    // compound commands

    pub(super) async fn read_arithmetic_command(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::ArithmeticCommand, async |p, stk| {
            p.read_arithmetic_command_body(stk).await
        })
        .await
    }

    async fn read_arithmetic_command_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        self.string("((")?;
        let c = self.read_arithmetic_contents(stk).await?;
        self.string("))")?;
        // `endSpan` comes before the trailing `spacing`, so the node does not
        // stretch over it.
        let id = self.next_id_between(start, self.pos());
        self.spacing();
        Ok(Token::new(id, InnerToken::T_Arithmetic(c)))
    }

    // simple command

    pub(super) async fn read_simple_command(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::SimpleCommand, async |p, stk| {
            p.read_simple_command_body(stk).await
        })
        .await
    }

    async fn read_simple_command_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let prefix = self.read_cmd_prefix(stk).await;
        self.spacing();
        self.skip_annotation_and_warn();
        let cmd = self.read_cmd_name(stk).await?;
        if prefix.is_empty() && cmd.is_none() {
            return self.fail_with("Expected a command");
        }
        let mut suffix = Vec::new();
        if let Some(ref c) = cmd {
            // `validateCommand` (Parser.hs): SC1127 when the command word looks
            // like a C-style comment (`//` or `/* ... `).
            self.validate_command_comment(c);
            // Determine whether this is a modifier command whose arguments are
            // parsed as assignments (readModifierSuffix). For `builtin`, use the
            // first argument's name.
            let name = Self::command_literal_name(c);
            let effective = if name.as_deref() == Some("builtin") {
                // `ignoreProblemsOf . optionMaybe . try . lookAhead $
                // readCmdWord`. `optionMaybe` makes it total, so
                // `ignoreProblemsOf`'s `p <* put systemState` always runs and
                // puts the whole SystemState back -- the problems this peek
                // reported and the context frames it left behind. Without
                // that, a word that failed after consuming (a `` ` `` with no
                // closing one) leaves its frame on the stack and the real
                // failure names it twice.
                self.peek_ahead(stk, async |p, stk| {
                    p.spacing();
                    p.skip_annotation_and_warn();
                    let w = p.read_normal_word(stk).await?;
                    Ok(Self::command_literal_name(&w))
                })
                .await
                .flatten()
            } else {
                name
            };
            let is_modifier = matches!(
                effective.as_deref(),
                Some("declare" | "export" | "local" | "readonly" | "typeset")
            );
            // `let`, `time`, `source` and `trap` are rare and parse much
            // more than a word list. `stk.run` gives each its own future, so
            // the future of every other command stays small.
            if effective.as_deref() == Some("let") {
                suffix = stk.run(|stk| self.read_let_suffix(stk)).await?;
            } else if effective.as_deref() == Some("time") {
                suffix = stk.run(|stk| self.read_time_suffix(stk)).await?;
            } else {
                let kind = if is_modifier {
                    CmdSuffix::Modifier
                } else if effective.as_deref() == Some("eval") {
                    CmdSuffix::Eval
                } else {
                    CmdSuffix::Plain
                };
                suffix = self.read_cmd_suffix(stk, kind).await?;
            }
        }
        // assemble
        let mut all_for_span: Vec<&Token> = prefix.iter().collect();
        if let Some(ref c) = cmd {
            all_for_span.push(c);
        }
        for s in &suffix {
            all_for_span.push(s);
        }
        let (sstart, send) = match (all_for_span.first(), all_for_span.last()) {
            (Some(first), Some(last)) => (self.span_for(first.id()).0, self.span_for(last.id()).1),
            _ => (self.pos(), self.pos()),
        };
        let id1 = self.next_id_between(sstart, send);
        let id2 = self.next_id_between(sstart, send);

        // partition prefix into assignments / redirects / rest
        let (mut assigns, mut redirs, mut args): (Vec<Token>, Vec<Token>, Vec<Token>) =
            (Vec::new(), Vec::new(), Vec::new());
        for t in prefix {
            match &*t.inner {
                InnerToken::T_Assignment { .. } => assigns.push(t),
                InnerToken::T_FdRedirect { .. } => redirs.push(t),
                _ => args.push(t),
            }
        }
        let mut cmd_args = Vec::new();
        if let Some(c) = cmd {
            cmd_args.push(c);
        }
        cmd_args.append(&mut args);
        for t in suffix {
            match &*t.inner {
                InnerToken::T_FdRedirect { .. } => redirs.push(t),
                _ => cmd_args.push(t),
            }
        }
        let simple = Token::new(
            id2,
            InnerToken::T_SimpleCommand {
                assignments: assigns,
                words: cmd_args,
            },
        );
        let result = Token::new(
            id1,
            InnerToken::T_Redirecting {
                redirs,
                cmd: simple,
            },
        );
        // `case () of _ | isCommand ["source", "."] cmd -> readSource result ..`
        match Self::command_literal_name_of(&result).as_deref() {
            Some("source" | ".") => return Ok(stk.run(|stk| self.read_source(stk, result)).await),
            Some("trap") => stk.run(|stk| self.syntax_check_trap(stk, &result)).await,
            _ => {}
        }
        Ok(result)
    }

    /// `readSource`: follow a `source`/`.` command, replacing the command with a
    /// `T_SourceCommand` wrapping both it and the parsed contents of the file.
    ///
    /// Every way of not following ends with the original command and a note:
    /// SC1090 (the name is not constant), SC1093 (already being sourced),
    /// SC1091 (the interface would not read it) or SC1094 (it did not parse).
    async fn read_source(&mut self, stk: &mut Stk, t: Token) -> Token {
        let (cmd_id, cmd, args) = {
            let InnerToken::T_Redirecting { cmd: simple, .. } = &*t.inner else {
                return t;
            };
            let InnerToken::T_SimpleCommand { words, .. } = &*simple.inner else {
                return t;
            };
            let Some((first, rest)) = words.split_first() else {
                return t;
            };
            (simple.id(), first.clone(), rest.to_vec())
        };
        let file = source_file_arg(&args).cloned();
        let override_file = self.get_source_override();
        // `literalFile`: the directive wins, then a literal name, then a name
        // whose leading expansion can be stripped; a literal `~/` is not a path
        // the parser can resolve, so it counts as non-constant.
        let literal_file = override_file
            .or_else(|| file.as_ref().and_then(ast_lib::get_literal_string))
            .or_else(|| file.as_ref().and_then(strip_dynamic_prefix))
            .filter(|name| !name.starts_with("~/"));
        let file_id = file
            .as_ref()
            .map_or_else(|| cmd.id(), super::super::ast::Token::id);

        let Some(filename) = literal_file else {
            let (start, end) = self.span_for(file_id);
            self.note_at(
                start,
                end,
                Severity::WarningC,
                1090,
                "ShellCheck can't follow non-constant source. Use a directive to specify location.",
            );
            return t;
        };

        if !self.should_follow(&filename) {
            // FIXME (upstream): this actually gets squashed without -a.
            let (start, end) = self.span_for(file_id);
            self.note_at(
                start,
                end,
                Severity::InfoC,
                1093,
                "This file appears to be recursively sourced. Ignoring.",
            );
            return t;
        }

        let (input, resolved) = self.read_source_input(&filename);

        match input {
            Err(err) => {
                let (start, end) = self.span_for(file_id);
                self.note_at(
                    start,
                    end,
                    Severity::InfoC,
                    1091,
                    &format!("Not following: {err}"),
                );
                t
            }
            Ok(script) => {
                // Both ids copy the span of the original command, and both are
                // allocated before the file is read (`getNewIdFor cmdId`).
                let (start, end) = self.span_for(cmd_id);
                let id1 = self.next_id_between(start, end);
                let id2 = self.next_id_between(start, end);
                if let Some(src) = self.sub_read(stk, &resolved, &script).await {
                    let included = Token::new(id2, InnerToken::T_Include(src));
                    Token::new(
                        id1,
                        InnerToken::T_SourceCommand {
                            includer: t,
                            included,
                        },
                    )
                } else {
                    let (start, end) = self.span_for(file_id);
                    self.note_at(
                        start,
                        end,
                        Severity::WarningC,
                        1094,
                        "Parsing of sourced file failed. Ignoring it.",
                    );
                    t
                }
            }
        }
    }

    /// `readSource`'s `(input, resolvedFile)`: the sourced file's contents and
    /// the name it resolved to.
    fn read_source_input(&mut self, filename: &str) -> (Result<String, ErrorMessage>, String) {
        if filename == "/dev/null" {
            // Always allow /dev/null.
            return (Ok(String::new()), filename.to_string());
        }
        let annotations = self.current_annotations();
        let paths: Vec<String> = annotations
            .iter()
            .filter_map(|a| match a {
                Annotation::SourcePath(p) => Some(p.clone()),
                _ => None,
            })
            .collect();
        let external = annotations.iter().find_map(|a| match a {
            Annotation::ExternalSources(b) => Some(*b),
            _ => None,
        });
        let resolved = self
            .sys
            .find_source(&self.root_filename, external, &paths, filename);
        let contents = self.sys.read_file(external, &resolved);
        if contents.is_ok() {
            self.record_source(&resolved);
        }
        (contents, resolved)
    }

    pub(super) fn record_source(&mut self, name: &str) {
        if !self.sources.iter().any(|s| s == name) {
            self.sources.push(name.to_string());
        }
    }

    /// `subRead`: parse `script` as a whole file of its own, under a
    /// `ContextSource` frame.
    ///
    /// The frame is what makes everything the sourced file reports disappear
    /// without `--check-sourced` (`contextItemDisablesCode`), and what the
    /// recursion guard looks at. `inSeparateContext` throws away the sourced
    /// file's parse *problems* either way -- only its notes, which the frame
    /// filters, can reach the caller.
    async fn sub_read(&mut self, stk: &mut Stk, name: &str, script: &str) -> Option<Token> {
        let mut sub = Self::with_shell_flag(name, script, self.shell_flag_specified, None);
        // The dialect is the one being checked, not one derived from the
        // sourced file's name (`prop_sourcedFileUsesOriginalShellExtension`).
        sub.shell_hint = self.shell_hint;
        sub.reading_of_the_shell = self.reading_of_the_shell.for_sub_parse();
        sub.end_of_upstream = self.end_of_upstream;
        sub.parse_dialect = self.parse_dialect;
        sub.script_file = super::ScriptFile::Sourced;
        sub.next_id = self.next_id;
        sub.next_serial = self.next_serial;
        sub.contexts.clone_from(&self.contexts);
        sub.ann_contexts.clone_from(&self.ann_contexts);
        sub.ann_contexts
            .push(super::AnnContext::Source(name.to_string()));
        sub.sys = std::rc::Rc::clone(&self.sys);
        sub.check_sourced = self.check_sourced;
        sub.disables = self.disables;
        sub.directives_as_comments = std::rc::Rc::clone(&self.directives_as_comments);
        sub.root_filename.clone_from(&self.root_filename);
        // `pendingHereDocs = []`: the caller's unread here documents are not the
        // sourced file's business, and are put back afterwards.
        let root = sub.read_script_file(stk).await;
        // `readScriptFile` finishes each file itself: here documents reattached
        // and array indices reparsed, within that file's own state.
        let root = match root {
            Some(r) if !sub.has_committed_failure() => {
                let r = sub.reattach_heredocs(r, 0);
                let assoc = crate::analyzer_lib::get_associative_arrays(&r);
                Some(sub.reparse_indices_root(stk, r, &assoc).await)
            }
            _ => None,
        };
        for nested in std::mem::take(&mut sub.sources) {
            self.record_source(&nested);
        }
        if root.is_none() || sub.has_committed_failure() {
            // `included <|> failed`: `try` rewinds the parse notes too, and
            // `inSeparateContext` the problems, so nothing of the attempt is
            // kept -- not even the ids, which Parsec's state holds as well.
            return None;
        }
        if sub.outcome >= super::Outcome::RefusedExpressionInAText {
            // As in [`super::finish_parse`]. Upstream has no tree for most of these files.
            let upstream = super::ReadingOfTheShell::Upstream;
            let reading = std::mem::replace(&mut self.reading_of_the_shell, upstream);
            let directives = std::mem::take(&mut self.directives_as_comments);
            let end = std::mem::replace(&mut self.end_of_upstream, sub.end_of_upstream);
            let root = stk.run(|stk| self.sub_read(stk, name, script)).await;
            self.reading_of_the_shell = reading;
            self.directives_as_comments = directives;
            self.end_of_upstream = end;
            return root;
        }
        self.next_id = sub.next_id;
        self.next_serial = sub.next_serial;
        for (k, (start, end)) in std::mem::take(&mut sub.positions) {
            let span = (sub.file_pos(start), sub.file_pos(end));
            self.sourced_positions.entry(k).or_insert(span);
        }
        for (k, v) in sub.sourced_positions {
            self.sourced_positions.entry(k).or_insert(v);
        }
        self.notes.extend(sub.notes);
        self.misplaced_directives.extend(sub.misplaced_directives);
        root
    }

    /// `getSourceOverride`: the innermost `source=` directive in scope within
    /// this file (`takeWhile isSameFile` stops at the enclosing source frame).
    fn get_source_override(&self) -> Option<String> {
        for frame in self.ann_contexts.iter().rev() {
            match frame {
                super::AnnContext::Source(_) => return None,
                super::AnnContext::Annotations(list) => {
                    for a in list {
                        if let Annotation::SourceOverride(s) = a {
                            return Some(s.clone());
                        }
                    }
                }
            }
        }
        None
    }

    /// `getCurrentAnnotations True`: every annotation in scope, innermost
    /// frame first, source frames included -- so a `source-path` in the outer
    /// script still applies while reading a file it sourced.
    fn current_annotations(&self) -> Vec<Annotation> {
        let mut out = Vec::new();
        for frame in self.ann_contexts.iter().rev() {
            if let super::AnnContext::Annotations(list) = frame {
                out.extend(list.iter().cloned());
            }
        }
        out
    }

    /// `shouldFollow`: not if this file is already being read, and not past 100
    /// nested `source` frames.
    fn should_follow(&mut self, file: &str) -> bool {
        let mut sources = 0;
        for frame in &self.ann_contexts {
            if let super::AnnContext::Source(name) = frame {
                if name == file {
                    return false;
                }
                sources += 1;
            }
        }
        if sources >= 100 {
            let pos = self.pos();
            self.problem_at(
                pos,
                pos,
                Severity::ErrorC,
                1092,
                "Stopping at 100 'source' frames :O",
            );
            return false;
        }
        true
    }

    /// The literal command name of an assembled `T_Redirecting`, if it has one.
    fn command_literal_name_of(t: &Token) -> Option<String> {
        let InnerToken::T_Redirecting { cmd, .. } = &*t.inner else {
            return None;
        };
        let InnerToken::T_SimpleCommand { words, .. } = &*cmd.inner else {
            return None;
        };
        Self::command_literal_name(words.first()?)
    }

    /// `syntaxCheckTrap`: a trap action is shell code, so it is parsed too --
    /// with its failures reported rather than propagated, since the trap itself
    /// parsed fine.
    async fn syntax_check_trap(&mut self, stk: &mut Stk, t: &Token) {
        let arg = {
            let InnerToken::T_Redirecting { cmd, .. } = &*t.inner else {
                return;
            };
            let InnerToken::T_SimpleCommand { words, .. } = &*cmd.inner else {
                return;
            };
            match words.get(1) {
                Some(a) => a.clone(),
                None => return,
            }
        };
        let Some(str) = ast_lib::get_literal_string(&arg) else {
            return;
        };
        // A flag is not a command.
        if str.starts_with('-') {
            return;
        }
        let (start, end) = self.span_for(arg.id());
        self.subparse_commands(stk, &str, &start, NestedText::TrapArgument, |parser| {
            parser.word_in_the_script(start, end, &str)
        })
        .await;
    }

    /// `readTimeSuffix`: `time [-p ...] <pipeline>`. Reads optional flag words
    /// (each a `-`-prefixed cmd word), then a full pipeline, appended as the
    /// suffix of the `time` simple command (Parser.hs `readTimeSuffix`). If no
    /// pipeline follows, nothing is consumed and the suffix is empty (mirroring
    /// `option []` over a non-consuming failure).
    pub(super) async fn read_time_suffix(&mut self, stk: &mut Stk) -> PResult<Vec<Token>> {
        // `readCmdWord` ends with `<* spacing`, so the space after the command
        // name is gone before `readTimeSuffix` begins. The port reads the name
        // without it, so take it here -- and before the mark, or the suffix
        // looks like it consumed when all it did was step over that space.
        self.spacing();
        self.skip_misplaced_directive(BEHIND_THE_COMMANDS);
        let m = self.mark();
        let mut out = Vec::new();
        // many readFlag ; readFlag = lookAhead '-' >> readCmdWord
        loop {
            let fm = self.mark();
            self.spacing();
            if self.peek() == Some('-') {
                let wm = self.mark();
                match self.read_normal_word(stk).await {
                    Ok(w) => {
                        out.push(w);
                        continue;
                    }
                    Err(()) => {
                        // `many readFlag`: a flag that consumed before failing
                        // (`time -\``) is the parse error; `many` does not
                        // retry the rest as a pipeline, which would open a
                        // second "simple command" frame at the flag.
                        if self.idx != wm.idx {
                            self.commit();
                            return Err(());
                        }
                    }
                }
            }
            self.reset(fm);
            break;
        }
        self.spacing();
        self.skip_misplaced_directive(BEHIND_THE_COMMANDS);
        if let Ok(p) = self.read_pipeline(stk).await {
            out.push(p);
            Ok(out)
        } else {
            // `option []` recovers only from a suffix that consumed
            // nothing: bare `time` is a command, `time -` is a flag with
            // nothing to time.
            if self.idx != m.idx {
                return Err(());
            }
            self.reset(m);
            Ok(Vec::new())
        }
    }

    pub(super) async fn read_cmd_prefix(&mut self, stk: &mut Stk) -> Vec<Token> {
        let mut out = Vec::new();
        loop {
            self.spacing();
            // redirect?
            if let Ok(r) = self.read_io_redirect(stk).await {
                out.push(r);
                continue;
            }
            // assignment?
            let m = self.mark();
            if let Ok(a) = self.read_assignment_word(stk).await {
                out.push(a);
                continue;
            }
            // Only the part up to the `=` is a `try`: past it, a
            // failure is the parse error (`x=((`).
            if self.idx == m.idx {
                self.reset(m);
            } else {
                self.commit();
            }
            break;
        }
        out
    }

    /// `option Nothing $ Just <$> readCmdName`: `None` when there is no name
    /// to read, an error when reading one failed after consuming input, since
    /// `option` recovers only from a failure that consumed nothing and the
    /// cursor stays where that failure left it.
    pub(super) async fn read_cmd_name(&mut self, stk: &mut Stk) -> PResult<Option<Token>> {
        // `optional . try $ char '\\' >> lookAhead (variableChars <|> oneOf ":.")`:
        // a leading backslash here suppresses alias expansion, so it is not an
        // escape and reports nothing.
        let bm = self.mark();
        if self.char('\\').is_ok() {
            if !matches!(self.peek(), Some(c) if is_upstream_variable_char(c) || ":.".contains(c)) {
                self.reset(bm);
            }
        } else {
            self.reset(bm);
        }
        let m = self.mark();
        self.skip_annotation_and_warn();
        // don't treat keywords as command names in command position handled by caller
        if let Ok(w) = self.read_normal_word(stk).await {
            Ok(Some(w))
        } else {
            // `readCmdName` is not behind a `try`, so a word that failed
            // after consuming input ends the parse rather than leaving the
            // command nameless -- and the cursor is not rewound, or the
            // `called "simple command"` around this would take the failure
            // for one that consumed nothing and pop a frame the word left
            // behind (`[-z$('` names the single quoted string).
            if self.idx != m.idx {
                self.commit();
                return Err(());
            }
            self.reset(m);
            Ok(None)
        }
    }

    /// `readCmdSuffix = many1 (readIoRedirect <|> readCmdWord)` and its two
    /// variants. `many1` recovers only from a failure that consumed nothing,
    /// so a redirection, assignment or word that failed past its first
    /// character fails the command, and the cursor stays where it failed: a
    /// command that "succeeded" with a shorter suffix would pop a frame the
    /// failure left behind, and name the wrong production.
    pub(super) async fn read_cmd_suffix(
        &mut self,
        stk: &mut Stk,
        kind: CmdSuffix,
    ) -> PResult<Vec<Token>> {
        let mut out = Vec::new();
        loop {
            self.spacing();
            let rm = self.mark();
            match self.read_io_redirect(stk).await {
                Ok(r) => {
                    out.push(r);
                    continue;
                }
                Err(()) => {
                    if self.idx != rm.idx {
                        return Err(());
                    }
                }
            }
            // Modifier commands (declare/export/local/readonly/typeset) parse
            // well-formed assignments as T_Assignment (readModifierSuffix).
            if kind == CmdSuffix::Modifier {
                let am = self.mark();
                if let Ok(a) = self.read_well_formed_assignment(stk).await {
                    out.push(a);
                    continue;
                }
                // `readWellFormedAssignment` inside `many1`: a failure
                // that consumed input (`readonly f=(` with no `)`) ends
                // the whole command, rather than being retried as a word.
                if self.idx != am.idx {
                    self.commit();
                    return Err(());
                }
                self.reset(am);
            }
            if self.skip_misplaced_directive(BEHIND_THE_COMMANDS) {
                break;
            }
            let m = self.mark();
            self.skip_annotation_and_warn();
            if let Ok(w) = self.read_normal_word(stk).await {
                out.push(w);
            } else {
                // `many` stops on a failure that consumed nothing; one that
                // consumed ends the parse, as a trailing `\` does.
                if self.idx != m.idx {
                    self.commit();
                    return Err(());
                }
                self.reset(m);
                // `evalFallback`: `lookAhead (char '(')`, a warning, and a
                // `fail` that consumed nothing, so the suffix simply ends
                // here and the `(` is reported by whatever reads it next.
                if kind == CmdSuffix::Eval && self.peek() == Some('(') {
                    let pos = self.pos();
                    self.problem_at(
                        pos,
                        pos,
                        Severity::WarningC,
                        1098,
                        "Quote/escape special characters when using eval, e.g. eval \"a=(b)\".",
                    );
                    // The message ends in a period, and `getStringFromParsec`
                    // adds another: that is what upstream prints.
                    let _: PResult<()> = self.fail_recoverable(
                        "Unexpected parentheses. Make sure to quote when eval'ing as shell parsers differ.",
                    );
                }
                break;
            }
        }
        Ok(out)
    }

    /// `reparseIndices`: reparse each `T_UnparsedIndex` as arithmetic (indexed
    /// arrays) or an index word (associative arrays), matching ShellCheck.
    pub(super) async fn reparse_indices_root(
        &mut self,
        stk: &mut Stk,
        mut root: Token,
        assoc: &std::collections::HashSet<String>,
    ) -> Token {
        self.reparse_walk(stk, &mut root, assoc).await;
        root
    }

    /// Visits every node, parents before children, left to right. The order
    /// of the sub-parses decides the ids they hand out.
    pub(super) async fn reparse_walk(
        &mut self,
        stk: &mut Stk,
        t: &mut Token,
        assoc: &std::collections::HashSet<String>,
    ) {
        let mut pending: Vec<&mut Token> = vec![t];
        while let Some(t) = pending.pop() {
            self.reparse_node(stk, t, assoc).await;
            let first = pending.len();
            t.inner_mut().for_each_child_mut(|c| pending.push(c));
            pending[first..].reverse();
        }
    }

    /// Reparse the indices of one assignment or arithmetic variable.
    async fn reparse_node(
        &mut self,
        stk: &mut Stk,
        t: &mut Token,
        assoc: &std::collections::HashSet<String>,
    ) {
        let name = match &*t.inner {
            InnerToken::T_Assignment { var: name, .. } | InnerToken::TA_Variable { name, .. } => {
                Some(name.clone())
            }
            _ => None,
        };
        if let Some(name) = name {
            let is_assoc = assoc.contains(&name);
            let text = match &*t.inner {
                InnerToken::T_Assignment { .. } => NestedText::AssignedIndex,
                _ => NestedText::ArrayIndex,
            };
            let indices: Option<&mut Vec<Token>> = match t.inner_mut() {
                InnerToken::T_Assignment { indices, .. }
                | InnerToken::TA_Variable { indices, .. } => Some(indices),
                _ => None,
            };
            if let Some(indices) = indices {
                let jobs: Vec<(usize, Position, String)> = indices
                    .iter()
                    .enumerate()
                    .filter_map(|(i, slot)| match &*slot.inner {
                        InnerToken::T_UnparsedIndex { pos, str } => {
                            Some((i, Self::local_pos(pos), str.clone()))
                        }
                        _ => None,
                    })
                    .collect();
                for (i, pos, src) in jobs {
                    let newtok = self.reparse_index(stk, (&pos, &src), is_assoc, text).await;
                    if let Some(nt) = newtok {
                        // Re-fetch the indices vec (borrow released after sub_parse).
                        if let Some(slot) = match t.inner_mut() {
                            InnerToken::T_Assignment { indices, .. }
                            | InnerToken::TA_Variable { indices, .. } => indices.get_mut(i),
                            _ => None,
                        } {
                            *slot = nt;
                        }
                    }
                }
            }
            // Reparse T_IndexedElement indices inside a T_Assignment's array value,
            // using the assignment's array name (fixIndexElement).
            if let InnerToken::T_Assignment { value, .. } = t.inner_mut()
                && let InnerToken::T_Array(elems) = value.inner_mut()
            {
                for elem in elems.iter_mut() {
                    self.reparse_indexed_element(stk, elem, is_assoc).await;
                }
            }
        }
    }

    /// The index at a position, with the bodies of its here documents. The other bodies are in the
    /// tree by now. See PARITY-NOTES.md, `late-here-document`.
    async fn reparse_index(
        &mut self,
        stk: &mut Stk,
        (pos, src): (&Position, &str),
        is_assoc: bool,
        text: NestedText,
    ) -> Option<Token> {
        let first = self.heredoc_bodies.len();
        let index = if is_assoc {
            self.sub_parse_index_word(stk, pos, src).await
        } else {
            self.sub_parse_array_index(stk, pos, src, text).await
        }?;
        Some(if self.drops_late_heredocs() {
            index
        } else {
            self.reattach_heredocs(index, first)
        })
    }

    pub(super) async fn reparse_indexed_element(
        &mut self,
        stk: &mut Stk,
        elem: &mut Token,
        is_assoc: bool,
    ) {
        if let InnerToken::T_IndexedElement { indices, .. } = &*elem.inner {
            let jobs: Vec<(usize, Position, String)> = indices
                .iter()
                .enumerate()
                .filter_map(|(i, slot)| match &*slot.inner {
                    InnerToken::T_UnparsedIndex { pos, str } => {
                        Some((i, Self::local_pos(pos), str.clone()))
                    }
                    _ => None,
                })
                .collect();
            for (i, pos, src) in jobs {
                let text = NestedText::AssignedIndex;
                let newtok = self.reparse_index(stk, (&pos, &src), is_assoc, text).await;
                if let Some(nt) = newtok
                    && let InnerToken::T_IndexedElement { indices, .. } = elem.inner_mut()
                    && let Some(slot) = indices.get_mut(i)
                {
                    *slot = nt;
                }
            }
        }
    }

    /// Sub-parse `src` (starting at `pos`) as arithmetic contents, merging the
    /// sub-parser's positions and id counter. Mirrors ShellCheck's `subParse`.
    /// `subParse newPos (readArithmeticContents <* eof) unQuoted`, the
    /// expression of a `let` argument.
    pub(super) async fn sub_parse_let_expression(
        &mut self,
        stk: &mut Stk,
        pos: &Position,
        src: &str,
    ) -> Option<Token> {
        // `subParse` runs on the same parser state, so whatever the
        // arithmetic reports stays reported: `let $(source x)` sources a file
        // from inside its expression, and that is where SC1090 comes from.
        let mut sub = self.sub_parser(src, pos);
        // `readSequence` skips its own leading arithmetic spacing.
        let tok = sub.read_arithmetic_contents(stk).await.ok();
        // `readArithmeticContents <* eof`, with no spacing in between: a comment
        // left over from `readCmdWord`'s `spacing` makes this fail, and the
        // argument is read as an ordinary word instead.
        let tok = tok.filter(|_| sub.eof());
        if tok.is_none() {
            // `try readLetExpression`: Parsec's own state goes back, and the
            // notes with it; the problems live outside it and stay.
            self.problems.extend(sub.problems);
            return None;
        }
        self.merge_sub(sub);
        tok
    }

    /// `subParse pos (called "arithmetic array index expression" $ optional
    /// space >> readArithmeticContents) src`, the index of an indexed array
    /// when `reparseIndices` gets to it. No `eof`: whatever the expression
    /// leaves unread is simply left, so `a[$(echo $))]=` has the command
    /// substitution its first `)` closes, and the checks see it.
    pub(super) async fn sub_parse_array_index(
        &mut self,
        stk: &mut Stk,
        pos: &Position,
        src: &str,
        text: NestedText,
    ) -> Option<Token> {
        let mut sub = self.sub_parser(src, pos);
        sub.nested_text = Some(text);
        let r = sub
            .called(stk, Construct::ArithmeticArrayIndex, async |p, stk| {
                let _ = p.one_of(" \t\n\r");
                p.read_arithmetic_contents(stk).await
            })
            .await;
        if let Ok(tok) = r {
            self.merge_sub(sub);
            Some(tok)
        } else {
            // `reparseIndices` runs `mapM` in the parser monad, so a
            // sub-parse that fails is the whole file's failure: `a[(]=` has
            // an index that is not an expression, and there is nothing left
            // to recover with.
            let contexts = sub
                .frozen_contexts
                .clone()
                .unwrap_or_else(|| sub.contexts.clone());
            let syntax_error = sub.failure_as_syntax_error(stk).await;
            self.failure = sub.failure.clone().map(|failure| Failure {
                origin: FailureOrigin::SubParse(syntax_error.map(|error| {
                    Box::new(error.in_nested_text(sub.nested_text, self.parse_shell_type()))
                })),
                ..failure
            });
            // What the sub-parse reported before it failed counts.
            if !self.committed {
                self.problems.append(&mut sub.problems);
            }
            self.committed = true;
            self.frozen_contexts = Some(contexts);
            self.ann_contexts.clone_from(&sub.ann_contexts);
            self.merge_sub(sub);
            None
        }
    }

    /// `subParse pos (called "associative array index" $ readIndexSpan) src`.
    /// It is a sub-parse like any other, so what the index span reports on the
    /// way -- SC1036 for a `(` that cannot start a word part -- is kept.
    pub(super) async fn sub_parse_index_word(
        &mut self,
        stk: &mut Stk,
        pos: &Position,
        src: &str,
    ) -> Option<Token> {
        let mut sub = self.sub_parser(src, pos);
        sub.nested_text = Some(NestedText::ArrayIndex);
        let start = sub.pos();
        let parts = sub
            .called(stk, Construct::AssociativeArrayIndex, async |p, stk| {
                p.read_index_span(stk).await
            })
            .await
            .ok()?;
        let id = sub.next_id_between(start, sub.pos());
        let tok = Token::new(id, InnerToken::T_NormalWord(parts));
        self.merge_sub(sub);
        Some(tok)
    }

    /// `readStringForParser readCmdWord`: the raw text of one `let` argument,
    /// trailing spacing included, and the position it starts at.
    pub(super) async fn read_let_arg_raw(&mut self, stk: &mut Stk) -> Option<(String, Position)> {
        let start = self.pos();
        let raw = self
            .read_string_for_parser(stk, async |p, stk| {
                p.skip_annotation_and_warn();
                p.read_normal_word(stk).await?;
                p.spacing();
                Ok(())
            })
            .await
            .ok()?;
        if raw.is_empty() {
            return None;
        }
        Some((raw, start))
    }

    /// `readLetSuffix = many1 (readIoRedirect <|> try readLetExpression <|>
    /// readCmdWord)`: `let` arguments as arithmetic expressions. Only the
    /// expression sits behind a `try`, so a redirection or a word that failed
    /// after consuming input fails the suffix, and with it the command:
    /// `let "` is an unterminated string, not a `let` with no arguments.
    pub(super) async fn read_let_suffix(&mut self, stk: &mut Stk) -> PResult<Vec<Token>> {
        let mut out = Vec::new();
        loop {
            self.spacing();
            let rm = self.mark();
            match self.read_io_redirect(stk).await {
                Ok(r) => {
                    out.push(r);
                    continue;
                }
                Err(()) => {
                    if self.idx != rm.idx {
                        return Err(());
                    }
                }
            }
            if self.skip_misplaced_directive(BEHIND_THE_COMMANDS) {
                break;
            }
            let m = self.mark();
            if let Some((raw, start)) = self.read_let_arg_raw(stk).await {
                // kludgeAwayQuotes: strip matching surrounding quotes.
                let chars: Vec<char> = raw.chars().collect();
                let (unquoted, adj_pos) = if chars.len() >= 2
                    && (chars[0] == '\'' || chars[0] == '"')
                    && chars[0] == chars[chars.len() - 1]
                {
                    let mut p = start;
                    p.column += 1;
                    (chars[1..chars.len() - 1].iter().collect::<String>(), p)
                } else {
                    (raw.clone(), start)
                };
                if let Some(tok) = self
                    .sub_parse_let_expression(stk, &adj_pos, &unquoted)
                    .await
                {
                    out.push(tok);
                    continue;
                }
            }
            // `try readLetExpression` rewinds; `readCmdWord` reads the word
            // for what it is, and a failure that consumed is the command's.
            self.reset(m);
            self.skip_annotation_and_warn();
            if let Ok(w) = self.read_normal_word(stk).await {
                out.push(w);
            } else {
                if self.idx != m.idx {
                    self.commit();
                    return Err(());
                }
                break;
            }
        }
        Ok(out)
    }

    /// `validateCommand` (Parser.hs): emit SC1127 when a command word is really
    /// a C-style comment — either the word `//`, or a word starting `/*`.
    pub(super) fn validate_command_comment(&mut self, cmd: &Token) {
        if let InnerToken::T_NormalWord(parts) = &*cmd.inner {
            let is_comment = match parts.as_slice() {
                [only] => matches!(&*only.inner, InnerToken::T_Literal(s) if s == "//"),
                [first, second, ..] => {
                    matches!(&*first.inner, InnerToken::T_Literal(s) if s == "/")
                        && matches!(&*second.inner, InnerToken::T_Glob(g) if g == "*")
                }
                _ => false,
            };
            if is_comment {
                let (s, e) = self.span_for(cmd.id());
                self.problem_at(
                    s,
                    e,
                    Severity::ErrorC,
                    1127,
                    "Was this intended as a comment? Use # in sh.",
                );
            } else if let Some(InnerToken::T_Literal(str)) = parts.first().map(|p| &*p.inner) {
                // `takeWhile isAlpha`, lowercased: `elseif[$i==2]` counts.
                let word: String = str
                    .chars()
                    .take_while(|c| c.is_alphabetic())
                    .flat_map(char::to_lowercase)
                    .collect();
                if word == "elsif" || word == "elseif" {
                    let (s, e) = self.span_for(cmd.id());
                    self.problem_at(
                        s,
                        e,
                        Severity::ErrorC,
                        1131,
                        "Use 'elif' to start another branch.",
                    );
                }
            }
        }
    }

    /// The single-literal command name of a `T_NormalWord`, if any.
    pub(super) fn command_literal_name(t: &Token) -> Option<String> {
        if let InnerToken::T_NormalWord(parts) = &*t.inner
            && parts.len() == 1
            && let InnerToken::T_Literal(s) = &*parts[0].inner
        {
            return Some(s.clone());
        }
        None
    }

    /// `readArrayIndex`: `[`, then the index taken verbatim, then `]`. The end
    /// is found by parsing the contents as an index span
    /// (`readStringForParser readIndexSpan`), so an unterminated quote inside
    /// fails the index instead of being swallowed as raw text; the characters
    /// themselves are kept unparsed for `reparseIndices` to revisit.
    pub(super) async fn read_array_index(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        self.char('[')?;
        let pos = self.pos();
        // `str <- readStringForParser readIndexSpan`.
        let raw = self
            .read_string_for_parser(stk, async |p, stk| p.read_index_span(stk).await.map(|_| ()))
            .await?;
        self.char(']')?;
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(
            id,
            InnerToken::T_UnparsedIndex {
                pos: self.file_pos(pos),
                str: raw,
            },
        ))
    }

    /// `readIndexSpan`: `many (readNormalWordPart "]" <|> someSpace <|>
    /// otherLiteral)`, and the parts it read -- `reparseIndices` keeps them as
    /// the index of an associative array, while `readStringForParser` wants
    /// only the text they cover.
    async fn read_index_span(&mut self, stk: &mut Stk) -> PResult<Vec<Token>> {
        let mut parts = Vec::new();
        loop {
            // `notFollowedBy2 (oneOf "]")`
            if matches!(self.peek(), None | Some(']')) {
                return Ok(parts);
            }
            let before = self.idx;
            let m = self.mark();
            match self.read_normal_word_part_end(stk, "]").await {
                Ok(t) if self.idx != before => {
                    parts.push(t);
                    continue;
                }
                Ok(_) => self.reset(m),
                Err(()) => {
                    if self.idx != before {
                        return Err(());
                    }
                    self.reset(m);
                }
            }
            let sp_start = self.pos();
            let sp = self.spacing();
            if !sp.is_empty() {
                let id = self.next_id_between(sp_start, self.pos());
                parts.push(Token::new(id, InnerToken::T_Literal(sp)));
                continue;
            }
            // `otherLiteral`: a run of the characters a word part cannot take.
            let lit_start = self.pos();
            let mut lit = String::new();
            while let Some(c) = self.peek().filter(|&c| QUOTABLE_CHARS.contains(c)) {
                lit.push(c);
                self.bump();
            }
            if lit.is_empty() {
                return Ok(parts);
            }
            let id = self.next_id_between(lit_start, self.pos());
            parts.push(Token::new(id, InnerToken::T_Literal(lit)));
        }
    }

    /// `readAssignmentWord = readAssignmentWordExt True`: lenient, so a
    /// leading `$` is read and reported (SC1066) before the word is rejected.
    pub(super) async fn read_assignment_word(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::VariableAssignment, async |p, stk| {
            p.read_assignment_word_body(stk, true).await
        })
        .await
    }

    /// `readWellFormedAssignment = readAssignmentWordExt False`, what a
    /// modifier command's arguments are read with.
    pub(super) async fn read_well_formed_assignment(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::VariableAssignment, async |p, stk| {
            p.read_assignment_word_body(stk, false).await
        })
        .await
    }

    async fn read_assignment_word_body(&mut self, stk: &mut Stk, lenient: bool) -> PResult<Token> {
        let start = self.pos();
        // Everything up to and including the `=` is read inside a `try`: a word
        // that turns out not to be an assignment must leave the cursor where it
        // started, so the enclosing `called` unwinds and leaves no context
        // behind either.
        let prefix = self.mark();
        let Ok((name, indices, op_start, mode)) = self.read_assignment_prefix(stk, lenient).await
        else {
            self.reset(prefix);
            return Err(());
        };
        // Space after the `=`, or nothing left of the command, means the value
        // is the empty string — and if it was space, that is rarely intended.
        let right_start = self.pos();
        let has_right_space = !self.spacing().is_empty();
        let right_end = self.pos();
        let at_end_of_command = matches!(
            self.peek(),
            None | Some('\r' | '\n' | ';' | '&' | '|' | ')')
        );
        if has_right_space || at_end_of_command {
            if name != "IFS" && has_right_space && !at_end_of_command {
                self.problem_at(
                    right_start,
                    right_end,
                    Severity::WarningC,
                    1007,
                    "Remove space after = if trying to assign a value (for empty string, use var='' ... ).",
                );
            }
            let value = self.empty_literal_word();
            let id = self.next_id_between(start, op_start);
            return Ok(Token::new(
                id,
                InnerToken::T_Assignment {
                    mode,
                    var: name,
                    indices,
                    value,
                },
            ));
        }
        // `optional $ lookAhead (char '=') >> parseProblem 1097`: a second `=`
        // with no space means this was meant as a comparison.
        if self.peek() == Some('=') {
            let pos = self.pos();
            self.problem_at(
                pos,
                pos,
                Severity::ErrorC,
                1097,
                "Unexpected ==. For assignment, use =. For comparison, use [/[[. Or quote for literal string.",
            );
        }
        // value: array (..) or word (possibly empty)
        let value = if self.peek() == Some('(') {
            self.read_array(stk).await?
        } else {
            // `value <- readArray <|> readNormalWord`, with nothing after it:
            // there is no falling back to an empty value here, and the frame
            // `called "variable assignment"` left behind is what names the
            // failure. An assignment that really has no value took the
            // `readEmptyLiteral` branch above.
            self.read_normal_word(stk).await?
        };
        let id = self.next_id_between(start, op_start);
        Ok(Token::new(
            id,
            InnerToken::T_Assignment {
                mode,
                var: name,
                indices,
                value,
            },
        ))
    }

    /// The `try` of `readAssignmentWordExt`: the name, its indices, where the
    /// operator starts and the operator itself.
    async fn read_assignment_prefix(
        &mut self,
        stk: &mut Stk,
        lenient: bool,
    ) -> PResult<(String, Vec<Token>, Position, AssignmentMode)> {
        // `leadingDollarPos <- optionMaybe $ getSpanPositionsFor (char '$')`:
        // read so that `$foo=(bar)` can be warned about at parse time, since
        // it would otherwise fail to parse and never reach the checks.
        let leading_dollar = if lenient && self.peek() == Some('$') {
            let l = self.pos();
            self.bump();
            Some((l, self.pos()))
        } else {
            None
        };
        // name
        let name = self.read_variable_name()?;
        // `many readArrayIndex`
        let mut indices = Vec::new();
        while self.peek() == Some('[') {
            indices.push(self.read_array_index(stk).await?);
        }
        // The T_Assignment span ends here (variable name + indices), before the
        // `=` — matching ShellCheck's `id <- endSpan start` placement, so that
        // SC2034 etc. point at the variable name rather than the whole word.
        // `hasLeftSpace <- fmap (not . null) spacing`: space before the `=`
        // is read, and then makes this not an assignment after all.
        let has_left_space = !self.spacing().is_empty();
        let op_start = self.pos();
        let mode = self.read_assignment_op()?;
        if leading_dollar.is_some() || has_left_space {
            // `when (isJust leadingDollarPos || hasLeftSpace)`: not an
            // assignment after all, and with a `$` and a `(` ahead one that
            // would otherwise fail to parse, so it is warned about here. The
            // `fail ""` sits inside the `try`.
            let m = self.mark();
            self.spacing();
            let paren = self.peek() == Some('(');
            self.reset(m);
            if let (true, Some((l, r))) = (paren, leading_dollar) {
                self.problem_at(
                    l,
                    r,
                    Severity::ErrorC,
                    1066,
                    "Don't use $ on the left side of assignments.",
                );
            }
            return self.fail_recoverable("");
        }
        Ok((name, indices, op_start, mode))
    }

    /// `readAssignmentOp`.
    fn read_assignment_op(&mut self) -> PResult<AssignmentMode> {
        // `readAssignmentOp` opens with `unexpecting "===" (string "===")`:
        // `a===b` is probably ascii-art, so it is a command name rather than an
        // assignment. The message lands past the three characters read.
        if self.string_peek("===") {
            self.fail_past(3, "Unexpected ===");
            return Err(());
        }
        // += or =
        if self.string("+=").is_ok() {
            Ok(AssignmentMode::Append)
        } else if self.char('=').is_ok() {
            Ok(AssignmentMode::Assign)
        } else {
            Err(())
        }
    }

    pub(super) fn empty_literal_word(&mut self) -> Token {
        let p = self.pos();
        let lit_id = self.next_id_between(p, p);
        let lit = Token::new(lit_id, InnerToken::T_Literal(String::new()));
        let wid = self.next_id_between(p, p);
        Token::new(wid, InnerToken::T_NormalWord(vec![lit]))
    }

    pub(super) async fn read_array(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::ArrayAssignment, async |p, stk| {
            p.read_array_body(stk).await
        })
        .await
    }

    async fn read_array_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        let opening = self.pos();
        self.char('(')?;
        if self.peek() == Some('(') {
            self.problem_at(
                opening,
                opening,
                Severity::ErrorC,
                1116,
                "Missing $ on a $((..)) expression? (or use ( ( for arrays).",
            );
        }
        let mut elems = Vec::new();
        loop {
            self.allspacing(stk).await;
            if self.peek() == Some(')') || self.peek().is_none() {
                break;
            }
            // readIndexed: `[idx]...=value` -> T_IndexedElement
            if self.peek() == Some('[') {
                let em = self.mark();
                let estart = self.pos();
                let mut indices = Vec::new();
                while self.peek() == Some('[') {
                    match self.read_array_index(stk).await {
                        Ok(i) => indices.push(i),
                        Err(()) => break,
                    }
                }
                if !indices.is_empty() && self.char('=').is_ok() {
                    // `value <- readRegular <|> nothing`, and readRegular is
                    // itself `readArray <|> readNormalWord`.
                    let value = if self.peek() == Some('(') {
                        // `readArray <|> readNormalWord`, and past the `(`
                        // neither that `<|>` nor the `<|> nothing` after it can
                        // recover.
                        stk.run(|stk| self.read_array(stk)).await?
                    } else {
                        let before = self.idx;
                        match self.read_normal_word(stk).await {
                            Ok(w) => w,
                            // `<|> nothing` is still an `<|>`: a value that
                            // failed after consuming -- `[]=` and a backtick
                            // that never closes -- is the element's failure
                            // and the array's, and it is that failure the
                            // parse reports rather than the missing `)`.
                            Err(()) if self.idx != before => return Err(()),
                            Err(()) => self.empty_literal_word(),
                        }
                    };
                    let eid = self.next_id_between(estart, self.pos());
                    elems.push(Token::new(
                        eid,
                        InnerToken::T_IndexedElement { indices, value },
                    ));
                    continue;
                }
                self.reset(em);
            }
            // `readRegular = readArray <|> readNormalWord`: an element may
            // itself be an array, as in `a=(1 [2]=(3 4))`.
            if self.peek() == Some('(') {
                elems.push(stk.run(|stk| self.read_array(stk)).await?);
                continue;
            }
            // `reluctantlyTill`'s trailing `<|> return []` ends the list on a
            // failed element, but `<|>` cannot take over from a failure that
            // consumed input: that one propagates out of `readArray` and ends
            // the parse, so the error reported is the element's own rather
            // than the missing `)` below.
            let before = self.idx;
            match self.read_normal_word(stk).await {
                Ok(w) => elems.push(w),
                Err(()) if self.idx == before => break,
                Err(()) => return Err(()),
            }
        }
        if self.char(')').is_err() {
            return self.fail_with("Expected ) to close array assignment");
        }
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_Array(elems)))
    }

    // redirections

    /// `many readIoRedirect`, which stops on an attempt that declined without
    /// reading anything and fails on one that read something first: `(x)<` and
    /// then a `)` is a redirection with no target, and that is the whole
    /// command's failure rather than the end of its redirection list.
    pub(super) async fn read_redirect_list(&mut self, stk: &mut Stk) -> PResult<Vec<Token>> {
        let mut out = Vec::new();
        loop {
            let before = self.idx;
            if let Ok(r) = self.read_io_redirect(stk).await {
                out.push(r);
                // `readIoRedirect` ends with `spacing`, so the next attempt
                // begins at the next token and the gap is not given back
                // when it declines: `{o;}>/` and a tab and a word still get
                // SC1141 for the word.
                self.spacing();
            } else {
                if self.idx != before {
                    return Err(());
                }
                return Ok(out);
            }
        }
    }

    pub(super) async fn read_io_redirect(&mut self, stk: &mut Stk) -> PResult<Token> {
        let r = self.read_fd_redirect(stk).await;
        if r.is_ok() {
            self.skip_annotation_and_warn();
        }
        r
    }

    async fn read_fd_redirect(&mut self, stk: &mut Stk) -> PResult<Token> {
        let m = self.mark();
        let start = self.pos();
        let fd = self.read_io_source();
        // `op_start` is the position after the fd source, where the redirection
        // operator begins. Parser.hs captures `startSpan` for the inner redir
        // token (T_IoFile/T_IoDuplicate/T_HereString/T_HereDoc) here, *after*
        // `readIoSource` has consumed the fd, so a glued `1>2` anchors T_IoFile
        // (and thus SC2210) at the `>`, not the fd digit.
        let op_start = self.pos();
        // heredoc
        if self.peek() == Some('<') && self.peek_at(1) == Some('<') {
            let r = self
                .read_heredoc_or_herestring(stk, start, op_start, fd)
                .await;
            if r.is_err() {
                // The `<<` is consumed, so this is a here document whatever
                // follows: `read -ra a<<)` is a parse error, not a word.
                self.commit();
            }
            return r;
        }
        // dup: <& or >&
        // `readIoDuplicate` is a `try`, and its target is `digitsAndOrDash`:
        // digits with an optional dash, or a bare dash. With neither, this is
        // not a duplicate but a `>& file` / `<& file` redirect, which
        // `readIoFile` takes with `>&`/`<&` as the operator.
        if let Some(opc @ ('<' | '>')) = self.peek()
            && self.peek_at(1) == Some('&')
            && let Some((op_end, num)) = self.try_parse_dup_target()
        {
            let opid = self.next_id_between(op_start, op_end);
            let op_tok = Token::new(
                opid,
                if opc == '<' {
                    InnerToken::T_LESSAND
                } else {
                    InnerToken::T_GREATAND
                },
            );
            let dup_id = self.next_id_between(op_start, self.pos());
            let dup = Token::new(dup_id, InnerToken::T_IoDuplicate { op: op_tok, num });
            let id = self.next_id_between(start, self.pos());
            return Ok(Token::new(id, InnerToken::T_FdRedirect { fd, target: dup }));
        }
        // `readIoFile = called "redirection"`, so a redirection operator left
        // without a filename is reported as one — and, having consumed the
        // operator, it is not something the caller can back out of.
        let (os, fdc, st) = (op_start, fd, start);
        let om = self.mark();
        let r = self
            .called(stk, Construct::Redirection, async move |p, stk| {
                let op_tok = p.read_io_file_op(os).ok_or(())?;
                p.spacing();
                let file = p.read_normal_word(stk).await?;
                let iofile_id = p.next_id_between(os, p.pos());
                let iofile = Token::new(iofile_id, InnerToken::T_IoFile { op: op_tok, file });
                let id = p.next_id_between(st, p.pos());
                Ok(Token::new(
                    id,
                    InnerToken::T_FdRedirect {
                        fd: fdc,
                        target: iofile,
                    },
                ))
            })
            .await;
        if r.is_err() {
            if self.idx == om.idx {
                // `readIoSource` is a `try`, so the fd source rolls back when
                // no redirection operator follows it.
                self.reset(m);
            } else {
                // The operator was consumed, so neither the `<|>` in
                // `readIoRedirect` nor the `many`/`many1` around it can
                // recover: the parse is over.
                self.commit();
            }
        }
        r
    }

    /// `readIoDuplicate`'s operator, a `tryToken` that takes the spacing after
    /// it, then `readIoVariable <|> digitsAndOrDash`, all in one `try`: where
    /// the operator ends and the target, or nothing read.
    fn try_parse_dup_target(&mut self) -> Option<(Position, String)> {
        let m = self.mark();
        self.bump();
        self.bump();
        let op_end = self.pos();
        self.spacing();
        if let Some(var) = self.read_io_variable() {
            return Some((op_end, var));
        }
        let mut target = String::new();
        while let Some(c) = self.peek().filter(char::is_ascii_digit) {
            target.push(c);
            self.bump();
        }
        if self.peek() == Some('-') {
            target.push('-');
            self.bump();
        }
        if target.is_empty() {
            self.reset(m);
            return None;
        }
        Some((op_end, target))
    }

    /// `readIoVariable = try $ char '{' >> readVariableName >> char '}'`.
    fn read_io_variable(&mut self) -> Option<String> {
        let m = self.mark();
        if self.char('{').is_ok()
            && let Ok(name) = self.read_variable_name()
            && self.char('}').is_ok()
        {
            return Some(format!("{{{name}}}"));
        }
        self.reset(m);
        None
    }

    /// `readIoSource`: the fd number, `{var}` or `&` in front of a
    /// redirection operator.
    fn read_io_source(&mut self) -> String {
        // optional fd number or {var}
        let mut fd = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                fd.push(c);
                self.bump();
            } else {
                break;
            }
        }
        // `{varname}` file-descriptor variable, only when directly followed by a
        // redirection operator (otherwise it's a brace group / word).
        if fd.is_empty() && self.peek() == Some('{') {
            let fdmark = self.mark();
            if let Some(var) = self.read_io_variable() {
                if matches!(self.peek(), Some('<' | '>')) {
                    fd = var;
                } else {
                    self.fail_implicitly();
                    self.reset(fdmark);
                }
            }
        }
        // `&>` / `&>>` combined redirect: `readIoSource` accepts `&` as the
        // source when it is immediately followed by a redirection operator
        // (`lookAhead $ readIoFileOp <|> string "<<"`). Consume the `&` here so
        // the following operator (`>`/`>>`/`<`/`<<`/...) is parsed as the
        // redirection, matching Parser.hs (`ls &> bar`, `ls &>> bar`).
        if fd.is_empty() && self.peek() == Some('&') {
            if matches!(self.peek_at(1), Some('<' | '>')) && self.peek_at(2) == Some('(') {
                // `redirToken` ends with `notFollowedBy2 (char '(')`, which
                // reads the `(` before it fails: `&>(` is no redirection, and
                // the failure sits past all three characters.
                self.fail_past(3, "Unexpected ");
            } else if matches!(self.peek_at(1), Some('<' | '>')) {
                self.bump(); // &
                fd = "&".to_string();
            } else {
                // `string "&"` consumes before the `lookAhead` turns the source
                // down, and in Parsec an error outlives the `try` that rewinds
                // the input -- so a `&` that starts no redirection still leaves
                // a failure recorded from past itself, which is the position a
                // doomed parse then reports.
                let m = self.mark();
                self.bump();
                self.fail_implicitly();
                self.reset(m);
            }
        }
        fd
    }

    pub(super) fn read_io_file_op(&mut self, start: Position) -> Option<Token> {
        let (inner, len): (InnerToken, usize) = match (self.peek(), self.peek_at(1)) {
            (Some('>'), Some('>')) => (InnerToken::T_DGREAT, 2),
            (Some('<'), Some('>')) => (InnerToken::T_LESSGREAT, 2),
            (Some('>'), Some('&')) => (InnerToken::T_GREATAND, 2),
            (Some('<'), Some('&')) => (InnerToken::T_LESSAND, 2),
            (Some('>'), Some('|')) => (InnerToken::T_CLOBBER, 2),
            // `redirToken` ends with `notFollowedBy2 (char '(')`, so `<(`/`>(`
            // stay whole for `readProcSub` to take as a word.
            (Some('<' | '>'), Some('(')) => return None,
            (Some('<'), _) => (InnerToken::T_Less, 1),
            (Some('>'), _) => (InnerToken::T_Greater, 1),
            _ => return None,
        };
        for _ in 0..len {
            self.bump();
        }
        let id = self.next_id_between(start, self.pos());
        Some(Token::new(id, inner))
    }

    pub(super) async fn read_heredoc_or_herestring(
        &mut self,
        stk: &mut Stk,
        start: Position,
        op_start: Position,
        fd: String,
    ) -> PResult<Token> {
        if !self.string_peek("<<") {
            return Err(());
        }
        if self.string_peek("<<<") {
            return self
                .called(stk, Construct::HereString, async |p, stk| {
                    p.read_here_string(stk, start, op_start, fd).await
                })
                .await;
        }
        self.called(stk, Construct::HereDocument, async |p, stk| {
            p.read_here_doc(stk, start, op_start, fd).await
        })
        .await
    }

    async fn read_here_string(
        &mut self,
        stk: &mut Stk,
        start: Position,
        op_start: Position,
        fd: String,
    ) -> PResult<Token> {
        self.string("<<<")?;
        // here string: `readHereString` spans just `<<<` (id captured before
        // the word is read).
        let hs_id = self.next_id_between(op_start, self.pos());
        self.spacing();
        let word = self.read_normal_word(stk).await?;
        let hs = Token::new(hs_id, InnerToken::T_HereString(word));
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_FdRedirect { fd, target: hs }))
    }

    async fn read_here_doc(
        &mut self,
        stk: &mut Stk,
        start: Position,
        _op_start: Position,
        fd: String,
    ) -> PResult<Token> {
        self.string("<<")?;
        let dashed = if self.char('-').is_ok() {
            Dashed::Dashed
        } else {
            Dashed::Undashed
        };
        let sp = self.spacing();
        // `optional $ try . lookAhead $ char '('`: `<<(cmd)` is a process
        // substitution with a space missing, not a here document.
        if self.peek() == Some('(') {
            self.problem_at(
                start,
                start,
                Severity::ErrorC,
                1038,
                &format!("Shells are space sensitive. Use '< <(cmd)', not '<<{sp}(cmd)'."),
            );
        }
        // delimiter (may be quoted). `readHereDoc` captures `startSpan` here,
        // *after* `<<`/`-`/spacing, so T_HereDoc spans only the end token.
        let delim_start = self.pos();
        let Ok(word) = self.read_heredoc_delim(stk).await else {
            self.blame_quote_in_a_here_document_word();
            return Err(());
        };
        let (delim, quoted) = unquote_here_delim(&word);
        // Body is read lazily at next newline; for the slice, capture nothing now
        // and register a pending heredoc.
        let hd_id = self.next_id_between(delim_start, self.pos());
        self.pending_heredocs.push(PendingHereDoc {
            dashed,
            quoted,
            delim: delim.clone(),
            can_end: true,
            end_in_the_shell: end_in_the_shell(&word, self.has_dollar_quotes()),
            id: hd_id,
            contexts: self.contexts.clone(),
            ann_contexts: self.ann_contexts.clone(),
        });
        let hd = Token::new(
            hd_id,
            InnerToken::T_HereDoc {
                dashed,
                quoted,
                delim,
                body: Vec::new(),
            },
        );
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_FdRedirect { fd, target: hd }))
    }

    /// `readToken`: the end token is the raw text of whatever `readNormalWord`
    /// accepts, with its diagnostics forgotten, plus a trailing CR if there is
    /// one -- a here document really does work with CRLF, because the CR ends
    /// up part of the token.
    pub(super) async fn read_heredoc_delim(&mut self, stk: &mut Stk) -> PResult<String> {
        let mut str = self
            .read_string_for_parser(stk, async |p, stk| {
                p.read_normal_word(stk).await.map(|_| ())
            })
            .await?;
        if self.carriage_return().is_ok() {
            str.push('\r');
        }
        Ok(str)
    }

    /// Gives the here document whose body starts here the end token of the shell, where a line is
    /// that token or where upstream ends the document at another line. The end token of upstream
    /// keeps the quotes of a word like `'a'b`, which the shell removes. Where neither token ends
    /// the document, upstream's stays, for the messages. See PARITY-NOTES.md,
    /// `upstream-false-parse-error`.
    fn end_here_doc_as_the_shell_does(&mut self, hd: &mut PendingHereDoc) {
        let end = &hd.end_in_the_shell;
        let is_refused = self.reading_of_the_shell.is_refused();
        if is_refused && self.end_of_upstream == EndOfUpstream::AsInTheShell
            || end.can_be_a_line && end.token == hd.delim
        {
            return;
        }
        let mut ends_for_upstream = false;
        let mut ends_for_the_shell = false;
        for line in self.input[self.idx..].split(|character| *character == '\n') {
            let line: String = line.iter().collect();
            let unindented = match hd.dashed {
                Dashed::Dashed => line.trim_start_matches('\t'),
                Dashed::Undashed => &line,
            };
            ends_for_the_shell = end.can_be_a_line && unindented == end.token;
            if ends_for_the_shell {
                break;
            }
            ends_for_upstream |=
                split_here_doc_end(&line, &hd.delim).is_some_and(|(leading, _, trailer)| {
                    trailer.is_empty() && is_here_doc_indent(leading, hd.dashed)
                });
        }
        if !ends_for_the_shell && !ends_for_upstream {
            return;
        }
        if !is_refused {
            self.reading_of_the_shell = ReadingOfTheShell::Taken;
        }
        if ends_for_upstream {
            self.end_of_upstream = EndOfUpstream::InABody;
        }
        hd.delim.clone_from(&end.token);
        hd.quoted = end.quoted;
        hd.can_end = end.can_be_a_line;
    }

    pub(super) async fn read_pending_heredocs(&mut self, stk: &mut Stk) -> PResult<()> {
        // Past a commitment the parse is over in Parsec: a `<<` read after
        // the failure that ended it (`e<;<<x`) has no body to look for, and
        // reports nothing.
        if self.pending_heredocs.is_empty() || self.committed {
            return Ok(());
        }
        let pending: Vec<PendingHereDoc> = std::mem::take(&mut self.pending_heredocs);
        for mut hd in pending {
            self.end_here_doc_as_the_shell_does(&mut hd);
            // `swapContext`: the body is read long after the redirection was
            // parsed, so the diagnostics name the `<<` and what contained it.
            let outer = std::mem::replace(&mut self.contexts, hd.contexts.clone());
            let outer_disabled = std::mem::replace(&mut self.ann_contexts, hd.ann_contexts.clone());
            let from = self.idx;
            let r = self.read_pending_here_doc(stk, &hd).await;
            // `parsecBracket` restores the outer stack unless the body both
            // failed and consumed: an unterminated document with no lines at
            // all leaves nothing behind to name.
            if r.is_ok() || self.idx == from {
                self.contexts.clone_from(&outer);
                self.ann_contexts = outer_disabled;
                // The restore happens before the failure reaches the top, so
                // the report names the restored stack.
                if self.frozen_contexts.as_ref() == Some(&hd.contexts) {
                    self.frozen_contexts = Some(outer);
                }
            }
            r?;
        }
        Ok(())
    }

    async fn read_pending_here_doc(&mut self, stk: &mut Stk, hd: &PendingHereDoc) -> PResult<()> {
        {
            // `docStartPos`: the position of the first byte of the body (this is
            // invoked right after the `<<EOF` line's newline).
            let doc_start = self.pos();
            let (terminated, was_warned, lines, near_miss) = self.read_doc_lines(hd);
            let doc_end = self.pos();
            let body: String = lines.iter().flat_map(|l| [l.as_str(), "\n"]).collect();
            if !terminated {
                if !was_warned {
                    self.debug_here_doc(hd, &body);
                }
                // Reached from `linefeed`, deep inside `spacing`: in Parsec the
                // consuming failure propagates straight out of `readScript`,
                // with nothing above it able to recover.
                // Record the failure before committing: the commitment is what
                // makes it the last word, so it must not suppress its own
                // message.
                let r: PResult<()> = self.fail_with("Here document was not correctly terminated");
                let start = hd
                    .contexts
                    .back()
                    .map_or(doc_start, |here_document| here_document.pos);
                self.blame_here_document(
                    start,
                    &hd.end_in_the_shell.token,
                    near_miss,
                    &hd.contexts,
                    &lines,
                    hd.dashed,
                );
                self.commit();
                return r;
            }
            // `parseHereData`: a quoted delimiter keeps the body verbatim as one
            // literal; an unquoted delimiter sub-parses the body for expansions
            // (`$(..)`, `` `..` ``, `${..}`, `$var`) exactly like a double-quoted
            // string, so stdin-consumer detection sees them.
            let tokens = match hd.quoted {
                Quoted::Quoted => {
                    let lit_id = self.next_id_between(doc_start, doc_end);
                    vec![Token::new(lit_id, InnerToken::T_Literal(body))]
                }
                Quoted::Unquoted => self.read_here_data(stk, &body, &doc_start).await?,
            };
            self.heredoc_bodies.push(HereDocBody {
                id: hd.id,
                quoted: hd.quoted,
                delim: hd.delim.clone(),
                tokens,
            });
        }
        Ok(())
    }

    /// `readDocLines`: the body lines up to the end token, with whether it was
    /// found and whether a near-miss was already explained.
    /// The last value is the first near-miss.
    fn read_doc_lines(
        &mut self,
        hd: &PendingHereDoc,
    ) -> (bool, bool, Vec<String>, Option<(Position, Position)>) {
        let mut lines = Vec::new();
        let mut warned = false;
        let mut near_miss = None;
        loop {
            let line_pos = self.pos();
            let mut line = String::new();
            while let Some(c) = self.peek() {
                if c == '\n' {
                    break;
                }
                self.bump();
                line.push(c);
            }
            let line_end = self.pos();
            // `rawLine` takes the line feed with the line, and `isEof` is asked
            // afterwards: the empty remainder past the last line feed is not a
            // line of its own, so a `<<""` whose body ends with one is still
            // unterminated.
            let _ = self.char('\n');
            let at_eof = self.eof();
            let (is_end, was_warned) = self.check_here_doc_end(hd, &line, &line_pos);
            warned = warned || was_warned;
            if is_end {
                return (true, warned, lines, near_miss);
            }
            if was_warned {
                near_miss.get_or_insert((line_pos, line_end));
            }
            lines.push(line);
            if at_eof {
                return (false, warned, lines, near_miss);
            }
        }
    }

    /// `checkEnd`: is this line the end token, and if it only looks like it,
    /// say why it isn't.
    fn check_here_doc_end(
        &mut self,
        hd: &PendingHereDoc,
        line: &str,
        line_pos: &Position,
    ) -> (bool, bool) {
        let split = split_here_doc_end(line, &hd.delim).filter(|_| hd.can_end);
        let Some((leading, trailing, trailer)) = split else {
            return (false, false);
        };

        let leading_spaces_are_tabs = leading.chars().all(|c| c == '\t');
        let leader_is_ok = is_here_doc_indent(leading, hd.dashed);
        if leader_is_ok && trailing.is_empty() && trailer.is_empty() {
            return (true, false);
        }

        // A tab in front of the place takes its columns, as in Parsec.
        let col = |offset: usize| line.chars().take(offset).fold(*line_pos, past);
        let trailing_pos = col(leading.len() + hd.delim.chars().count());
        let trailer_pos = col(leading.len() + hd.delim.chars().count() + trailing.len());
        let mut ppt = |pos: Position, code: i64, msg: &str| {
            // `ppt` is `parseProblemAt`, which checks `shouldIgnoreCode`: a
            // `disable=` in front of the command covers this.
            if self.code_is_disabled(code) {
                return;
            }
            self.problems.push(ParseNote {
                start: self.file_pos(pos),
                end: self.file_pos(pos),
                severity: Severity::ErrorC,
                code,
                message: msg.to_string(),
            });
        };
        match trailer.chars().next() {
            Some(')') => {
                ppt(
                    trailer_pos,
                    1119,
                    "Add a linefeed between end token and terminating ')'.",
                );
                (false, true)
            }
            Some('#') => {
                ppt(
                    trailer_pos,
                    1120,
                    "No comments allowed after here-doc token. Comment the next line instead.",
                );
                (false, true)
            }
            Some(c) if ";>|&".contains(c) => {
                ppt(
                    trailer_pos,
                    1121,
                    "Add ;/& terminators (and other syntax) on the line with the <<, not here.",
                );
                (false, true)
            }
            Some(_) if !trailing.is_empty() => {
                ppt(
                    trailer_pos,
                    1122,
                    "Nothing allowed after end token. To continue a command, put it on the line with the <<.",
                );
                (false, true)
            }
            None if !trailing.is_empty() && leader_is_ok => {
                ppt(
                    trailing_pos,
                    1118,
                    "Delete whitespace after the here-doc end token.",
                );
                // Taken as the end anyway, as ShellCheck does.
                (true, true)
            }
            None if hd.dashed == Dashed::Undashed && !leading.is_empty() => {
                ppt(
                    col(0),
                    1039,
                    "Remove indentation before end token (or use <<- and indent with tabs).",
                );
                (false, true)
            }
            None if hd.dashed == Dashed::Dashed && !leading_spaces_are_tabs => {
                ppt(
                    col(0),
                    1040,
                    "When using <<-, you can only indent with tabs.",
                );
                (false, true)
            }
            // `Some`: the end token is only a prefix of this line's first word.
            Some(_) | None => (false, false),
        }
    }

    /// `debugHereDoc`: the end token was never found, so guess at why.
    fn debug_here_doc(&mut self, hd: &PendingHereDoc, doc: &str) {
        let (start, end) = self.span_for(hd.id);
        // `parseProblemAtId`, so a `disable=` in scope at the `<<` -- the
        // scope this body is read in -- silences these like any problem.
        let mut at_token = |code: i64, msg: String| {
            self.problem_at(start, end, Severity::ErrorC, code, &msg);
        };
        // The containment tests use the raw text; only the messages are escaped.
        let token = &hd.delim;
        let tok = ast_lib::e4m(token);
        let doc = if hd.can_end { doc } else { "" };
        if doc.contains(token.as_str()) {
            at_token(
                1041,
                format!("Found '{tok}' further down, but not on a separate line."),
            );
            // Haskell's `lines` keeps a trailing CR; Rust's `str::lines` strips
            // it, and the CR is exactly what makes a close match not a match.
            for line in haskell_lines(doc) {
                if line.contains(token.as_str()) {
                    at_token(
                        1042,
                        format!(
                            "Close matches include '{}' (!= '{tok}').",
                            ast_lib::e4m(line)
                        ),
                    );
                }
            }
        } else if doc.to_lowercase().contains(&token.to_lowercase()) {
            at_token(
                1043,
                format!("Found {tok} further down, but with wrong casing."),
            );
        } else {
            at_token(
                1044,
                format!("Couldn't find end token `{tok}' in the here document."),
            );
        }
    }

    /// `readHereData` (Parser.hs): sub-parse an unquoted here-doc body into the
    /// same token stream a double-quoted string produces (literals, dollar
    /// expansions, backtick command substitutions), with `"` and other
    /// non-`` `$\ `` characters kept literal via `readHereLiteral`.
    pub(super) async fn read_here_data(
        &mut self,
        stk: &mut Stk,
        body: &str,
        start: &Position,
    ) -> PResult<Vec<Token>> {
        let mut sub = self.sub_parser(body, start);
        sub.nested_text = Some(NestedText::HereDocument);
        let r = sub.read_here_data_parts(stk).await;
        let failed = sub.has_committed_failure();
        // The stack the sub-parse reports from: the one it froze when it
        // committed, or the live one if nothing did.
        let contexts = sub
            .frozen_contexts
            .clone()
            .unwrap_or_else(|| sub.contexts.clone());
        let result = if failed { Err(()) } else { r };
        let failure = sub.failure.clone();
        let syntax_error = if result.is_err() {
            sub.failure_as_syntax_error(stk).await
        } else {
            None
        };
        let annotations = sub.ann_contexts.clone();
        self.merge_sub(sub);
        if let Ok(parts) = result {
            Ok(parts)
        } else {
            // A plain `subParse`, not `tryWithErrors`: the failure comes
            // straight back out, and the contexts it was left in -- the
            // here document's own among them -- are what gets reported.
            self.contexts.clone_from(&contexts);
            self.ann_contexts = annotations;
            self.failure =
                failure.map(|failure| Failure {
                    origin: FailureOrigin::SubParse(syntax_error.map(|error| {
                        Box::new(error.in_nested_text(
                            Some(NestedText::HereDocument),
                            self.parse_shell_type(),
                        ))
                    })),
                    ..failure
                });
            self.commit();
            self.frozen_contexts = Some(contexts);
            Err(())
        }
    }

    /// `many $ doubleQuotedPart <|> readHereLiteral`, on the body's own input.
    async fn read_here_data_parts(&mut self, stk: &mut Stk) -> PResult<Vec<Token>> {
        let mut parts = Vec::new();
        loop {
            let before = self.idx;
            if let Ok(t) = self.read_here_data_part(stk).await {
                parts.push(t);
            } else {
                // `many`: an alternative that consumed before failing takes
                // the here document down with it.
                if self.idx != before {
                    return Err(());
                }
                return Ok(parts);
            }
        }
    }

    /// `doubleQuotedPart <|> readHereLiteral`: outside a double quote, a `"` and
    /// the ordinary text around it are literal too.
    async fn read_here_data_part(&mut self, stk: &mut Stk) -> PResult<Token> {
        let m = self.mark();
        match self.read_double_quoted_part(stk).await {
            Ok(t) => return Ok(t),
            Err(()) => {
                if self.idx != m.idx {
                    return Err(());
                }
            }
        }
        self.read_here_literal()
    }

    /// `readHereLiteral`: a run of characters that are not `` ` ``, `$` or `\`.
    pub(super) fn read_here_literal(&mut self) -> PResult<Token> {
        let start = self.pos();
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if c == '`' || c == '$' || c == '\\' {
                break;
            }
            self.bump();
            s.push(c);
        }
        if s.is_empty() {
            return Err(());
        }
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_Literal(s)))
    }

    // script entry

    /// `isValidShell` (Parser.hs readScriptFile): `Just true` for a recognized
    /// good shell, `Just false` for a known-unsupported one, `None` otherwise.
    /// `verifyEof`: input the grammar could not consume is *reported*, not
    /// fatal — ShellCheck keeps the tree it managed to build and still
    /// analyses it, which is why `r=\$(` yields SC1036/SC1088 alongside its
    /// ordinary warnings instead of a parse failure.
    pub(super) async fn verify_eof(&mut self, stk: &mut Stk) {
        let p = self.pos();
        let (code, message) = if self.peek() == Some('(') {
            (1088, "Parsing stopped here. Invalid use of parentheses?")
        } else if self.at_keyword(stk).await {
            (
                1089,
                "Parsing stopped here. Is this keyword correctly matched up?",
            )
        } else {
            (
                1070,
                "Parsing stopped here. Mismatched keywords or invalid parentheses?",
            )
        };
        self.outcome = self.outcome.max(super::Outcome::Refused);
        self.problem_at(p, p, Severity::ErrorC, code, message);
        if self.needs_error(Some(code)) {
            let error = self.unread_rest(stk, code).await;
            self.syntax_errors.extend(error);
        }
    }

    /// `readKeyword`: the tokens that close a compound command.
    async fn at_keyword(&mut self, stk: &mut Stk) -> bool {
        const WORDS: [&str; 7] = ["then", "else", "elif", "fi", "do", "done", "esac"];
        for k in WORDS {
            if self.keyword_ahead(stk, k).await {
                return true;
            }
        }
        matches!(self.peek(), Some('}' | ')'))
            || (self.peek() == Some(';') && self.peek_at(1) == Some(';'))
    }

    pub(super) fn is_valid_shell(s: &str) -> Option<bool> {
        const GOOD: &[&str] = &[
            "sh",
            "ash",
            "dash",
            "busybox sh",
            "bash",
            "bats",
            "ksh",
            "oksh",
        ];
        const BAD: &[&str] = &[
            "awk", "csh", "expect", "fish", "perl", "python", "python3", "ruby", "tcsh", "zsh",
        ];
        let good = s.is_empty() || GOOD.iter().any(|g| s.starts_with(g));
        let bad = BAD.iter().any(|b| s.starts_with(b));
        if good {
            Some(true)
        } else if bad {
            Some(false)
        } else {
            None
        }
    }

    /// `verifyShebang`. Reports an interpreter at the start of the file that
    /// ShellCheck does not support or does not recognise. Returns whether
    /// ShellCheck does not support the shell. The caller then skips the body.
    fn verify_shebang(&mut self, start: &Position, shebang: &Token) -> bool {
        let InnerToken::T_Literal(sb) = &*shebang.inner else {
            return false;
        };
        let exe = ast_lib::executable_from_shebang(sb);
        let verdict = if crate::dialect::Dialect::from_name(&exe)
            .is_some_and(crate::dialect::Dialect::is_added)
        {
            Some(true)
        } else {
            Self::is_valid_shell(&exe)
        };
        match verdict {
            Some(true) => false,
            Some(false) => {
                self.problem_at(
                    *start,
                    *start,
                    Severity::ErrorC,
                    1071,
                    "ShellCheck only supports sh/bash/dash/ksh/'busybox sh' scripts. Sorry!",
                );
                true
            }
            None => {
                self.problem_at(
                    *start,
                    *start,
                    Severity::ErrorC,
                    1008,
                    "This shebang was unrecognized. ShellCheck only supports sh/bash/dash/ksh/'busybox sh'. Add a 'shell' directive to specify.",
                );
                false
            }
        }
    }

    pub(super) async fn read_script_file(&mut self, stk: &mut Stk) -> Option<Token> {
        let start = self.pos();
        let rc_annotations = std::mem::take(&mut self.rc_annotations);
        self.push_disables(&rc_annotations);
        let has_bom = self.string("\u{FEFF}").is_ok();
        let shebang = self.read_shebang().unwrap_or_else(|| self.empty_literal());
        self.allspacing(stk).await;
        // File-wide shellcheck directives after the shebang.
        let (file_annotations, _) = self.read_annotations(stk).await;
        self.allspacing(stk).await;
        // The parse failed before `withAnnotations`, so no directive of the
        // file covers the error.
        if self.committed {
            return None;
        }
        // `withAnnotations fileAnnotations` wraps the whole file, so these
        // never go out of scope again.
        self.push_disables(&file_annotations);
        if has_bom {
            self.problem_at(
                start,
                start,
                Severity::ErrorC,
                1082,
                "This file has a UTF-8 BOM. Remove it with: LC_CTYPE=C sed '1s/^...//' < yourscript .",
            );
        }

        let annotations: Vec<Annotation> =
            file_annotations.into_iter().chain(rc_annotations).collect();

        // `verifyShebang` (Parser.hs readScriptFile): warn on an unrecognized
        // interpreter, unless a `# shellcheck shell=...` directive overrides the
        // shebang. Emitted at the start of the file, like `parseProblemAt pos`.
        let ignore_shebang = self.shell_flag_specified
            || annotations
                .iter()
                .any(|a| matches!(a, Annotation::ShellOverride(_)));

        // `parseShellType`: `--shell`, else the first `shell=` directive or
        // the shebang, else the file name, else Bash. A sourced file keeps
        // the dialect of the file that sources it.
        if self.script_file == super::ScriptFile::Checked {
            let (shell_override, filename_shell) = if self.shell_flag_specified {
                (self.shell_hint, None)
            } else {
                (None, self.shell_hint)
            };
            let executable = match &*shebang.inner {
                InnerToken::T_Literal(sb) => ast_lib::executable_from_shebang(sb),
                _ => String::new(),
            };
            self.parse_dialect = shell_override
                .or_else(|| crate::data::dialect_from_annotations(&annotations, &executable))
                .or(filename_shell)
                .unwrap_or(Dialect::Bash);
        }
        let unsupported_shell = !ignore_shebang && self.verify_shebang(&start, &shebang);

        // A shebang for a shell ShellCheck does not implement: the body is not
        // parsed at all (`many anyChar`), leaving a script whose only content
        // is the shebang, so the checks that look at the shebang still run and
        // nothing else does. Mirrors `readScriptFile`'s else branch, including
        // its dropping of the annotations.
        if unsupported_shell {
            while self.bump().is_some() {}
            let id = self.next_id_between(start, self.pos());
            return Some(Token::new(
                id,
                InnerToken::T_Script {
                    shebang,
                    commands: Vec::new(),
                },
            ));
        }

        let commands = self.read_compound_list(stk, true).await;
        self.read_pending_heredocs(stk).await.ok()?;
        // verify EOF: if not at end, it's a parse problem (SC1072-ish). For the
        // slice we record a generic problem but still return the tree.
        self.allspacing(stk).await;
        // `verifyEof` is only reached when the grammar ran to completion: if a
        // production already failed outright, that failure propagates out of
        // `readScriptFile` and this is never evaluated.
        if !self.eof() && !self.has_committed_failure() {
            self.verify_eof(stk).await;
        }
        let script_id = self.next_id_between(start, self.pos());
        let script = Token::new(script_id, InnerToken::T_Script { shebang, commands });
        let ann_id = self.next_id_between(start, self.pos());
        let root = Token::new(
            ann_id,
            InnerToken::T_Annotation {
                annotations,
                token: script,
            },
        );
        Some(root)
    }
}

/// `readSource`'s `getFile`: the argument naming the sourced file, honouring
/// `--` and `source -p PATH file`.
fn source_file_arg(args: &[Token]) -> Option<&Token> {
    let (first, rest) = args.split_first()?;
    match ast_lib::get_literal_string(first).as_deref() {
        Some("--") => rest.first(),
        Some("-p") => rest.get(1),
        _ => Some(first),
    }
}

/// `ASTLib.isStringExpansion`: an expansion that yields a string, as opposed to
/// an array or a glob.
fn is_string_expansion(t: &Token) -> bool {
    ast_lib::is_command_substitution(t)
        || match &*t.inner {
            InnerToken::T_DollarArithmetic(_) => true,
            InnerToken::T_DollarBraced { .. } => !crate::analyzer_lib::is_array_expansion(t),
            _ => false,
        }
}

/// `readSource`'s `stripDynamicPrefix`: a word whose single leading expansion is
/// the directory part, as in `$foo/bar` (but not `${foo}-dir/bar` or
/// `/foo/$file`), is looked for relative to the working directory instead.
fn strip_dynamic_prefix(word: &Token) -> Option<String> {
    let parts = ast_lib::get_word_parts(word);
    let (first, rest) = parts.split_first()?;
    if !is_string_expansion(first) {
        return None;
    }
    let rest_word = Token::new(
        Id(0),
        InnerToken::T_NormalWord(rest.iter().map(|t| (*t).clone()).collect()),
    );
    let str = ast_lib::get_literal_string(&rest_word)?;
    if !str.starts_with('/') {
        return None;
    }
    Some(format!(".{str}"))
}

/// Whether the word after `<<` has a quote outside its substitutions. The shell then
/// removes each quote of the word, and leaves the body of the document as it is. A
/// line continuation quotes nothing.
fn is_quoted_for_the_shell(word: &str) -> bool {
    let mut characters = word.chars().peekable();
    let mut closings = Vec::new();
    while let Some(character) = characters.next() {
        let next = characters.peek().copied();
        match (character, closings.last()) {
            ('\\', innermost) => {
                if innermost.is_none() && next != Some('\n') {
                    return true;
                }
                characters.next();
            }
            ('\'' | '"', None) => return true,
            (_, Some(closing)) if character == *closing => {
                closings.pop();
            }
            ('`', _) => closings.push('`'),
            ('\'' | '"', Some(_)) => {
                characters.by_ref().find(|quoted| *quoted == character);
            }
            ('$', _) if matches!(next, Some('(' | '{')) => {
                characters.next();
                closings.push(if next == Some('(') { ')' } else { '}' });
            }
            ('(', Some(')')) => closings.push(')'),
            _ => {}
        }
    }
    false
}

/// The word after `<<` as the shell compares it with each line.
fn end_in_the_shell(word: &str, has_dollar_quotes: bool) -> EndInTheShell {
    if !is_quoted_for_the_shell(word) {
        return EndInTheShell {
            token: word.replace("\\\n", ""),
            quoted: Quoted::Unquoted,
            can_be_a_line: true,
        };
    }
    let word: Vec<char> = word.chars().collect();
    let read = without_quotes(&word, has_dollar_quotes);
    EndInTheShell {
        token: read
            .iter()
            .map(|(character, _)| character.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect(),
        quoted: Quoted::Quoted,
        can_be_a_line: read.iter().all(|(character, _)| character.is_some()),
    }
}

/// `unquote`: a delimiter wrapped in matching quotes is quoted and loses them;
/// otherwise a backslash anywhere makes it quoted, and the backslashes go.
fn unquote_here_delim(s: &str) -> (String, Quoted) {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() < 2 {
        return (s.to_string(), Quoted::Unquoted);
    }
    let first = chars[0];
    let last = chars[chars.len() - 1];
    if first == last && (first == '"' || first == '\'') {
        return (chars[1..chars.len() - 1].iter().collect(), Quoted::Quoted);
    }
    if s.contains('\\') {
        return (s.chars().filter(|c| *c != '\\').collect(), Quoted::Quoted);
    }
    (s.to_string(), Quoted::Unquoted)
}

/// Whether an end token can stand after `leading`: tabs after `<<-`, and nothing after `<<`.
fn is_here_doc_indent(leading: &str, dashed: Dashed) -> bool {
    leading.is_empty() || dashed == Dashed::Dashed && leading.chars().all(|c| c == '\t')
}

/// `checkEnd`'s match of a here document line against its end token: the
/// blanks before the token, the blanks after it and the rest of the line.
fn split_here_doc_end<'a>(line: &'a str, delim: &str) -> Option<(&'a str, &'a str, &'a str)> {
    // `linewhitespace \`reluctantlyTill\` string endToken`: blanks, then the
    // token. Reluctant, so the blanks stop at the first position where the
    // token matches — an end token that itself starts with a space still
    // lines up. Anything else in front and this is an ordinary body line.
    let mut split = None;
    for (i, c) in line
        .char_indices()
        .chain(std::iter::once((line.len(), '\0')))
    {
        if line[i..].starts_with(delim) {
            split = Some(i);
            break;
        }
        if c != ' ' && c != '\t' {
            break;
        }
    }
    let split = split?;
    let leading = &line[..split];
    let after = &line[split + delim.len()..];
    let rest = after.trim_start_matches([' ', '\t']);
    let trailing = &after[..after.len() - rest.len()];
    Some((leading, trailing, rest))
}

/// Haskell's `lines`: split on `\n`, and no empty piece after a trailing one.
/// Unlike `str::lines` it leaves a `\r` where it found it.
fn haskell_lines(s: &str) -> impl Iterator<Item = &str> {
    let body = s.strip_suffix('\n').unwrap_or(s);
    let mut done = false;
    std::iter::from_fn(move || {
        if done {
            return None;
        }
        done = true;
        Some(body)
    })
    .flat_map(|b| b.split('\n'))
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::super::tests::is_not_ok;
    use super::super::tests::is_ok;
    use super::super::tests::is_warning;
    use super::*;

    async fn read_script(p: &mut Parser, stk: &mut Stk) -> PResult<Token> {
        p.read_script_file(stk).await.ok_or(())
    }

    fn read_shebang(p: &mut Parser) -> PResult<Token> {
        p.read_shebang().ok_or(())
    }

    async fn read_here_string(p: &mut Parser, stk: &mut Stk) -> PResult<Token> {
        let start = p.pos();
        p.read_here_string(stk, start, start, String::new()).await
    }

    #[test]
    fn prop_readSingleQuoted5() {
        assert!(is_warning(
            "foo='bar\ncow 'arg",
            Parser::read_simple_command
        ));
    }
    #[test]
    fn prop_readSingleQuoted6() {
        assert!(is_ok("foo='bar cow 'arg", Parser::read_simple_command));
    }

    #[test]
    fn prop_readBackTicked4() {
        assert!(is_ok("`echo foo\necho bar`", Parser::read_simple_command));
    }
    #[test]
    fn prop_readBackTicked5() {
        assert!(is_ok("echo `foo`bar", Parser::read_simple_command));
    }
    #[test]
    fn prop_readBackTicked6() {
        assert!(is_warning(
            "echo `foo\necho `bar",
            Parser::read_simple_command
        ));
    }
    #[test]
    fn prop_readBackTicked7() {
        assert!(is_ok("`#inline comment`", Parser::read_simple_command));
    }
    #[test]
    fn prop_readBackTicked8() {
        assert!(is_ok(
            "echo `#comment` \\\nbar baz",
            Parser::read_simple_command
        ));
    }

    #[test]
    fn prop_readDoubleQuoted4() {
        assert!(is_warning("\"foo\nbar\"foo", Parser::read_simple_command));
    }
    #[test]
    fn prop_readDoubleQuoted5() {
        assert!(is_ok("lol \"foo\nbar\" etc", Parser::read_simple_command));
    }
    #[test]
    fn prop_readDoubleQuoted6() {
        assert!(is_ok("echo \"${ ls; }\"", Parser::read_simple_command));
    }
    #[test]
    fn prop_readDoubleQuoted7() {
        assert!(is_ok("echo \"${ ls;}bar\"", Parser::read_simple_command));
    }

    #[test]
    fn prop_readArithmeticExpression() {
        assert!(is_ok("((a?b:c))", Parser::read_arithmetic_command));
    }

    #[test]
    fn prop_readCondition26() {
        assert!(is_ok("[[ foo ]]\\\n && bar", read_script));
    }

    #[test]
    fn prop_readHereDoc() {
        assert!(is_ok("cat << foo\nlol\ncow\nfoo", read_script));
    }
    #[test]
    fn prop_readHereDoc2() {
        assert!(is_not_ok("cat <<- EOF\n  cow\n  EOF", read_script));
    }
    #[test]
    fn prop_readHereDoc3() {
        assert!(is_ok("cat << foo\n$\"\nfoo", read_script));
    }
    #[test]
    fn prop_readHereDoc4() {
        assert!(is_not_ok("cat << foo\n`\nfoo", read_script));
    }
    #[test]
    fn prop_readHereDoc5() {
        assert!(is_ok("cat <<- !foo\nbar\n!foo", read_script));
    }
    #[test]
    fn prop_readHereDoc6() {
        assert!(is_ok("cat << foo\\ bar\ncow\nfoo bar", read_script));
    }
    #[test]
    fn prop_readHereDoc7() {
        assert!(is_ok("cat << foo\n\\$(f ())\nfoo", read_script));
    }
    #[test]
    fn prop_readHereDoc8() {
        assert!(is_ok("cat <<foo>>bar\netc\nfoo", read_script));
    }
    #[test]
    fn prop_readHereDoc9() {
        assert!(is_ok(
            "if true; then cat << foo; fi\nbar\nfoo\n",
            read_script
        ));
    }
    #[test]
    fn prop_readHereDoc10() {
        assert!(is_ok(
            "if true; then cat << foo << bar; fi\nfoo\nbar\n",
            read_script
        ));
    }
    #[test]
    fn prop_readHereDoc11() {
        assert!(is_ok("cat << foo $(\nfoo\n)lol\nfoo\n", read_script));
    }
    #[test]
    fn prop_readHereDoc12() {
        assert!(is_ok("cat << foo|cat\nbar\nfoo", read_script));
    }
    #[test]
    fn prop_readHereDoc13() {
        assert!(is_ok("cat <<'#!'\nHello World\n#!\necho Done", read_script));
    }
    #[test]
    fn prop_readHereDoc14() {
        assert!(is_warning("cat << foo\nbar\nfoo \n", read_script));
    }
    #[test]
    fn prop_readHereDoc15() {
        assert!(is_warning("cat <<foo\nbar\nfoo bar\nfoo", read_script));
    }
    #[test]
    fn prop_readHereDoc16() {
        assert!(is_ok("cat <<- ' foo'\nbar\n foo\n", read_script));
    }
    #[test]
    fn prop_readHereDoc17() {
        assert!(is_warning(
            "cat <<- ' foo'\nbar\n  foo\n foo\n",
            read_script
        ));
    }
    #[test]
    fn prop_readHereDoc18() {
        assert!(is_ok("cat <<'\"foo'\nbar\n\"foo\n", read_script));
    }
    #[test]
    fn prop_readHereDoc20() {
        assert!(is_warning("cat << foo\n  foo\n()\nfoo\n", read_script));
    }
    #[test]
    fn prop_readHereDoc21() {
        assert!(is_ok(
            "# shellcheck disable=SC1039\ncat << foo\n  foo\n()\nfoo\n",
            read_script
        ));
    }
    #[test]
    fn prop_readHereDoc22() {
        assert!(is_warning("cat << foo\r\ncow\r\nfoo\r\n", read_script));
    }
    #[test]
    fn prop_readHereDoc23() {
        assert!(is_not_ok("cat << foo \r\ncow\r\nfoo\r\n", read_script));
    }

    #[test]
    fn prop_readIoFile() {
        assert!(is_ok(">> \"$(date +%YYmmDD)\"", Parser::read_io_redirect));
    }

    #[test]
    fn prop_readIoRedirect() {
        assert!(is_ok("3>&2", Parser::read_io_redirect));
    }
    #[test]
    fn prop_readIoRedirect2() {
        assert!(is_ok("2> lol", Parser::read_io_redirect));
    }
    #[test]
    fn prop_readIoRedirect3() {
        assert!(is_ok("4>&-", Parser::read_io_redirect));
    }
    #[test]
    fn prop_readIoRedirect4() {
        assert!(is_ok("&> lol", Parser::read_io_redirect));
    }
    #[test]
    fn prop_readIoRedirect5() {
        assert!(is_ok("{foo}>&2", Parser::read_io_redirect));
    }
    #[test]
    fn prop_readIoRedirect6() {
        assert!(is_ok("{foo}<&-", Parser::read_io_redirect));
    }
    #[test]
    fn prop_readIoRedirect7() {
        assert!(is_ok("{foo}>&1-", Parser::read_io_redirect));
    }

    #[test]
    fn prop_readHereString() {
        assert!(is_ok("<<< \"Hello $world\"", read_here_string));
    }

    #[test]
    fn prop_readNewlineList1() {
        assert!(is_ok("&> /dev/null echo foo", read_script));
    }

    #[test]
    fn prop_readSeparator1() {
        assert!(is_warning("a &; b", read_script));
    }
    #[test]
    fn prop_readSeparator2() {
        assert!(is_ok("a & b", read_script));
    }
    #[test]
    fn prop_readSeparator3() {
        assert!(is_warning("a &amp; b", read_script));
    }
    #[test]
    fn prop_readSeparator4() {
        assert!(is_warning("a &gt; file; b", read_script));
    }
    #[test]
    fn prop_readSeparator5() {
        assert!(is_warning(
            "curl https://example.com/?foo=moo&bar=cow",
            read_script
        ));
    }

    #[test]
    fn prop_readSimpleCommand() {
        assert!(is_ok("echo test > file", Parser::read_simple_command));
    }
    #[test]
    fn prop_readSimpleCommand2() {
        assert!(is_ok("cmd &> file", Parser::read_simple_command));
    }
    #[test]
    fn prop_readSimpleCommand3() {
        assert!(is_ok("export foo=(bar baz)", Parser::read_simple_command));
    }
    #[test]
    fn prop_readSimpleCommand4() {
        assert!(is_ok("typeset -a foo=(lol)", Parser::read_simple_command));
    }
    #[test]
    fn prop_readSimpleCommand5() {
        assert!(is_ok(
            "time if true; then echo foo; fi",
            Parser::read_simple_command
        ));
    }
    #[test]
    fn prop_readSimpleCommand6() {
        assert!(is_ok("time -p ( ls -l; )", Parser::read_simple_command));
    }
    #[test]
    fn prop_readSimpleCommand7() {
        assert!(is_ok("\\ls", Parser::read_simple_command));
    }
    #[test]
    fn prop_readSimpleCommand7b() {
        assert!(is_ok("\\:", Parser::read_simple_command));
    }
    #[test]
    fn prop_readSimpleCommand8() {
        assert!(is_warning("// Lol", Parser::read_simple_command));
    }
    #[test]
    fn prop_readSimpleCommand9() {
        assert!(is_warning("/* Lolbert */", Parser::read_simple_command));
    }
    #[test]
    fn prop_readSimpleCommand10() {
        assert!(is_warning("/**** Lolbert */", Parser::read_simple_command));
    }
    #[test]
    fn prop_readSimpleCommand11() {
        assert!(is_ok("/\\* foo", Parser::read_simple_command));
    }
    #[test]
    fn prop_readSimpleCommand12() {
        assert!(is_warning("elsif foo", Parser::read_simple_command));
    }
    #[test]
    fn prop_readSimpleCommand13() {
        assert!(is_warning("ElseIf foo", Parser::read_simple_command));
    }
    #[test]
    fn prop_readSimpleCommand14() {
        assert!(is_warning("elseif[$i==2]", Parser::read_simple_command));
    }
    #[test]
    fn prop_readSimpleCommand15() {
        assert!(is_warning(
            "trap 'foo\"bar' INT",
            Parser::read_simple_command
        ));
    }
    #[test]
    fn prop_readSimpleCommand16() {
        assert!(is_ok(
            "builtin export foo=(bar baz)",
            Parser::read_simple_command
        ));
    }
    #[test]
    fn prop_readSimpleCommand17() {
        assert!(is_ok(
            "builtin declare -a foo=(bar baz)",
            Parser::read_simple_command
        ));
    }
    #[test]
    fn prop_readSimpleCommand18() {
        assert!(is_not_ok(
            "builtin echo foo=(bar baz)",
            Parser::read_simple_command
        ));
    }
    #[test]
    fn prop_readSimpleCommand19() {
        assert!(is_not_ok(
            "echo export foo=(bar baz)",
            Parser::read_simple_command
        ));
    }

    #[test]
    fn prop_readPipeline() {
        assert!(is_ok(
            "! cat /etc/issue | grep -i ubuntu",
            Parser::read_pipeline
        ));
    }
    #[test]
    fn prop_readPipeline2() {
        assert!(is_warning(
            "!cat /etc/issue | grep -i ubuntu",
            Parser::read_pipeline
        ));
    }
    #[test]
    fn prop_readPipeline3() {
        assert!(is_ok("for f; do :; done|cat", Parser::read_pipeline));
    }
    #[test]
    fn prop_readPipeline4() {
        assert!(is_ok("! ! true", Parser::read_pipeline));
    }
    #[test]
    fn prop_readPipeline5() {
        assert!(is_ok("true | ! true", Parser::read_pipeline));
    }

    #[test]
    fn prop_readAndOr() {
        assert!(is_ok("grep -i lol foo || exit 1", Parser::read_and_or));
    }
    #[test]
    fn prop_readAndOr1() {
        assert!(is_ok("# shellcheck disable=1\nfoo", Parser::read_and_or));
    }
    #[test]
    fn prop_readAndOr2() {
        assert!(is_ok(
            "# shellcheck disable=1\n# lol\n# shellcheck disable=3\nfoo",
            Parser::read_and_or
        ));
    }

    #[test]
    fn prop_readTerm() {
        assert!(is_ok("time ( foo; bar; )", async |p, stk| p
            .read_term(stk)
            .await
            .ok_or(())));
    }
    #[test]
    fn prop_readKshCoprocessAndOr() {
        let root =
            super::super::parse_script("-", "#!/bin/ksh\ntrue && echo data |& read -r -p record")
                .root
                .expect("parses");
        let InnerToken::T_Annotation { token, .. } = &*root.inner else {
            panic!("{root:?}");
        };
        let InnerToken::T_Script { commands, .. } = &*token.inner else {
            panic!("{token:?}");
        };
        assert_eq!(commands.len(), 2, "{commands:?}");
        assert!(
            matches!(&*commands[0].inner, InnerToken::T_KshCoprocess(t) if matches!(&*t.inner, InnerToken::T_AndIf { .. })),
            "{commands:?}"
        );
    }
    #[test]
    fn prop_readKshCoprocessBeforeClosingDelimiter() {
        assert!(is_ok("#!/bin/ksh\n{ true|& }", read_script));
    }

    #[test]
    fn prop_readCoProc1() {
        assert!(is_ok("coproc foo { echo bar; }", Parser::read_coproc));
    }
    #[test]
    fn prop_readCoProc2() {
        assert!(is_ok("coproc { echo bar; }", Parser::read_coproc));
    }
    #[test]
    fn prop_readCoProc3() {
        assert!(is_ok("coproc echo bar", Parser::read_coproc));
    }
    #[test]
    fn prop_readCoProc4() {
        assert!(is_ok("coproc a=b echo bar", Parser::read_coproc));
    }
    #[test]
    fn prop_readCoProc5() {
        assert!(is_ok("coproc 'foo' { echo bar; }", Parser::read_coproc));
    }
    #[test]
    fn prop_readCoProc6() {
        assert!(is_ok("coproc \"foo$$\" { echo bar; }", Parser::read_coproc));
    }
    #[test]
    fn prop_readCoProc7() {
        assert!(is_ok("coproc 'foo' ( echo bar )", Parser::read_coproc));
    }
    #[test]
    fn prop_readCoProc8() {
        assert!(is_ok(
            "coproc \"foo$$\" while true; do true; done",
            Parser::read_coproc
        ));
    }

    #[test]
    fn prop_readAssignmentWord() {
        assert!(is_ok("a=42", Parser::read_assignment_word));
    }
    #[test]
    fn prop_readAssignmentWord2() {
        assert!(is_ok("b=(1 2 3)", Parser::read_assignment_word));
    }
    #[test]
    fn prop_readAssignmentWord5() {
        assert!(is_ok("b+=lol", Parser::read_assignment_word));
    }
    #[test]
    fn prop_readAssignmentWord7() {
        assert!(is_ok("a[3$n'']=42", Parser::read_assignment_word));
    }
    #[test]
    fn prop_readAssignmentWord8() {
        assert!(is_ok("a[4''$(cat foo)]=42", Parser::read_assignment_word));
    }
    #[test]
    fn prop_readAssignmentWord9() {
        assert!(is_ok("IFS= ", Parser::read_assignment_word));
    }
    #[test]
    fn prop_readAssignmentWord9a() {
        assert!(is_ok("foo=", Parser::read_assignment_word));
    }
    #[test]
    fn prop_readAssignmentWord9b() {
        assert!(is_ok("foo=  ", Parser::read_assignment_word));
    }
    #[test]
    fn prop_readAssignmentWord9c() {
        assert!(is_ok("foo=  #bar", Parser::read_assignment_word));
    }
    #[test]
    fn prop_readAssignmentWord11() {
        assert!(is_ok(
            "foo=([a]=b [c] [d]= [e f )",
            Parser::read_assignment_word
        ));
    }
    #[test]
    fn prop_readAssignmentWord12() {
        assert!(is_ok(
            "a[b <<= 3 + c]='thing'",
            Parser::read_assignment_word
        ));
    }
    #[test]
    fn prop_readAssignmentWord13() {
        assert!(is_ok("var=( (1 2) (3 4) )", Parser::read_assignment_word));
    }
    #[test]
    fn prop_readAssignmentWord14() {
        assert!(is_ok("var=( 1 [2]=(3 4) )", Parser::read_assignment_word));
    }
    #[test]
    fn prop_readAssignmentWord15() {
        assert!(is_ok("var=(1 [2]=(3 4))", Parser::read_assignment_word));
    }

    #[test]
    fn prop_readShebang1() {
        assert!(is_ok("#!/bin/sh\n", async |p, _stk| read_shebang(p)));
    }
    #[test]
    fn prop_readShebang2() {
        assert!(is_warning("!# /bin/sh\n", async |p, _stk| read_shebang(p)));
    }
    #[test]
    fn prop_readShebang3() {
        assert!(is_not_ok("#shellcheck shell=/bin/sh\n", async |p, _stk| {
            read_shebang(p)
        }));
    }
    #[test]
    fn prop_readShebang4() {
        assert!(is_warning("! /bin/sh", async |p, _stk| read_shebang(p)));
    }
    #[test]
    fn prop_readShebang5() {
        assert!(is_warning("\n#!/bin/sh", async |p, _stk| read_shebang(p)));
    }
    #[test]
    fn prop_readShebang6() {
        assert!(is_warning(" # Copyright \n!#/bin/bash", async |p, _stk| {
            read_shebang(p)
        }));
    }
    #[test]
    fn prop_readShebang7() {
        assert!(is_not_ok(
            "# Copyright \nfoo\n#!/bin/bash",
            async |p, _stk| read_shebang(p)
        ));
    }
    #[test]
    fn prop_readShebang8() {
        assert!(is_warning("#  !/bin/bash\n", async |p, _stk| read_shebang(
            p
        )));
    }
    #[test]
    fn prop_readShebang9() {
        assert!(is_not_ok("#  !   Grave\n", async |p, _stk| read_shebang(p)));
    }
    #[test]
    fn prop_readShebang10() {
        assert!(is_warning(
            "# Copyright\n# ! /bin/bash\n",
            async |p, _stk| read_shebang(p)
        ));
    }
    #[test]
    fn prop_readShebang11() {
        assert!(is_not_ok(
            "# Some of the accent codes:\n#  !   Grave\n",
            async |p, _stk| read_shebang(p)
        ));
    }
    #[test]
    fn prop_readShebang12() {
        assert!(is_warning(
            "# Some of the accent codes:\n#  !   Grave\n#!/bin/bash\n",
            async |p, _stk| read_shebang(p)
        ));
    }

    #[test]
    fn prop_readScript1() {
        assert!(is_ok("#!/bin/bash\necho hello world\n", read_script));
    }
    #[test]
    fn prop_readScript2() {
        assert!(is_warning("#!/bin/bash\r\necho hello world\n", read_script));
    }
    #[test]
    fn prop_readScript3() {
        assert!(is_warning(
            "#!/bin/bash\necho hello\u{A0}world",
            read_script
        ));
    }
    #[test]
    fn prop_readScript4() {
        assert!(is_warning("#!/usr/bin/perl\nfoo=(", read_script));
    }
    #[test]
    fn prop_readScript5() {
        assert!(is_ok(
            "#!/bin/bash\n#This is an empty script\n\n",
            read_script
        ));
    }
    #[test]
    fn prop_readScript6() {
        assert!(is_ok(
            "#!/usr/bin/env -S X=FOO bash\n#This is an empty script\n\n",
            read_script
        ));
    }
    #[test]
    fn prop_readScript7() {
        // PARITY-NOTES "Dialects beyond upstream": the port parses the zsh body as bash.
        let script = "#!/bin/zsh\n# shellcheck disable=SC1071\nfor f (a b); echo $f\n";
        assert!(is_not_ok(script, read_script));
        let notes = crate::parser::parse_script("-", script).notes;
        assert!(notes.iter().any(|n| n.code == 1073), "{notes:?}");
    }
}
