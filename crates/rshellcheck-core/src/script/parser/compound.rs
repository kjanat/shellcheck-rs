//! Compound commands: subshells, groups, if/while/until/for/select/case and function definitions.
use super::CaseClause;
use super::CaseType;
use super::IfClause;
use super::InnerToken;
use super::PResult;
use super::Parser;
use super::Position;
use super::Severity;
use super::Token;
use super::bash_refusals::after_continuations;
use super::bash_refusals::end_of_the_word;
use super::columns;
use super::directives::BEFORE_A_CASE_BRANCH;
use super::directives::BEFORE_HALF_A_COMMAND;
use super::directives::BEHIND_THE_COMMANDS;
use super::looks_blank;
use super::syntax_errors::after;
use crate::script::keywords::COMPOUND_KEYWORDS;
use crate::script::names::is_in_a_function_name_outside_ascii;
use crate::script::syntax_error::Construct;
use crate::script::syntax_error::ErrorKind;
use crate::shells::dialect::Dialect;
use crate::shells::feature::Feature;
use reblessive::Stk;

/// Whether `opening` can have no command behind it: `{ }`, `( )`, `do done` or `then fi`.
fn takes_an_empty_body(dialect: Dialect, opening: &str) -> bool {
    dialect.has(match opening {
        "then" | "else" => Feature::EmptyBranch,
        "do" => Feature::EmptyLoop,
        _ => Feature::EmptyGroup,
    })
}

/// Whether a condition can have no command before `end`: `if then` or `while do`.
fn takes_an_empty_condition(dialect: Dialect, end: &str) -> bool {
    dialect.has(match end {
        "do" => Feature::EmptyLoopCondition,
        _ => Feature::EmptyIfCondition,
    })
}

/// Whether the shell takes this command as the body of a function: a `keyword` such as `if`, `[[` or
/// `((`. `after_function` is for `function f` with or without parentheses. See PARITY-NOTES.md,
/// `upstream-false-parse-error`.
fn takes_as_the_body_of_a_function(dialect: Dialect, keyword: &str, after_function: bool) -> bool {
    let takes_any = dialect.has(if after_function {
        Feature::KeywordAfterTheFunctionKeyword
    } else {
        Feature::KeywordAsAFunction
    });
    takes_any
        && match keyword {
            "((" => dialect.has(Feature::ArithmeticCommands),
            // Without `[[ ]]` it is a plain command, and SC3010 is about that.
            "[[" if !dialect.has(Feature::DoubleBrackets) => {
                !after_function && dialect.has(Feature::PlainCommandAsAFunction)
            }
            "[[" => dialect.has(Feature::DoubleBracketsAsAFunction),
            "select" => dialect.has(Feature::SelectKeyword),
            _ => true,
        }
}

impl Parser {
    /// `readAmbiguous "((" readArithmeticExpression readSubshell`: `((` opens
    /// an arithmetic command in most shells and nested subshells in others.
    async fn read_ambiguous_arithmetic(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.read_ambiguous(stk, async |p, stk| p.read_arithmetic_command(stk).await,
            async |p, stk| p.read_subshell(stk).await,
            |p, pos| {
                p.note_at(
                    pos,
                    pos,
                    Severity::ErrorC,
                    1105,
                    "Shells disambiguate (( differently or not at all. For subshell, add spaces around ( . For ((, fix parsing errors.",
                );
            },
        ).await
    }

    pub(super) async fn read_compound_command(&mut self, stk: &mut Stk) -> PResult<Token> {
        let c = self.peek();
        let m = self.mark();
        let cmd = match c {
            Some('(') if self.peek_at(1) == Some('(') => self.read_ambiguous_arithmetic(stk).await,
            Some('(') if self.a_function_without_a_name_starts(0) => {
                stk.run(|stk| self.read_function_without_a_name(stk)).await
            }
            Some('(') => self.read_subshell(stk).await,
            Some('{') if self.has_braces_as_a_word(stk).await => {
                self.fail_implicitly();
                Err(())
            }
            Some('{') => self.read_brace_group_and_always(stk).await,
            _ => {
                // Each of these is a `tryWordToken`, whose missing-space
                // warning outlives the attempt.
                // `function` is a plain `string`, not a word token, so it has no
                // missing-space warning of its own.
                for kw in COMPOUND_KEYWORDS {
                    if self.word_matches(kw) {
                        self.warn_keyword_needs_space(kw);
                    }
                    self.miscased_keyword(stk, kw).await;
                }
                if self.keyword_ahead(stk, "if").await {
                    self.read_if_clause(stk).await
                } else if self.keyword_ahead(stk, "while").await {
                    self.read_while_clause(stk).await
                } else if self.keyword_ahead(stk, "until").await {
                    self.read_until_clause(stk).await
                } else if self.keyword_ahead(stk, "for").await {
                    self.read_for_clause(stk).await
                } else if self.keyword_ahead(stk, "case").await {
                    self.read_case_clause(stk).await
                } else if self.keyword_ahead(stk, "select").await {
                    self.read_select_clause(stk).await
                } else if self.a_function_without_a_name_follows() {
                    stk.run(|stk| self.read_function_without_a_name(stk)).await
                } else if self.function_over_lines().is_some()
                    || self.whole_keyword_ahead(stk, "function").await
                    || self.string_peek("function\r")
                {
                    stk.run(|stk| self.read_function_def(stk)).await
                } else if self.peek() == Some('(') && self.peek_at(1) == Some('(') {
                    self.read_ambiguous_arithmetic(stk).await
                } else if self.string_peek("@test ") {
                    self.read_bats_test(stk).await
                } else if self.looks_like_posix_function() {
                    stk.run(|stk| self.read_posix_function(stk)).await
                } else {
                    Err(())
                }
            }
        };
        if let Ok(t) = cmd {
            // Every compound command is wrapped in T_Redirecting (with a
            // possibly-empty redirect list), exactly as ShellCheck's
            // readCompoundCommand. This keeps parent-path depth (and thus
            // fix precedence) identical to the oracle.
            let redirs = self.read_redirect_list(stk).await?;
            self.skip_misplaced_directive(BEHIND_THE_COMMANDS);
            let (s, _) = self.span_for(t.id());
            let e = self.pos();
            let id = self.next_id_between(s, e);
            self.warn_on_tokens_after_compound_command(stk).await?;
            Ok(Token::new(id, InnerToken::T_Redirecting { redirs, cmd: t }))
        } else {
            // The cursor is left where the attempt gave up: callers need it
            // to tell a recoverable failure from one that has committed.
            if self.idx == m.idx {
                self.reset(m);
            }
            Err(())
        }
    }

    /// A compound command is finished; anything but a keyword or a `{` still
    /// sitting there is a missing terminator or a mistyped redirection. Read
    /// under `lookAhead`, so the words themselves are put back.
    async fn warn_on_tokens_after_compound_command(&mut self, stk: &mut Stk) -> PResult<()> {
        // What stood before the whole `optional . lookAhead`: a keyword
        // attempt that matched a prefix (`d` against `do`) records past it,
        // and a lookahead that then succeeds gives that up too.
        let failure = self.failure.clone();
        // `notFollowedBy2 $ choice [readKeyword, g_Lbrace]`, and `readKeyword`
        // includes `}`, `)` and `;;` as well as the closing words. It is
        // `unexpecting ""`, so a keyword that *is* there is read -- as far as
        // `keyword_end` says its token reaches -- and then failed on with
        // "Unexpected ", which is where Parsec's error ends up.
        if let Some(n) = self.keyword_end(stk).await {
            let m = self.mark();
            for _ in 0..n {
                self.bump();
            }
            // Inside `optional . lookAhead`, so the failure itself goes nowhere:
            // only its message and position survive.
            let _: PResult<()> = self.fail_recoverable("Unexpected ");
            self.reset(m);
            return Ok(());
        }
        // `g_Lbrace` is a `tryWordToken`, so `{,}` is a word and not the keyword.
        if self.peek() == Some('{') {
            self.warn_keyword_needs_space("{");
            if self.at_keyword_separator(stk, 1).await {
                let m = self.mark();
                self.bump();
                self.spacing();
                let _: PResult<()> = self.fail_recoverable("Unexpected ");
                self.reset(m);
                return Ok(());
            }
            self.keyword_attempt_failure(stk, "{").await;
        }
        let m = self.mark();
        let notes = self.notes.len();
        let pos = self.pos();
        // `many1 readNormalWord`, which does not skip spacing, so this stops at
        // the first gap — and never crosses a line. There is no `try` inside
        // this `lookAhead`, so a word that fails after consuming propagates:
        // `if true; then :; fi \`` is a parse error in the backtick.
        let mut any = false;
        loop {
            let wm = self.mark();
            if self.read_normal_word(stk).await.is_ok() {
                any = true;
            } else {
                if self.idx != wm.idx {
                    // There is no `try` inside this `lookAhead`, so the
                    // failure is `readCompoundCommand`'s own and travels
                    // out of it: `coproc {d;}$(` is a compound coproc that
                    // fails here, which the `try` in `readCoProc` catches
                    // and reads as a simple one instead.
                    return Err(());
                }
                self.reset(wm);
                break;
            }
        }
        let pos_end = self.pos();
        self.reset(m);
        // `lookAhead` rewinds Parsec's state, so the words' notes go with it;
        // problems live outside it and stay.
        self.notes.truncate(notes);
        if any {
            // And when it succeeds it replies with an unknown error at its own
            // position, so the failures the words ran into finding their end
            // are not the furthest one: `do time (x)$` reports "Expected
            // 'done'" at the `$`, not past it.
            self.failure = failure;
            self.problem_at(
                pos,
                pos_end,
                Severity::ErrorC,
                1141,
                "Unexpected tokens after compound command. Bad redirection or missing ;/&&/||/|?",
            );
        }
        Ok(())
    }

    /// True if the input starts with `kw`, ignoring what follows.
    pub(super) fn word_matches(&self, kw: &str) -> bool {
        kw.chars()
            .enumerate()
            .all(|(i, ch)| self.peek_at(i) == Some(ch))
    }

