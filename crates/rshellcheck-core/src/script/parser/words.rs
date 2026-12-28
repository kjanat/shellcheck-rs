//! Words: literals, quotes, globs, brace expansion and `$`-expansions (`ShellCheck.Parser` readNormalWord family).
use super::BRACED_QUOTABLE;
use super::DOUBLE_QUOTABLE;
use super::InnerToken;
use super::PARAM_SUB_SPECIAL_CHARS;
use super::PResult;
use super::Parser;
use super::Piped;
use super::Position;
use super::QUOTABLE_CHARS;
use super::Severity;
use super::Token;
use super::UNICODE_DOUBLE_QUOTES;
use super::UNICODE_SINGLE_QUOTES;
use super::is_glob_class_terminator;
use super::is_letter;
use super::is_unicode_quote;
use super::is_upstream_variable_char;
use super::looks_blank;
use super::unescape_backtick;
use crate::script::keywords::CLOSING_KEYWORDS;
use crate::script::literals::only_literal_string;
use crate::script::names::is_variable_char;
use crate::script::names::is_variable_start_char;
use crate::script::syntax_error::Construct;
use crate::shells::dialect::Dialect;
use reblessive::Stk;

use super::located_syntax_error::NestedText;
use super::located_syntax_error::TextInTheScript;
use super::syntax_errors::ends_a_word;

/// Whether the text ends with a `$` that starts an expansion: not one in `\$`, nor the end of `$$`.
fn ends_with_a_dollar(text: &[char]) -> bool {
    let run = |text: &[char], c| text.iter().rev().take_while(|found| **found == c).count();
    let dollars = run(text, '$');
    let backslashes = run(&text[..text.len() - dollars], '\\');
    // A backslash takes the first of them.
    dollars > 0 && (dollars - backslashes % 2) % 2 == 1
}

/// Whether what a brace expansion holds is one word to the shell: no operator stands in it, save in
/// quotes, behind a backslash or in an expansion.
fn is_one_word(braced: &Token) -> bool {
    match &*braced.inner {
        InnerToken::T_BraceExpansion(parts) | InnerToken::T_NormalWord(parts) => {
            parts.iter().all(is_one_word)
        }
        InnerToken::T_Literal(text) => {
            let mut is_escaped = false;
            !text.contains(|c| {
                let is_plain = !std::mem::take(&mut is_escaped);
                is_escaped = is_plain && c == '\\';
                is_plain && ";|&<>()".contains(c)
            })
        }
        _ => true,
    }
}

/// Whether the word was probably meant to close a block. `echo or else` is English.
fn is_a_misplaced_keyword(word: &str) -> bool {
    CLOSING_KEYWORDS.contains(&word) && !matches!(word, "else" | "elif")
}

impl Parser {
    // words

    /// `readNormalWord` = many1 word parts -> `T_NormalWord`
    pub(super) async fn read_normal_word(&mut self, stk: &mut Stk) -> PResult<Token> {
        let ends_at_a_brace = self.parse_dialect.ends_a_group_without_a_semicolon();
        self.read_normalish_word(stk, is_a_misplaced_keyword, ends_at_a_brace)
            .await
    }

    /// The value of an assignment, which keeps the `}` of `{ x=1}` in zsh too.
    pub(super) async fn read_assigned_word(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.read_normalish_word(stk, is_a_misplaced_keyword, false)
            .await
    }

    /// `readPatternWord`: only `esac` can be the keyword a case pattern was
    /// meant to close.
    pub(super) async fn read_pattern_word(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.read_normalish_word(stk, |word| word == "esac", false)
            .await
    }

