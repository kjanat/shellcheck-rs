//! ShellCheck directive annotations (`# shellcheck ...`).
use super::ALMOST_SPACE_CHARS;
use super::Annotation;
use super::FilePosition;
use super::InnerToken;
use super::Mark;
use super::Outcome;
use super::PResult;
use super::Parser;
use super::Position;
use super::ReadingOfTheShell;
use super::Severity;
use super::Shell;
use super::Token;
use super::bash_refusals::after_continuations;
use crate::Dialect;
use crate::interface::ExtendedAnalysisMode;
use crate::syntax_error::Construct;
use reblessive::Stk;
use std::ops::Range;

/// The code for a directive in front of a part of a compound command, such as `fi`.
pub(super) const BEFORE_HALF_A_COMMAND: i64 = 1123;
/// The code for a directive in front of a branch of a `case`.
pub(super) const BEFORE_A_CASE_BRANCH: i64 = 1124;
/// The code for a directive with a command only before it, or in the middle of one.
pub(super) const BEHIND_THE_COMMANDS: i64 = 1126;
/// All of them.
pub(super) const WRONG_PLACE: [i64; 3] = [
    BEFORE_HALF_A_COMMAND,
    BEFORE_A_CASE_BRANCH,
    BEHIND_THE_COMMANDS,
];

/// Where a directive starts. The parser reads a text in quotes or backticks apart, and its places can
/// be those of other lines of the script. So this has the place in the text that the parser reads too.
/// Two texts can have the same name, as [`System::read_file`](crate::interface::System::read_file) can
/// give another one under another directive.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct DirectivePlace {
    in_the_file: FilePosition,
    index: usize,
    text: u64,
}

/// A directive where no command can follow.
#[derive(Debug, Clone, Copy)]
pub(super) struct MisplacedDirective {
    /// Which of the three findings it gets.
    code: i64,
    /// Whether it also gets the findings on its keys, such as SC1107.
    are_keys_checked: bool,
    /// Whether it still counts as a directive when the script has another error.
    is_refused_with_the_script: bool,
}

impl Parser {
    /// `readAnnotations`: zero or more `# shellcheck ...` directive lines. The places are where each
    /// of them starts that is a comment for the shell.
    pub(super) async fn read_annotations(
        &mut self,
        stk: &mut Stk,
    ) -> (Vec<Annotation>, Vec<(usize, Position)>) {
        let mut out = Vec::new();
        let mut places = Vec::new();
        loop {
            let m = self.mark();
            let place = (self.idx, self.pos());
            let is_a_comment = self.peek() == Some('#') && self.starts_a_comment();
            if let Ok(mut anns) = self.read_annotation(stk).await {
                out.append(&mut anns);
                if is_a_comment {
                    places.push(place);
                }
                self.allspacing(stk).await;
            } else {
                // `many` stops on a failure that consumed nothing; a
                // malformed directive has consumed its prefix, and nothing
                // above can recover from that.
                if self.idx == m.idx {
                    self.reset(m);
                } else {
                    self.commit();
                }
                break;
            }
        }
        (out, places)
    }

    /// A single `# shellcheck <keys>` directive. A line that is not one fails
    /// without consuming; one that is, but is malformed, is a parse error.
    pub(super) async fn read_annotation(&mut self, stk: &mut Stk) -> PResult<Vec<Annotation>> {
        self.called(stk, Construct::ShellCheckDirective, async |p, stk| {
            p.read_annotation_body(stk).await
        })
        .await
    }

    async fn read_annotation_body(&mut self, stk: &mut Stk) -> PResult<Vec<Annotation>> {
        if self.directive_as_a_comment().is_some() {
            return Err(());
        }
        // `try readAnnotationPrefix`
        let m = self.mark();
        if self.read_annotation_prefix().is_err() {
            self.reset(m);
            return Err(());
        }
        // `many1 linewhitespace`, outside the `try`: past the prefix this is a
        // directive, so `# shellcheckfoo` is a broken one rather than a comment.
        self.line_whitespace()?;
        while self.line_whitespace().is_ok() {}
        self.read_annotation_keys(stk).await
    }