    /// `anycaseString`: the keyword as actually written, if it is there in any
    /// mixture of cases.
    pub(super) fn word_matches_anycase(&self, kw: &str) -> Option<String> {
        let mut written = String::new();
        for (i, ch) in kw.chars().enumerate() {
            let c = self.peek_at(i)?;
            if !c.eq_ignore_ascii_case(&ch) {
                return None;
            }
            written.push(c);
        }
        Some(written)
    }

    /// `tryParseWordToken`: a keyword in the wrong case is recognised and
    /// reported, then rejected — inside a `try`, so the word goes on to parse
    /// as an ordinary one while the problem stands.
    pub(super) async fn miscased_keyword(&mut self, stk: &mut Stk, kw: &str) {
        let Some(written) = self.word_matches_anycase(kw) else {
            return;
        };
        // `tryParseWordToken` warns about a glued `[`, `#`, `!` or `:` for
        // whatever `anycaseString` matched, before it looks at the separator or
        // at the casing: `IF[` gets SC1069 as much as `if[` does.
        self.warn_keyword_needs_space(kw);
        if written == kw || !self.at_keyword_separator(stk, kw.chars().count()).await {
            return;
        }
        let pos = self.pos();
        self.problem_at(
            pos,
            pos,
            Severity::ErrorC,
            1081,
            &format!(
                "Scripts are case sensitive. Use '{kw}', not '{written}' (or quote if literal)."
            ),
        );
    }

    /// True if the upcoming token is exactly `kw` followed by a word boundary.
    pub(super) async fn keyword_ahead(&mut self, stk: &mut Stk, kw: &str) -> bool {
        self.split_keyword(kw).is_some() || self.whole_keyword_ahead(stk, kw).await
    }

    async fn whole_keyword_ahead(&mut self, stk: &mut Stk, kw: &str) -> bool {
        self.word_matches(kw) && self.at_keyword_separator(stk, kw.chars().count()).await
    }

    /// How many characters write `kw` at the cursor, where upstream misses it because of a line
    /// continuation: in the middle, as in `i\` and `f true`, or between it and an operator, as in
    /// `fi\` and `; true`. The shell removes the continuation before it looks for keywords. See
    /// PARITY-NOTES.md, `split-keyword`.
    pub(super) fn split_keyword(&self, kw: &str) -> Option<usize> {
        let (length, next) = self.letters_of_a_keyword(kw)?;
        let text = &self.input[self.idx..];
        let is_split = length > kw.len();
        let is_a_keyword = match text.get(next) {
            Some(' ' | '\t' | '\n') => is_split,
            Some(';' | '(' | ')' | '<' | '>' | '&' | '|') | None => is_split || next > length,
            Some(_) => false,
        };
        is_a_keyword.then_some(length)
    }

    /// Where the letters of `kw` at the cursor end, and where the text behind any line continuations
    /// after them starts. `None` where the shell has no such keyword.
    fn letters_of_a_keyword(&self, kw: &str) -> Option<(usize, usize)> {
        let shell = self.parse_dialect;
        let has_the_keyword = match kw {
            "coproc" => shell.has(Feature::CoprocKeyword),
            "select" => shell.has(Feature::SelectKeyword),
            "function" => shell.has(Feature::FunctionKeyword),
            _ => true,
        };
        if !has_the_keyword {
            return None;
        }
        let text = &self.input[self.idx..];
        let length = end_of_the_word(text, kw)?;
        Some((length, after_continuations(text, length)))
    }

    /// The length of a `function` that a line continuation splits, or that stands right before one,
    /// and the length with the line continuations behind it. Upstream wants the whitespace right
    /// behind the last letter. `function\` and `#tag` is one word.
    fn function_over_lines(&self) -> Option<(usize, usize)> {
        let (length, next) = self.letters_of_a_keyword("function")?;
        let is_a_keyword = matches!(self.peek_at(next), Some(' ' | '\t' | '\n'));
        (next > "function".len() && is_a_keyword).then_some((length, next))
    }

    /// The length of a `coproc` that a line continuation splits. `None` before a `(`: there upstream
    /// and the port take the word on one line for the name of a function.
    pub(super) fn split_coproc(&self) -> Option<usize> {
        let (length, next) = self.letters_of_a_keyword("coproc")?;
        let mut body = next;
        while matches!(self.peek_at(body), Some(' ' | '\t')) {
            body = after_continuations(&self.input[self.idx..], body + 1);
        }
        (length > "coproc".len() && body > next && self.peek_at(body) != Some('('))
            .then_some(length)
    }

    /// `keywordSeparator = eof <|> void (try allspacingOrFail) <|> void (oneOf
    /// ";()[<>&|")`. Notably *not* `$`, `'` or `{`, so `if$(x)` and `case''`
    /// are ordinary words; and not `#` either, since `allspacing` reads a
    /// comment but returns no whitespace for it.
    ///
    /// `allspacingOrFail` also reads a line feed's pending here documents on
    /// the way, and a body that never terminates fails it -- inside the
    /// `try`, which keeps nothing but the diagnostics. The keyword is then
    /// not a keyword: `done` before such a body is a word, with SC1010.
    pub(super) async fn at_keyword_separator(&mut self, stk: &mut Stk, offset: usize) -> bool {
        let Some(c) = self.peek_at(offset) else {
            return true;
        };
        let spacing = looks_blank(c)
            || matches!(c, '\n' | '\r' | '#')
            || (c == '\\' && self.peek_at(offset + 1) == Some('\n'));
        if !spacing {
            return ";()[<>&|".contains(c);
        }
        // Plain whitespace is a separator on sight. A comment or a line
        // continuation is only one if `allspacing` returns something for it:
        // a comment yields nothing itself, so `fi#c` at the end of the input
        // is a word and `fi#c` before a line feed a keyword; a continuation
        // yields the whitespace after it, so `fi\` and a bare next line is
        // the word `fi\`. A carriage return on the way is reported here, also
        // when the parse fails at the keyword.
        if c != '#'
            && c != '\\'
            && self.pending_heredocs.is_empty()
            && !self.has_carriage_return_in_spacing(offset)
        {
            return true;
        }
        // `try allspacingOrFail`, which may also have here documents to read:
        // Parsec's state -- the cursor, the notes, the pending documents and
        // their bodies -- goes back whatever happens; the problems and the
        // context stack, in the `StateT` underneath, stay.
        let m = self.mark();
        let notes = self.notes.len();
        let committed = self.committed;
        let frozen = self.frozen_contexts.clone();
        let failure = self.failure.clone();
        let pending = self.pending_heredocs.clone();
        let bodies = self.heredoc_bodies.len();
        for _ in 0..offset {
            self.bump();
        }
        let read = !self.allspacing(stk).await.is_empty();
        if !read {
            self.record_failure_as("Expected whitespace", true, true);
        }
        let ok = read && self.committed == committed;
        self.committed = committed;
        self.reset(m);
        self.notes.truncate(notes);
        self.frozen_contexts = frozen;
        if ok {
            // `lookAhead` succeeded: it replies with an unknown error at its
            // own position, so nothing the spacing ran into on the way -- the
            // end of the input after a here document -- is kept.
            self.failure = failure;
        } else {
            // A `try` that failed merges its error with what stood before.
            self.restore_failure(failure);
        }
        self.pending_heredocs = pending;
        self.heredoc_bodies.truncate(bodies);
        ok
    }

    /// Whether a carriage return stands before the next text that is not a blank, a line feed or a
    /// comment.
    fn has_carriage_return_in_spacing(&self, offset: usize) -> bool {
        let mut is_in_comment = false;
        for c in &self.input[self.idx + offset..] {
            match c {
                '\r' => return true,
                '\n' => is_in_comment = false,
                '#' => is_in_comment = true,
                '\\' => {}
                c if is_in_comment || looks_blank(*c) => {}
                _ => return false,
            }
        }
        false
    }

    /// `tryParseWordToken`'s warning: the keyword is there but runs straight
    /// into something that should have been a separate word. Reported whenever
    /// the keyword text matches, even when the token is then rejected — Haskell
    /// writes it to the problem channel, which no backtracking undoes.
    pub(super) fn warn_keyword_needs_space(&mut self, kw: &str) {
        let offset = kw.chars().count();
        let Some(c) = self.peek_at(offset) else {
            return;
        };
        let code = match c {
            '[' => 1069,
            '#' => 1099,
            '!' => 1129,
            ':' => 1130,
            _ => return,
        };
        let mut pos = self.pos();
        pos.column += columns(offset);
        self.problem_at(
            pos,
            pos,
            Severity::ErrorC,
            code,
            &format!("You need a space before the {c}."),
        );
    }

    pub(super) async fn consume_keyword(&mut self, stk: &mut Stk, kw: &str) -> PResult<()> {
        let start = self.pos();
        if let Some(length) = self.split_keyword(kw) {
            for _ in 0..length {
                self.bump();
            }
            self.keywords.push((start, self.pos()));
            return Ok(());
        }
        if self.word_matches(kw) {
            self.warn_keyword_needs_space(kw);
        }
        if self.keyword_ahead(stk, kw).await {
            for _ in 0..kw.chars().count() {
                self.bump();
            }
            self.keywords.push((start, self.pos()));
            Ok(())
        } else {
            // `anycaseString` consumes the prefix that matched before failing,
            // and that is where Parsec's error sits -- `case '' i` reports the
            // end of input rather than the start of the missing `in`.
            let m = self.mark();
            // `tryWordToken` is a `try`: these reads are undone below, so the
            // failure standing before them has to come back with them.
            let before = self.failure.clone();
            let mut matched = 0;
            for c in kw.chars() {
                match self.peek() {
                    Some(p) if p.eq_ignore_ascii_case(&c) => {
                        self.bump();
                        matched += 1;
                    }
                    _ => break,
                }
            }
            if matched == kw.chars().count() {
                // The keyword is all there, so what failed is
                // `keywordSeparator`, whose `allspacingOrFail` is the only
                // alternative in it with something to say. `tryWordToken` is a
                // `try`, so the failure itself is caught.
                let _: PResult<()> = self.fail_recoverable("Expected whitespace");
            } else {
                self.fail_implicitly();
            }
            self.reset(m);
            self.restore_failure(before);
            Err(())
        }
    }

