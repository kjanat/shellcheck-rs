//! Arithmetic contents `$((..))` / `((..))` (`ShellCheck.Parser` readArithmeticContents family).
use super::Id;
use super::InnerToken;
use super::NestedText;
use super::PResult;
use super::Parser;
use super::Position;
use super::ReadingOfTheShell;
use super::Severity;
use super::Shell;
use super::Token;
use crate::syntax_error::Construct;
use reblessive::Stk;

/// Whether an operand is a `?:` that `read_arith_rest_of_middle` read, or has one in it.
fn has_an_assignment_in_the_middle(operand: &Token) -> bool {
    let mut has_one = false;
    if matches!(&*operand.inner, InnerToken::TA_Trinary { .. }) {
        operand.visit_preorder(&mut |part| {
            has_one |= matches!(&*part.inner, InnerToken::TA_Trinary { then, .. }
                if matches!(&*then.inner, InnerToken::TA_Sequence(_)));
        });
    }
    has_one
}

/// Whether the shell can assign to an operand: to a name, or to a text that can expand to one. It
/// takes `$n = 2`, and neither `2 = 3`, `$# = 2` nor `(a) = 2`.
fn can_be_a_variable(operand: &Token, shell: Shell) -> bool {
    let is_bash = shell == Shell::Bash;
    match &*operand.inner {
        InnerToken::TA_Variable { indices, .. } => indices.len() <= usize::from(is_bash),
        InnerToken::TA_Expansion(pieces) => starts_a_name(pieces, is_bash, false) == Some(true),
        _ => false,
    }
}

/// Whether the text of `pieces` can start with a name. `None` where it can only be empty or a number,
/// so that what follows it decides.
fn starts_a_name(pieces: &[Token], is_bash: bool, is_quoted: bool) -> Option<bool> {
    pieces.iter().find_map(|piece| match &*piece.inner {
        InnerToken::T_Literal(text) => {
            // Bash skips white space in quotes, as in `" a"`, and refuses `\ a`.
            let is_skipped = |c| is_quoted && [' ', '\t', '\n'].contains(&c);
            let first = text.trim_start_matches(is_skipped).chars().next()?;
            Some(first.is_ascii_alphabetic() || first == '_')
        }
        InnerToken::T_DollarBraced { op, .. } => {
            match crate::ast_lib::only_literal_string(op).as_str() {
                // Empty until the shell starts a background command.
                "!" => None,
                // These, and the length of a value, are always numbers.
                "?" | "$" | "#" => Some(false),
                // `${#a}` and `${#?}` are lengths, and `${#:+a}` is `$#` with an operator.
                parameter => Some(parameter.strip_prefix('#').is_none_or(|of| {
                    of.chars().count() > 1
                        && !of.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                })),
            }
        }
        InnerToken::T_DollarExpansion(_) | InnerToken::T_Backticked(_) => Some(true),
        InnerToken::T_DollarBraceCommandExpansion { .. } => Some(is_bash),
        // Dash refuses quotes in arithmetic.
        InnerToken::T_DoubleQuoted(text) | InnerToken::T_DollarDoubleQuoted(text) if is_bash => {
            starts_a_name(text, is_bash, true)
        }
        _ => Some(false),
    })
}

/// Which operands `=` takes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Assigned {
    /// Any, as upstream has it.
    Anything,
    /// Those that the shell takes, in a place where upstream has no assignment.
    Variable,
}

impl Parser {
    /// `spacing` local to arithmetic: many (whitespace | "\\\n").
    pub(super) async fn arith_spacing(&mut self, stk: &mut Stk) {
        loop {
            let m = self.mark();
            if self.string("\\\n").is_ok() {
                continue;
            }
            self.reset(m);
            if self.whitespace(stk).await.is_ok() {
                continue;
            }
            break;
        }
    }