    async fn read_annotation_keys(&mut self, stk: &mut Stk) -> PResult<Vec<Annotation>> {
        let out = self.read_annotation_line()?;
        if !self.eof() {
            self.linefeed(stk).await?;
        }
        while self.line_whitespace().is_ok() {}
        Ok(out)
    }

    /// The keys of a directive, up to the line feed.
    fn read_annotation_line(&mut self) -> PResult<Vec<Annotation>> {
        let mut out = Vec::new();
        // `many1 readKey` counts keys, not annotations: a key whose value
        // parses to nothing (`disable=`) is still a key.
        let mut keys = 0;
        // `many1 readKey`
        loop {
            if matches!(self.peek(), None | Some('\n' | '\r')) {
                break;
            }
            let key_pos = self.pos();
            let key = self.read_annotation_key_name();
            if key.is_empty() {
                break;
            }
            if self.char('=').is_err() {
                return self.fail_with("Expected '=' after directive key");
            }
            let mut anns = self.read_annotation_value(&key, key_pos)?;
            keys += 1;
            out.append(&mut anns);
            while self.line_whitespace().is_ok() {}
        }
        if keys == 0 {
            // `many1` needs one key; `# shellcheck` alone has none.
            return self.fail_with("");
        }
        // `optional readAnyComment`, which comes *after* `many1 readKey`: a
        // directive with no keys at all fails where the comment starts, not
        // past it.
        let _ = self.read_any_comment();
        // `void linefeed <|> eof <|> do { SC1125; many (noneOf "\n"); .. }`:
        // anything left on the line was not a key=value pair.
        if !self.eof() && self.peek() != Some('\n') && self.peek() != Some('\r') {
            let pos = self.pos();
            self.note_at(
                pos,
                pos,
                Severity::ErrorC,
                1125,
                "Invalid key=value pair? Ignoring the rest of this directive starting here.",
            );
            while matches!(self.peek(), Some(c) if c != '\n') {
                self.bump();
            }
        }
        self.end_of_directive_line();
        Ok(out)
    }

    /// The carriage return at the end of a directive, and what is behind it. The shell reads a
    /// comment up to the line feed. Upstream refuses the script when that is not the next
    /// character.
    pub(super) fn end_of_directive_line(&mut self) {
        self.end_of_comment = Some(self.idx);
        // Upstream's `linefeed` comes next, and reads a carriage return in front of the line feed.
        let is_at_the_line_feed = self.peek_at(1) == Some('\n');
        if self.reading_of_the_shell == ReadingOfTheShell::Upstream || is_at_the_line_feed {
            return;
        }
        if self.carriage_return().is_ok() {
            let after_the_carriage_return = self.idx;
            // Each one is reported, as at the end of a line.
            while matches!(self.peek(), Some(c) if c != '\n') {
                if self.carriage_return().is_err() {
                    self.bump();
                }
            }
            self.end_of_comment = Some(self.idx);
            if self.idx != after_the_carriage_return || self.eof() {
                self.end_of_a_lone_directive = Some(self.idx);
            }
        }
    }