    pub(super) async fn read_subshell(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::Subshell, async |p, stk| {
            p.read_subshell_body(stk).await
        })
        .await
    }

    async fn read_subshell_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        let first = self.idx;
        self.char('(')?;
        self.allspacing(stk).await;
        // `list <- readCompoundList`, which is `readTerm`: a non-empty term, so
        // `()` is not an empty subshell but a subshell with no command in it,
        // and the failure reported is the one from inside.
        let list = if self.has_an_empty_body(stk, "(").await {
            Vec::new()
        } else {
            self.read_term(stk).await.ok_or(())?
        };
        self.allspacing(stk).await;
        if self.char(')').is_err() {
            return self.fail_with("Expected ) closing the subshell");
        }
        let id = self.next_id_between(start, self.pos());
        let subshell = Token::new(id, InnerToken::T_Subshell(list));
        self.refuse_arithmetic_with_a_directive(first, &subshell)?;
        // The trailing `spacing` comes after `endSpan`, so it is outside this
        // token's span but inside whatever span encloses it (a function's).
        self.spacing();
        Ok(subshell)
    }

    /// `{ ..; }`, and in zsh `{ ..; } always { ..; }`.
    async fn read_brace_group_and_always(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        let attempt = self.read_brace_group(stk).await?;
        if !self.parse_dialect.has(Feature::AlwaysBlocks)
            || !self.keyword_ahead(stk, "always").await
        {
            return Ok(attempt);
        }
        for _ in "always".chars() {
            self.bump();
        }
        self.allspacing(stk).await;
        let always = self.read_brace_group(stk).await?;
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_Always { attempt, always }))
    }

    pub(super) async fn read_brace_group(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::BraceGroup, async |p, stk| {
            p.read_brace_group_body(stk).await
        })
        .await
    }

    async fn read_brace_group_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        self.char('{')?;
        // `void allspacingOrFail <|> optional (lookAhead (noneOf "(") >> ..)`:
        // what `allspacing` returns is the whitespace alone, so a comment
        // straight after the `{` reads as none -- and having consumed it,
        // the `fail "Expected whitespace"` is one the `<|>` cannot recover.
        let before = self.idx;
        if self.allspacing(stk).await.is_empty() {
            if self.idx != before {
                return self.fail_with("Expected whitespace");
            }
            let _: PResult<()> = self.fail_recoverable("Expected whitespace");
            // `{(` is legal, so only an ordinary word needs the space.
            let is_an_empty_command =
                self.peek() == Some(';') && self.parse_dialect.has(Feature::SemicolonBeforeABody);
            if !matches!(self.peek(), None | Some('('))
                && !is_an_empty_command
                && !self.parse_dialect.has(Feature::GroupStartsWithoutASpace)
            {
                let pos = self.pos();
                self.problem_at(
                    pos,
                    pos,
                    Severity::ErrorC,
                    1054,
                    "You need a space after the '{'.",
                );
            }
        }
        if self.peek() == Some('}')
            && !(self.parse_dialect.has(Feature::EmptyGroup) && self.at_the_end_of_an_empty_group())
        {
            let pos = self.pos();
            self.problem_at(
                pos,
                pos,
                Severity::ErrorC,
                1055,
                "You need at least one command here. Use 'true;' as a no-op.",
            );
        }
        let list = self.read_body(stk, start, "{").await?;
        self.allspacing(stk).await;
        if self.has_committed_failure() {
            return Err(());
        }
        if self.char('}').is_err() {
            let pos = self.pos();
            self.problem_at(
                pos,
                pos,
                Severity::ErrorC,
                1056,
                "Expected a '}'. If you have one, try a ; or \\n in front of it.",
            );
            let r = self.fail_with("Missing '}'");
            self.blame_unclosed(start, "{", "}");
            return r;
        }
        let id = self.next_id_between(start, self.pos());
        // Trailing `spacing` after `endSpan`, as in `readSubshell`.
        self.spacing();
        Ok(Token::new(id, InnerToken::T_BraceGroup(list)))
    }

    /// `readArithmeticDelimiter`: the doubled `((` / `))` of an arithmetic for
    /// loop, lenient about a space in the middle but not silent about it.
    fn read_arithmetic_delimiter(&mut self, c: char, msg: &str) -> PResult<()> {
        self.char(c)?;
        let start = self.pos();
        let spaced = !self.spacing().is_empty();
        let end = self.pos();
        if self.char(c).is_err() {
            self.problem_at(start, start, Severity::ErrorC, 1137, msg);
            return self.fail_with("");
        }
        if spaced {
            self.problem_at(
                start,
                end,
                Severity::ErrorC,
                1138,
                &format!("Remove spaces between {c}{c} in arithmetic for loop."),
            );
        }
        Ok(())
    }

    /// `readBraced <|> readDoGroup`: `for` also accepts a brace group as its
    /// body, as ksh does. Dash does not, so in a function body that only the port
    /// reads, it is an error.
    async fn read_braced_or_do_group(
        &mut self,
        stk: &mut Stk,
        kw: &(Position, Position),
    ) -> PResult<Vec<Token>> {
        self.allspacing_and_directives(stk).await;
        if self.peek() == Some('{') && self.body_for_dash.is_none() {
            let m = self.mark();
            if let Ok(t) = self.read_brace_group(stk).await {
                let InnerToken::T_BraceGroup(list) = t.inner() else {
                    unreachable!("readBraceGroup returns a T_BraceGroup")
                };
                return Ok(list.clone());
            }
            if self.idx != m.idx {
                return Err(());
            }
            self.reset(m);
        }
        self.read_do_group(stk, kw).await
    }

    /// `readDoGroup`: the `do .. done` body every loop shares. `kw` is where
    /// the loop keyword was, so a missing `do`/`done` can point back at it.
    async fn read_do_group(
        &mut self,
        stk: &mut Stk,
        kw: &(Position, Position),
    ) -> PResult<Vec<Token>> {
        self.allspacing_and_directives(stk).await;
        // `optional (try . lookAhead $ g_Done; SC1057)`: the attempt is made
        // whatever is there, and `don` leaves its error past the `n`.
        self.keyword_attempt_failure(stk, "done").await;
        if self.keyword_ahead(stk, "done").await {
            self.problem_at(
                kw.0,
                kw.1,
                Severity::ErrorC,
                1057,
                "Did you forget the 'do' for this loop?",
            );
        }
        let do_pos = self.pos();
        if self.has_committed_failure() {
            return Err(());
        }
        if self.consume_keyword(stk, "do").await.is_err() {
            let here = self.pos();
            self.problem_at(here, here, Severity::ErrorC, 1058, "Expected 'do'.");
            let r = self.fail_with("Expected 'do'");
            self.failure_is_in_the_word_here();
            // More text on the line of the loop keyword is the mistake itself,
            // as in `for x of a b; do`.
            if here.line != kw.1.line || self.eof() {
                self.blame(ErrorKind::Missing { expected: "do" }, kw.0, kw.1);
            }
            return r;
        }
        // `parseProblemAtId (getId doKw)`: the span is the `do` token itself.
        let do_end = self.pos();
        self.accept_but_warn_semi_msg(
            1059,
            "Semicolon is not allowed directly after 'do'. You can just delete it.",
        );
        self.allspacing(stk).await;
        self.keyword_attempt_failure(stk, "done").await;
        if !self.parse_dialect.has(Feature::EmptyLoop) && self.keyword_ahead(stk, "done").await {
            self.problem_at(
                do_pos,
                do_end,
                Severity::ErrorC,
                1060,
                "Can't have empty do clauses (use 'true' as a no-op).",
            );
        }
        let commands = self.read_body(stk, do_pos, "do").await?;
        self.allspacing(stk).await;
        if self.has_committed_failure() {
            // Something inside gave up for good; that failure is the report.
            return Err(());
        }
        if self.consume_keyword(stk, "done").await.is_err() {
            self.problem_at(
                do_pos,
                do_end,
                Severity::ErrorC,
                1061,
                "Couldn't find 'done' for this 'do'.",
            );
            let here = self.pos();
            self.problem_at(
                here,
                here,
                Severity::ErrorC,
                1062,
                "Expected 'done' matching previously mentioned 'do'.",
            );
            let r = self.fail_with("Expected 'done'");
            self.blame_unclosed(do_pos, "do", "done");
            return r;
        }
        // `g_Done` is `tryWordToken "done" .. `thenSkip` spacing`, so the loop's
        // span extends over the line-whitespace after `done` and a trailing
        // redirect starts beyond it.
        self.spacing();
        if self.string_peek("<(") {
            let here = self.pos();
            self.problem_at(
                here,
                here,
                Severity::ErrorC,
                1142,
                "Use 'done < <(cmd)' to redirect from process substitution (currently missing one '<').",
            );
        }
        Ok(commands)
    }

    pub(super) async fn read_if_clause(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::IfExpression, async |p, stk| {
            p.read_if_clause_body(stk).await
        })
        .await
    }

    async fn read_if_clause_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        let pos = self.pos();
        let mut clauses: Vec<IfClause> = Vec::new();
        clauses.push(self.read_if_part(stk).await?);
        // `many` and `option` recover only from a failure that consumed
        // nothing: an `elif`/`else` that was started and then went wrong is
        // the if expression's failure, not an absent clause.
        let mut after_success = false;
        loop {
            self.allspacing(stk).await;
            let m = self.mark();
            let r = if after_success {
                self.many_attempt(stk, async |p, stk| p.read_elif_part(stk).await)
                    .await
            } else {
                self.read_elif_part(stk).await
            };
            if let Ok(c) = r {
                clauses.push(c);
                after_success = true;
            } else {
                if self.idx != m.idx {
                    return Err(());
                }
                self.reset(m);
                break;
            }
        }
        self.allspacing(stk).await;
        let m = self.mark();
        let mut else_if = None;
        let elses = if let Ok(e) = self.read_else_part(stk, &mut else_if).await {
            e
        } else {
            if self.idx != m.idx {
                return Err(());
            }
            self.reset(m);
            Vec::new()
        };
        self.allspacing(stk).await;
        if self.has_committed_failure() {
            return Err(());
        }
        if self.consume_keyword(stk, "fi").await.is_err() {
            self.problem_at(
                pos,
                pos,
                Severity::ErrorC,
                1046,
                "Couldn't find 'fi' for this 'if'.",
            );
            let here = self.pos();
            self.problem_at(
                here,
                here,
                Severity::ErrorC,
                1047,
                "Expected 'fi' matching previously mentioned 'if'.",
            );
            let r = self.fail_with("Expected 'fi'");
            if let Some((start, start_of_if)) = else_if {
                let end = self.end_of_keyword(start_of_if, "if");
                self.blame(ErrorKind::ElseIf, start, end);
            } else {
                self.blame_unclosed(pos, "if", "fi");
            }
            return r;
        }
        // `g_Fi` is `tryWordToken "fi" .. `thenSkip` spacing`, so the span
        // extends over the line-whitespace after `fi`, and whatever follows
        // (a redirect, or a stray word for SC1141) is read from there.
        self.spacing();
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(
            id,
            InnerToken::T_IfExpression { clauses, elses },
        ))
    }

    async fn read_if_part(&mut self, stk: &mut Stk) -> PResult<IfClause> {
        let pos = self.pos();
        self.consume_keyword(stk, "if").await?;
        self.allspacing(stk).await;
        let condition = self.read_condition_list(stk, "then").await?;
        if self.at_if_branch_keyword(stk).await {
            self.problem_at(
                pos,
                pos,
                Severity::ErrorC,
                1049,
                "Did you forget the 'then' for this 'if'?",
            );
        }
        self.called(stk, Construct::ThenClause, async |p, stk| {
            p.allspacing(stk).await;
            if p.has_committed_failure() {
                return Err(());
            }
            let then = p.pos();
            if p.consume_keyword(stk, "then").await.is_err() {
                let here = p.pos();
                p.problem_at(here, here, Severity::ErrorC, 1050, "Expected 'then'.");
                let r = p.fail_with("Expected 'then'");
                p.blame_keyword(ErrorKind::Missing { expected: "then" }, pos, "if");
                return r;
            }
            p.accept_but_warn_semi(1051, "then");
            p.allspacing(stk).await;
            p.verify_not_empty_if(stk, "then").await;
            let action = p.read_body(stk, then, "then").await?;
            Ok((condition, action))
        })
        .await
    }

    async fn read_elif_part(&mut self, stk: &mut Stk) -> PResult<IfClause> {
        self.called(stk, Construct::ElifClause, async |p, stk| {
            let pos = p.pos();
            p.consume_keyword(stk, "elif").await?;
            p.allspacing(stk).await;
            let condition = p.read_condition_list(stk, "then").await?;
            if p.at_if_branch_keyword(stk).await {
                p.problem_at(
                    pos,
                    pos,
                    Severity::ErrorC,
                    1049,
                    "Did you forget the 'then' for this 'elif'?",
                );
            }
            p.allspacing(stk).await;
            let then = p.pos();
            if p.consume_keyword(stk, "then").await.is_err() {
                p.blame_keyword(ErrorKind::Missing { expected: "then" }, pos, "elif");
                return Err(());
            }
            p.accept_but_warn_semi(1052, "then");
            p.allspacing(stk).await;
            p.verify_not_empty_if(stk, "then").await;
            let action = p.read_body(stk, then, "then").await?;
            Ok((condition, action))
        })
        .await
    }

    async fn read_else_part(
        &mut self,
        stk: &mut Stk,
        else_if: &mut Option<(Position, Position)>,
    ) -> PResult<Vec<Token>> {
        self.called(stk, Construct::ElseClause, async |p, stk| {
            let pos = p.pos();
            p.consume_keyword(stk, "else").await?;
            // `else if` is a nested `if` needing its own `fi`, which is almost
            // always a typo for `elif`.
            let m = p.mark();
            p.spacing();
            let nested_if = p.keyword_ahead(stk, "if").await;
            let start_of_if = p.pos();
            p.reset(m);
            if nested_if {
                *else_if = Some((pos, start_of_if));
                p.problem_at(
                    pos,
                    pos,
                    Severity::ErrorC,
                    1075,
                    "Use 'elif' instead of 'else if' (or put 'if' on new line if nesting).",
                );
            }
            p.accept_but_warn_semi(1053, "else");
            p.allspacing(stk).await;
            p.verify_not_empty_if(stk, "else").await;
            p.read_body(stk, pos, "else").await
        })
        .await
    }

    /// Whether the `{` here starts a word, as in `{}` and `{echo,a} b`. To zsh it starts a group.
    async fn has_braces_as_a_word(&mut self, stk: &mut Stk) -> bool {
        let is_glued = self.peek_at(1).is_some_and(|next| !next.is_whitespace());
        is_glued
            && !self.parse_dialect.has(Feature::GroupStartsWithoutASpace)
            && (self.string_peek("{}") || self.is_at_a_word_in_braces(stk).await)
    }

    /// Whether a `}` stands here that closes the `{` before it. The `{}` of `f() {}` is a word to most
    /// shells.
    fn at_the_end_of_an_empty_group(&self) -> bool {
        self.peek() == Some('}')
            && (self.parse_dialect.has(Feature::GroupStartsWithoutASpace)
                || self.input[self.idx - 1] != '{')
    }

    /// Whether the body behind `opening` ends before its first command, in a shell that takes that.
    /// Skips the `;` that zsh and ksh take there.
    async fn has_an_empty_body(&mut self, stk: &mut Stk, opening: &str) -> bool {
        let has_semicolon = self.parse_dialect.has(Feature::SemicolonBeforeABody)
            && self.peek() == Some(';')
            && self.peek_at(1) != Some(';');
        if has_semicolon {
            self.bump();
            self.allspacing(stk).await;
        }
        if !has_semicolon && !takes_an_empty_body(self.parse_dialect, opening) {
            return false;
        }
        match opening {
            "{" => self.at_the_end_of_an_empty_group(),
            "(" => self.peek() == Some(')'),
            "do" => self.keyword_ahead(stk, "done").await,
            _ => self.at_if_branch_keyword(stk).await,
        }
    }

    /// The commands after an opening that starts at `start`. Without a first command, the opening
    /// is to blame.
    async fn read_body(
        &mut self,
        stk: &mut Stk,
        start: Position,
        opening: &'static str,
    ) -> PResult<Vec<Token>> {
        if self.has_an_empty_body(stk, opening).await {
            return Ok(Vec::new());
        }
        let before = self.idx;
        let commands = self.read_term(stk).await;
        if commands.is_none() && self.idx == before {
            self.blame_keyword(ErrorKind::EmptyBody { opening }, start, opening);
        } else if commands.is_none() && self.holds_only_a_directive_from(before) {
            self.blame_empty_body_after_all(start, opening);
        }
        commands.ok_or(())
    }

    /// `ifNextToken (g_Fi <|> g_Elif <|> g_Else)`, whose `try . lookAhead` is
    /// still an attempt at each of the three: `]esac` after an `if` leaves the
    /// error `g_Elif` made reading the `e` of `esac`, one past it, and that is
    /// further than the missing `then` behind it.
    async fn at_if_branch_keyword(&mut self, stk: &mut Stk) -> bool {
        let failure = self.failure.clone();
        for k in ["fi", "elif", "else"] {
            if self.keyword_ahead(stk, k).await {
                // The lookahead succeeded, so it replies with an unknown error
                // at its own position and the attempts before it are given up.
                self.failure = failure;
                return true;
            }
            self.keyword_attempt_failure(stk, k).await;
        }
        false
    }

    /// `verifyNotEmptyIf`: the clause runs straight into what closes it.
    async fn verify_not_empty_if(&mut self, stk: &mut Stk, clause: &str) {
        if !takes_an_empty_body(self.parse_dialect, clause) && self.at_if_branch_keyword(stk).await
        {
            let pos = self.pos();
            self.problem_at(
                pos,
                pos,
                Severity::ErrorC,
                1048,
                &format!("Can't have empty {clause} clauses (use 'true' as a no-op)."),
            );
        }
    }

    /// `acceptButWarn g_Semi`: a `;` right after `then`/`else` is a syntax
    /// error the parser forgives after saying so.
    fn accept_but_warn_semi(&mut self, code: i64, after: &str) {
        let msg = format!("Semicolons directly after '{after}' are not allowed. Just remove it.");
        self.accept_but_warn_semi_msg(code, &msg);
    }

    fn accept_but_warn_semi_msg(&mut self, code: i64, message: &str) {
        if self.parse_dialect.has(Feature::SemicolonBeforeABody) {
            return;
        }
        let m = self.mark();
        self.spacing();
        if self.peek() == Some(';') && self.peek_at(1) != Some(';') {
            let pos = self.pos();
            self.bump();
            self.problem_at(pos, pos, Severity::ErrorC, code, message);
        } else {
            self.reset(m);
        }
    }

    /// The commands of a condition, up to the keyword `end`.
    async fn read_condition_list(
        &mut self,
        stk: &mut Stk,
        end: &'static str,
    ) -> PResult<Vec<Token>> {
        // A condition is a nested command list, and `stk.run` puts it on the
        // heap stack like the lists `read_term` reads.
        stk.run(|stk| self.read_condition_list_body(stk, end)).await
    }

    async fn read_condition_list_body(
        &mut self,
        stk: &mut Stk,
        end: &'static str,
    ) -> PResult<Vec<Token>> {
        self.allspacing(stk).await;
        if takes_an_empty_condition(self.parse_dialect, end) && self.keyword_ahead(stk, end).await {
            return Ok(Vec::new());
        }
        let first = self.read_and_or(stk).await?;
        self.read_term_more(stk, first).await
    }

    pub(super) async fn read_while_clause(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::WhileLoop, async |p, stk| {
            p.read_while_clause_body(stk).await
        })
        .await
    }

    async fn read_while_clause_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        // `parseProblemAtId kwId`: the loop keyword's own span.
        let kw_start = self.pos();
        self.consume_keyword(stk, "while").await?;
        let kw = (kw_start, self.pos());
        let cond = self.read_condition_list(stk, "do").await?;
        let body = self.read_do_group(stk, &kw).await?;
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(
            id,
            InnerToken::T_WhileExpression {
                condition: cond,
                body,
            },
        ))
    }

    pub(super) async fn read_until_clause(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::UntilLoop, async |p, stk| {
            p.read_until_clause_body(stk).await
        })
        .await
    }

    async fn read_until_clause_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        let kw_start = self.pos();
        self.consume_keyword(stk, "until").await?;
        let kw = (kw_start, self.pos());
        let cond = self.read_condition_list(stk, "do").await?;
        let body = self.read_do_group(stk, &kw).await?;
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(
            id,
            InnerToken::T_UntilExpression {
                condition: cond,
                body,
            },
        ))
    }

    pub(super) async fn read_for_clause(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::ForLoop, async |p, stk| {
            p.read_for_clause_body(stk).await
        })
        .await
    }

    async fn read_for_clause_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        self.consume_keyword(stk, "for").await?;
        let kw = (start, self.pos());
        // ShellCheck reuses the `for` keyword id for the whole T_ForIn/T_ForArithmetic
        // node, so SC2034 (and others) point at `for`, not the entire loop.
        let for_end = self.pos();
        self.spacing();
        // arithmetic for: for ((init; cond; step))
        if self.peek() == Some('(') {
            if self.body_for_dash.is_some() {
                return self.fail_with("");
            }
            let id_span = (start, for_end);
            return self
                .called(stk, Construct::ArithmeticForCondition, async |p, stk| {
                    let waiting = p.set_aside_here_documents(Construct::ArithmeticCommand);
                    p.read_arithmetic_delimiter(
                        '(',
                        "Missing second '(' to start arithmetic for ((;;)) loop",
                    )?;
                    let init = p.read_arithmetic_contents(stk).await?;
                    p.char(';')?;
                    p.spacing();
                    let cond = p.read_arithmetic_contents(stk).await?;
                    p.char(';')?;
                    p.spacing();
                    let step = p.read_arithmetic_contents(stk).await?;
                    p.spacing();
                    p.read_arithmetic_delimiter(
                        ')',
                        "Missing second ')' to terminate 'for ((;;))' loop condition",
                    )?;
                    if let Some(waiting) = waiting {
                        p.close_over_here_documents(Construct::ArithmeticCommand, waiting)?;
                    }
                    p.spacing();
                    // `optional $ readSequentialSep >> spacing`, where
                    // `readSequentialSep = (g_Semi >> readLineBreak) <|> readNewlineList`.
                    if p.g_semi().is_ok() {
                        p.line_break(stk).await;
                    } else {
                        p.newline_list(stk).await;
                    }
                    p.spacing();
                    let body = p.read_braced_or_do_group(stk, &kw).await?;
                    let id = p.next_id_between(id_span.0, id_span.1);
                    Ok(Token::new(
                        id,
                        InnerToken::T_ForArithmetic {
                            init,
                            cond,
                            step,
                            body,
                        },
                    ))
                })
                .await;
        }
        // `readRegular`: `acceptButWarn (char '$')`, the name, then
        // `allspacing` -- so the `in` may be on the next line.
        let m = self.mark();
        let dollar = self.pos();
        if self.char('$').is_ok() {
            self.problem_at(
                dollar,
                dollar,
                Severity::ErrorC,
                1086,
                "Don't use $ on the iterator name in for loops.",
            );
        } else {
            self.reset(m);
        }
        let var = self.read_variable_name()?;
        self.allspacing_and_directives(stk).await;
        let items = self.read_items(stk, false).await?;
        let body = self.read_braced_or_do_group(stk, &kw).await?;
        let id = self.next_id_between(start, for_end);
        Ok(Token::new(id, InnerToken::T_ForIn { var, items, body }))
    }

    /// The words of a `for` or `select`, or none where it has no `in`.
    async fn read_items(&mut self, stk: &mut Stk, is_a_select: bool) -> PResult<Vec<Token>> {
        let start = self.idx;
        let read = self.read_in_clause(stk).await;
        // `readInClause <|> ...`: `g_In` is a `tryWordToken`, so a missing
        // `in` backs out consuming nothing and the alternative runs. Once
        // the keyword is read, a failure in the word list has consumed,
        // and `<|>` cannot take over from that one.
        if read.is_ok() || self.idx != start {
            return read;
        }
        // `readSequentialSep >> return []`, which is optional for a `for` loop.
        let m = self.mark();
        // `g_Semi`: a `;;` is no separator here.
        if self.g_semi().is_ok() {
            self.line_break(stk).await;
            return Ok(Vec::new());
        }
        self.reset(m);
        if matches!(self.peek(), Some('\n' | '\r')) {
            self.newline_list(stk).await;
        } else if !is_a_select || self.body_of_a_select_ahead(stk).await {
            self.allspacing(stk).await;
        } else {
            self.failure_is_in_the_word_here();
            return Err(());
        }
        Ok(Vec::new())
    }

    /// Whether the body of a `select` starts right after the name. Upstream wants a separator
    /// before it. Each shell with a `select` takes `select x do`. For the others it is a command,
    /// and they stop at the `done`.
    async fn body_of_a_select_ahead(&mut self, stk: &mut Stk) -> bool {
        self.parse_dialect.has(Feature::SelectKeyword)
            && (self.peek() == Some('{') || self.whole_keyword_ahead(stk, "do").await)
    }

    /// `readInClause`: `in`, the words up to the first `;`, linefeed or `do`,
    /// and then the separator that ends the list.
    pub(super) async fn read_in_clause(&mut self, stk: &mut Stk) -> PResult<Vec<Token>> {
        // `g_In` is a `tryWordToken`, so it backs out without consuming, and
        // takes the spacing after the keyword with it.
        self.consume_keyword(stk, "in").await?;
        self.spacing();
        self.skip_annotation_and_warn();
        let mut items = Vec::new();
        // `readCmdWord `reluctantlyTill` (g_Semi <|> linefeed <|> g_Do)`
        loop {
            if self.eof() || self.at_in_clause_end(stk).await {
                break;
            }
            if self.skip_misplaced_directive(BEHIND_THE_COMMANDS) {
                break;
            }
            let m = self.mark();
            self.skip_annotation_and_warn();
            if let Ok(w) = self.read_normal_word(stk).await {
                items.push(w);
                self.spacing();
            } else {
                // `reluctantlyTill` ends on `<|> return []`, which only
                // catches a failure that consumed nothing.
                if self.idx != m.idx {
                    return Err(());
                }
                self.reset(m);
                break;
            }
        }
        if self.whole_keyword_ahead(stk, "do").await {
            let pos = self.pos();
            self.note_at(
                pos,
                pos,
                Severity::ErrorC,
                1063,
                "You need a line feed or semicolon before the 'do'.",
            );
        } else {
            // `optional g_Semi`, so a `;;` is not half-taken here: the `for`
            // has no `do` and the failure the attempt leaves is past both
            // characters.
            let m = self.mark();
            if self.g_semi().is_err() {
                self.reset(m);
            }
            self.allspacing(stk).await;
        }
        Ok(items)
    }

    /// The `reluctantlyTill` end condition of `readInClause`: a `;` that is not
    /// a `;;`, a linefeed, or the `do` keyword.
    async fn at_in_clause_end(&mut self, stk: &mut Stk) -> bool {
        match self.peek() {
            Some(';') => self.peek_at(1) != Some(';'),
            Some('\n' | '\r') => true,
            // The shell reads a `do` here as an item.
            _ => self.whole_keyword_ahead(stk, "do").await,
        }
    }

    /// `readBatsTest`: `@test <name> { ... }`, where <name> is everything on the
    /// line up to the last ` {`.
    pub(super) async fn read_bats_test(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::BatsTest, async |p, stk| {
            p.read_bats_test_body(stk).await
        })
        .await
    }

    async fn read_bats_test_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        self.string("@test ")?;
        self.spacing();
        // name = current line up to the last " {". Without a name bats runs
        // `@test` as a command, so the failure here is right and upstream's
        // empty name is not.
        let mut j = self.idx;
        while matches!(self.input.get(j), Some(&c) if c != '\n') {
            j += 1;
        }
        let line: String = self.input[self.idx..j].iter().collect();
        let brace_pos = line.rfind(" {").ok_or(())?;
        let name = line[..brace_pos].trim_end().to_string();
        // consume exactly name.chars().count() chars
        for _ in 0..name.chars().count() {
            self.bump();
        }
        self.spacing();
        let body = self.read_brace_group(stk).await?;
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_BatsTest { name, body }))
    }

    pub(super) async fn read_select_clause(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::SelectLoop, async |p, stk| {
            p.read_select_clause_body(stk).await
        })
        .await
    }

    async fn read_select_clause_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        self.consume_keyword(stk, "select").await?;
        let kw = (start, self.pos());
        // ShellCheck reuses the `select` keyword id for the whole T_SelectIn node.
        let sel_end = self.pos();
        self.spacing();
        let var = self.read_variable_name()?;
        self.spacing();
        self.skip_misplaced_directive(BEFORE_HALF_A_COMMAND);
        let items = self.read_items(stk, true).await?;
        // Dash runs a command `select` before the `;`, and stops at the `do`.
        if self.body_for_dash.is_some() {
            return self.fail_with("");
        }
        let body = self.read_braced_or_do_group(stk, &kw).await?;
        let id = self.next_id_between(start, sel_end);
        Ok(Token::new(id, InnerToken::T_SelectIn { var, items, body }))
    }

    pub(super) async fn read_case_clause(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::CaseExpression, async |p, stk| {
            p.read_case_clause_body(stk).await
        })
        .await
    }

    async fn read_case_clause_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        self.consume_keyword(stk, "case").await?;
        self.spacing();
        let word = self.read_normal_word(stk).await?;
        self.allspacing_and_directives(stk).await;
        if self.consume_keyword(stk, "in").await.is_err() {
            let r = self.fail_with("Expected 'in'");
            self.failure_is_in_the_word_here();
            return r;
        }
        self.spacing();
        self.skip_annotation_and_warn();
        self.line_break(stk).await;
        // `many readCaseItem`: an item that failed after consuming input is the
        // case expression's failure, not the end of the list.
        let mut cases: Vec<CaseClause> = Vec::new();
        let mut after_success = false;
        loop {
            while self.skip_misplaced_directive(BEFORE_A_CASE_BRANCH) {
                self.line_break(stk).await;
            }
            let m = self.mark();
            let r = if after_success {
                self.many_attempt(stk, async |p, stk| p.read_case_item(stk).await)
                    .await
            } else {
                self.read_case_item(stk).await
            };
            if let Ok(c) = r {
                cases.push(c);
                after_success = true;
            } else {
                if self.idx != m.idx {
                    return Err(());
                }
                self.reset(m);
                break;
            }
        }
        if self.has_committed_failure() {
            return Err(());
        }
        if self.consume_keyword(stk, "esac").await.is_err() {
            let r = self.fail_with("Expected 'esac' to close the case statement");
            self.blame_unclosed(start, "case", "esac");
            return r;
        }
        // `g_Esac` is a `tryWordToken` too: skip the spacing after it, as `fi`
        // and `done` do.
        self.spacing();
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_CaseExpression { word, cases }))
    }

    async fn read_case_item(&mut self, stk: &mut Stk) -> PResult<CaseClause> {
        self.called(stk, Construct::CaseItem, async |p, stk| {
            // g_Esac reports glued punctuation even when the keyword is rejected.
            if p.word_matches("esac") {
                p.warn_keyword_needs_space("esac");
            }
            // `notFollowedBy2 g_Esac`
            if p.keyword_ahead(stk, "esac").await {
                return Err(());
            }
            if p.at_annotation_prefix() {
                p.warn_of_a_misplaced_directive(p.pos(), BEFORE_A_CASE_BRANCH);
            }
            // optional leading (
            let _ = p.char('(');
            p.spacing();
            // `readPattern`: words separated by `|`.
            // `readPattern` is a `sepBy1`: a case item needs at least one
            // pattern word, and without one it is not an item at all.
            let mut pats = vec![p.read_pattern_word(stk).await?];
            p.spacing();
            while p.char('|').is_ok() {
                p.spacing();
                pats.push(p.read_pattern_word(stk).await?);
                p.spacing();
            }
            if p.char(')').is_err() {
                if p.has_committed_failure() {
                    return Err(());
                }
                let pos = p.pos();
                p.problem_at(
                    pos,
                    pos,
                    Severity::ErrorC,
                    1085,
                    "Did you forget to move the ;; after extending this case item?",
                );
                let r = p.fail_with("Expected ) to open a new case item");
                p.blame(ErrorKind::Missing { expected: ")" }, pos, pos);
                return r;
            }
            let body = p.read_case_body(stk).await?;
            // `readCaseSeparator`: the `;;` arm and the no-separator-before-esac
            // arm both yield CaseBreak. They are NOT interchangeable — the `;;`
            // condition consumes the separator, the fallback consumes nothing.
            #[allow(clippy::if_same_then_else)]
            let ctype = if p.string(";;&").is_ok() {
                CaseType::CaseContinue
            } else if p.string(";&").is_ok() {
                CaseType::CaseFallThrough
            } else if p.string(";;").is_ok() {
                CaseType::CaseBreak
            } else {
                // `attempting`: a `)` ahead and no separator means the previous
                // item ran straight into the next one.
                let m = p.mark();
                let pos = p.pos();
                let runs_into_the_next_item = p.peek() == Some(')');
                if runs_into_the_next_item {
                    p.problem_at(
                        pos,
                        pos,
                        Severity::ErrorC,
                        1074,
                        "Did you forget the ;; after the previous case item?",
                    );
                }
                // The last arm of `readCaseSeparator`: a line break and then
                // `esac` ends the item without one. Anything else is a failure
                // Parsec records where the `lookAhead` gave up, past the line
                // break it read.
                p.line_break(stk).await;
                let at_esac = p.keyword_ahead(stk, "esac").await;
                if !at_esac {
                    p.fail_implicitly();
                    if runs_into_the_next_item {
                        let next_item = body.last().map_or(pos, |last| p.span_for(last.id()).0);
                        p.blame(
                            ErrorKind::Missing { expected: ";;" },
                            next_item,
                            after(pos, ")"),
                        );
                    }
                    p.reset(m);
                    return Err(());
                }
                p.reset(m);
                CaseType::CaseBreak
            };
            p.line_break(stk).await;
            Ok((ctype, pats, body))
        })
        .await
    }

    /// True at a case-clause terminator: `;;`, `;&`, or `;;&`.
    pub(super) fn at_case_terminator(&self) -> bool {
        self.peek() == Some(';') && matches!(self.peek_at(1), Some(';' | '&'))
    }

    /// `readLineBreak; list <- (lookAhead readCaseSeparator >> return []) <|>
    /// readCompoundList`, and `readCompoundList = readTerm`: the same term
    /// reader as everywhere else, whose separator refuses `;;`, `;&` and
    /// `;;&`. A term keeps the separator it read -- `readTerm'` never gives a
    /// line feed back -- so what fails after it fails where it stands, and a
    /// `case` item whose last command is followed by nothing reports the
    /// "Expected a command" that ended the term rather than an empty message.
    pub(super) async fn read_case_body(&mut self, stk: &mut Stk) -> PResult<Vec<Token>> {
        self.line_break(stk).await;
        if self.keyword_ahead(stk, "esac").await || self.at_case_terminator() {
            return Ok(Vec::new());
        }
        let m = self.mark();
        if let Some(list) = self.read_term(stk).await {
            return Ok(list);
        }
        if !self.read_no_command_from(m) {
            self.commit();
        } else if self.at_case_terminator() || self.keyword_ahead(stk, "esac").await {
            return Ok(Vec::new());
        }
        Err(())
    }

    /// Non-consuming lookahead for a POSIX function definition:
    /// `name` (spaces) `(` (spaces) `)`. The spaces before the `(` are what
    /// `spacing` reads, so a line continuation counts as one.
    pub(super) fn looks_like_posix_function(&self) -> bool {
        let mut i = self.idx;
        match self.input.get(i) {
            Some(&c) if c != '#' && self.is_function_char(c, "") => i += 1,
            _ => return false,
        }
        let name_start = self.idx;
        while matches!(self.input.get(i), Some(&c) if self.is_function_char(c, "")) {
            i += 1;
        }
        let name: String = self.input[name_start..i].iter().collect();
        if name == "time" {
            return false;
        }
        loop {
            match (self.input.get(i), self.input.get(i + 1)) {
                (Some(' ' | '\t'), _) => i += 1,
                (Some('\\'), Some('\n')) => i += 2,
                _ => break,
            }
        }
        if self.input.get(i) != Some(&'(') {
            return false;
        }
        i += 1;
        while matches!(self.input.get(i), Some(' ' | '\t')) {
            i += 1;
        }
        // Bash has no function there: `coproc (ls)` and `coproc NAME (ls)`. See PARITY-NOTES.md,
        // `upstream-false-parse-error`.
        let is_in_coproc = name == "coproc" || self.coproc_body == Some(self.pos());
        if is_in_coproc
            && self.parse_dialect.has(Feature::CoprocKeyword)
            && self.input.get(i).is_some_and(|c| *c != ')')
        {
            return false;
        }
        // `readWithoutFunction` is a bare `try` with no lookahead: a `(` after
        // the name is enough to attempt it, and `readParens` reports SC1065 on
        // the way out when the parameter list is botched.
        true
    }

    /// `readWithoutFunction`: `name ( )` then a brace-group or subshell body.
    /// Both this and the `function` keyword form are one `called "function"`
    /// production in Haskell, so both name the function in SC1073/SC1009.
    pub(super) async fn read_posix_function(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::Function, async |p, stk| {
            p.read_posix_function_body(stk).await
        })
        .await
    }

    async fn read_posix_function_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        // `readWithoutFunction` is a `try`: the signature either parses or
        // leaves nothing consumed, whatever `readParens` reported on the way.
        let sm = self.mark();
        let signature = (|p: &mut Self| -> PResult<String> {
            let name = p.read_function_name()?;
            if name == "time" {
                // `guard $ name /= "time"` -- it would take `time ( foo )`.
                return Err(());
            }
            if p.parse_dialect
                .has(Feature::ExtendedPatternsWithoutAnOption)
                && name.ends_with(['?', '@', '+'])
                && p.peek() == Some('(')
            {
                // `@(a) b` runs the command that the pattern matches.
                return Err(());
            }
            p.spacing();
            p.read_function_parens()?;
            Ok(name)
        })(self);
        let Ok(name) = signature else {
            self.reset(sm);
            return Err(());
        };
        self.allspacing_and_directives(stk).await;
        let body = self.read_function_body(stk, start, false).await?;
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(
            id,
            InnerToken::T_Function {
                keyword: false,
                parens: true,
                name,
                body,
            },
        ))
    }

    /// Whether the `()` at `offset` is no empty subshell. An empty command can follow: `(); a`.
    fn a_function_without_a_name_starts(&self, offset: usize) -> bool {
        let is_at = |place, character| self.peek_at(place) == Some(character);
        let mut behind = offset + 2;
        while matches!(self.peek_at(behind), Some(' ' | '\t')) {
            behind += 1;
        }
        self.parse_dialect.has(Feature::FunctionsWithoutAName)
            && is_at(offset, '(')
            && is_at(offset + 1, ')')
            && !is_at(behind, ';')
    }

    /// Whether the word `function` has no name behind it, but a body.
    fn a_function_without_a_name_follows(&self) -> bool {
        let mut behind = "function".len();
        while matches!(self.peek_at(behind), Some(' ' | '\t')) {
            behind += 1;
        }
        self.string_peek("function")
            && self.parse_dialect.has(Feature::FunctionsWithoutAName)
            && behind > "function".len()
            && (self.peek_at(behind) == Some('{') || self.a_function_without_a_name_starts(behind))
    }

    /// `() { ..; } a b` and `function { ..; } a b`.
    async fn read_function_without_a_name(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::Function, async |p, stk| {
            let start = p.pos();
            let has_keyword = p.string("function").is_ok();
            p.spacing();
            if p.peek() == Some('(') {
                p.read_function_parens()?;
            }
            p.allspacing_and_directives(stk).await;
            let body = p.read_function_body(stk, start, has_keyword).await?;
            let mut arguments = Vec::new();
            loop {
                let before = p.checkpoint();
                // The redirections behind the last word belong to the whole command.
                let redirections = p.read_redirect_list(stk).await?;
                if !matches!(p.peek(), None | Some('}' | '#'))
                    && let Ok(word) = p.read_normal_word(stk).await
                {
                    arguments.extend(redirections);
                    arguments.push(word);
                    p.spacing();
                } else {
                    p.go_back_to(before);
                    break;
                }
            }
            let id = p.next_id_between(start, p.pos());
            Ok(Token::new(
                id,
                InnerToken::T_AnonymousFunction { body, arguments },
            ))
        })
        .await
    }

    /// `readBraceGroup <|> readSubshell`, after a lookahead that says which it
    /// should have been. The shell takes other compound commands as well.
    async fn read_function_body(
        &mut self,
        stk: &mut Stk,
        start: Position,
        has_keyword: bool,
    ) -> PResult<Token> {
        let is_in_coproc = self.coproc_body == Some(start);
        if !is_in_coproc && let Some(body) = self.read_bare_function_body(stk, has_keyword).await? {
            // As after a `}`.
            self.spacing();
            return Ok(body);
        }
        let takes_any_command = !has_keyword
            && !is_in_coproc
            && self.parse_dialect.has(Feature::PlainCommandAsAFunction);
        if self.peek() == Some('{') && !(takes_any_command && self.has_braces_as_a_word(stk).await)
        {
            self.read_brace_group(stk).await
        } else if self.peek() == Some('(') {
            self.read_subshell(stk).await
        } else {
            if takes_any_command {
                let before = self.checkpoint();
                let command = self.try_parse(stk, async |p, stk| {
                    // In `f() done`, the word ends a loop.
                    let is_negation = !p.parse_dialect.has(Feature::NegationAsAFunction)
                        && p.peek() == Some('!')
                        && p.peek_at(1).is_none_or(char::is_whitespace);
                    if is_negation || p.keyword_len(stk).await.is_some() {
                        return Err(());
                    }
                    let command = p.read_simple_command(stk).await?;
                    let is_redirected = matches!(&*command.inner, InnerToken::T_Redirecting { redirs, .. } if !redirs.is_empty());
                    let takes_it = p.parse_dialect.has(Feature::RedirectedCommandAsAFunction);
                    if is_redirected && !takes_it {
                        return Err(());
                    }
                    Ok(command)
                });
                if let Ok(command) = command.await {
                    return Ok(command);
                }
                // The missing `{` is the error, and not what kept this from being a command.
                self.go_back_to(before);
            }
            let pos = self.pos();
            self.problem_at(
                pos,
                pos,
                Severity::ErrorC,
                1064,
                "Expected a { to open the function definition.",
            );
            self.blame_function_without_a_body(start);
            Err(())
        }
    }

    /// The arithmetic command that bash and ksh run as the body of a function. Where
    /// the `((` opens no arithmetic, they read it as a subshell too.
    async fn read_arithmetic_body(&mut self, stk: &mut Stk) -> Option<Token> {
        let start = self.idx;
        if !self.string_peek("((") || self.subshells_by_word.contains(&start) {
            return None;
        }
        let before = self.checkpoint();
        let body = self
            .try_parse(stk, async |p, stk| p.read_arithmetic_command(stk).await)
            .await;
        if body.is_ok() {
        } else {
            self.go_back_to(before);
            self.subshells_by_word.insert(start);
        }
        body.ok()
    }

    /// A function body without braces, such as `f() case $1 in a) ;; esac`.
    /// Upstream refuses these, and reads `f() (( a > b ))` as a subshell. `None` where
    /// the shell takes none that starts here.
    async fn read_bare_function_body(
        &mut self,
        stk: &mut Stk,
        has_keyword: bool,
    ) -> PResult<Option<Token>> {
        let dialect = self.parse_dialect;
        let takes = |keyword| takes_as_the_body_of_a_function(dialect, keyword, has_keyword);
        if self.peek() == Some('(') {
            return Ok(if takes("((") {
                self.read_arithmetic_body(stk).await
            } else {
                None
            });
        }
        let mut found = None;
        for keyword in COMPOUND_KEYWORDS.into_iter().chain(["[["]) {
            if takes(keyword) && self.keyword_ahead(stk, keyword).await {
                found = Some(keyword);
                break;
            }
        }
        let Some(keyword) = found else {
            return Ok(None);
        };
        // The loops that the shell refuses are errors in there, at any depth.
        let own_body = dialect.has(Feature::OnlyPosixLoops).then(|| self.pos());
        let outer_body = std::mem::replace(&mut self.body_for_dash, own_body);
        let body = match keyword {
            "if" => self.read_if_clause(stk).await,
            "while" => self.read_while_clause(stk).await,
            "until" => self.read_until_clause(stk).await,
            "for" => self.read_for_clause(stk).await,
            "case" => self.read_case_clause(stk).await,
            "select" => self.read_select_clause(stk).await,
            _ => self.read_condition(stk).await,
        };
        self.body_for_dash = outer_body;
        body.map(Some)
    }

    /// `readParens`: `( )` with anything between it reported as a doomed
    /// attempt at a parameter list, then skipped.
    fn read_function_parens(&mut self) -> PResult<()> {
        self.char('(')?;
        self.spacing();
        if self.char(')').is_ok() {
            return Ok(());
        }
        let pos = self.pos();
        self.problem_at(
            pos,
            pos,
            Severity::ErrorC,
            1065,
            "Trying to declare parameters? Don't. Use () and refer to params as $1, $2..",
        );
        while matches!(self.peek(), Some(c) if c != '\n' && c != ')' && c != '{') {
            self.bump();
        }
        self.char(')').map(|_| ())
    }

    pub(super) async fn read_function_def(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::Function, async |p, stk| {
            p.read_function_def_body(stk).await
        })
        .await
    }

    async fn read_function_def_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        // `functionSignature <- try readFunctionSignature`: everything up to
        // the body is one `try`, so a word that is not a function name leaves
        // the cursor at the keyword and `readCommand` goes on to read
        // `function` as the ordinary command name it is in a POSIX shell.
        let sm = self.mark();
        let mut keyword = None;
        let signature = self
            .try_parse(stk, async |p, stk| {
                // `try $ string "function" >> whitespace`: a plain string, with no
                // missing-space warning of its own, and the one whitespace
                // character it requires may be a line feed -- `function\nfoo\n{`
                // is a function definition whose `{` is missing.
                let end = if let Some((length, next)) = p.function_over_lines() {
                    for _ in 0..length {
                        p.bump();
                    }
                    let end = p.pos();
                    for _ in length..next {
                        p.bump();
                    }
                    end
                } else {
                    p.string("function")?;
                    p.pos()
                };
                p.whitespace(stk).await?;
                keyword = Some((start, end));
                p.spacing();
                let name = p.read_function_name_ext(true)?;
                let had_spaces = !p.spacing().is_empty();
                // optional ()
                let takes_none = p.coproc_body == Some(start)
                    || !takes_as_the_body_of_a_function(p.parse_dialect, "((", true);
                let arithmetic = if takes_none {
                    None
                } else {
                    p.read_arithmetic_body(stk).await
                };
                let has_body = arithmetic.is_some();
                let has_parens = if p.peek() == Some('(') && !has_body {
                    p.read_function_parens()?;
                    true
                } else {
                    false
                };
                let is_joined = !had_spaces && !has_body;
                if !has_parens && is_joined && matches!(p.peek(), Some('{' | '(')) {
                    let pos = p.pos();
                    p.problem_at(
                        pos,
                        pos,
                        Severity::ErrorC,
                        1095,
                        "You need a space or linefeed between the function name and body.",
                    );
                }
                Ok((name, has_parens, arithmetic))
            })
            .await;
        self.keywords.extend(keyword);
        // `readFunctionSignature = readWithFunction <|> readWithoutFunction`,
        // both inside the one `called "function"`: `function(){ :; }` is a
        // function *named* `function`, since the keyword form wants whitespace
        // after the word. Once that whitespace is read, `<|>` has nothing to
        // try: `function (` is the command `function`.
        let (name, has_parens, arithmetic) = match signature {
            Ok(v) => v,
            Err(()) if self.idx == sm.idx && keyword.is_none() => {
                return self.read_posix_function_body(stk).await;
            }
            Err(()) => return Err(()),
        };
        let body = if let Some(body) = arithmetic {
            body
        } else {
            self.allspacing_and_directives(stk).await;
            self.read_function_body(stk, start, true).await?
        };
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(
            id,
            InnerToken::T_Function {
                keyword: true,
                parens: has_parens,
                name,
                body,
            },
        ))
    }

    /// `functionStartChars` then `many functionChars`, which unlike the start
    /// set includes `#` — so `foo#bar` is one name, not a name and a comment.
    /// After the `function` keyword both sets also take `[]*=!`.
    pub(super) fn read_function_name(&mut self) -> PResult<String> {
        self.read_function_name_ext(false)
    }

    /// `functionChars`, with the characters `extra`.
    fn is_function_char(&self, c: char, extra: &str) -> bool {
        c.is_ascii_alphanumeric()
            || "_#:+?-./^@,".contains(c)
            || extra.contains(c)
            || is_in_a_function_name_outside_ascii(self.parse_dialect, c)
    }

    pub(super) fn read_function_name_ext(&mut self, extended: bool) -> PResult<String> {
        let extra = if extended { "[]*=!" } else { "" };
        let mut s = String::new();
        match self.peek() {
            Some(c) if c != '#' && self.is_function_char(c, extra) => {
                self.bump();
                s.push(c);
            }
            _ => return Err(()),
        }
        while let Some(c) = self.peek() {
            if self.is_function_char(c, extra) {
                self.bump();
                s.push(c);
            } else {
                break;
            }
        }
        Ok(s)
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::super::tests::is_not_ok;
    use super::super::tests::is_ok;
    use super::super::tests::is_warning;
    use super::*;

    #[test]
    fn prop_readNormalWord8() {
        assert!(is_warning("(foo\\ \nbar)", Parser::read_subshell));
    }
    #[test]
    fn prop_readNormalWord9() {
        assert!(is_ok("(foo\\ ;\nbar)", Parser::read_subshell));
    }

    #[test]
    fn prop_readIfClause() {
        assert!(is_ok(
            "if false; then foo; elif true; then stuff; more stuff; else cows; fi",
            Parser::read_if_clause
        ));
    }
    #[test]
    fn prop_readIfClause2() {
        assert!(is_warning(
            "if false; then; echo oo; fi",
            Parser::read_if_clause
        ));
    }
    #[test]
    fn prop_readIfClause3() {
        assert!(is_warning(
            "if false; then true; else; echo lol; fi",
            Parser::read_if_clause
        ));
    }
    #[test]
    fn prop_readIfClause4() {
        assert!(is_warning(
            "if false; then true; else if true; then echo lol; fi; fi",
            Parser::read_if_clause
        ));
    }
    #[test]
    fn prop_readIfClause5() {
        assert!(is_ok(
            "if false; then true; else\nif true; then echo lol; fi; fi",
            Parser::read_if_clause
        ));
    }
    #[test]
    fn prop_readIfClause6() {
        assert!(is_warning(
            "if true\nthen\nDo the thing\nfi",
            Parser::read_if_clause
        ));
    }

    #[test]
    fn prop_readSubshell() {
        assert!(is_ok(
            "( cd /foo; tar cf stuff.tar * )",
            Parser::read_subshell
        ));
    }

    #[test]
    fn prop_readBraceGroup() {
        assert!(is_ok("{ a; b | c | d; e; }", Parser::read_brace_group));
    }
    #[test]
    fn prop_readBraceGroup2() {
        assert!(is_warning("{foo;}", Parser::read_brace_group));
    }
    #[test]
    fn prop_readBraceGroup3() {
        assert!(is_ok("{(foo)}", Parser::read_brace_group));
    }

    #[test]
    fn prop_readBatsTest1() {
        assert!(is_ok(
            "@test 'can parse' {\n  true\n}",
            Parser::read_bats_test
        ));
    }
    #[test]
    fn prop_readBatsTest2() {
        assert!(is_ok(
            "@test random text !(@*$Y&! {\n  true\n}",
            Parser::read_bats_test
        ));
    }
    #[test]
    fn prop_readBatsTest3() {
        assert!(is_ok(
            "@test foo { bar { baz {\n  true\n}",
            Parser::read_bats_test
        ));
    }
    #[test]
    fn prop_readBatsTest4() {
        assert!(is_not_ok("@test foo \n{\n true\n}", Parser::read_bats_test));
    }

    #[test]
    fn prop_readWhileClause() {
        assert!(is_ok(
            "while [[ -e foo ]]; do sleep 1; done",
            Parser::read_while_clause
        ));
    }

    #[test]
    fn prop_readUntilClause() {
        assert!(is_ok(
            "until kill -0 $PID; do sleep 1; done",
            Parser::read_until_clause
        ));
    }

    #[test]
    fn prop_readForClause() {
        assert!(is_ok(
            "for f in *; do rm \"$f\"; done",
            Parser::read_for_clause
        ));
    }
    #[test]
    fn prop_readForClause1() {
        assert!(is_ok("for f in *; { rm \"$f\"; }", Parser::read_for_clause));
    }
    #[test]
    fn prop_readForClause3() {
        assert!(is_ok("for f; do foo; done", Parser::read_for_clause));
    }
    #[test]
    fn prop_readForClause4() {
        assert!(is_ok(
            "for((i=0; i<10; i++)); do echo $i; done",
            Parser::read_for_clause
        ));
    }
    #[test]
    fn prop_readForClause5() {
        assert!(is_ok(
            "for ((i=0;i<10 && n>x;i++,--n))\ndo \necho $i\ndone",
            Parser::read_for_clause
        ));
    }
    #[test]
    fn prop_readForClause6() {
        assert!(is_ok(
            "for ((;;))\ndo echo $i\ndone",
            Parser::read_for_clause
        ));
    }
    #[test]
    fn prop_readForClause7() {
        assert!(is_ok(
            "for ((;;)) do echo $i\ndone",
            Parser::read_for_clause
        ));
    }
    #[test]
    fn prop_readForClause8() {
        assert!(is_ok(
            "for ((;;)) ; do echo $i\ndone",
            Parser::read_for_clause
        ));
    }
    #[test]
    fn prop_readForClause9() {
        assert!(is_ok("for i do true; done", Parser::read_for_clause));
    }
    #[test]
    fn prop_readForClause10() {
        assert!(is_ok("for ((;;)) { true; }", Parser::read_for_clause));
    }
    #[test]
    fn prop_readForClause12() {
        assert!(is_warning(
            "for $a in *; do echo \"$a\"; done",
            Parser::read_for_clause
        ));
    }
    #[test]
    fn prop_readForClause13() {
        assert!(is_ok(
            "for foo\nin\\\n  bar\\\n  baz\ndo true; done",
            Parser::read_for_clause
        ));
    }

    #[test]
    fn prop_readSelectClause1() {
        assert!(is_ok(
            "select foo in *; do echo $foo; done",
            Parser::read_select_clause
        ));
    }
    #[test]
    fn prop_readSelectClause2() {
        assert!(is_ok(
            "select foo; do echo $foo; done",
            Parser::read_select_clause
        ));
    }

    #[test]
    fn prop_readCaseClause() {
        assert!(is_ok(
            "case foo in a ) lol; cow;; b|d) fooo; esac",
            Parser::read_case_clause
        ));
    }
    #[test]
    fn prop_readCaseClause2() {
        assert!(is_ok(
            "case foo\n in * ) echo bar;; esac",
            Parser::read_case_clause
        ));
    }
    #[test]
    fn prop_readCaseClause3() {
        assert!(is_ok(
            "case foo\n in * ) echo bar & ;; esac",
            Parser::read_case_clause
        ));
    }
    #[test]
    fn prop_readCaseClause4() {
        assert!(is_ok(
            "case foo\n in *) echo bar ;& bar) foo; esac",
            Parser::read_case_clause
        ));
    }
    #[test]
    fn prop_readCaseClause5() {
        assert!(is_ok(
            "case foo\n in *) echo bar;;& foo) baz;; esac",
            Parser::read_case_clause
        ));
    }
    #[test]
    fn prop_readCaseClause6() {
        assert!(is_ok(
            "case foo\n in if) :;; done) :;; esac",
            Parser::read_case_clause
        ));
    }

    #[test]
    fn prop_readFunctionDefinition() {
        assert!(is_ok(
            "foo() { command foo --lol \"$@\"; }",
            Parser::read_function_def
        ));
    }
    #[test]
    fn prop_readFunctionDefinition1() {
        assert!(is_ok(
            "foo   (){ command foo --lol \"$@\"; }",
            Parser::read_function_def
        ));
    }
    // Bash and dash run both. `spacing` takes the line continuation.
    #[test]
    fn a_line_continuation_may_stand_between_a_function_name_and_its_parentheses() {
        assert!(is_ok("foo\\\n() { echo hi; }", Parser::read_function_def));
        assert!(is_ok(
            "foo \\\n  () { echo hi; }",
            Parser::read_function_def
        ));
        // A whole script reaches the reader through `looks_like_posix_function`.
        for script in [
            "#!/bin/sh\nfoo\\\n() { echo hi; }\nfoo\n",
            "#!/bin/sh\nfoo \\\n  () { echo hi; }\nfoo\n",
        ] {
            let parsed = crate::script::parser::parse_script_with("-", script, false, None);
            assert!(parsed.root.is_some(), "{script}");
            assert!(parsed.notes.is_empty(), "{script}");
        }
    }
    #[test]
    fn prop_readFunctionDefinition4() {
        assert!(is_warning("foo(a, b) { true; }", Parser::read_function_def));
    }
    #[test]
    fn prop_readFunctionDefinition5() {
        assert!(is_ok(":(){ :|:;}", Parser::read_function_def));
    }
    #[test]
    fn prop_readFunctionDefinition6() {
        assert!(is_ok("?(){ foo; }", Parser::read_function_def));
    }
    #[test]
    fn prop_readFunctionDefinition7() {
        assert!(is_ok("..(){ cd ..; }", Parser::read_function_def));
    }
    #[test]
    fn prop_readFunctionDefinition8() {
        assert!(is_ok("foo() (ls)", Parser::read_function_def));
    }
    #[test]
    fn prop_readFunctionDefinition9() {
        assert!(is_ok("function foo { true; }", Parser::read_function_def));
    }
    #[test]
    fn prop_readFunctionDefinition10() {
        assert!(is_ok(
            "function foo () { true; }",
            Parser::read_function_def
        ));
    }
    #[test]
    fn prop_readFunctionDefinition11() {
        assert!(is_warning(
            "function foo{\ntrue\n}",
            Parser::read_function_def
        ));
    }
    #[test]
    fn prop_readFunctionDefinition12() {
        assert!(is_ok("function []!() { true; }", Parser::read_function_def));
    }
    #[test]
    fn prop_readFunctionDefinition13() {
        assert!(is_ok("@require(){ true; }", Parser::read_function_def));
    }
    #[test]
    fn prop_readFunctionDefinition14() {
        assert!(is_ok("foo#bar(){ :; }", Parser::read_function_def));
    }
    #[test]
    fn prop_readFunctionDefinition15() {
        assert!(is_not_ok("#bar(){ :; }", Parser::read_function_def));
    }

    #[test]
    fn prop_readCompoundCommand() {
        assert!(is_ok(
            "{ echo foo; }>/dev/null",
            Parser::read_compound_command
        ));
    }
}