    /// `readComboOp op token`: match one of `ops` (atomic), require it not be
    /// followed by another op char (`failIfIncompleteOp`), give it a span-only
    /// id, then eat trailing spacing. Returns `(id, matched-op)`.
    pub(super) async fn arith_read_combo_op(
        &mut self,
        stk: &mut Stk,
        ops: &[&str],
    ) -> PResult<(Id, String)> {
        let start = self.pos();
        let outer = self.mark();
        let mut matched: Option<String> = None;
        for op in ops {
            let m = self.mark();
            // Each alternative is its own `try`: `string "<="` reads the `<` of
            // `<<<` before refusing the `=`, and the rewind must bring back the
            // error that stood before it -- the one the `<<` attempt left past
            // the third `<` -- which the reading had dropped.
            let saved = self.failure.clone();
            if self.string(op).is_ok() {
                // `failIfIncompleteOp = notFollowedBy2 (oneOf "&|<>=")`, and
                // `unexpecting` reads the character before it fails: `p|&`
                // reports "Unexpected " past the `&`, from inside the `try`.
                if !matches!(self.peek(), Some(c) if "&|<>=".contains(c)) {
                    matched = Some((*op).to_string());
                    break;
                }
                self.fail_past(1, "Unexpected ");
            }
            self.reset(m);
            self.restore_failure(saved);
        }
        let Some(op) = matched else {
            self.reset(outer);
            return Err(());
        };
        let id = self.next_id_between(start, self.pos());
        self.arith_spacing(stk).await;
        Ok((id, op))
    }