    /// Whether the directives at `places`, from `start` to the cursor, stand before the end of the
    /// script or of a construct. Upstream refuses them for the command that is not there. For the
    /// shell they are comments, so each gets a warning and sets nothing. One with a carriage return
    /// in it counts as a comment too where the script has another error.
    pub(super) async fn are_idle_directives(
        &mut self,
        stk: &mut Stk,
        start: usize,
        places: &[(usize, Position)],
    ) -> bool {
        let is_alone = self
            .end_of_a_lone_directive
            .is_some_and(|end| (start..=self.idx).contains(&end));
        if places.is_empty()
            || self.reading_of_the_shell == ReadingOfTheShell::Upstream
            || self.reading_of_the_shell.is_refused() && !is_alone
        {
            return false;
        }
        let code = if self.eof() {
            BEHIND_THE_COMMANDS
        } else if self.at_case_terminator() || self.keyword_len(stk).await.is_some() {
            BEFORE_HALF_A_COMMAND
        } else {
            return false;
        };
        if !is_alone {
            self.reading_of_the_shell = ReadingOfTheShell::Taken;
        }
        let directive = MisplacedDirective {
            code,
            are_keys_checked: true,
            is_refused_with_the_script: !is_alone,
        };
        for (index, place) in places {
            self.warn_of_a_misplaced_directive(*place, code);
            self.found_a_misplaced_directive(*index, *place, directive);
        }
        true
    }

    /// The next pass reads this directive as a comment. The strict reading is the last pass.
    fn found_a_misplaced_directive(
        &mut self,
        index: usize,
        place: Position,
        directive: MisplacedDirective,
    ) {
        if !self.reading_of_the_shell.is_refused() {
            let place = self.directive_place(index, place);
            self.misplaced_directives.insert(place, directive);
        }
    }

    fn directive_place(&self, index: usize, position: Position) -> DirectivePlace {
        DirectivePlace {
            in_the_file: self.file_pos(position),
            index,
            text: self.text_hash,
        }
    }

    /// The parser read the commands of `token`, which starts at `start`. The script is refused if the
    /// shell reads an expression there, and this pass reads a directive in it as a comment. A `#`
    /// starts no comment in an expression.
    pub(super) fn refuse_arithmetic_with_a_directive(&mut self, start: usize, token: &Token) {
        if self.is_arithmetic_with_a_directive(start, token) {
            self.outcome = Outcome::RefusedExpression;
        }
    }

    /// See [`Parser::refuse_arithmetic_with_a_directive`]. dash has no arithmetic in `((..))`.
    fn is_arithmetic_with_a_directive(&self, start: usize, token: &Token) -> bool {
        // Each other subshell and `$(..)` comes here too, so the cheapest question is the first one. A
        // line continuation can split the parentheses.
        let first = start + usize::from(self.input[start] == '$');
        let second = after_continuations(&self.input, first + 1);
        if self.input.get(second) != Some(&'(') {
            return false;
        }
        let is_in_there = |place: &&DirectivePlace| {
            place.text == self.text_hash && (start..self.idx).contains(&place.index)
        };
        let mut directives = self
            .directives_as_comments
            .keys()
            .filter(is_in_there)
            .peekable();
        let is_arithmetic_in_the_shell = match self.parse_shell_type() {
            Shell::Bash | Shell::Ksh => true,
            Shell::Sh | Shell::Dash | Shell::BusyboxSh => self.input[start] == '$',
        };
        if directives.peek().is_none() || !is_arithmetic_in_the_shell {
            return false;
        }
        let apart = self.texts_apart_from_the_expression(start, token);
        let end = self.end_of_the_expression(second + 1, &apart);
        end.is_some_and(|end| {
            directives.any(|place| {
                place.index < end && !apart.iter().any(|range| range.contains(&place.index))
            })
        })
    }

    /// Where the quotes and the expansions in `token` are. The shell reads each apart from the
    /// expression around it, so a `#` can start a comment in a `$(..)`.
    fn texts_apart_from_the_expression(&self, start: usize, token: &Token) -> Vec<Range<usize>> {
        let mut found = Vec::new();
        token.visit_preorder(&mut |token| {
            let is_apart = matches!(
                &*token.inner,
                InnerToken::T_SingleQuoted(_)
                    | InnerToken::T_DollarSingleQuoted(_)
                    | InnerToken::T_DoubleQuoted(_)
                    | InnerToken::T_DollarDoubleQuoted(_)
                    | InnerToken::T_Backticked(_)
                    | InnerToken::T_DollarExpansion(_)
                    | InnerToken::T_DollarBraceCommandExpansion { .. }
                    | InnerToken::T_DollarBraced { .. }
                    | InnerToken::T_DollarArithmetic(_)
                    | InnerToken::T_DollarBracket(_)
            );
            if is_apart && let Some((from, to)) = self.positions.get(&token.id()) {
                let range = self.index_of(*from)..self.index_of(*to);
                if range.start > start {
                    found.push(range);
                }
            }
        });
        found
    }