    pub(super) async fn read_normalish_word(
        &mut self,
        stk: &mut Stk,
        is_a_closing: fn(&str) -> bool,
        ends_at_a_brace: bool,
    ) -> PResult<Token> {
        let start = self.pos();
        let pos = self.pos();
        let mut parts = Vec::new();
        loop {
            let before = self.idx;
            if ends_at_a_brace && self.is_at_the_brace_of_a_group(&parts) {
                break;
            }
            if let Ok(p) = self.read_normal_word_part(stk).await {
                parts.push(p);
            } else {
                // `many1`: a part that failed after consuming input fails
                // the whole word, so a trailing `\` is a parse error rather
                // than a word that quietly ends early.
                if self.idx != before {
                    return Err(());
                }
                break;
            }
        }
        if parts.is_empty() {
            return Err(());
        }
        // `checkPossibleTermination`: a whole word that is just a closing
        // keyword was probably meant to close the block.
        if let [only] = parts.as_slice()
            && let InnerToken::T_Literal(s) = only.inner()
            && is_a_closing(s)
        {
            let msg =
                format!("Use semicolon or linefeed before '{s}' (or quote to make it literal).");
            self.problem_at(pos, pos, Severity::WarningC, 1010, &msg);
        }
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_NormalWord(parts)))
    }

    /// Whether the `}` here ends both the word of these parts and the group around it, as in the
    /// `{ echo a}` of zsh. The one of `{a}` belongs to the word.
    fn is_at_the_brace_of_a_group(&self, parts: &[Token]) -> bool {
        let count = |brace: &str| {
            let is_one =
                |part: &&Token| matches!(part.inner(), InnerToken::T_Literal(s) if s == brace);
            parts.iter().filter(is_one).count()
        };
        self.peek() == Some('}')
            && self.peek_at(1).is_none_or(ends_a_word)
            && count("{") <= count("}")
    }

    pub(super) async fn read_normal_word_part(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.read_normal_word_part_end(stk, "").await
    }

    /// `readNormalWordPart end`: `end` is the caller's terminator set, which
    /// only the literal run needs (an index span ends at `]`).
    pub(super) async fn read_normal_word_part_end(
        &mut self,
        stk: &mut Stk,
        end: &str,
    ) -> PResult<Token> {
        // `checkForParenthesis`: no word part can start with `(`. A process
        // substitution never reaches here with one, since `readProcSub` takes
        // the `<`/`>` first.
        if self.peek() == Some('(') {
            let pos = self.pos();
            self.problem_at(
                pos,
                pos,
                Severity::ErrorC,
                1036,
                "'(' is invalid here. Did you forget to escape it?",
            );
        }
        match self.peek() {
            // Parsec records an error for running out of input like any other,
            // and it is the furthest one a word ever reaches. `many` swallows
            // the failure but not the error, which is how `if[ ]{` reports past
            // the `{` that `isFollowedBy readNormalWord` looked at.
            None => {
                self.fail_implicitly();
                Err(())
            }
            Some(c) => match c {
                '\'' => self.read_single_quoted(stk).await,
                '"' => self.read_double_quoted(stk).await,
                '$' => self.read_dollar(stk, false).await,
                '`' | '´' => self.read_backticked(stk, false).await,
                // extglob start: ?*@!+ followed by '('
                _ if "?*@!+".contains(c) && self.peek_at(1) == Some('(') => {
                    self.read_extglob(stk).await
                }
                '*' | '?' | '[' => self.read_glob(stk).await,
                // Lone extglob-start chars (@ ! +) become globby literals,
                // matching `readGlobbyLiteral`.
                '@' | '!' | '+' => {
                    let start = self.pos();
                    self.bump();
                    let id = self.next_id_between(start, self.pos());
                    Ok(Token::new(id, InnerToken::T_Literal(c.to_string())))
                }
                // `readProcSub`'s `try` reads the `<`/`>` before it checks for
                // the `(`, so even when this is not a process substitution
                // Parsec's error ends up past the operator -- which is the
                // position a failure here reports.
                '<' | '>' => {
                    let pm = self.mark();
                    if let Ok(t) = self.read_proc_sub(stk).await {
                        Ok(t)
                    } else {
                        // Its `try` only covers the `<(`: past that, the
                        // `choice` has nothing left to try.
                        if self.idx != pm.idx {
                            return Err(());
                        }
                        self.read_normal_literal(stk, end).await
                    }
                }
                // `readUnicodeQuote`: a curly quote is a literal, and a warning.
                _ if is_unicode_quote(c) => self.read_unicode_quote(),
                '{' | '}' => self.read_brace_or_literal(stk).await,
                _ => self.read_normal_literal(stk, end).await,
            },
        }
    }

    /// `readUnicodeQuote`: a curly quote where a real one was meant. It reads
    /// as an ordinary literal, with a warning.
    fn read_unicode_quote(&mut self) -> PResult<Token> {
        let start = self.pos();
        let c = self.bump().ok_or(())?;
        let end = self.pos();
        let id = self.next_id_between(start, end);
        self.problem_at(
            start,
            end,
            Severity::WarningC,
            1110,
            "This is a unicode quote. Delete and retype it (or quote to make literal).",
        );
        Ok(Token::new(id, InnerToken::T_Literal(c.to_string())))
    }

    pub(super) async fn read_single_quoted(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::SingleQuotedString, async |p, _stk| {
            p.read_single_quoted_body()
        })
        .await
    }

    fn read_single_quoted_body(&mut self) -> PResult<Token> {
        let start = self.pos();
        self.char('\'')?;
        let mut s = String::new();
        // `readSingleQuotedPart`: literal runs, `readSingleEscaped` (the
        // backslash stays literal, but escaping a quote this way does not
        // work), and a curly quote, which is worth a warning.
        loop {
            match self.peek() {
                None | Some('\'') => break,
                Some('\\') => {
                    let pos = self.pos();
                    self.bump();
                    if self.eof() {
                        // `lookAhead anyChar` after the backslash, which at the
                        // end of the input fails where it stands -- and says so,
                        // since Parsec records an error for a failure of its own
                        // making as much as for a deliberate one.
                        self.fail_implicitly();
                        return Err(());
                    }
                    if self.peek() == Some('\'') {
                        self.problem_at(
                            pos,
                            pos,
                            Severity::InfoC,
                            1003,
                            "Want to escape a single quote? echo 'This is how it'\\''s done'.",
                        );
                    }
                    s.push('\\');
                }
                Some(c) if UNICODE_SINGLE_QUOTES.contains(c) => {
                    let pos = self.pos();
                    self.bump();
                    self.problem_at(
                        pos,
                        pos,
                        Severity::WarningC,
                        1112,
                        "This is a unicode quote. Delete and retype it (or ignore/doublequote for literal).",
                    );
                    s.push(c);
                }
                Some(c) => {
                    self.bump();
                    s.push(c);
                }
            }
        }
        let end = self.pos();
        if self.char('\'').is_err() {
            return self.fail_with("Expected end of single quoted string");
        }
        // A letter (or another quote) right after the closing quote: either the
        // apostrophe in `it's` ended the string, or a quote was left open.
        if let Some(c) = self
            .suspect_char_after_quotes()
            .or_else(|| self.peek().filter(|&c| c == '\''))
        {
            if s.chars().next_back().is_some_and(is_letter) && is_letter(c) {
                self.problem_at(
                    end,
                    end,
                    Severity::WarningC,
                    1011,
                    "This apostrophe terminated the single quoted string!",
                );
            } else if s.contains('\n') && !s.starts_with('\n') {
                self.suggest_forgot_closing_quote(&start, &end, "single quoted string");
            }
        }
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_SingleQuoted(s)))
    }

    pub(super) async fn read_double_quoted(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::DoubleQuotedString, async |p, stk| {
            p.read_double_quoted_body(stk).await
        })
        .await
    }

    /// `doubleQuotedPart = readDoubleLiteral <|> readDoubleQuotedDollar <|>
    /// readQuotedBackTicked <|> readUnicodeQuote`: bare alternations, so an
    /// alternative that consumed before failing leaves the rest out of reach
    /// and takes the enclosing `many` with it.
    pub(super) async fn read_double_quoted_part(&mut self, stk: &mut Stk) -> PResult<Token> {
        let m = self.mark();
        match self.read_double_literal_run(stk).await {
            Ok(t) => return Ok(t),
            Err(()) => {
                if self.idx != m.idx {
                    return Err(());
                }
            }
        }
        match self.read_dollar(stk, true).await {
            Ok(t) => return Ok(t),
            Err(()) => {
                if self.idx != m.idx {
                    return Err(());
                }
            }
        }
        match self.read_backticked(stk, true).await {
            Ok(t) => return Ok(t),
            Err(()) => {
                if self.idx != m.idx {
                    return Err(());
                }
            }
        }
        // `readUnicodeQuote`, the double-quoted variant.
        match self.peek() {
            Some(c) if UNICODE_DOUBLE_QUOTES.contains(c) => {
                let pos = self.pos();
                self.bump();
                let id = self.next_id_between(pos, self.pos());
                // `parseProblemAt pos`, so zero-width at the quote.
                self.problem_at(
                    pos,
                    pos,
                    Severity::WarningC,
                    1111,
                    "This is a unicode quote. Delete and retype it (or ignore/singlequote for literal).",
                );
                Ok(Token::new(id, InnerToken::T_Literal(c.to_string())))
            }
            _ => Err(()),
        }
    }

    /// `many doubleQuotedPart`: stops where every alternative declines without
    /// consuming (the closing quote, or the end of the input).
    pub(super) async fn read_double_quoted_parts(&mut self, stk: &mut Stk) -> PResult<Vec<Token>> {
        let mut parts = Vec::new();
        loop {
            let before = self.idx;
            if let Ok(t) = self.read_double_quoted_part(stk).await {
                parts.push(t);
            } else {
                if self.idx != before {
                    return Err(());
                }
                return Ok(parts);
            }
        }
    }

    async fn read_double_quoted_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        self.char('"')?;
        let parts = self.read_double_quoted_parts(stk).await?;
        let end = self.pos();
        if self.char('"').is_err() {
            return self.fail_with("Expected end of double quoted string");
        }
        if self.suspect_char_after_quotes().is_some() || matches!(self.peek(), Some('$' | '"')) {
            let literal = |t: &Token| match t.inner() {
                InnerToken::T_Literal(s) => Some(s.clone()),
                _ => None,
            };
            let has_line_feed = parts.iter().filter_map(literal).any(|s| s.contains('\n'));
            let starts_with_line_feed = parts
                .first()
                .and_then(literal)
                .is_some_and(|s| s.starts_with('\n'));
            if has_line_feed && !starts_with_line_feed {
                self.suggest_forgot_closing_quote(&start, &end, "double quoted string");
            }
        }
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_DoubleQuoted(parts)))
    }

    pub(super) async fn read_double_literal_run(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        let from = self.idx;
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if c == '\\' {
                // `readDoubleEscaped`: `(linefeed >> return "") <|> fmap return
                // doubleQuotable <|> (anyChar >>= \c -> return [bs, c])`.
                let nxt = self.peek_at(1);
                if matches!(nxt, Some('\n' | '\r')) {
                    self.bump();
                    self.linefeed(stk).await?;
                    continue;
                }
                if let Some(n) = nxt
                    && DOUBLE_QUOTABLE.contains(n)
                {
                    self.bump();
                    self.bump();
                    s.push(n);
                    continue;
                }
                self.bump();
                if nxt.is_none() {
                    // `readDoubleEscaped`'s last alternative is `anyChar`, so a
                    // backslash at the end of the input is a failure that has
                    // consumed, and `many1` inside the `many` of parts cannot
                    // recover from it.
                    self.fail_implicitly();
                    return Err(());
                }
                s.push('\\');
                continue;
            }
            // `readDoubleLiteral` stops at `doubleQuotableChars ++ unicodeDoubleQuotes`.
            if DOUBLE_QUOTABLE.contains(c) || UNICODE_DOUBLE_QUOTES.contains(c) {
                break;
            }
            self.bump();
            s.push(c);
        }
        if self.idx == from {
            return Err(());
        }
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_Literal(s)))
    }

    pub(super) async fn read_normal_literal(
        &mut self,
        stk: &mut Stk,
        custom_end: &str,
    ) -> PResult<Token> {
        let start = self.pos();
        let mut s = String::new();
        // standard end: "[{}" ++ quotableChars ++ extglobStartChars ++ unicode quotes.
        // Must include `'` so a mid-word single quote starts a T_SingleQuoted part
        // rather than being swallowed into the literal.
        let standard_end = "[{}|&;<>()\\ \t\n\r\u{A0}\"'$`?*@!+";
        let from = self.idx;
        loop {
            match self.peek() {
                Some('\\') => s.push_str(&self.read_normal_escaped(stk).await?),
                Some(c)
                    if !custom_end.contains(c)
                        && !standard_end.contains(c)
                        && !UNICODE_DOUBLE_QUOTES.contains(c)
                        && !UNICODE_SINGLE_QUOTES.contains(c) =>
                {
                    self.bump();
                    s.push(c);
                }
                _ => break,
            }
        }
        // `many1`, so what matters is that a part was read — a line
        // continuation is a part that stands for no text at all. Reading none
        // is a failure Parsec records at this position like any other, and
        // for a redirection whose target is a comment it is the furthest one:
        // `echo >#` then a newline fails at the newline.
        if self.idx == from {
            self.fail_implicitly();
            return Err(());
        }
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_Literal(s)))
    }

    /// `readNormalEscaped`: a backslash escape outside of quotes. Yields the
    /// literal text it stands for — empty for a line continuation, since the
    /// shell splices the lines together.
    pub(super) async fn read_normal_escaped(&mut self, stk: &mut Stk) -> PResult<String> {
        self.called(stk, Construct::EscapedCharacter, async |p, _stk| {
            p.read_normal_escaped_body()
        })
        .await
    }

    fn read_normal_escaped_body(&mut self) -> PResult<String> {
        let pos = self.pos();
        self.char('\\')?;
        // `quotable <|> oneOf "?*@!+[]{}.,~#"`: escaping these is meaningful,
        // so there is nothing to report.
        if let Ok(c) = self.almost_space() {
            self.check_trailing_spaces(&pos);
            return Ok(c.to_string());
        }
        let next = self.peek().ok_or(())?;
        if QUOTABLE_CHARS.contains(next) || "?*@!+[]{}.,~#".contains(next) {
            self.bump();
            if next == ' ' {
                self.check_trailing_spaces(&pos);
            }
            return Ok(if next == '\n' {
                String::new()
            } else {
                next.to_string()
            });
        }
        // Anything else: the backslash is dropped and the character stands for
        // itself, which is rarely what was meant.
        self.bump();
        let (code, message) = match next {
            'n' | 't' | 'r' => {
                let name = match next {
                    'n' => "line feed",
                    't' => "tab",
                    _ => "carriage return",
                };
                let alternative = if next == 'n' {
                    "a quoted, literal line feed".to_string()
                } else {
                    format!("\"$(printf '\\{next}')\"")
                };
                (
                    1012,
                    format!(
                        "\\{next} is just literal '{next}' here. For {name}, use {alternative} instead."
                    ),
                )
            }
            _ => (
                1001,
                format!("This \\{next} will be a regular '{next}' in this context."),
            ),
        };
        let severity = if code == 1012 {
            Severity::WarningC
        } else {
            Severity::InfoC
        };
        self.note_at(pos, pos, severity, code, &message);
        Ok(next.to_string())
    }

    /// `checkTrailingSpaces`: `\` followed by nothing but blanks to the end of
    /// the line looks like a line continuation but is a literal space.
    fn check_trailing_spaces(&mut self, pos: &Position) {
        // Scanned by hand rather than through `line_whitespace`: Haskell does
        // this inside `lookAhead . try`, which rolls back the SC1018 notes a
        // unicode space would otherwise leave behind.
        let mut i = 0;
        while self.peek_at(i).is_some_and(looks_blank) {
            i += 1;
        }
        let at_end = matches!(
            (self.peek_at(i), self.peek_at(i + 1)),
            (None | Some('\n'), _) | (Some('\r'), Some('\n'))
        );
        if at_end {
            self.problem_at(
                *pos,
                *pos,
                Severity::ErrorC,
                1101,
                "Delete trailing spaces after \\ to break line (or use quotes for literal space).",
            );
        }
    }

    pub(super) async fn read_glob(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        match self.peek() {
            Some(c @ ('*' | '?')) => {
                self.bump();
                let id = self.next_id_between(start, self.pos());
                Ok(Token::new(id, InnerToken::T_Glob(c.to_string())))
            }
            Some('[') => {
                let m = self.mark();
                if let Ok(class) = self.read_glob_class(stk, start).await {
                    return Ok(class);
                }
                self.reset(m);
                // globby literal '['
                self.bump();
                let id = self.next_id_between(start, self.pos());
                Ok(Token::new(id, InnerToken::T_Literal("[".to_string())))
            }
            _ => Err(()),
        }
    }

    pub(super) async fn read_glob_class(
        &mut self,
        stk: &mut Stk,
        start: Position,
    ) -> PResult<Token> {
        self.char('[')?;
        let mut body = String::from("[");
        if let Ok(c) = self.one_of("!^") {
            body.push(c);
        }
        // `guard $ not (null leadingBracket) || not (null s)`: a `]` right
        // after the `[` is a member of the class, and enough on its own, so
        // `[]]` is a class holding a bracket.
        let leading = self.one_of("]");
        if let Ok(c) = leading {
            body.push(c);
        }
        let mut had = leading.is_ok();
        loop {
            // predefined [:class:]
            let m = self.mark();
            if self.string("[:").is_ok() {
                let mut cls = String::new();
                while let Ok(c) = self.satisfy(char::is_alphabetic) {
                    cls.push(c);
                }
                // Only the `[:` is behind a `try` in `predefined`: past it, a
                // missing name or `:]` fails the whole class.
                if cls.is_empty() || self.string(":]").is_err() {
                    return Err(());
                }
                body.push_str("[:");
                body.push_str(&cls);
                body.push_str(":]");
                had = true;
                continue;
            }
            self.reset(m);
            // Faithful port of `readClass`'s inner
            // `many (predefined <|> readNormalLiteralPart "]" <|> globchars)`.
            // `predefined` ([:class:]) is handled above. Here we handle escapes,
            // globchars (`![` + extglobStartChars), and normal literal parts,
            // stopping on `]`/EOF or any char in `customEnd ++ standardEnd`.
            match self.peek() {
                Some(']') | None => break,
                // `readNormalEscaped` yields the text the escape stands for, so
                // `[\|]` is a class holding a `|`, not a backslash and a pipe.
                Some('\\') => {
                    let s = self.read_normal_escaped(stk).await?;
                    body.push_str(&s);
                    had = true;
                }
                // globchars = oneOf ("![" ++ extglobStartChars): accepted as a
                // single char even though they otherwise terminate a literal run.
                Some(c) if "![?*@+".contains(c) => {
                    self.bump();
                    body.push(c);
                    had = true;
                }
                // standardEnd = "[{}" ++ quotableChars ++ extglobStartChars ++
                // unicodeDoubleQuotes (minus `\` handled above, and `[`/extglob
                // handled as globchars). These terminate the class body.
                Some(c) if is_glob_class_terminator(c) => break,
                Some(c) => {
                    self.bump();
                    body.push(c);
                    had = true;
                }
            }
        }
        if !had {
            return Err(());
        }
        self.char(']')?;
        body.push(']');
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_Glob(body)))
    }

    pub(super) async fn read_brace_or_literal(&mut self, stk: &mut Stk) -> PResult<Token> {
        // Faithful port of `readBraced <|> readLiteralCurlyBraces` from
        // `readNormalWordPart`: try a real brace expansion (`{a,b}`, `{1..3}`,
        // nested, with recursive element words); if it is not a valid brace
        // expansion, fall back to a bare `{` (or `}`) literal so non-expansions
        // still parse.
        let start = self.pos();
        if self.peek() == Some('{') {
            let m = self.mark();
            // `readBraced = try braceExpansion`: the `try` is the whole of it,
            // so a commitment made while reading what turned out not to be an
            // expansion goes back with the cursor. Without that, `o{$(` gives
            // up inside the `$(` and the literal `{`'s SC1083 is dropped as
            // something the parse never reached.
            if let Ok(t) = self
                .try_parse(stk, async |p, stk| p.read_braced(stk).await)
                .await
            {
                return Ok(t);
            }
            self.reset(m);
            // `findParam`: `{}` is the find -exec placeholder and passes
            // without comment; a lone brace is flagged by `literalBraces`.
            if self.peek_at(1) == Some('}') {
                self.bump();
                self.bump();
                let id = self.next_id_between(start, self.pos());
                return Ok(Token::new(id, InnerToken::T_Literal("{}".to_string())));
            }
            if let Some(end) = self.end_of_a_revision_brace() {
                self.revision_brace_end = Some(end);
            } else {
                self.literal_brace_problem('{', start);
            }
            self.bump();
            let id = self.next_id_between(start, self.pos());
            return Ok(Token::new(id, InnerToken::T_Literal("{".to_string())));
        }
        // bare '}'
        if self.peek() != Some('}') {
            return Err(());
        }
        if self.revision_brace_end != Some(self.idx) {
            self.literal_brace_problem('}', start);
        }
        self.bump();
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_Literal("}".to_string())))
    }

    /// The index of the `}` of a Git revision such as `HEAD^{tree}` or `stash@{$n}`, for a parser at
    /// its `{`. The shell passes those braces on as they are.
    fn end_of_a_revision_brace(&self) -> Option<usize> {
        let (operator, before) = self.input[..self.idx].split_last()?;
        if !matches!(operator, '^' | '@') || *operator == '@' && ends_with_a_dollar(before) {
            return None;
        }
        let mut depth = 0;
        for index in self.idx + 1..self.input.len() {
            match self.input[index] {
                '{' if self.input[index - 1] == '$' => depth += 1,
                '}' if depth > 0 => depth -= 1,
                '}' => return Some(index),
                c if c.is_whitespace() || "{;|&<>()`'\"\\".contains(c) => return None,
                _ => {}
            }
        }
        None
    }

    /// `literalBraces`: a curly brace that is not part of an expansion is
    /// taken literally, which is usually a missing `;` or a forgotten quote.
    fn literal_brace_problem(&mut self, c: char, pos: Position) {
        self.problem_at(
            pos,
            pos,
            Severity::WarningC,
            1083,
            &format!("This {c} is literal. Check expression (missing ;/\\n?) or quote it."),
        );
    }

    /// `readBraced = try braceExpansion` (Parser.hs). A brace expansion is
    /// `'{' (bracedElement `sepBy1` ',') '}'` guarded so it needs either >=2
    /// elements, or a single element whose literal string contains "..".
    /// Returns `Err` (leaving the input untouched) when it is not one.
    pub(super) async fn read_braced(&mut self, stk: &mut Stk) -> PResult<Token> {
        let index = self.idx;
        if self.peek() != Some('{') {
            self.fail_implicitly();
            return Err(());
        }
        if let Some(Err((failure, frames))) = self.brace_expansions.get(&index) {
            // Reading the `{` drops the failure from before it.
            self.failure.clone_from(failure);
            self.contexts.append(frames.clone());
            return Err(());
        }
        let was_committed = self.committed;
        let depth = self.contexts.len();
        let braced = self.read_new_braced(stk).await;
        if self.committed == was_committed {
            let answer = match braced {
                Ok(ref braced) => Ok(is_one_word(braced)),
                Err(()) => Err((self.failure.clone(), self.contexts.skip(depth))),
            };
            self.brace_expansions.insert(index, answer);
        }
        braced
    }

    /// Whether the `{` here starts a brace expansion that is one word, as in `{echo,a}`. A shell finds
    /// its words before it expands braces, so in `{(,a}` the `{` is a word of its own.
    pub(super) async fn is_at_a_word_in_braces(&mut self, stk: &mut Stk) -> bool {
        if let Some(answer) = self.brace_expansions.get(&self.idx) {
            return matches!(answer, Ok(true));
        }
        self.peek_ahead(stk, async |p, stk| stk.run(|stk| p.read_braced(stk)).await)
            .await
            .is_some_and(|braced| is_one_word(&braced))
    }

    async fn read_new_braced(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        let m = self.mark();
        self.char('{')?;
        // bracedElement `sepBy1` ','  — bracedElement always succeeds (`many`),
        // so there is at least one element.
        let mut elements = vec![self.read_braced_element(stk).await];
        while self.peek() == Some(',') {
            self.bump();
            elements.push(self.read_braced_element(stk).await);
        }
        let guard_ok = match elements.len() {
            0 => false,
            1 => only_literal_string(&elements[0]).contains(".."),
            _ => true,
        };
        if !guard_ok {
            self.reset(m);
            return Err(());
        }
        if elements.len() > 1 && !self.committed {
            // The elements are read. What stopped the last one doesn't matter, but where it ends.
            self.failure = None;
        }
        if self.char('}').is_err() {
            self.reset(m);
            return Err(());
        }
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_BraceExpansion(elements)))
    }

    /// `bracedElement = T_NormalWord `withParser` many [ braceExpansion,
    /// readDollarExpression, readSingleQuoted, readDoubleQuoted, braceLiteral ]`.
    /// `many` never fails, so this always yields a (possibly empty) `NormalWord`.
    pub(super) async fn read_braced_element(&mut self, stk: &mut Stk) -> Token {
        let start = self.pos();
        let mut parts = Vec::new();
        loop {
            // nested brace expansion
            let m = self.mark();
            if let Ok(t) = stk.run(|stk| self.read_braced(stk)).await {
                parts.push(t);
                continue;
            }
            self.reset(m);
            // readDollarExpression = ensureDollar >> readDollarExp (no lonely $,
            // no $'..'/$"..")
            if self.peek() == Some('$') {
                let m2 = self.mark();
                if let Ok(t) = self.read_dollar_exp(stk).await {
                    parts.push(t);
                    continue;
                }
                self.reset(m2);
            }
            if self.peek() == Some('\'')
                && let Ok(t) = self.read_single_quoted(stk).await
            {
                parts.push(t);
                continue;
            }
            if self.peek() == Some('"')
                && let Ok(t) = self.read_double_quoted(stk).await
            {
                parts.push(t);
                continue;
            }
            if let Ok(t) = self.read_brace_literal() {
                parts.push(t);
                continue;
            }
            break;
        }
        let id = self.next_id_between(start, self.pos());
        Token::new(id, InnerToken::T_NormalWord(parts))
    }

    /// `braceLiteral = T_Literal `withParser` readGenericLiteral1 (oneOf
    /// "{}\"$'," <|> whitespace)`. Reads at least one char, keeping escape
    /// backslashes verbatim (except `\<newline>`, which produces nothing).
    pub(super) fn read_brace_literal(&mut self) -> PResult<Token> {
        const fn is_brace_ws(c: char) -> bool {
            matches!(
                c,
                ' ' | '\t'
                    | '\n'
                    | '\r'
                    | '\u{A0}'
                    | '\u{2002}'
                    | '\u{2003}'
                    | '\u{2004}'
                    | '\u{2005}'
                    | '\u{2006}'
                    | '\u{2007}'
                    | '\u{2008}'
                    | '\u{2009}'
                    | '\u{200B}'
                    | '\u{202F}'
            )
        }
        let start = self.pos();
        // `reluctantlyTill1` begins with `notFollowedBy2 end`, and `unexpecting`
        // runs `try end` -- which consumes the character it matches -- before
        // it fails. So a literal that starts on one of its own terminators
        // fails one past it, with "Unexpected " as the message: for `{ ` in an
        // arithmetic expression that is the furthest any parse gets, and the
        // `try` around `braceExpansion` rewinds the cursor, not the error.
        if let Some(c) = self.peek()
            && ("{}\"$',".contains(c) || is_brace_ws(c))
        {
            self.report_carriage_return_ahead();
            self.fail_past(1, "Unexpected ");
            return Err(());
        }
        let mut s = String::new();
        loop {
            match self.peek() {
                Some('\\') => {
                    self.bump();
                    match self.bump() {
                        Some('\n') => { /* line continuation: produces nothing */ }
                        Some(c) => {
                            s.push('\\');
                            s.push(c);
                        }
                        None => s.push('\\'),
                    }
                }
                Some(c) if !"{}\"$',".contains(c) && !is_brace_ws(c) => {
                    self.bump();
                    s.push(c);
                }
                _ => break,
            }
        }
        if s.is_empty() {
            return Err(());
        }
        self.report_carriage_return_ahead();
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_Literal(s)))
    }

    /// `whitespace` in a lookahead: SC1017 stays, the character does too.
    fn report_carriage_return_ahead(&mut self) {
        let m = self.mark();
        if self.carriage_return().is_ok() {
            self.reset(m);
        }
    }

    pub(super) async fn read_proc_sub(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::ProcessSubstitution, async |p, stk| {
            p.read_proc_sub_body(stk).await
        })
        .await
    }

    async fn read_proc_sub_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        // `dir <- try (oneOf "<>" >> char '(')`: the `try` is inside the
        // `called`, so a `<` with no `(` after it leaves no context behind --
        // only Parsec's error, past the operator it read.
        let pm = self.mark();
        let Ok(dir) = self.one_of("<>") else {
            return Err(());
        };
        if self.char('(').is_err() {
            self.reset(pm);
            return Err(());
        }
        // `readProcSub` parses its contents in place, like the shell does, so a
        // failure inside them is the script's parse error.
        let list = self.read_compound_list_or_empty(stk).await;
        self.allspacing(stk).await;
        self.char(')')?;
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(
            id,
            InnerToken::T_ProcSub {
                op: dir.to_string(),
                list,
            },
        ))
    }

    pub(super) async fn read_extglob(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::ExtendedGlob, async |p, stk| {
            p.read_extglob_body(stk).await
        })
        .await
    }

    async fn read_extglob_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        let op = self.one_of("?*@!+")?;
        self.char('(')?;
        // Extglobs nest, and `stk.run` puts each level on the heap stack.
        let list = stk.run(|stk| self.read_extglob_parts(stk)).await?;
        self.char(')')?;
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(
            id,
            InnerToken::T_Extglob {
                op: op.to_string(),
                list,
            },
        ))
    }

    /// `readExtglobPart `sepBy` char '|'`. A part can be empty, so there is
    /// always at least one and the `|`s decide the rest.
    async fn read_extglob_parts(&mut self, stk: &mut Stk) -> PResult<Vec<Token>> {
        let mut out = vec![self.read_extglob_part(stk).await?];
        while self.char('|').is_ok() {
            out.push(self.read_extglob_part(stk).await?);
        }
        Ok(out)
    }

    /// `readExtglobPart`: groups, ordinary word parts, whitespace, and the
    /// characters that are literal only here (`<>#;&`).
    async fn read_extglob_part(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        let mut parts = Vec::new();
        loop {
            // A group is tried first, so a `(` never reaches
            // `readNormalWordPart`'s `checkForParenthesis`.
            let m = self.mark();
            if let Ok(t) = self.read_extglob_group(stk).await {
                parts.push(t);
                continue;
            }
            if self.idx != m.idx {
                return Err(());
            }
            self.reset(m);
            if let Ok(t) = self.read_normal_word_part_end(stk, "").await {
                parts.push(t);
                continue;
            }
            if self.idx != m.idx {
                return Err(());
            }
            self.reset(m);
            if let Ok(t) = self.read_space_part(stk).await {
                parts.push(t);
                continue;
            }
            if let Ok(t) = self.read_extglob_literal() {
                parts.push(t);
                continue;
            }
            break;
        }
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_NormalWord(parts)))
    }

    /// `readExtglobGroup`: a parenthesised alternation with no operator.
    async fn read_extglob_group(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.char('(')?;
        let start = self.pos();
        let list = stk.run(|stk| self.read_extglob_parts(stk)).await?;
        let id = self.next_id_between(start, self.pos());
        self.char(')')?;
        Ok(Token::new(
            id,
            InnerToken::T_Extglob {
                op: String::new(),
                list,
            },
        ))
    }

    /// `readSpacePart`: whitespace as a literal word part.
    async fn read_space_part(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        let mut s = String::new();
        while let Ok(c) = self.whitespace(stk).await {
            s.push(c);
        }
        if s.is_empty() {
            return Err(());
        }
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_Literal(s)))
    }

    /// `readExtglobLiteral`: `<>#;&` mean nothing special inside an extglob.
    fn read_extglob_literal(&mut self) -> PResult<Token> {
        let start = self.pos();
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if !"<>#;&".contains(c) {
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

    pub(super) async fn read_backticked(&mut self, stk: &mut Stk, quoted: bool) -> PResult<Token> {
        self.called(stk, Construct::BacktickExpansion, async |p, stk| {
            p.read_backticked_body(stk, quoted).await
        })
        .await
    }

    async fn read_backticked_body(&mut self, stk: &mut Stk, quoted: bool) -> PResult<Token> {
        let start = self.pos();
        self.backtick()?;
        // collect raw until closing backtick, then unescape + subparse
        let sub_start = self.pos();
        let mut raw = String::new();
        // `readGenericEscaped` drops a line continuation, so its line feed counts for neither.
        let mut first = None;
        let mut has_line_feed = false;
        while let Some(c) = self.peek() {
            // `readGenericLiteral "`´"`: either tick ends the expansion.
            if c == '`' || c == '´' {
                break;
            }
            if c == '\\' {
                self.bump();
                raw.push('\\');
                let escaped = self.bump();
                raw.extend(escaped);
                if escaped != Some('\n') {
                    first.get_or_insert(c);
                }
                continue;
            }
            self.bump();
            raw.push(c);
            first.get_or_insert(c);
            has_line_feed |= c == '\n';
        }
        let end = self.pos();
        if self.backtick().is_err() {
            // Haskell has no message here, but the failure is still a real one
            // rather than a backtracking point: `parsecBracket` re-fails a
            // `called` production with `fail ""`.
            return self.fail_with("");
        }
        if self.suspect_char_after_quotes().is_some() && has_line_feed && first != Some('\n') {
            self.suggest_forgot_closing_quote(&start, &end, "backtick expansion");
        }
        // `unEscape`: process backtick escapes (`\$` `` \` `` `\\`, line splices,
        // and `\"`->`"` when inside double quotes) before sub-parsing.
        let unescaped = unescape_backtick(&raw, quoted);
        let commands: String = unescaped.iter().map(|(character, _)| character).collect();
        let cmds = self
            .subparse_commands(
                stk,
                &commands,
                &sub_start,
                NestedText::Backticks,
                |parser| {
                    let ranges = unescaped.into_iter().map(|(_, range)| range);
                    parser.characters_in_the_script(sub_start, ranges, raw.chars().count())
                },
            )
            .await;
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_Backticked(cmds)))
    }

    /// `backtick`: a real one, or the acute accent people get from an editor
    /// or a keyboard layout -- which the shell does not treat as one at all.
    fn backtick(&mut self) -> PResult<()> {
        if self.char('`').is_ok() {
            return Ok(());
        }
        let pos = self.pos();
        self.char('´')?;
        self.problem_at(
            pos,
            pos,
            Severity::ErrorC,
            1077,
            "For command expansion, the tick should slant left (` vs ´). Use $(..) instead.",
        );
        Ok(())
    }

    // dollar expansions

    /// `readNormalDollar` and, inside double quotes, `readDoubleQuotedDollar`.
    pub(super) async fn read_dollar(&mut self, stk: &mut Stk, is_quoted: bool) -> PResult<Token> {
        // ensureDollar
        if self.peek() != Some('$') {
            return Err(());
        }
        // `readDollarExp <|> readDollarDoubleQuote <|> readDollarSingleQuote
        // <|> readDollarLonely False`: bare alternations, so an alternative
        // that consumed before failing leaves the rest out of reach. Each is
        // atomic otherwise, since it may have read the `$` before backing out.
        // Between double quotes the two in the middle are no alternatives.
        let m = self.mark();
        let read = self.read_dollar_exp(stk).await;
        if read.is_ok() || self.idx != m.idx {
            return read;
        }
        self.reset(m);
        if !is_quoted {
            // $'...'
            let read = self.read_dollar_single_quote(stk).await;
            if read.is_ok() || self.idx != m.idx {
                return read;
            }
            self.reset(m);
            // $"..."
            let read = stk.run(|stk| self.read_dollar_double_quote(stk)).await;
            if read.is_ok() || self.idx != m.idx {
                return read;
            }
            self.reset(m);
        }
        self.read_dollar_lonely(is_quoted)
    }

    pub(super) async fn read_dollar_exp(&mut self, stk: &mut Stk) -> PResult<Token> {
        // arithmetic $((, expansion $(, bracket $[, braced ${, variable $x
        if self.string_peek("$((") {
            // `readAmbiguous "$((" readDollarArithmetic readDollarExpansion`.
            // Its last attempt consumes, so `readNormalDollar`'s bare `<|>` can
            // no longer fall back to a literal `$`.
            let r = self.read_ambiguous(stk, async |p, stk| p.read_dollar_arithmetic(stk).await,
                async |p, stk| p.read_dollar_expansion(stk).await,
                |p, pos| {
                    p.note_at(
                        pos,
                        pos,
                        Severity::ErrorC,
                        1102,
                        "Shells disambiguate $(( differently or not at all. For $(command substitution), add space after $( . For $((arithmetics)), fix parsing errors.",
                    );
                },
            ).await;
            if r.is_err() {
                self.commit();
            }
            return r;
        }
        if self.peek() == Some('$') && self.peek_at(1) == Some('(') {
            // Past `try (string "$(")` the `<|>` fold in `readDollarExp` has no
            // alternative left: a failure here is the parse error, not a
            // literal `$` followed by a subshell.
            let r = self.read_dollar_expansion(stk).await;
            if r.is_err() {
                self.commit();
            }
            return r;
        }
        if self.peek() == Some('$') && self.peek_at(1) == Some('[') {
            // Past `try (string "$[")` the `<|>` fold has no alternative left.
            let r = self.read_dollar_bracket(stk).await;
            if r.is_err() {
                self.commit();
            }
            return r;
        }
        // ksh/bash `${ cmd; }` / `${| cmd; }` command expansion: `${` then a
        // pipe or whitespace.
        if self.peek() == Some('$')
            && self.peek_at(1) == Some('{')
            && matches!(self.peek_at(2), Some('|' | ' ' | '\t' | '\n' | '\r'))
        {
            // The `try` inside covers only `string "${" >> (char '|' <|>
            // whitespace)`, and the guard above is that same test, so it has
            // succeeded: everything after it consumes for real and `<|>` cannot
            // fall through to `readDollarBraced`.
            let r = self.read_dollar_brace_command_expansion(stk).await;
            if r.is_err() {
                self.commit();
            }
            return r;
        }
        if self.peek() == Some('$') && self.peek_at(1) == Some('{') {
            // Past `try (string "${")` there is no alternative left: a failure
            // here is the parse error, not a literal `$` and a stray brace.
            let r = self.read_dollar_braced(stk).await;
            if r.is_err() {
                self.commit();
            }
            return r;
        }
        self.read_dollar_variable(stk).await
    }

    pub(super) async fn read_dollar_arithmetic(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::ArithmeticExpansion, async |p, stk| {
            p.read_dollar_arithmetic_body(stk).await
        })
        .await
    }

    async fn read_dollar_arithmetic_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        self.string("$((")?;
        let c = self.read_arithmetic_contents(stk).await?;
        self.char(')')?;
        if self.char(')').is_err() {
            let r = self.fail_with("Expected a double )) to end the $((..))");
            self.blame_unclosed(start, "$((", "))");
            return r;
        }
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_DollarArithmetic(c)))
    }

    pub(super) async fn read_dollar_brace_command_expansion(
        &mut self,
        stk: &mut Stk,
    ) -> PResult<Token> {
        self.called(
            stk,
            Construct::CommandSubstitutionInBraces,
            async |p, stk| p.read_dollar_brace_command_expansion_body(stk).await,
        )
        .await
    }

    async fn read_dollar_brace_command_expansion_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        self.string("${")?;
        let piped = if self.char('|').is_ok() {
            Piped::Piped
        } else {
            // must be whitespace
            match self.peek() {
                Some(' ' | '\t' | '\n') => {
                    self.bump();
                }
                _ => {
                    self.carriage_return()?;
                }
            }
            Piped::Unpiped
        };
        // `readTerm` parses the contents in place, and `char '}'` closes the
        // expansion, so a failure inside them is the script's parse error.
        self.allspacing(stk).await;
        let Some(list) = self.read_term(stk).await else {
            return Err(());
        };
        if self.char('}').is_err() {
            return self.fail_with("Expected } to end the ksh-style ${ ..; } command expansion");
        }
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(
            id,
            InnerToken::T_DollarBraceCommandExpansion { pipe: piped, list },
        ))
    }

    pub(super) async fn read_dollar_bracket(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::LegacyArithmeticExpansion, async |p, stk| {
            p.read_dollar_bracket_body(stk).await
        })
        .await
    }

    async fn read_dollar_bracket_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        self.string("$[")?;
        let c = self.read_arithmetic_contents(stk).await?;
        self.string("]")?;
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_DollarBracket(c)))
    }

    pub(super) async fn read_dollar_expansion(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::CommandSubstitution, async |p, stk| {
            p.read_dollar_expansion_body(stk).await
        })
        .await
    }

    async fn read_dollar_expansion_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        let first = self.idx;
        self.string("$(")?;
        // The contents are parsed in place, not scanned for a matching paren:
        // `readCompoundListOrEmpty` and then `char ')'`, so a failure inside
        // them is the script's parse error.
        let cmds = self.read_compound_list_or_empty(stk).await;
        if self.char(')').is_err() {
            return self.fail_with("Expected end of $(..) expression");
        }
        let id = self.next_id_between(start, self.pos());
        let expansion = Token::new(id, InnerToken::T_DollarExpansion(cmds));
        self.refuse_arithmetic_with_a_directive(first, &expansion)?;
        Ok(expansion)
    }

    pub(super) async fn read_dollar_braced(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::ParameterExpansion, async |p, stk| {
            p.read_dollar_braced_body(stk).await
        })
        .await
    }

    async fn read_dollar_braced_body(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        self.string("${")?;
        // `readDollarBracedWord`: the contents are read as parts rather than
        // scanned for a matching brace, so an unterminated quote inside is the
        // parse error it is in the shell. A bare `{` is an ordinary literal
        // here (`readDollarBracedLiteral` stops only at `bracedQuotable`,
        // `}"$'` + backtick), and nesting comes only from a `${` part.
        let word_start = self.pos();
        // `${..}` nests, and `stk.run` puts each level on the heap stack.
        let parts = stk.run(|stk| self.read_braced_parts(stk)).await?;
        let wid = self.next_id_between(word_start, self.pos());
        let inner = Token::new(wid, InnerToken::T_NormalWord(parts));
        self.char('}')?;
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(
            id,
            InnerToken::T_DollarBraced {
                braced: true,
                op: inner,
            },
        ))
    }

    /// `try $ char '$' >> (positional <|> special <|> regular)`: the whole
    /// production is atomic, so a bare `$` leaves nothing consumed for the
    /// alternatives after it (`$'..'`, `$".."`, the lonely `$`).
    pub(super) async fn read_dollar_variable(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.try_parse(stk, async |p, _stk| p.read_dollar_variable_body())
            .await
    }

    fn read_dollar_variable_body(&mut self) -> PResult<Token> {
        let start = self.pos();
        let pos = self.pos();
        self.char('$')?;
        // Position right after the `$`. Haskell's `wrapString` captures the
        // inner literal word's span starting after `char '$'`, so the inner
        // T_NormalWord/T_Literal begin here (the outer T_DollarBraced keeps the
        // `$`-anchored `start`).
        let word_pos = self.pos();
        // positional / special / regular
        if let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                self.bump();
                let word = self.make_literal_word(&c.to_string(), word_pos);
                let id = self.next_id_between(start, self.pos());
                if let Some(n) = self.peek()
                    && n.is_ascii_digit()
                {
                    // `parseNoteAt pos` in Haskell is zero-width at the `$`.
                    self.note_at(
                        pos,
                        pos,
                        Severity::ErrorC,
                        1037,
                        "Braces are required for positionals over 9, e.g. ${10}.",
                    );
                }
                return Ok(Token::new(
                    id,
                    InnerToken::T_DollarBraced {
                        braced: false,
                        op: word,
                    },
                ));
            }
            if "$?!#-@*".contains(c) {
                self.bump();
                let word = self.make_literal_word(&c.to_string(), word_pos);
                let id = self.next_id_between(start, self.pos());
                return Ok(Token::new(
                    id,
                    InnerToken::T_DollarBraced {
                        braced: false,
                        op: word,
                    },
                ));
            }
            let mut dialect = self.parse_dialect;
            if !dialect.takes_letters_outside_ascii_without_braces() {
                // yash reads the names in `${é}` in its own way, and this one as `sh` does.
                dialect = Dialect::Sh;
            }
            if is_variable_start_char(dialect, c) {
                let name = self.read_name(dialect)?;
                let word = self.make_literal_word(&name, word_pos);
                let id = self.next_id_between(start, self.pos());
                if self.peek() == Some('[') {
                    // `parseNoteAt pos` in Haskell is zero-width at the `$`.
                    self.note_at(
                        pos,
                        pos,
                        Severity::ErrorC,
                        1087,
                        "Use braces when expanding arrays, e.g. ${array[idx]} (or ${var}[.. to quiet).",
                    );
                }
                return Ok(Token::new(
                    id,
                    InnerToken::T_DollarBraced {
                        braced: false,
                        op: word,
                    },
                ));
            }
        }
        // lone '$': `positional <|> special <|> regular` all declined.
        Err(())
    }

    pub(super) fn read_variable_name(&mut self) -> PResult<String> {
        self.read_name(self.parse_dialect)
    }

    fn read_name(&mut self, dialect: Dialect) -> PResult<String> {
        let mut s = String::new();
        match self.peek() {
            Some(c) if is_variable_start_char(dialect, c) => {
                self.bump();
                s.push(c);
            }
            // `variableStart` is a character class, and Parsec records an
            // error where one of those refuses as much as where a `fail`
            // does: `for $` has nowhere else to report from.
            _ => {
                self.fail_implicitly();
                return Err(());
            }
        }
        while let Some(c) = self.peek() {
            if is_variable_char(dialect, c) {
                self.bump();
                s.push(c);
            } else {
                break;
            }
        }
        Ok(s)
    }

    pub(super) fn read_dollar_lonely(&mut self, quoted: bool) -> PResult<Token> {
        let start = self.pos();
        self.char('$')?;
        let end = self.pos();
        let id = self.next_id_between(start, end);
        if quoted && self.quote_for_escape() {
            self.problem_at(
                start,
                end,
                Severity::StyleC,
                1135,
                "Prefer escape over ending quote to make $ literal. Instead of \"It costs $\"5, use \"It costs \\$5\".",
            );
        }
        Ok(Token::new(id, InnerToken::T_Literal("$".to_string())))
    }

    /// `quoteForEscape`: a `"` that ends the string only so the `$` before it
    /// stays literal, with a variable name right after. `"$"*` and `"$"$x` are
    /// patterns rather than that trick.
    fn quote_for_escape(&mut self) -> bool {
        let m = self.mark();
        let mut ok = false;
        if self.char('"').is_ok() {
            let _ = self.char('"');
            if let Some(c) = self.peek() {
                let any_var = is_upstream_variable_char(c) || "-$?!#@*".contains(c);
                ok = any_var && c != '*' && c != '$';
            }
        }
        self.reset(m);
        ok
    }

    pub(super) async fn read_dollar_single_quote(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.called(stk, Construct::AnsiCQuotedString, async |p, _stk| {
            p.read_dollar_single_quote_body()
        })
        .await
    }

    fn read_dollar_single_quote_body(&mut self) -> PResult<Token> {
        let start = self.pos();
        self.string("$'")?;
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if c == '\\' {
                self.bump();
                if let Some(n) = self.bump() {
                    s.push('\\');
                    s.push(n);
                }
                continue;
            }
            if c == '\'' {
                break;
            }
            self.bump();
            s.push(c);
        }
        self.char('\'')?;
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_DollarSingleQuoted(s)))
    }

    pub(super) async fn read_dollar_double_quote(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        self.string("$\"")?;
        // `many doubleQuotedPart`, the same body as a plain double quote.
        let parts = self.read_double_quoted_parts(stk).await?;
        if self.char('"').is_err() {
            return self.fail_with("Expected end of translated double quoted string");
        }
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_DollarDoubleQuoted(parts)))
    }

    // helpers for subexpressions

    /// Parse the raw content of a `${...}` into a word whose parts include any
    /// nested expansions, single/double quotes and literal runs.
    /// `readDollarBracedWord`'s `many readDollarBracedPart`, read inline. Stops
    /// at the closing brace; a part that fails after consuming input (an
    /// unterminated quote, say) fails the whole expansion.
    pub(super) async fn read_braced_parts(&mut self, stk: &mut Stk) -> PResult<Vec<Token>> {
        let mut parts = Vec::new();
        loop {
            let before = self.idx;
            let r = match self.peek() {
                None | Some('}') => break,
                Some('\'') => self.read_single_quoted(stk).await,
                Some('"') => self.read_double_quoted(stk).await,
                Some('`') => self.read_backticked(stk, false).await,
                Some('$') => self.read_dollar(stk, false).await,
                // `readParamSubSpecialChar`, which comes before the literal:
                // the `:-` of `${x:-y}` is a token of its own, and `${+}` is a
                // modifier with no name rather than a name of `+`.
                Some(c) if PARAM_SUB_SPECIAL_CHARS.contains(c) => {
                    self.read_param_sub_special_char()
                }
                Some(c) if "?*@!+".contains(c) && self.peek_at(1) == Some('(') => {
                    self.read_extglob(stk).await
                }
                Some(_) => self.read_braced_literal(),
            };
            if let Ok(t) = r {
                parts.push(t);
            } else {
                if self.idx != before {
                    return Err(());
                }
                break;
            }
        }
        Ok(parts)
    }

    /// `readParamSubSpecialChar = many1 paramSubSpecialChars`.
    fn read_param_sub_special_char(&mut self) -> PResult<Token> {
        let start = self.pos();
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if !PARAM_SUB_SPECIAL_CHARS.contains(c) {
                break;
            }
            self.bump();
            s.push(c);
        }
        if s.is_empty() {
            self.fail_implicitly();
            return Err(());
        }
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_ParamSubSpecialChar(s)))
    }

    /// `readDollarBracedLiteral`: a run of anything but `bracedQuotable`.
    /// `readDollarBracedLiteral`: characters up to the next `bracedQuotable`
    /// (`}"$'` or a backtick), where `readBraceEscaped` lets a backslash carry
    /// one of those through -- `${foo#\}}` ends at the second brace.
    fn read_braced_literal(&mut self) -> PResult<Token> {
        let start = self.pos();
        let start_idx = self.idx;
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if c == '\\' {
                match self.peek_at(1) {
                    // A line continuation stands for nothing at all.
                    Some('\n') => {
                        self.bump();
                        self.bump();
                        continue;
                    }
                    // The same with a carriage return before the line feed.
                    // The shell keeps one that stands alone. Upstream's
                    // `linefeed` refuses the script there.
                    Some('\r') => {
                        self.bump();
                        self.carriage_return()?;
                        if self.peek() == Some('\n') {
                            self.bump();
                        } else {
                            s.push_str("\\\r");
                        }
                        continue;
                    }
                    Some(n) if BRACED_QUOTABLE.contains(n) => {
                        self.bump();
                        self.bump();
                        s.push(n);
                        continue;
                    }
                    Some(n) => {
                        self.bump();
                        self.bump();
                        s.push('\\');
                        s.push(n);
                        continue;
                    }
                    // A trailing backslash is just a backslash.
                    None => {
                        self.bump();
                        s.push('\\');
                        continue;
                    }
                }
            }
            if BRACED_QUOTABLE.contains(c) {
                break;
            }
            s.push(c);
            self.bump();
        }
        // A line continuation alone is a literal without text.
        if self.idx == start_idx {
            return Err(());
        }
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::T_Literal(s)))
    }

    pub(super) fn make_literal_word(&mut self, s: &str, start: Position) -> Token {
        let lit_id = self.next_id_between(start, self.pos());
        let lit = Token::new(lit_id, InnerToken::T_Literal(s.to_string()));
        let wid = self.next_id_between(start, self.pos());
        Token::new(wid, InnerToken::T_NormalWord(vec![lit]))
    }

    // arithmetic contents (faithful port of readArithmeticContents)
    //
    // Parses inline (like the Haskell parser) directly off the input stream,
    // producing the real `TA_*` tree. Binary/assignment/combo-op nodes carry the
    // *operator token's* span (matching `readComboOp`'s `id <- endSpan start`),
    // not the whole lhs..rhs range.

    /// Subparse a fragment as a compound list, in a nested parser sharing the id
    /// space and position/note collections. The sub-parser starts at `start`'s
    /// absolute line/column so inner-token positions are correct in the original
    /// script. This is `subParse`, and only the constructs that use it in
    /// Parser.hs come through here: backticks, here documents, the `trap`
    /// argument and array indices. `$(..)`, `<(..)` and `${ ..; }` parse their
    /// contents in place.
    pub(super) async fn subparse_commands(
        &mut self,
        stk: &mut Stk,
        raw: &str,
        start: &Position,
        nested_text: NestedText,
        in_the_script: impl FnOnce(&Self) -> TextInTheScript,
    ) -> Vec<Token> {
        let mut sub = self.sub_parser(raw, start);
        sub.nested_text = Some(nested_text);
        // `subParser = readCompoundListOrEmpty >> verifyEof`, and `verifyEof`
        // reports rather than fails, so the only way this fails is a consuming
        // failure inside the commands.
        let cmds = sub.read_compound_list_or_empty(stk).await;
        let failed = sub.has_committed_failure();
        if !failed && !sub.eof() {
            sub.verify_eof(stk).await;
        }
        let closed = match nested_text {
            NestedText::Backticks if !failed => {
                sub.close_over_here_documents(Construct::BacktickExpansion, Vec::new())
            }
            _ => Ok(()),
        };
        debug_assert!(closed.is_ok(), "no shell refuses the script for these");
        // The stack the sub-parse reports from: the one it froze when it
        // committed, or the live one if nothing did.
        let contexts = sub
            .frozen_contexts
            .clone()
            .unwrap_or_else(|| sub.contexts.clone());
        let failure = sub.failure.clone();
        let live = sub.contexts.clone();
        let mut errors = std::mem::take(&mut sub.syntax_errors);
        if failed && self.needs_error(None) {
            let failure = sub.reported_sub_failure(stk).await;
            errors.splice(0..0, failure);
        }
        errors.retain(|error| self.needs_error(error.unread_rest));
        if failed {
            let waiting = std::mem::take(&mut sub.pending_heredocs);
            let waiting = sub.without_a_text(&waiting);
            sub.heredoc_bodies.extend(waiting);
        }
        if !errors.is_empty() || !sub.heredoc_bodies.is_empty() {
            let text = in_the_script(self);
            let mut documents = std::mem::take(&mut sub.heredoc_bodies);
            let places = sub.places_in_the_script(&text);
            sub.syntax_errors = errors
                .into_iter()
                .map(|error| places.of_an_error(error))
                .collect();
            for document in &mut documents {
                document.word = places.of_a_range(document.word);
                document.text = places.of_a_range(document.text);
            }
            sub.heredoc_bodies = documents;
        }
        if failed {
            // `tryWithErrors` puts back Parsec's state, and the notes are in that.
            sub.notes.clear();
        }
        self.merge_sub(sub);
        if failed {
            // `tryWithErrors .. <|> return []`: the error and the contexts it
            // happened in are reported, and the expansion holds nothing.
            self.report_sub_failure(contexts, failure);
            return Vec::new();
        }
        // `tryWithErrors` puts the old stack back only on failure, so a frame
        // that a recovered failure inside left behind is still there.
        self.contexts = live;
        cmds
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
    fn prop_readNormalWord() {
        assert!(is_ok(
            "'foo'\"bar\"{1..3}baz$(lol)",
            Parser::read_normal_word
        ));
    }
    #[test]
    fn prop_readNormalWord2() {
        assert!(is_ok("foo**(foo)!!!(@@(bar))", Parser::read_normal_word));
    }
    #[test]
    fn prop_readNormalWord3() {
        assert!(is_ok("foo#", Parser::read_normal_word));
    }
    #[test]
    fn prop_readNormalWord4() {
        assert!(is_ok("$\"foo\"$'foo\nbar'", Parser::read_normal_word));
    }
    #[test]
    fn prop_readNormalWord5() {
        assert!(is_warning("${foo}}", Parser::read_normal_word));
    }
    #[test]
    fn prop_readNormalWord6() {
        assert!(is_ok("foo/{}", Parser::read_normal_word));
    }
    #[test]
    fn prop_readNormalWord7() {
        assert!(is_ok("foo\\\nbar", Parser::read_normal_word));
    }
    #[test]
    fn prop_readNormalWord10() {
        assert!(is_warning(
            "\u{201C}hello\u{201D}",
            Parser::read_normal_word
        ));
    }
    #[test]
    fn prop_readNormalWord11() {
        assert!(is_warning(
            "\u{2018}hello\u{2019}",
            Parser::read_normal_word
        ));
    }
    #[test]
    fn prop_readNormalWord12() {
        assert!(is_warning("hello\u{2018}", Parser::read_normal_word));
    }

    #[test]
    fn prop_readProcSub1() {
        assert!(is_ok("<(echo test | wc -l)", Parser::read_proc_sub));
    }
    #[test]
    fn prop_readProcSub2() {
        assert!(is_ok("<(  if true; then true; fi )", Parser::read_proc_sub));
    }
    #[test]
    fn prop_readProcSub3() {
        assert!(is_ok("<( # nothing here \n)", Parser::read_proc_sub));
    }

    #[test]
    fn prop_readSingleQuoted() {
        assert!(is_ok("'foo bar'", Parser::read_single_quoted));
    }
    #[test]
    fn prop_readSingleQuoted2() {
        assert!(is_warning("'foo bar\\'", Parser::read_single_quoted));
    }
    #[test]
    fn prop_readSingleQuoted4() {
        assert!(is_warning("'it's", Parser::read_normal_word));
    }
    #[test]
    fn prop_readSingleQuoted7() {
        assert!(is_ok("'foo\u{201C}bar'", Parser::read_single_quoted));
    }
    #[test]
    fn prop_readSingleQuoted8() {
        assert!(is_warning("'foo\u{2018}bar'", Parser::read_single_quoted));
    }

    #[test]
    fn prop_readBackTicked() {
        assert!(is_ok("`ls *.mp3`", async |p, stk| p
            .read_backticked(stk, false)
            .await));
    }
    #[test]
    fn prop_readBackTicked2() {
        assert!(is_ok("`grep \"\\\"\"`", async |p, stk| p
            .read_backticked(stk, false)
            .await));
    }
    #[test]
    fn prop_readBackTicked3() {
        assert!(is_warning("´grep \"\\\"\"´", async |p, stk| p
            .read_backticked(stk, false)
            .await));
    }

    #[test]
    fn prop_readDoubleQuoted() {
        assert!(is_ok("\"Hello $FOO\"", Parser::read_double_quoted));
    }
    #[test]
    fn prop_readDoubleQuoted2() {
        assert!(is_ok("\"$'\"", Parser::read_double_quoted));
    }
    #[test]
    fn prop_readDoubleQuoted3() {
        assert!(is_ok(
            "\"\u{2018}hello\u{2019}\"",
            Parser::read_double_quoted
        ));
    }
    #[test]
    fn prop_readDoubleQuoted8() {
        assert!(is_warning(
            "\"\u{201C}hello\u{201D}\"",
            Parser::read_double_quoted
        ));
    }
    #[test]
    fn prop_readDoubleQuoted10() {
        assert!(is_ok("\"foo\\\\n\"", Parser::read_double_quoted));
    }

    #[test]
    fn prop_readGlob1() {
        assert!(is_ok("*", Parser::read_glob));
    }
    #[test]
    fn prop_readGlob2() {
        assert!(is_ok("[^0-9]", Parser::read_glob));
    }
    #[test]
    fn prop_readGlob3() {
        assert!(is_ok("[a[:alpha:]]", Parser::read_glob));
    }
    #[test]
    fn prop_readGlob4() {
        assert!(is_ok("[[:alnum:]]", Parser::read_glob));
    }
    #[test]
    fn prop_readGlob5() {
        assert!(is_ok("[^[:alpha:]1-9]", Parser::read_glob));
    }
    #[test]
    fn prop_readGlob6() {
        assert!(is_ok("[\\|]", Parser::read_glob));
    }
    #[test]
    fn prop_readGlob7() {
        assert!(is_ok("[^[]", Parser::read_glob));
    }
    #[test]
    fn prop_readGlob8() {
        assert!(is_ok("[*?]", Parser::read_glob));
    }
    #[test]
    fn prop_readGlob9() {
        assert!(is_ok("[!]^]", Parser::read_glob));
    }
    #[test]
    fn prop_readGlob10() {
        assert!(is_ok("[]]", Parser::read_glob));
    }

    #[test]
    fn prop_readExtglob1() {
        assert!(is_ok("!(*.mp3)", Parser::read_extglob));
    }
    #[test]
    fn prop_readExtglob2() {
        assert!(is_ok("!(*.mp3|*.wmv)", Parser::read_extglob));
    }
    #[test]
    fn prop_readExtglob4() {
        assert!(is_ok("+(foo \\) bar)", Parser::read_extglob));
    }
    #[test]
    fn prop_readExtglob5() {
        assert!(is_ok("+(!(foo *(bar)))", Parser::read_extglob));
    }
    #[test]
    fn prop_readExtglob6() {
        assert!(is_ok("*(((||))|())", Parser::read_extglob));
    }
    #[test]
    fn prop_readExtglob7() {
        assert!(is_ok("*(<>)", Parser::read_extglob));
    }
    #[test]
    fn prop_readExtglob8() {
        assert!(is_ok("@(|*())", Parser::read_extglob));
    }

    #[test]
    fn prop_readBraced() {
        assert!(is_ok("{1..4}", Parser::read_braced));
    }
    #[test]
    fn prop_readBraced2() {
        assert!(is_ok("{foo,bar,\"baz lol\"}", Parser::read_braced));
    }
    #[test]
    fn prop_readBraced3() {
        assert!(is_ok("{1,\\},2}", Parser::read_braced));
    }
    #[test]
    fn prop_readBraced4() {
        assert!(is_ok("{1,{2,3}}", Parser::read_braced));
    }
    #[test]
    fn prop_readBraced5() {
        assert!(is_ok("{JP{,E}G,jp{,e}g}", Parser::read_braced));
    }
    #[test]
    fn prop_readBraced6() {
        assert!(is_ok("{foo,bar,$((${var}))}", Parser::read_braced));
    }
    #[test]
    fn prop_readBraced7() {
        assert!(is_not_ok("{}", Parser::read_braced));
    }
    #[test]
    fn prop_readBraced8() {
        assert!(is_not_ok("{foo}", Parser::read_braced));
    }

    #[test]
    fn prop_readDollarExpression1() {
        assert!(is_ok("$(((1) && 3))", Parser::read_dollar_exp));
    }
    #[test]
    fn prop_readDollarExpression2() {
        assert!(is_warning("$(((1)) && 3)", Parser::read_dollar_exp));
    }
    #[test]
    fn prop_readDollarExpression3() {
        assert!(is_warning("$((\"$@\" &); foo;)", Parser::read_dollar_exp));
    }

    #[test]
    fn prop_readDollarSingleQuote() {
        assert!(is_ok("$'foo\\'lol'", Parser::read_dollar_single_quote));
    }

    #[test]
    fn prop_readDollarDoubleQuote() {
        assert!(is_ok("$\"hello\"", Parser::read_dollar_double_quote));
    }

    #[test]
    fn prop_readDollarArithmetic() {
        assert!(is_ok("$(( 3 * 4 +5))", Parser::read_dollar_arithmetic));
    }
    #[test]
    fn prop_readDollarArithmetic2() {
        assert!(is_ok(
            "$(((3*4)+(1*2+(3-1))))",
            Parser::read_dollar_arithmetic
        ));
    }

    #[test]
    fn prop_readDollarBraceCommandExpansion1() {
        assert!(is_ok(
            "${ ls; }",
            Parser::read_dollar_brace_command_expansion
        ));
    }
    #[test]
    fn prop_readDollarBraceCommandExpansion2() {
        assert!(is_ok(
            "${\nls\n}",
            Parser::read_dollar_brace_command_expansion
        ));
    }
    #[test]
    fn prop_readDollarBraceCommandExpansion3() {
        assert!(is_ok(
            "${|  REPLY=42; }",
            Parser::read_dollar_brace_command_expansion
        ));
    }

    #[test]
    fn prop_readDollarBraced1() {
        assert!(is_ok("${foo//bar/baz}", Parser::read_dollar_braced));
    }
    #[test]
    fn prop_readDollarBraced2() {
        assert!(is_ok("${foo/'{cow}'}", Parser::read_dollar_braced));
    }
    #[test]
    fn prop_readDollarBraced3() {
        assert!(is_ok("${foo%%$(echo cow\\})}", Parser::read_dollar_braced));
    }
    #[test]
    fn prop_readDollarBraced4() {
        assert!(is_ok("${foo#\\}}", Parser::read_dollar_braced));
    }

    #[test]
    fn prop_readDollarExpansion1() {
        assert!(is_ok("$(echo foo; ls\n)", Parser::read_dollar_expansion));
    }
    #[test]
    fn prop_readDollarExpansion2() {
        assert!(is_ok("$(  )", Parser::read_dollar_expansion));
    }
    #[test]
    fn prop_readDollarExpansion3() {
        assert!(is_ok(
            "$( command \n#comment \n)",
            Parser::read_dollar_expansion
        ));
    }

    #[test]
    fn prop_readDollarVariable() {
        assert!(is_ok("$@", Parser::read_dollar_variable));
    }
    #[test]
    fn prop_readDollarVariable2() {
        assert!(is_ok("$?!", async |p, stk| {
            p.read_dollar_variable(stk).await?;
            p.bump().ok_or(())
        }));
    }
    #[test]
    fn prop_readDollarVariable3() {
        assert!(is_warning("$10", async |p, stk| {
            p.read_dollar_variable(stk).await?;
            p.bump().ok_or(())
        }));
    }
    #[test]
    fn prop_readDollarVariable4() {
        assert!(is_warning("$arr[@]", async |p, stk| {
            p.read_dollar_variable(stk).await?;
            p.string("[@]")
        }));
    }
    #[test]
    fn prop_readDollarVariable5() {
        assert!(is_warning("$arr[f", async |p, stk| {
            p.read_dollar_variable(stk).await?;
            p.string("[f")
        }));
    }

    #[test]
    fn prop_readDollarLonely1() {
        assert!(is_warning("\"$\"var", Parser::read_normal_word));
    }
    #[test]
    fn prop_readDollarLonely2() {
        assert!(is_warning("\"$\"\"var\"", Parser::read_normal_word));
    }
    #[test]
    fn prop_readDollarLonely3() {
        assert!(is_ok("\"$\"$var", Parser::read_normal_word));
    }
    #[test]
    fn prop_readDollarLonely4() {
        assert!(is_ok("\"$\"*", Parser::read_normal_word));
    }
    #[test]
    fn prop_readDollarLonely5() {
        assert!(is_ok("$\"str\"", Parser::read_normal_word));
    }
}