    /// The dashes that are a mistaken minus here. In the index of an assignment, `a[x – 1]=2`, they
    /// are none: the array can be associative, and then the index is any text. Bash decides that
    /// when it runs the command, and upstream reports nothing there either.
    fn unicode_minuses(&self) -> &'static str {
        let innermost = self.contexts.last().and_then(|frame| frame.construct);
        if self.nested_text == Some(NestedText::AssignedIndex)
            && innermost == Some(Construct::ArithmeticArrayIndex)
        {
            ""
        } else {
            "֊־‐‑‒–—―﹣－−"
        }
    }

    /// Recover a pasted Unicode dash as minus while retaining an error.
    fn arith_unicode_minus(&mut self) -> bool {
        let dashes = self.unicode_minuses();
        if !self.peek().is_some_and(|c| dashes.contains(c)) {
            return false;
        }
        let start = self.pos();
        self.bump();
        self.problem_at(
            start,
            self.pos(),
            Severity::ErrorC,
            1100,
            "This is a unicode dash. Delete and retype as ASCII minus.",
        );
        true
    }

    /// `readMinusOp`: binary `-`, but warn (SC1106) for `-lt`/`-gt`/&c.
    pub(super) async fn arith_read_minus_op(&mut self, stk: &mut Stk) -> PResult<(Id, String)> {
        let start = self.pos();
        let pos = self.pos();
        let outer = self.mark();
        // try (char '-' >> failIfIncompleteOp)
        if !self.arith_unicode_minus() && self.char('-').is_err() {
            self.reset(outer);
            return Err(());
        }
        if matches!(self.peek(), Some(c) if "&|<>=".contains(c)) {
            // `failIfIncompleteOp` again: "Unexpected " one past the character.
            self.fail_past(1, "Unexpected ");
            self.reset(outer);
            return Err(());
        }
        // optional lookAhead: -lt/-gt/... -> SC1106
        let look = self.mark();
        let alts = [
            ("lt", "<"),
            ("gt", ">"),
            ("le", "<="),
            ("ge", ">="),
            ("eq", "=="),
            ("ne", "!="),
        ];
        let mut found: Option<(&str, &str)> = None;
        for (s, alt) in alts {
            let m = self.mark();
            if self.string(s).is_ok() && self.spacing1().is_ok() {
                found = Some((s, alt));
                self.reset(m);
                break;
            }
            self.reset(m);
        }
        self.reset(look);
        if let Some((s, alt)) = found {
            self.problem_at(
                pos,
                pos,
                Severity::ErrorC,
                1106,
                &format!("In arithmetic contexts, use {alt} instead of -{s}"),
            );
        }
        let id = self.next_id_between(start, self.pos());
        self.arith_spacing(stk).await;
        Ok((id, "-".to_string()))
    }

    /// Generic `splitBy sub ops = chainl1 sub (readBinary ops)` producing
    /// left-associated `TA_Binary` nodes.
    pub(super) async fn arith_split_by(
        &mut self,
        stk: &mut Stk,
        sub: impl AsyncFn(&mut Self, &mut Stk) -> PResult<Token>,
        ops: &[&str],
    ) -> PResult<Token> {
        let mut x = sub(self, stk).await?;
        loop {
            let m = self.mark();
            if let Ok((id, op)) = self.arith_read_combo_op(stk, ops).await {
                // op consumed: term is now required (Parsec propagates failure)
                let y = sub(self, stk).await?;
                x = Token::new(id, InnerToken::TA_Binary { op, lhs: x, rhs: y });
            } else {
                self.reset(m);
                break;
            }
        }
        Ok(x)
    }

    /// Entry point: `readArithmeticContents = readSequence`.
    pub(super) async fn read_arithmetic_contents(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.read_arith_sequence(stk).await
    }

    /// `readSequence`: comma-separated assignments -> `TA_Sequence`.
    pub(super) async fn read_arith_sequence(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.arith_spacing(stk).await;
        let start = self.pos();
        let mut list = Vec::new();
        let m = self.mark();
        match self.read_arith_assignment(stk).await {
            Ok(first) => {
                list.push(first);
                // many (char ',' >> spacing >> readAssignment)
                loop {
                    let mm = self.mark();
                    if self.char(',').is_ok() {
                        self.arith_spacing(stk).await;
                        // sepBy1's inner is `sep >> p`; if sep consumed then p
                        // fails, Parsec propagates the failure.
                        let t = self.read_arith_assignment(stk).await?;
                        list.push(t);
                    } else {
                        self.reset(mm);
                        break;
                    }
                }
            }
            // `readAssignment `sepBy` ..`: none at all is fine, but only when
            // the attempt consumed nothing.
            Err(()) if self.idx != m.idx => return Err(()),
            Err(()) => {
                self.reset(m);
            }
        }
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::TA_Sequence(list)))
    }

    /// `readAssignment = chainr1 readTrinary readAssignmentOp` -> `TA_Assignment`.
    pub(super) async fn read_arith_assignment(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.read_arith_assignment_of(stk, Assigned::Anything).await
    }

    async fn read_arith_assignment_of(
        &mut self,
        stk: &mut Stk,
        assigned: Assigned,
    ) -> PResult<Token> {
        let x = self.read_arith_trinary(stk).await?;
        self.read_arith_assignment_to(stk, x, assigned).await
    }

    /// The rest of `readAssignment`, after its first operand.
    async fn read_arith_assignment_to(
        &mut self,
        stk: &mut Stk,
        x: Token,
        assigned: Assigned,
    ) -> PResult<Token> {
        let m = self.mark();
        if let Ok((id, op)) = self
            .arith_read_combo_op(
                stk,
                &[
                    "=", "*=", "/=", "%=", "+=", "-=", "<<=", ">>=", "&=", "^=", "|=",
                ],
            )
            .await
        {
            // Upstream takes any operand. The shell refuses `a ? b = 1 : c = 2`,
            // and so does upstream, at the first `=`.
            let is_refused =
                assigned == Assigned::Variable && !can_be_a_variable(&x, self.parse_shell_type());
            if is_refused || has_an_assignment_in_the_middle(&x) {
                self.reset(m);
                return Ok(x);
            }
            // chainr1: right-recurse
            let y = stk
                .run(|stk| self.read_arith_assignment_of(stk, assigned))
                .await?;
            Ok(Token::new(
                id,
                InnerToken::TA_Assignment { op, lhs: x, rhs: y },
            ))
        } else {
            self.reset(m);
            Ok(x)
        }
    }

    /// `readTrinary` (?:) -> `TA_Trinary`.
    pub(super) async fn read_arith_trinary(&mut self, stk: &mut Stk) -> PResult<Token> {
        // Each precedence level below waits on the next one. The levels
        // between here and an operand are too many for one future. This call
        // splits them, and so do the steps from shifts to additions and from
        // products to powers.
        let x = stk.run(|stk| self.read_arith_logical_or(stk)).await?;
        let m = self.mark();
        let start = self.pos();
        if self.string("?").is_ok() {
            self.arith_spacing(stk).await;
            let middle = self.pos();
            let y = stk.run(|stk| self.read_arith_trinary(stk)).await?;
            let y = stk
                .run(|stk| self.read_arith_rest_of_middle(stk, middle, y))
                .await?;
            // string ":" — required
            if self.string(":").is_err() {
                // consumed input; propagate failure faithfully
                return Err(());
            }
            self.arith_spacing(stk).await;
            let z = stk.run(|stk| self.read_arith_trinary(stk)).await?;
            let id = self.next_id_between(start, self.pos());
            Ok(Token::new(
                id,
                InnerToken::TA_Trinary {
                    cond: x,
                    then: y,
                    els: z,
                },
            ))
        } else {
            self.reset(m);
            Ok(x)
        }
    }

    /// The shell reads the middle of `a ? b = 1 : c` as if it stood in
    /// parentheses, and upstream takes no assignment there. This reads the rest
    /// of one, after its first operand. Bash also takes a comma there, and dash
    /// has none. See PARITY-NOTES.md, `upstream-false-parse-error`.
    async fn read_arith_rest_of_middle(
        &mut self,
        stk: &mut Stk,
        start: Position,
        first: Token,
    ) -> PResult<Token> {
        let is_bash = self.parse_shell_type() == Shell::Bash;
        if self.reading_of_the_shell.is_refused()
            || !(is_bash || matches!(self.parse_shell_type(), Shell::Sh | Shell::Dash))
        {
            return Ok(first);
        }
        let m = self.mark();
        let failure = self.failure.clone();
        let assigned = Assigned::Variable;
        let first = self.read_arith_assignment_to(stk, first, assigned);
        let mut list = vec![first.await?];
        while is_bash && self.peek() == Some(',') {
            self.bump();
            self.arith_spacing(stk).await;
            list.push(self.read_arith_assignment_of(stk, assigned).await?);
        }
        if self.idx == m.idx
            && let Some(only) = list.pop()
        {
            self.failure = failure;
            return Ok(only);
        }
        self.reading_of_the_shell = ReadingOfTheShell::Taken;
        let id = self.next_id_between(start, self.pos());
        Ok(Token::new(id, InnerToken::TA_Sequence(list)))
    }

    pub(super) async fn read_arith_logical_or(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.arith_split_by(
            stk,
            async |p, stk| p.read_arith_logical_and(stk).await,
            &["||"],
        )
        .await
    }
    pub(super) async fn read_arith_logical_and(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.arith_split_by(stk, async |p, stk| p.read_arith_bit_or(stk).await, &["&&"])
            .await
    }
    pub(super) async fn read_arith_bit_or(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.arith_split_by(stk, async |p, stk| p.read_arith_bit_xor(stk).await, &["|"])
            .await
    }
    pub(super) async fn read_arith_bit_xor(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.arith_split_by(stk, async |p, stk| p.read_arith_bit_and(stk).await, &["^"])
            .await
    }
    pub(super) async fn read_arith_bit_and(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.arith_split_by(stk, async |p, stk| p.read_arith_equated(stk).await, &["&"])
            .await
    }
    pub(super) async fn read_arith_equated(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.arith_split_by(
            stk,
            async |p, stk| p.read_arith_compared(stk).await,
            &["==", "!="],
        )
        .await
    }
    pub(super) async fn read_arith_compared(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.arith_split_by(
            stk,
            async |p, stk| p.read_arith_shift(stk).await,
            &["<=", ">=", "<", ">"],
        )
        .await
    }
    pub(super) async fn read_arith_shift(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.arith_split_by(
            stk,
            async |p, stk| stk.run(|stk| p.read_arith_addition(stk)).await,
            &["<<", ">>"],
        )
        .await
    }

    /// `readAddition = chainl1 readMultiplication (readBinary ["+"] <|> readMinusOp)`.
    pub(super) async fn read_arith_addition(&mut self, stk: &mut Stk) -> PResult<Token> {
        let mut x = self.read_arith_multiplication(stk).await?;
        loop {
            let m = self.mark();
            // try "+" combo op, else minus op
            let opres = if let Ok(op) = self.arith_read_combo_op(stk, &["+"]).await {
                Some(op)
            } else {
                self.reset(m);
                let op = self.arith_read_minus_op(stk).await.ok();
                if op.is_none() {
                    self.reset(m);
                }
                op
            };
            match opres {
                Some((id, op)) => {
                    let y = self.read_arith_multiplication(stk).await?;
                    x = Token::new(id, InnerToken::TA_Binary { op, lhs: x, rhs: y });
                }
                None => break,
            }
        }
        Ok(x)
    }

    pub(super) async fn read_arith_multiplication(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.arith_split_by(
            stk,
            async |p, stk| stk.run(|stk| p.read_arith_exponential(stk)).await,
            &["*", "/", "%"],
        )
        .await
    }
    pub(super) async fn read_arith_exponential(&mut self, stk: &mut Stk) -> PResult<Token> {
        self.arith_split_by(
            stk,
            async |p, stk| p.read_arith_any_negated(stk).await,
            &["**"],
        )
        .await
    }

    /// `readAnyNegated = readNegated <|> readAnySigned`.
    /// `readAnyNegated = readNegated <|> readAnySigned`, a bare alternation.
    pub(super) async fn read_arith_any_negated(&mut self, stk: &mut Stk) -> PResult<Token> {
        let m = self.mark();
        match self.read_arith_negated(stk).await {
            Ok(t) => Ok(t),
            Err(()) if self.idx != m.idx => Err(()),
            Err(()) => {
                self.reset(m);
                self.read_arith_any_signed(stk).await
            }
        }
    }

    /// `readNegated`: `! | ~` prefix -> `TA_Unary`.
    pub(super) async fn read_arith_negated(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        let op = self.one_of("!~")?;
        let id = self.next_id_between(start, self.pos());
        self.arith_spacing(stk).await;
        let x = stk.run(|stk| self.read_arith_any_negated(stk)).await?;
        Ok(Token::new(
            id,
            InnerToken::TA_Unary {
                op: op.to_string(),
                operand: x,
            },
        ))
    }

    /// `readAnySigned = readSigned <|> readAnycremented`.
    pub(super) async fn read_arith_any_signed(&mut self, stk: &mut Stk) -> PResult<Token> {
        let m = self.mark();
        match self.read_arith_signed(stk).await {
            Ok(t) => Ok(t),
            Err(()) if self.idx != m.idx => Err(()),
            Err(()) => {
                self.reset(m);
                self.read_arith_anycremented(stk).await
            }
        }
    }

    /// `readSigned`: unary `+`/`-` (not `++`/`--`) -> `TA_Unary`.
    pub(super) async fn read_arith_signed(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        let outer = self.mark();
        let mut got = self.arith_unicode_minus().then_some('-');
        for c in ['+', '-'] {
            if got.is_some() {
                break;
            }
            let m = self.mark();
            if self.char(c).is_ok() {
                // notFollowedBy2 (char c)
                if self.peek() != Some(c) {
                    self.arith_spacing(stk).await;
                    got = Some(c);
                    break;
                }
            }
            self.reset(m);
        }
        let Some(op) = got else {
            self.reset(outer);
            return Err(());
        };
        let id = self.next_id_between(start, self.pos());
        self.arith_spacing(stk).await;
        let x = self.read_arith_anycremented(stk).await?;
        Ok(Token::new(
            id,
            InnerToken::TA_Unary {
                op: op.to_string(),
                operand: x,
            },
        ))
    }

    /// `readAnycremented = readNormalOrPostfixIncremented <|> readPrefixIncremented`.
    pub(super) async fn read_arith_anycremented(&mut self, stk: &mut Stk) -> PResult<Token> {
        let m = self.mark();
        match self.read_arith_normal_or_postfix(stk).await {
            Ok(t) => Ok(t),
            Err(()) if self.idx != m.idx => Err(()),
            Err(()) => {
                self.reset(m);
                self.read_arith_prefix_incremented(stk).await
            }
        }
    }

    /// `readPrefixIncremented`: `++x`/`--x` -> `TA_Unary` with op `"++|"`/`"--|"`.
    pub(super) async fn read_arith_prefix_incremented(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        let m = self.mark();
        let op = if self.string("++").is_ok() {
            "++"
        } else {
            self.reset(m);
            if self.string("--").is_ok() {
                "--"
            } else {
                self.reset(m);
                return Err(());
            }
        };
        let id = self.next_id_between(start, self.pos());
        self.arith_spacing(stk).await;
        let x = self.read_arith_term(stk).await?;
        Ok(Token::new(
            id,
            InnerToken::TA_Unary {
                op: format!("{op}|"),
                operand: x,
            },
        ))
    }

    /// `readNormalOrPostfixIncremented`: term, optional trailing `++`/`--`
    /// -> `TA_Unary` with op `"|++"`/`"|--"`.
    pub(super) async fn read_arith_normal_or_postfix(&mut self, stk: &mut Stk) -> PResult<Token> {
        let x = self.read_arith_term(stk).await?;
        self.arith_spacing(stk).await;
        let start = self.pos();
        let m = self.mark();
        let op = if self.string("++").is_ok() {
            Some("++")
        } else {
            self.reset(m);
            if self.string("--").is_ok() {
                Some("--")
            } else {
                self.reset(m);
                None
            }
        };
        match op {
            Some(op) => {
                let id = self.next_id_between(start, self.pos());
                self.arith_spacing(stk).await;
                Ok(Token::new(
                    id,
                    InnerToken::TA_Unary {
                        op: format!("|{op}"),
                        operand: x,
                    },
                ))
            }
            None => Ok(x),
        }
    }

    /// `readArithTerm = readGroup <|> readVariable <|> readExpansion`: bare
    /// alternations, so an alternative that consumed before failing -- a
    /// variable whose index never closes -- leaves the rest out of reach.
    pub(super) async fn read_arith_term(&mut self, stk: &mut Stk) -> PResult<Token> {
        let m = self.mark();
        match self.read_arith_group(stk).await {
            Ok(t) => return Ok(t),
            Err(()) if self.idx != m.idx => return Err(()),
            Err(()) => self.reset(m),
        }
        if self.is_name_with_an_expansion() {
            self.reading_of_the_shell = ReadingOfTheShell::Taken;
            return stk.run(|stk| self.read_arith_expansion(stk)).await;
        }
        match self.read_arith_variable(stk).await {
            Ok(t) => return Ok(t),
            Err(()) if self.idx != m.idx => return Err(()),
            Err(()) => self.reset(m),
        }
        // Word parsing below this point is deep. `stk.run` starts it on a
        // fresh future.
        stk.run(|stk| self.read_arith_expansion(stk)).await
    }

    /// `a${name}`. Bash expands the operand first, and upstream ends the variable
    /// at the `$`. See PARITY-NOTES.md, `upstream-false-parse-error`.
    fn is_name_with_an_expansion(&self) -> bool {
        let name = self.input[self.idx..]
            .iter()
            .take_while(|c| c.is_ascii_alphanumeric() || **c == '_')
            .count();
        self.parse_shell_type() == Shell::Bash
            && !self.reading_of_the_shell.is_refused()
            && name > 0
            && !self.peek().is_some_and(|c| c.is_ascii_digit())
            && matches!(self.peek_at(name), Some('$' | '`'))
    }

    /// `readGroup`: `( sequence )` -> `TA_Parenthesis`.
    pub(super) async fn read_arith_group(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        self.char('(')?;
        let s = stk.run(|stk| self.read_arith_sequence(stk)).await?;
        self.char(')')?;
        let id = self.next_id_between(start, self.pos());
        self.arith_spacing(stk).await;
        Ok(Token::new(id, InnerToken::TA_Parenthesis(s)))
    }

    /// `readVariable`: name + array indices -> `TA_Variable`.
    pub(super) async fn read_arith_variable(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        let name = self.read_variable_name()?;
        let mut indices = Vec::new();
        // `many readArrayIndex`: an index that failed past its `[` fails the
        // variable, and everything above it.
        loop {
            let m = self.mark();
            match self.read_arith_array_index(stk).await {
                Ok(t) => indices.push(t),
                Err(()) if self.idx != m.idx => return Err(()),
                Err(()) => {
                    self.reset(m);
                    break;
                }
            }
        }
        let id = self.next_id_between(start, self.pos());
        self.arith_spacing(stk).await;
        Ok(Token::new(id, InnerToken::TA_Variable { name, indices }))
    }

    /// `readArrayIndex` (arithmetic-local): `[ arith ]` -> `T_UnparsedIndex`
    /// storing the source position and the raw text, read through
    /// `readStringForParser readArithmeticContents` -- so what the inner parse
    /// reported is forgotten, and when it fails, the frames it opened are put
    /// back before the failure goes on: `` ((a[` `` names the `((..))` command,
    /// not the backtick.
    pub(super) async fn read_arith_array_index(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        self.char('[')?;
        let pos = self.pos();
        let raw = self
            .read_string_for_parser(stk, async |p, stk| {
                p.read_arithmetic_contents(stk).await.map(|_| ())
            })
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

    /// The index in `${name}_list[i]`, as a `TA_Sequence` that spans the
    /// brackets. Bash expands the name first, and upstream reads no index there.
    /// See PARITY-NOTES.md, `upstream-false-parse-error`.
    async fn read_arith_index_of_expansion(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        self.char('[')?;
        self.reading_of_the_shell = ReadingOfTheShell::Taken;
        let index = stk.run(|stk| self.read_arith_sequence(stk)).await?;
        self.char(']')?;
        self.positions.insert(index.id(), (start, self.pos()));
        Ok(index)
    }

    /// Whether an index can follow what was read of an operand: `${name}` or
    /// `${name}_list`, and not `list`, which `readVariable` reads.
    fn can_have_an_index(&self, operand: &[Token]) -> bool {
        self.parse_shell_type() == Shell::Bash
            && !self.reading_of_the_shell.is_refused()
            // Bash refuses `${name}[1][2]`.
            && !operand
                .iter()
                .any(|piece| matches!(&*piece.inner, InnerToken::TA_Sequence(_)))
            && operand
                .iter()
                .any(|piece| !matches!(&*piece.inner, InnerToken::T_Literal(_)))
            // SC1087 asks for braces there.
            && !matches!(
                operand.last().map(|piece| &*piece.inner),
                Some(InnerToken::T_DollarBraced { braced: false, .. })
            )
    }

    /// `readExpansion`: `$`-expansions / quotes / literals -> `TA_Expansion`.
    pub(super) async fn read_arith_expansion(&mut self, stk: &mut Stk) -> PResult<Token> {
        let start = self.pos();
        let mut pieces = Vec::new();
        loop {
            let m = self.mark();
            let piece = match self.peek() {
                Some('\'') => self.read_single_quoted(stk).await,
                Some('"') => self.read_double_quoted(stk).await,
                Some('$') => self.read_normal_dollar(stk).await,
                Some('`') => self.read_backticked(stk, false).await,
                Some('{') => self.read_braced(stk).await,
                Some('#') => {
                    let s = self.pos();
                    self.bump();
                    let lid = self.next_id_between(s, self.pos());
                    Ok(Token::new(lid, InnerToken::T_Literal("#".to_string())))
                }
                Some('[') if self.can_have_an_index(&pieces) => {
                    self.read_arith_index_of_expansion(stk).await
                }
                _ => {
                    let ends = if self.unicode_minuses().is_empty() {
                        "+-*/=%^,]?:"
                    } else {
                        "+-*/=%^,]?:֊־‐‑‒–—―﹣－−"
                    };
                    self.read_normal_literal(stk, ends).await
                }
            };
            match piece {
                Ok(t) => pieces.push(t),
                // `many1 $ choice [..]`: a piece that failed after consuming --
                // a backtick with no closing one -- takes the expansion, and
                // the whole arithmetic expression, down with it.
                Err(()) if self.idx != m.idx => return Err(()),
                Err(()) => {
                    self.reset(m);
                    break;
                }
            }
        }
        if pieces.is_empty() {
            return Err(());
        }
        let id = self.next_id_between(start, self.pos());
        self.arith_spacing(stk).await;
        Ok(Token::new(id, InnerToken::TA_Expansion(pieces)))
    }
}