    /// Where the `))` is that closes the `((` or `$((` before `start`. The shell counts the parentheses,
    /// also those in comments. `None` if they close apart: then it reads commands. dash does not: it
    /// reads on to the next `))`, and refuses the script without one. A line continuation can split
    /// the `))`. bash refuses that for a `((`, whatever is in there.
    fn end_of_the_expression(&self, start: usize, apart: &[Range<usize>]) -> Option<usize> {
        // The caller gives no `((` for these. Of the shells checked as sh, only dash was run.
        let is_always_an_expression = matches!(
            self.parse_dialect,
            Dialect::Sh | Dialect::Dash | Dialect::BusyboxSh
        );
        let mut at = start;
        let mut depth = 1;
        while let Some(character) = self.input.get(at) {
            if let Some(text) = apart.iter().find(|range| range.start == at) {
                at = text.end.max(at + 1);
                continue;
            }
            match character {
                '\\' => at += 1,
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                let next = after_continuations(&self.input, at + 1);
                if self.input.get(next) == Some(&')') {
                    return Some(at);
                }
                if !is_always_an_expression {
                    return None;
                }
                depth = 1;
            }
            at += 1;
        }
        is_always_an_expression.then_some(at)
    }

    /// Whether a `#` at the cursor starts a comment for the shell. It does not inside a word, also
    /// when a line continuation splits that word.
    fn starts_a_comment(&self) -> bool {
        let mut start = self.idx;
        while start > 1 && self.input[start - 1] == '\n' && self.end_of_comment != Some(start - 1) {
            let before = self.input[..start - 1].iter().rev();
            if before.take_while(|c| **c == '\\').count() % 2 == 0 {
                break;
            }
            start -= 2;
        }
        start == 0 || " \t\n;&|()<>".contains(self.input[start - 1])
    }

    /// Skip the directive at the cursor, where no command can start. Upstream has the same warning in
    /// most of these places, and then refuses the script.
    pub(super) fn skip_misplaced_directive(&mut self, code: i64) -> bool {
        if self.reading_of_the_shell.is_refused()
            || self.peek() != Some('#')
            || !self.starts_a_comment()
            || !self.at_annotation_prefix()
        {
            return false;
        }
        let directive = MisplacedDirective {
            code,
            are_keys_checked: false,
            is_refused_with_the_script: true,
        };
        self.found_a_misplaced_directive(self.idx, self.pos(), directive);
        self.read_misplaced_directive(directive);
        true
    }

    /// The directive at the cursor if an earlier pass found that no command can follow it.
    pub(super) fn directive_as_a_comment(&self) -> Option<MisplacedDirective> {
        if self.directives_as_comments.is_empty() || self.peek() != Some('#') {
            return None;
        }
        let place = self.directive_place(self.idx, self.pos());
        self.directives_as_comments.get(&place).copied()
    }

    /// Read the directive at the cursor as the comment that it is for the shell, and warn of it. It
    /// gives the text of that comment.
    pub(super) fn read_misplaced_directive(&mut self, directive: MisplacedDirective) -> String {
        if directive.is_refused_with_the_script {
            self.reading_of_the_shell = ReadingOfTheShell::Taken;
        }
        let start = self.idx;
        self.warn_of_a_misplaced_directive(self.pos(), directive.code);
        if directive.are_keys_checked {
            let _ = self.read_annotation_prefix();
            while self.line_whitespace().is_ok() {}
            // It sets nothing. Only its findings count.
            let _ = self.read_annotation_line();
        } else {
            let _ = self.read_any_comment();
            self.end_of_directive_line();
        }
        self.input[start + 1..self.idx].iter().collect()
    }

    /// `allspacing`, over directives in front of a part of a compound command.
    pub(super) async fn allspacing_and_directives(&mut self, stk: &mut Stk) {
        self.allspacing(stk).await;
        while self.skip_misplaced_directive(BEFORE_HALF_A_COMMAND) {
            self.allspacing(stk).await;
        }
    }

    /// `line_break`, over directives behind an operator.
    pub(super) async fn line_break_and_directives(&mut self, stk: &mut Stk) {
        self.line_break(stk).await;
        while self.skip_misplaced_directive(BEHIND_THE_COMMANDS) {
            self.line_break(stk).await;
        }
    }

    pub(super) fn warn_of_a_misplaced_directive(&mut self, place: Position, code: i64) {
        let message = match code {
            BEFORE_HALF_A_COMMAND => {
                "ShellCheck directives are only valid in front of complete compound commands, like 'if', not e.g. individual 'elif' branches."
            }
            BEFORE_A_CASE_BRANCH => {
                "ShellCheck directives are only valid in front of complete commands like 'case' statements, not individual case branches."
            }
            _ => "Place shellcheck directives before commands, not after.",
        };
        self.problem_at(place, place, Severity::ErrorC, code, message);
    }

    /// Whether what failed to start at `m` read nothing, or only directives that count as comments.
    /// `<|>` recovers from that alone.
    pub(super) fn read_no_command_from(&mut self, m: Mark) -> bool {
        if self.idx == m.idx {
            self.reset(m);
            return true;
        }
        self.end_of_idle_directives == Some(self.idx)
    }

    /// `many1 (letter <|> char '-')`, and Parsec's `letter` is `isAlpha`.
    pub(super) fn read_annotation_key_name(&mut self) -> String {
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if c.is_alphabetic() || c == '-' {
                self.bump();
                s.push(c);
            } else {
                break;
            }
        }
        s
    }

    /// `quoted (many1 anyChar) <|> (many1 $ noneOf " \n")`: the value of
    /// `source=`, `source-path=` and `shell=`. Past an opening quote both of
    /// `quoted`'s failures have consumed; unquoted, an empty value is a
    /// failure at the character that ended it, and the key it belongs to has
    /// consumed -- `shell= d` is a broken directive, not a `shell=` and a `d`.
    fn read_directive_word(&mut self) -> PResult<String> {
        if let Some(q) = self.peek()
            && (q == '\'' || q == '"')
        {
            return self.read_quoted_directive_value(q);
        }
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if c == ' ' || c == '\n' {
                break;
            }
            s.push(c);
            self.bump();
        }
        if s.is_empty() {
            self.fail_implicitly();
            return Err(());
        }
        Ok(s)
    }

    /// `quoted (many1 anyChar)`, with the opening quote `q` next.
    fn read_quoted_directive_value(&mut self, q: char) -> PResult<String> {
        self.bump();
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if c == q || c == '\n' {
                break;
            }
            s.push(c);
            self.bump();
        }
        if s.is_empty() {
            // `many1 $ noneOf (c:"\n")` with nothing to take.
            self.fail_implicitly();
            return Err(());
        }
        if self.char(q).is_err() {
            return self.fail_with("Missing terminating quote for directive.");
        }
        Ok(s)
    }

    /// `many1 letter`.
    fn read_letters1(&mut self) -> PResult<String> {
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if !c.is_alphabetic() {
                break;
            }
            s.push(c);
            self.bump();
        }
        if s.is_empty() {
            self.fail_implicitly();
            return Err(());
        }
        Ok(s)
    }

    /// `"enable" -> plainOrQuoted $ readName `sepBy` char ','` with `readName =
    /// EnableComment <$> many1 (letter <|> char '-')`: `sepBy` takes none at
    /// all, but once a comma has been read the name after it is required.
    fn read_enable_names(&mut self) -> PResult<Vec<Annotation>> {
        let mut out = Vec::new();
        let Ok(first) = self.read_enable_name() else {
            return Ok(out);
        };
        out.push(Annotation::EnableComment(first));
        while self.char(',').is_ok() {
            out.push(Annotation::EnableComment(self.read_enable_name()?));
        }
        Ok(out)
    }

    fn read_enable_name(&mut self) -> PResult<String> {
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if !(c.is_alphabetic() || c == '-') {
                break;
            }
            s.push(c);
            self.bump();
        }
        if s.is_empty() {
            self.fail_implicitly();
            return Err(());
        }
        Ok(s)
    }

    /// `"disable"`: the value is read whole, as
    /// `quoted (many1 anyChar) <|> many1 (letter <|> digit <|> char '-' <|> char ',') <|> return ""`,
    /// and then parsed as a list of codes. A value that does not parse fails
    /// after the value, naming it.
    fn read_disable_value(&mut self) -> PResult<Vec<Annotation>> {
        let value = if let Some(q) = self.peek()
            && (q == '\'' || q == '"')
        {
            self.read_quoted_directive_value(q)?
        } else {
            let mut s = String::new();
            while let Some(c) = self.peek() {
                if !(c.is_alphabetic() || c.is_ascii_digit() || c == '-' || c == ',') {
                    break;
                }
                s.push(c);
                self.bump();
            }
            s
        };
        if let Some(annotations) = read_disable_list(&value) {
            return Ok(annotations);
        }
        self.fail_with(&unknown_disable_value_message(&value))
    }

    /// `plainOrQuoted p = quoted p <|> p`: the value may be wrapped in quotes,
    /// in which case `p` runs on what is inside them.
    fn plain_or_quoted<T>(&mut self, p: impl Fn(&mut Self) -> PResult<T>) -> PResult<T> {
        if let Some(q) = self.peek()
            && (q == '\'' || q == '"')
        {
            self.bump();
            let start = self.pos();
            let mut inner = String::new();
            while let Some(c) = self.peek() {
                if c == q || c == '\n' {
                    break;
                }
                inner.push(c);
                self.bump();
            }
            // Past the opening quote both of these have consumed, so the
            // `<|>` in `plainOrQuoted` cannot fall back to the unquoted
            // reading: an unterminated quote is a parse error, which is
            // what the wiki's SC1072 page describes for an incomplete
            // directive.
            if inner.is_empty() {
                // `many1 $ noneOf (c:"\n")` with nothing to take.
                self.fail_implicitly();
                return Err(());
            }
            if self.char(q).is_err() {
                return self.fail_with("Missing terminating quote for directive.");
            }
            {
                let mut sub = self.sub_parser(&inner, &start);
                let r = p(&mut sub);
                let (contexts, failure) = (sub.contexts.clone(), sub.failure.clone());
                self.merge_sub(sub);
                if r.is_err() {
                    self.contexts = contexts;
                    self.failure = failure;
                }
                return r;
            }
        }
        p(self)
    }

    pub(super) fn read_annotation_value(
        &mut self,
        key: &str,
        key_pos: Position,
    ) -> PResult<Vec<Annotation>> {
        Ok(match key {
            "disable" => return self.read_disable_value(),
            "enable" => self.plain_or_quoted(Self::read_enable_names)?,
            "source" => vec![Annotation::SourceOverride(self.read_directive_word()?)],
            "source-path" => vec![Annotation::SourcePath(self.read_directive_word()?)],
            "shell" => {
                let pos = self.pos();
                let v = self.read_directive_word()?;
                if crate::dialect::Dialect::from_name(&v).is_none() {
                    self.note_at(
                        pos,
                        pos,
                        Severity::ErrorC,
                        1103,
                        "This shell type is unknown. Use e.g. sh or bash.",
                    );
                }
                vec![Annotation::ShellOverride(v)]
            }
            "extended-analysis" => {
                let pos = self.pos();
                let v = self.plain_or_quoted(Self::read_letters1)?;
                let Some(mode) = read_extended_analysis_value(&v) else {
                    self.note_at(
                        pos,
                        pos,
                        Severity::ErrorC,
                        1146,
                        "Unknown extended-analysis value. Expected full/local/none (or true/false).",
                    );
                    return Ok(Vec::new());
                };
                vec![Annotation::ExtendedAnalysis(mode)]
            }
            "external-sources" => {
                let pos = self.pos();
                let v = self.plain_or_quoted(Self::read_letters1)?;
                match v.as_str() {
                    // `readAnnotationWithoutPrefix sandboxed`: this path is the
                    // sandboxed one (a script), where enabling external sources
                    // is refused. The rc-file parser (`rshellcheck::rc`) is
                    // the unsandboxed caller and allows it.
                    "true" => {
                        self.note_at(
                            pos,
                            pos,
                            Severity::ErrorC,
                            1144,
                            "external-sources can only be enabled in .shellcheckrc, not in individual files.",
                        );
                        Vec::new()
                    }
                    "false" => vec![Annotation::ExternalSources(false)],
                    _ => {
                        self.note_at(
                            pos,
                            pos,
                            Severity::ErrorC,
                            1145,
                            "Unknown external-sources value. Expected true/false.",
                        );
                        Vec::new()
                    }
                }
            }
            _ => {
                self.note_at(
                    key_pos,
                    key_pos,
                    Severity::WarningC,
                    1107,
                    "This directive is unknown. It will be ignored.",
                );
                // `anyChar `reluctantlyTill` whitespace`
                while let Some(c) = self.peek() {
                    if c == ' '
                        || c == '\t'
                        || c == '\r'
                        || c == '\n'
                        || ALMOST_SPACE_CHARS.contains(c)
                    {
                        break;
                    }
                    self.bump();
                }
                Vec::new()
            }
        })
    }
}

/// The `extended-analysis=` values: `full`, `local` and `none`, and the
/// historical `true` and `false`.
#[must_use]
pub fn read_extended_analysis_value(value: &str) -> Option<ExtendedAnalysisMode> {
    match value {
        "true" | "full" => Some(ExtendedAnalysisMode::Full),
        "false" | "none" => Some(ExtendedAnalysisMode::None),
        "local" => Some(ExtendedAnalysisMode::Local),
        _ => None,
    }
}

/// The SC1072 message for a `disable=` value that is not a list of codes.
#[must_use]
pub fn unknown_disable_value_message(value: &str) -> String {
    format!(
        "Unknown disable value '{value}'. Expected a code like 'SC2000', or a range like 'SC2000-SC3000', or 'all'."
    )
}

/// `readElement `sepBy` char ',' <* eof`, run on the whole `disable=` value:
/// `None` when the value is not a comma-separated list of elements. An
/// empty value is an empty list.
#[must_use]
pub fn read_disable_list(value: &str) -> Option<Vec<Annotation>> {
    if value.is_empty() {
        return Some(Vec::new());
    }
    value.split(',').map(read_disable_element).collect()
}

/// `readElement = readRange <|> readAll`, over one whole element.
fn read_disable_element(element: &str) -> Option<Annotation> {
    if element == "all" {
        return Some(Annotation::DisableComment(0, 1_000_000));
    }
    // `readRange`: a code, optionally `-` and another; a lone code covers
    // itself alone.
    if let Some((from, to)) = element.split_once('-') {
        return Some(Annotation::DisableComment(
            read_disable_code(from)?,
            read_disable_code(to)?,
        ));
    }
    let from = read_disable_code(element)?;
    Some(Annotation::DisableComment(from, from.saturating_add(1)))
}

/// `readCode = optional (string "SC") >> many1 digit`, over the whole text.
fn read_disable_code(code: &str) -> Option<i64> {
    let digits = code.strip_prefix("SC").unwrap_or(code);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // Haskell reads an unbounded Integer; clamp instead of overflowing.
    Some(digits.parse::<i64>().unwrap_or(i64::MAX))
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::super::tests::is_not_ok;
    use super::super::tests::is_ok;
    use super::super::tests::is_warning;
    use super::*;

    #[test]
    fn prop_readAnnotation1() {
        assert!(is_ok(
            "# shellcheck disable=1234,5678\n",
            Parser::read_annotation
        ));
    }
    #[test]
    fn prop_readAnnotation2() {
        assert!(is_ok(
            "# shellcheck disable=SC1234 disable=SC5678\n",
            Parser::read_annotation
        ));
    }
    #[test]
    fn prop_readAnnotation3() {
        assert!(is_ok(
            "# shellcheck disable=SC1234 source=/dev/null disable=SC5678\n",
            Parser::read_annotation
        ));
    }
    #[test]
    fn prop_readAnnotation4() {
        assert!(is_warning(
            "# shellcheck cats=dogs disable=SC1234\n",
            Parser::read_annotation
        ));
    }
    #[test]
    fn prop_readAnnotation5() {
        assert!(is_ok(
            "# shellcheck disable=SC2002 # All cats are precious\n",
            Parser::read_annotation
        ));
    }
    #[test]
    fn prop_readAnnotation6() {
        assert!(is_ok(
            "# shellcheck disable=SC1234 # shellcheck foo=bar\n",
            Parser::read_annotation
        ));
    }
    #[test]
    fn prop_readAnnotation7() {
        assert!(is_ok(
            "# shellcheck disable=SC1000,SC2000-SC3000,SC1001\n",
            Parser::read_annotation
        ));
    }
    #[test]
    fn prop_readAnnotation8() {
        assert!(is_ok("# shellcheck disable=all\n", Parser::read_annotation));
    }
    #[test]
    fn prop_readAnnotation9() {
        assert!(is_ok(
            "# shellcheck source='foo bar' source-path=\"baz etc\"\n",
            Parser::read_annotation
        ));
    }
    #[test]
    fn prop_readAnnotation10() {
        assert!(is_ok(
            "# shellcheck disable='SC1234,SC2345' enable=\"foo\" shell='bash'\n",
            Parser::read_annotation
        ));
    }
    #[test]
    fn prop_readAnnotation12() {
        assert!(is_ok(
            "# shellcheck disable=2034-2036\n",
            Parser::read_annotation
        ));
    }
    #[test]
    fn prop_readAnnotation13() {
        assert!(is_ok(
            "# shellcheck disable=all,SC2034\n",
            Parser::read_annotation
        ));
    }
    #[test]
    fn prop_readAnnotation14() {
        assert!(is_not_ok(
            "# shellcheck disable=foo\n",
            Parser::read_annotation
        ));
    }
    #[test]
    fn prop_readAnnotation15() {
        assert!(is_not_ok(
            "# shellcheck disable='foo'\n",
            Parser::read_annotation
        ));
    }
    #[test]
    fn prop_readAnnotation16() {
        assert!(is_not_ok(
            "# shellcheck disable=SC2034-x\n",
            Parser::read_annotation
        ));
    }
    // #3425: an invalid disable value should blame the value, not a missing '='
    #[test]
    fn prop_readAnnotationBadDisableMessage() {
        let notes = crate::parser::parse_script("-", "# shellcheck disable=foo\n").notes;
        let rendered: Vec<&str> = notes
            .iter()
            .filter(|n| n.code == 1072)
            .map(|n| n.message.as_str())
            .collect();
        assert!(
            rendered
                .iter()
                .any(|m| m.contains("Unknown disable value 'foo'")),
            "{rendered:?}"
        );
        assert!(
            !rendered
                .iter()
                .any(|m| m.contains("Expected '=' after directive key")),
            "{rendered:?}"
        );
    }
}
