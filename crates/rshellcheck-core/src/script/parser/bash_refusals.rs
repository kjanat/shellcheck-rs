//! Scripts that ShellCheck's grammar accepts and bash refuses to run (SC9003).
//!
//! The parser reads what ShellCheck reads, so its tree also covers text that ends a bash script
//! with a syntax error. This walk over the tree finds the forms that are known, and compares the
//! text of the script where the tree does not keep it.
//!
//! bash parses backticks and the text of a here document when the command runs. A sourced file is
//! another script. The walk skips all three.

use crate::script::keywords::COMPOUND_KEYWORDS;
use crate::shells::dialect::Dialect;
use std::cell::Cell;
use std::cell::OnceCell;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;

use super::DetailedParse;
use super::ParseNote;
use super::ParseOutput;
use super::Parser;
use super::Position;
use super::located_syntax_error::Offsets;
use super::looks_blank;
use super::syntax_errors::openings_of;
use crate::interface::Position as FilePosition;
use crate::interface::Severity;
use crate::script::ignored_codes::is_annotation_ignoring_code;
use crate::script::keywords::BINARY_OPERATORS;
use crate::script::keywords::UNARY_TEST_OPS;
use crate::script::literals::get_literal_string;
use crate::script::syntax_error::ErrorKind;
use crate::script::syntax_error::SyntaxError;
use crate::script::tree::ConditionType;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

const REFUSED_BY_BASH: i64 = 9003;

/// A no-break space, `[[ a ]`, `{a`, and `if[`, `if#`, `if!` and `if:`. The parser reads the space,
/// the test or the keyword that the author meant, and bash reads other commands from there on.
pub(super) const READ_AS_MEANT: [i64; 7] = [1018, 1033, 1054, 1069, 1099, 1129, 1130];

/// A place where bash stops reading the script.
pub struct Refusal {
    pub note: ParseNote,
    pub error: SyntaxError,
}

/// Where a token stands, as far as it changes how bash reads it.
#[derive(Clone, Copy)]
struct Place {
    command: CommandPlace,
    /// The byte where the command substitution around the token starts.
    substitution: Option<usize>,
    /// A directive disables the code here. The walk still learns which text is an array index.
    is_disabled: bool,
    text: TextAround,
    reading: Reading,
}

/// The outermost text around a token. `parse_matched_pair` of bash reads quotes, arithmetic, an
/// array index and `${..}` as text up to their end, with each `${ ..; }` in them.
#[derive(Clone, Copy)]
enum TextAround {
    /// The token stands in a plain word.
    Nothing,
    /// The index of the character that opens the text.
    From(usize),
    /// The argument of `let` that starts at an index. The parser reads it without its quotes.
    LetArgument(usize),
}

/// Which substitutions bash finds in the text around a token.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reading {
    All,
    /// In arithmetic `<(` is text.
    Arithmetic,
    /// None, in a group of a regular expression or an extended glob.
    Group,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CommandPlace {
    /// `time` is a keyword.
    Start,
    /// After a `|`, a redirection or `coproc`, where `time` is the name of a program.
    Later,
    /// The parser reads a command after each `time`. After the program it is a list of words.
    Arguments,
}

/// What bash refuses in a script that this parser accepts, in the order of the script.
pub fn refusals_of_bash(script: &str, detailed: &DetailedParse) -> Vec<Refusal> {
    let parsed = &detailed.output;
    let Some(root) = &parsed.root else {
        return Vec::new();
    };
    let text = Text::of(script, parsed);
    let mut refusals = Vec::new();
    let mut pending = vec![(
        root,
        Place {
            command: CommandPlace::Start,
            substitution: None,
            is_disabled: false,
            text: TextAround::Nothing,
            reading: Reading::All,
        },
    )];
    while let Some((token, mut place)) = pending.pop() {
        if is_parsed_apart(token) || is_text_to_the_reading(token, place.reading) {
            continue;
        }
        place.is_disabled |= is_annotation_ignoring_code(REFUSED_BY_BASH, token);
        let is_a_list_of_words = place.command == CommandPlace::Arguments
            && matches!(&*token.inner, InnerToken::T_Condition { .. });
        let is_text = matches!(
            &*token.inner,
            InnerToken::T_DollarBraceCommandExpansion { .. }
        ) && text.is_text_to_bash(token, place.text);
        if is_a_list_of_words || is_text || text.is_something_else_in_bash(token) {
            if text.is_arithmetic_to_bash(token) {
                place.reading = Reading::Arithmetic;
            } else if matches!(&*token.inner, InnerToken::T_Banged(_)) && text.is_a_pattern(token) {
                place.reading = Reading::Group;
            }
            let substitutions = text.substitutions_below(token, place.reading).into_iter();
            pending.extend(substitutions.map(|(substitution, is_disabled)| {
                let is_disabled = is_disabled || place.is_disabled;
                (
                    substitution,
                    Place {
                        is_disabled,
                        reading: Reading::All,
                        ..place
                    },
                )
            }));
            continue;
        }
        let found = text.refusals_at(token, place.command);
        refusals.extend(found.into_iter().map(|refusal| (refusal, place)));
        let substitution = match &*token.inner {
            InnerToken::T_DollarExpansion(_) | InnerToken::T_ProcSub { .. } => {
                text.first_byte_of(token)
            }
            _ => place.substitution,
        };
        let children = pending.len();
        token.inner.for_each_child(|child| {
            if !text.is_in_single_quotes(token, child) {
                let command = text.place_of_a_child(token, place.command, child);
                let around = text.text_around_a_child(token, place.text, child);
                let reading = reading_of_a_child(token, place.reading, child);
                pending.push((
                    child,
                    Place {
                        command,
                        substitution,
                        text: around,
                        reading,
                        ..place
                    },
                ));
            }
        });
        pending[children..].reverse();
    }
    refusals.sort_by_key(|(refusal, _)| refusal.error.byte_range.start);
    let words_of_bash = text.words_of_bash.take();
    let mut words = SpansInOrder::of(words_of_bash.clone());
    refusals.retain(|(refusal, place)| {
        !words.has_text_at(refusal.error.byte_range.start, place.substitution)
    });
    if let Some(misread) = text.first_misread_byte(&detailed.misread, words_of_bash) {
        refusals.retain(|(refusal, _)| refusal.error.byte_range.start <= misread);
    }
    let takes_the_rest =
        |(refusal, _): &(Refusal, Place)| matches!(refusal.error.kind, ErrorKind::Unclosed { .. });
    if let Some(last) = refusals.iter().position(takes_the_rest) {
        refusals.truncate(last + 1);
    }
    refusals
        .into_iter()
        .filter(|(_, place)| !place.is_disabled)
        .map(|(refusal, _)| refusal)
        .collect()
}

fn is_parsed_apart(token: &Token) -> bool {
    matches!(
        &*token.inner,
        InnerToken::T_Backticked(_) | InnerToken::T_HereDoc { .. } | InnerToken::T_Include(_)
    )
}

fn is_text_to_the_reading(token: &Token, reading: Reading) -> bool {
    match &*token.inner {
        InnerToken::T_ProcSub { .. } => reading != Reading::All,
        InnerToken::T_DollarExpansion(_) | InnerToken::T_DollarBraceCommandExpansion { .. } => {
            reading == Reading::Group
        }
        _ => false,
    }
}

fn reading_of_a_child(token: &Token, reading: Reading, child: &Token) -> Reading {
    match &*token.inner {
        InnerToken::T_DollarExpansion(_)
        | InnerToken::T_ProcSub { .. }
        | InnerToken::T_DollarBraceCommandExpansion { .. }
        | InnerToken::T_DoubleQuoted(_)
        | InnerToken::T_DollarDoubleQuoted(_) => Reading::All,
        _ if reading != Reading::All => reading,
        InnerToken::T_Extglob { .. } => Reading::Group,
        // Only a regular expression has a word in a word.
        InnerToken::T_NormalWord(_) if matches!(&*child.inner, InnerToken::T_NormalWord(_)) => {
            Reading::Group
        }
        InnerToken::T_DollarArithmetic(_)
        | InnerToken::T_DollarBracket(_)
        | InnerToken::T_Arithmetic(_) => Reading::Arithmetic,
        InnerToken::T_ForArithmetic { .. } if is_in_the_header(token, child) => Reading::Arithmetic,
        _ => reading,
    }
}

/// Whether a token is one of the three expressions of a `for ((..))`.
fn is_in_the_header(command: &Token, child: &Token) -> bool {
    let InnerToken::T_ForArithmetic {
        init, cond, step, ..
    } = &*command.inner
    else {
        return false;
    };
    [init, cond, step].iter().any(|t| t.id() == child.id())
}

/// Spans of bytes that are asked about from the start of the script to its end. So each span is
/// looked at once, however many places there are.
struct SpansInOrder {
    /// The spans that start later, the next one last.
    later: Vec<Range<usize>>,
    /// The spans that start before the last place, in their order. The last one holds that place.
    open: Vec<Range<usize>>,
}

impl SpansInOrder {
    fn of(mut spans: Vec<Range<usize>>) -> Self {
        spans.sort_by_key(|span| std::cmp::Reverse(span.start));
        Self {
            later: spans,
            open: Vec::new(),
        }
    }

    /// Where the last span starts that holds a byte. No later question may be about an earlier byte.
    fn last_start_around(&mut self, byte: usize) -> Option<usize> {
        while let Some(span) = self.later.pop_if(|span| span.start <= byte) {
            self.open.push(span);
        }
        while self.open.pop_if(|span| span.end <= byte).is_some() {}
        self.open.last().map(|span| span.start)
    }

    /// Whether a byte is text of one of these words. In a command substitution that starts in the
    /// same word it is a command.
    fn has_text_at(&mut self, byte: usize, substitution: Option<usize>) -> bool {
        self.last_start_around(byte)
            .is_some_and(|word| substitution.is_none_or(|start| start < word))
    }
}

/// The script with its characters and offsets, which the walk needs only for a suspect.
struct Text<'a> {
    script: &'a str,
    parsed: &'a ParseOutput,
    read: OnceCell<(Vec<char>, Offsets)>,
    /// The end of each `$(..)` and `<(..)` in the tree, by its start.
    ends_of_substitutions: OnceCell<HashMap<usize, usize>>,
    /// Reads the substitutions that the tree does not have, as in `a[ # $(b) ]`.
    parser: RefCell<Option<Parser>>,
    /// Where bash starts to read an index without an end, which takes the rest of the script.
    end: Cell<usize>,
    /// The bytes that bash reads as an array index and this parser as more than one word.
    words_of_bash: RefCell<Vec<Range<usize>>>,
    /// The `[` of each word and assignment that starts with an array index for bash.
    index_brackets: RefCell<HashMap<Id, usize>>,
    /// The start and the end of the pair that was asked for last. One string can hold many
    /// expansions.
    last_pair: Cell<Option<(usize, Option<usize>)>>,
    /// The start and the end of each `<(..)` in the pairs that were read. In `${a:-<(b)}` the
    /// parser reads it as text.
    hidden_substitutions: RefCell<HashMap<usize, usize>>,
    /// Where bash reads something else from there on, and the parser says nothing.
    misread: RefCell<Vec<usize>>,
}

impl<'a> Text<'a> {
    fn of(script: &'a str, parsed: &'a ParseOutput) -> Self {
        Self {
            script,
            parsed,
            read: OnceCell::new(),
            ends_of_substitutions: OnceCell::new(),
            parser: RefCell::new(None),
            end: Cell::new(usize::MAX),
            words_of_bash: RefCell::new(Vec::new()),
            index_brackets: RefCell::new(HashMap::new()),
            last_pair: Cell::new(None),
            hidden_substitutions: RefCell::new(HashMap::new()),
            misread: RefCell::new(Vec::new()),
        }
    }

    /// The first byte from which on bash reads other commands than the parser. `reported` is where
    /// the parser says so.
    fn first_misread_byte(
        &self,
        reported: &[FilePosition],
        words_of_bash: Vec<Range<usize>>,
    ) -> Option<usize> {
        let root = self.parsed.root.as_ref()?;
        let file = &self.start_of(root)?.file;
        let mut misread = self.misread.take();
        let reported = reported.iter().filter(|start| start.file == *file);
        misread.extend(reported.map(|start| self.read().1.index_of(Parser::local_pos(start))));
        if misread.is_empty() {
            return None;
        }
        let without_effect = self.spans_without_effect(root);
        let offsets = &self.read().1;
        misread.sort_unstable();
        let substitutions = self.ends_of_substitutions().iter();
        let substitutions =
            substitutions.map(|(start, end)| offsets.byte_at(*start)..offsets.byte_at(*end));
        let mut substitutions = SpansInOrder::of(substitutions.collect());
        let mut words = SpansInOrder::of(words_of_bash);
        misread
            .into_iter()
            .filter(|index| {
                let next = without_effect.partition_point(|span| span.start <= *index);
                next == 0 || !without_effect[next - 1].contains(index)
            })
            .map(|index| offsets.byte_at(index))
            .find(|byte| !words.has_text_at(*byte, substitutions.last_start_around(*byte)))
    }

    /// The text that is parsed apart, and the blanks where a no-break space only joins arguments.
    /// Separate spans, in the order of the script.
    fn spans_without_effect(&self, root: &Token) -> Vec<Range<usize>> {
        let mut spans = Vec::new();
        let mut pending = vec![root];
        while let Some(token) = pending.pop() {
            match &*token.inner {
                InnerToken::T_Backticked(_) => {
                    spans.extend(self.span_of(token).map(|(start, end)| start..end));
                }
                InnerToken::T_HereDoc { body, .. } => {
                    let parts = body.iter().filter_map(|part| self.span_of(part));
                    spans.extend(parts.map(|(start, end)| start..end));
                }
                InnerToken::T_Include(_) => {}
                _ => {
                    spans.extend(self.gaps_between_arguments(token));
                    token.inner.for_each_child(|child| pending.push(child));
                }
            }
        }
        spans.sort_by_key(|span| span.start);
        spans
    }

    /// The blanks after each word of a command from its name on. bash reads a no-break space there as
    /// part of a word, and the same commands after it. After `time` it can hide the command.
    fn gaps_between_arguments(&self, command: &Token) -> Vec<Range<usize>> {
        let InnerToken::T_SimpleCommand { words, .. } = &*command.inner else {
            return Vec::new();
        };
        if words.first().and_then(get_literal_string).as_deref() == Some("time") {
            return Vec::new();
        }
        let ends = words.iter().filter_map(|word| self.span_of(word));
        ends.map(|(_, end)| {
            let blanks = self.read().0[end..].iter().take_while(|c| looks_blank(**c));
            end..end + blanks.count()
        })
        .collect()
    }

    /// The outermost command substitutions in a token, and whether a directive in the token disables
    /// the code for them. bash parses them wherever they stand, but where the text around them is
    /// no words.
    fn substitutions_below<'t>(
        &self,
        token: &'t Token,
        reading: Reading,
    ) -> Vec<(&'t Token, bool)> {
        let mut found = Vec::new();
        let mut parents = vec![(token, false, reading)];
        while let Some((parent, is_disabled, reading)) = parents.pop() {
            let is_disabled = is_disabled || is_annotation_ignoring_code(REFUSED_BY_BASH, parent);
            // The token is text for bash, and so is a `${ ..; }` in it.
            let is_text = parent.id() == token.id()
                || matches!(
                    &*parent.inner,
                    InnerToken::T_DollarBraceCommandExpansion { .. }
                );
            parent.inner.for_each_child(|child| {
                let reading = if is_text {
                    reading
                } else {
                    reading_of_a_child(parent, reading, child)
                };
                match &*child.inner {
                    _ if is_parsed_apart(child)
                        || is_text_to_the_reading(child, reading)
                        || self.is_in_single_quotes(parent, child) => {}
                    InnerToken::T_DollarExpansion(_) | InnerToken::T_ProcSub { .. } => {
                        found.push((child, is_disabled));
                    }
                    _ => parents.push((child, is_disabled, reading)),
                }
            });
        }
        found
    }

    fn refusals_at(&self, token: &Token, place: CommandPlace) -> Vec<Refusal> {
        self.note_a_misread(token);
        match &*token.inner {
            InnerToken::T_Redirecting { .. } if place == CommandPlace::Arguments => Vec::new(),
            InnerToken::T_Pipeline { .. } if place != CommandPlace::Start => Vec::new(),
            InnerToken::T_Redirecting { redirs, cmd } => {
                self.command(redirs, cmd).into_iter().collect()
            }
            InnerToken::T_Pipeline { commands, .. } => commands
                .first()
                .and_then(|command| self.time_without_a_command(command))
                .into_iter()
                .collect(),
            InnerToken::T_CoProcBody(body) => {
                self.function_of_a_coprocess(body).into_iter().collect()
            }
            InnerToken::T_ForIn { items, .. } | InnerToken::T_SelectIn { items, .. }
                if items.is_empty() =>
            {
                self.brace_after_the_name(token).into_iter().collect()
            }
            InnerToken::T_Array(elements) => self
                .elements_of(elements)
                .into_iter()
                .filter_map(|element| self.array_element(element))
                .collect(),
            InnerToken::TC_Binary {
                typ: ConditionType::DoubleBracket,
                op,
                lhs,
                rhs,
            } if !BINARY_OPERATORS.contains(&op.as_str())
                && !self.is_a_negated_expression(lhs, op, rhs) =>
            {
                self.unknown_operator(token, op).into_iter().collect()
            }
            InnerToken::TC_Unary {
                typ: ConditionType::DoubleBracket,
                op,
                token: operand,
            } if op != "!" && !self.starts_an_expression(op, operand) => {
                self.unknown_operator(token, op).into_iter().collect()
            }
            InnerToken::TC_And {
                typ: ConditionType::DoubleBracket,
                op,
                lhs,
                ..
            }
            | InnerToken::TC_Or {
                typ: ConditionType::DoubleBracket,
                op,
                lhs,
                ..
            } if op.starts_with('-') && !self.ends_in_a_negation(lhs) => {
                self.unknown_operator(token, op).into_iter().collect()
            }
            InnerToken::TC_Nullary {
                typ: ConditionType::DoubleBracket,
                token: word,
            } => self
                .line_feed_after(
                    word,
                    "`[[ .. ]]` can't end the line after a word without an operator.",
                )
                .into_iter()
                .collect(),
            InnerToken::TC_Binary {
                typ: ConditionType::DoubleBracket,
                op,
                ..
            }
            | InnerToken::TC_Unary {
                typ: ConditionType::DoubleBracket,
                op,
                ..
            } if op != "!" => {
                let reason = format!("the operand of `{op}` must be on the same line.");
                self.line_feed_after(token, &reason).into_iter().collect()
            }
            _ => Vec::new(),
        }
    }

    /// Where the parser reads other commands than bash from there on, and says nothing:
    /// `coproc a [[` before a line feed, where the parser reads the name and arguments of a command,
    /// and `$\<newline>{` and `$\<newline>[`, where it reads a `$` and other words. [`Self::command`]
    /// does the same for the first word of a command.
    fn note_a_misread(&self, token: &Token) {
        match &*token.inner {
            InnerToken::T_CoProc {
                name: Some(name), ..
            } => self.note_a_command(name),
            InnerToken::T_CoProcBody(body) => {
                if let InnerToken::T_Redirecting { cmd, .. } = &*body.inner
                    && let InnerToken::T_SimpleCommand { words, .. } = &*cmd.inner
                    && let Some(word) = words.get(1)
                {
                    self.note_a_command(word);
                }
            }
            // `a=#b`, where the parser reads a comment, and bash the value.
            InnerToken::T_Assignment { value, .. } => {
                let (Some((_, operator)), Some((value, _))) =
                    (self.span_of(token), self.span_of(value))
                else {
                    return;
                };
                let characters = &self.read().0;
                let end = ["=", "+="]
                    .iter()
                    .find_map(|text| self.end_of_unquoted(text, operator));
                if let Some(end) = end
                    && end < value
                    && characters[end] == '#'
                {
                    self.misread.borrow_mut().push(end);
                }
            }
            InnerToken::T_Literal(text) if text.ends_with('$') => {
                let Some((_, end)) = self.span_of(token) else {
                    return;
                };
                let characters = &self.read().0;
                let before = without_continuations_at_the_end(&characters[..end]);
                let next = after_continuations(characters, before.len());
                if next > before.len()
                    && matches!(characters.get(next), Some('{' | '[' | '\''))
                    && before
                        .strip_suffix(&['$'])
                        .is_some_and(|rest| !ends_with_an_escape(rest))
                {
                    self.misread.borrow_mut().push(before.len());
                }
            }
            _ => {}
        }
    }

    /// `coproc [[ (a) ]]` and `coproc a b[ 1 ]`, where the parser reads a name and an argument, and
    /// bash the first word of a command.
    fn note_a_command(&self, word: &Token) {
        self.misread
            .borrow_mut()
            .extend(self.start_of_a_compound(word));
        if let InnerToken::T_NormalWord(parts) = &*word.inner
            && let Some(first) = parts.first()
            && let InnerToken::T_Literal(text) = &*first.inner
            && self.unclosed_index(word, text).is_some()
        {
            self.misread.borrow_mut().push(self.end.get());
        }
    }

    /// Where a word starts that opens a compound command.
    fn start_of_a_compound(&self, word: &Token) -> Option<usize> {
        let (start, end) = self.unquoted_span(word)?;
        let mut openings = COMPOUND_KEYWORDS.into_iter().chain(["function", "{", "[["]);
        openings
            .any(|opening| self.end_of_unquoted(opening, start) == Some(end))
            .then_some(start)
    }

    /// `(( a[$i ))`, `$((a) b)` and `<((a) b)`, which this parser reads as subshells where bash reads
    /// arithmetic, and `[[[ a ]]` and `!a`, whose first word is an ordinary command.
    fn is_something_else_in_bash(&self, token: &Token) -> bool {
        let starts_with = |opening: &str| {
            let (start, _) = self.span_of(token)?;
            Some((start, self.end_of_unquoted(opening, start)?))
        };
        match &*token.inner {
            InnerToken::T_Subshell(_) => starts_with("((").is_some(),
            InnerToken::T_DollarExpansion(_) => starts_with("$((").is_some(),
            InnerToken::T_ProcSub { .. } => {
                starts_with("<((").is_some() || starts_with(">((").is_some()
            }
            InnerToken::T_Array(_) => self.is_a_joined_substitution(token),
            InnerToken::T_Banged(_) => {
                self.is_a_pattern(token)
                    || starts_with("!").is_some_and(|(_, end)| !self.ends_a_word(end))
            }
            InnerToken::T_Condition {
                typ: ConditionType::DoubleBracket,
                ..
            } => starts_with("[[")
                .is_some_and(|(start, end)| !self.stands_apart(start) || !self.ends_a_word(end)),
            _ => false,
        }
    }

    /// `!(a | b)`, a pattern with `shopt -s extglob` and a negated subshell without.
    fn is_a_pattern(&self, negation: &Token) -> bool {
        self.span_of(negation)
            .is_some_and(|(start, _)| self.end_of_unquoted("!(", start).is_some())
    }

    /// Whether bash reads arithmetic where the parser reads subshells. It reads the text of `$((`
    /// as arithmetic with the script, and as subshells only when the command runs. `<((` and `>((`
    /// are read like that too. For `((` it looks for the `))`.
    fn is_arithmetic_to_bash(&self, subshells: &Token) -> bool {
        match &*subshells.inner {
            InnerToken::T_DollarExpansion(_) | InnerToken::T_ProcSub { .. } => true,
            InnerToken::T_Subshell(_) => self
                .span_of(subshells)
                .is_none_or(|(start, _)| self.end_of_pair(start) != Some(start)),
            _ => false,
        }
    }

    /// bash before 5.3 reads `${ a; }` as the text of a parameter expansion, and stops when the
    /// command runs. In a plain word the first `}` ends that text: in `${ { a; } | then b; }` bash
    /// reads the rest as commands. In `$(( ${ { a; } | then b; } ))` the rest is text too.
    fn is_text_to_bash(&self, expansion: &Token, around: TextAround) -> bool {
        let Some((start, end)) = self.span_of(expansion) else {
            return true;
        };
        match around {
            TextAround::Nothing => self.is_text_in_a_plain_word(start, end),
            TextAround::From(opening) => self.is_text_in_a_pair(opening, start, end),
            TextAround::LetArgument(from) => self.is_text_in_words(from, start, end),
        }
    }

    /// Whether the `${ ..; }` between two indices is text, where bash reads words from an index on.
    fn is_text_in_words(&self, from: usize, start: usize, end: usize) -> bool {
        let pairs = self.pairs_between(from, start);
        if let Some(pair) = pairs.last()
            && pair.end > start
        {
            return self.is_text_in_a_pair(pair.start, start, end);
        }
        self.is_text_in_a_plain_word(start, end)
    }

    fn is_text_in_a_pair(&self, opening: usize, start: usize, end: usize) -> bool {
        match self.end_of_pair(opening) {
            Some(end_of_the_pair) if end_of_the_pair <= start => {
                self.is_text_in_a_plain_word(start, end)
            }
            // `"${ { a; }; "b" | then c; }"`, where the second quote ends the text and the third
            // one starts another.
            Some(end_of_the_pair) if end_of_the_pair < end => {
                let first = opening..end_of_the_pair;
                let pairs = self.pairs_between(end_of_the_pair, end);
                let offsets = &self.read().1;
                let words = std::iter::once(first)
                    .chain(pairs)
                    .map(|pair| offsets.byte_at(pair.start)..offsets.byte_at(pair.end));
                self.words_of_bash.borrow_mut().extend(words);
                false
            }
            _ => {
                let hidden = self.hidden_substitutions.borrow();
                let is_around =
                    |from: &usize, to: &usize| *from > opening && (*from..*to).contains(&start);
                let around = hidden.iter().filter(|(from, to)| is_around(from, to));
                let outermost = around.map(|(from, _)| *from).min();
                drop(hidden);
                let characters = &self.read().0;
                // bash reads the rest of `<((` as text.
                outermost.is_none_or(|from| {
                    characters.get(from + 2) == Some(&'(')
                        || self.is_text_in_words(from + 2, start, end)
                })
            }
        }
    }

    /// The end of the text that starts with the quote, `$`, `[` or `((` at an index. It is the
    /// index itself where bash finds no `))` and reads `$((` and `((` as subshells.
    fn end_of_pair(&self, opening: usize) -> Option<usize> {
        if let Some((start, end)) = self.last_pair.get()
            && start == opening
        {
            return end;
        }
        let characters = &self.read().0;
        let end_of_a_substitution = |at: usize| {
            let start = opening + at;
            let end = self.end_of_a_substitution(start)?;
            if characters[start] != '$' {
                self.hidden_substitutions.borrow_mut().insert(start, end);
            }
            Some(end - opening)
        };
        let text = &characters[opening..];
        let end = match end_of_matched_pair(text, Versions::Before5_3, end_of_a_substitution) {
            PairEnd::At(length) => {
                let is_arithmetic =
                    text.starts_with(&['(', '(']) || text.starts_with(&['$', '(', '(']);
                let is_subshell = is_arithmetic && !text[..length].ends_with(&[')', ')']);
                Some(opening + if is_subshell { 0 } else { length })
            }
            PairEnd::Never | PairEnd::Unclear => None,
        };
        self.last_pair.set(Some((opening, end)));
        end
    }

    /// The quotes and expansions that start between two indices, where bash reads a plain word at
    /// the first. One without an end takes the rest of the script.
    fn pairs_between(&self, from: usize, to: usize) -> Vec<Range<usize>> {
        let characters = &self.read().0;
        let mut pairs = Vec::new();
        let mut at = from;
        while at < to {
            let end = match &characters[at..] {
                ['\\', ..] => {
                    at += 2;
                    continue;
                }
                ['$', '\'', ..] => {
                    end_of_single_quotes(characters, at + 2, true).map(|quote| quote + 1)
                }
                ['\'', ..] => {
                    end_of_single_quotes(characters, at + 1, false).map(|quote| quote + 1)
                }
                ['"' | '`', ..] | ['$', '(' | '{' | '[', ..] => self.end_of_pair(at),
                _ => Some(at),
            };
            let end = end.unwrap_or(characters.len());
            if end > at {
                pairs.push(at..end);
            }
            at = end.max(at + 1);
        }
        pairs
    }

    fn text_around_a_child(&self, token: &Token, around: TextAround, child: &Token) -> TextAround {
        let start = || self.span_of(token).map(|(start, _)| start);
        let opening = match &*token.inner {
            InnerToken::T_DollarExpansion(_)
            | InnerToken::T_ProcSub { .. }
            | InnerToken::T_DollarBraceCommandExpansion { .. } => return TextAround::Nothing,
            _ if !matches!(around, TextAround::Nothing) => None,
            InnerToken::T_SimpleCommand { .. }
                if matches!(&*child.inner, InnerToken::TA_Sequence(_)) =>
            {
                return self.span_of(child).map_or(around, |(start, _)| {
                    // `let " a"`, where the parser reads the argument from the `a` on.
                    let from = self.end_of_the_word_before(token, child).unwrap_or(start);
                    let before = self.read().0.get(from..start).unwrap_or_default();
                    let quote = before.iter().rposition(|character| *character == '"');
                    TextAround::LetArgument(quote.map_or(start, |quote| from + quote))
                });
            }
            InnerToken::T_DoubleQuoted(_)
            | InnerToken::T_DollarDoubleQuoted(_)
            | InnerToken::T_DollarBraced { .. }
            | InnerToken::T_DollarArithmetic(_)
            | InnerToken::T_DollarBracket(_)
            | InnerToken::T_Arithmetic(_) => start(),
            InnerToken::T_ForArithmetic { .. } if is_in_the_header(token, child) => start()
                .and_then(|start| {
                    let mut header = self.read().0[start..].iter();
                    Some(start + header.position(|character| *character == '(')?)
                }),
            _ => {
                let bracket = self.index_brackets.borrow().get(&token.id()).copied();
                bracket.filter(|bracket| {
                    let end_of_the_index = self.end_of_pair(*bracket);
                    let start_of_the_child = self.span_of(child).map(|(start, _)| start);
                    end_of_the_index.is_none_or(|end| start_of_the_child < Some(end))
                })
            }
        };
        opening.map_or(around, TextAround::From)
    }

    /// Whether the `}` at the end of a `${ ..; }` is the first one, which ends the text. Where the
    /// parser can't read a `$(..)` in the text, neither can bash, and the text is no evidence that
    /// bash accepts what is in it.
    fn is_text_in_a_plain_word(&self, start: usize, end: usize) -> bool {
        let (characters, offsets) = self.read();
        let end_of_a_substitution =
            |at: usize| Some(self.end_of_a_substitution(start + at)? - start);
        let text = &characters[start..end];
        match end_of_matched_pair(text, Versions::Before5_3, end_of_a_substitution) {
            PairEnd::At(length) if start + length < end => {
                let word = offsets.byte_at(start)..offsets.byte_at(start + length);
                self.words_of_bash.borrow_mut().push(word);
                false
            }
            PairEnd::At(_) | PairEnd::Never => true,
            PairEnd::Unclear => false,
        }
    }

    /// `$\<newline>(a)` in an array. bash joins the lines into a command substitution, and the parser
    /// reads `$` and a nested array.
    fn is_a_joined_substitution(&self, element: &Token) -> bool {
        matches!(&*element.inner, InnerToken::T_Array(_))
            && self.span_of(element).is_some_and(|(start, _)| {
                let before = without_continuations_at_the_end(&self.read().0[..start]);
                before
                    .strip_suffix(&['$'])
                    .is_some_and(|rest| !ends_with_an_escape(rest))
            })
    }

    /// The elements that start a word of bash. In `$\<newline>(a)[1` the `[1` is text.
    fn elements_of<'t>(&self, elements: &'t [Token]) -> Vec<&'t Token> {
        let mut end_of_the_joined_word = None;
        let mut found = Vec::new();
        for element in elements {
            let Some((start, end)) = self.span_of(element) else {
                continue;
            };
            let characters = &self.read().0;
            let before = without_continuations_at_the_end(&characters[..start]);
            // `[1]+=(2)[3`, where the parser reads a word after each nested array.
            let follows_an_array =
                before.ends_with(&[')']) && !matches!(&*element.inner, InnerToken::T_Array(_));
            let is_joined = self.is_a_joined_substitution(element)
                || follows_an_array
                || end_of_the_joined_word
                    .is_some_and(|last| after_continuations(characters, last) == start);
            if is_joined {
                end_of_the_joined_word = Some(end);
            } else {
                found.push(element);
            }
        }
        found
    }

    fn end_of_the_word_before(&self, command: &Token, argument: &Token) -> Option<usize> {
        let InnerToken::T_SimpleCommand { words, .. } = &*command.inner else {
            return None;
        };
        let before = words.iter().take_while(|word| word.id() != argument.id());
        self.span_of(before.last()?).map(|(_, end)| end)
    }

    /// `let 'a[$(b)]'`, whose argument the parser reads without its quotes, as bash does when the
    /// command runs. bash reads a command substitution in double quotes with the script.
    fn is_in_single_quotes(&self, command: &Token, argument: &Token) -> bool {
        if !matches!(&*argument.inner, InnerToken::TA_Sequence(_)) {
            return false;
        }
        let (Some(from), Some((to, _))) = (
            self.end_of_the_word_before(command, argument),
            self.span_of(argument),
        ) else {
            return false;
        };
        if from > to {
            return false;
        }
        let mut quote = None;
        let characters = &self.read().0;
        let mut at = from;
        while at < to {
            let substitution = self.ends_of_substitutions().get(&at);
            match (quote, characters[at]) {
                (None | Some('"'), '\\') => at += 1,
                // A redirection can stand before the argument, as in `let >"$(b "'")" 'c'`.
                (None | Some('"'), _) if let Some(end) = substitution => {
                    at = *end;
                    continue;
                }
                (Some(open), character) if open == character => quote = None,
                (None, character @ ('\'' | '"')) => quote = Some(character),
                _ => {}
            }
            at += 1;
        }
        quote == Some('\'')
    }

    fn command(&self, redirections: &[Token], command: &Token) -> Option<Refusal> {
        let InnerToken::T_SimpleCommand { assignments, words } = &*command.inner else {
            return None;
        };
        for assignment in assignments {
            let InnerToken::T_Assignment {
                var,
                indices,
                value,
                ..
            } = &*assignment.inner
            else {
                continue;
            };
            let Some((start, end)) = self.span_of(assignment) else {
                continue;
            };
            // The `b` of `a=(1)b` is part of the assignment for bash.
            if matches!(&*value.inner, InnerToken::T_Array(_))
                && let Some((_, end)) = self.span_of(value)
                && !self.ends_a_word(end)
            {
                self.misread.borrow_mut().push(end);
            }
            if !indices.is_empty()
                && self.can_be_an_index(assignments, redirections, assignment)
                && let Some(bracket) = self.end_of_unquoted(var, start)
            {
                self.index_brackets
                    .borrow_mut()
                    .insert(assignment.id(), bracket);
                // The parser ends the index of `a[$[1]=2 ]` at the first `]`.
                let refusal = self.unclosed_bracket(bracket, end, &unclosed_index_of(var));
                if refusal.is_some() {
                    return refusal;
                }
            }
        }
        let name = words.first()?;
        let InnerToken::T_NormalWord(parts) = &*name.inner else {
            return None;
        };
        let InnerToken::T_Literal(start_of_the_name) = &*parts.first()?.inner else {
            return None;
        };
        if self.can_be_an_index(assignments, redirections, name)
            && let Some(refusal) = self.unclosed_index(name, start_of_the_name)
        {
            return Some(refusal);
        }
        let is_first = assignments.is_empty()
            && redirections
                .iter()
                .all(|redirection| self.start_of(redirection) > self.start_of(name));
        if !is_first {
            return None;
        }
        // `whi\<newline>le`, and `coproc [[` before a line feed.
        if let Some(start) = self.start_of_a_compound(name) {
            self.misread.borrow_mut().push(start);
        }
        if parts.len() > 1 {
            return None;
        }
        let word = start_of_the_name.as_str();
        let kind = match openings_of(|closing| closing == word) {
            Some((closing, openings)) => ErrorKind::Unopened { closing, openings },
            None if ["in", "]]"].contains(&word) => ErrorKind::Unexpected {
                text: word.to_string(),
            },
            None => return None,
        };
        let (start, end) = self.unquoted_span_of(name, word)?;
        Some(self.refusal(
            kind,
            (start, end),
            end,
            &format!("Bash can't read this script: `{word}` can't start a command."),
        ))
    }

    /// Whether bash reads `a[` as the start of an index. In `x=1 >f a[` and `x=(1)a[` it is text.
    fn can_be_an_index(&self, assignments: &[Token], redirections: &[Token], name: &Token) -> bool {
        let Some(first) = assignments.first() else {
            return true;
        };
        let (Some((start_of_the_first, _)), Some((start_of_the_name, _))) =
            (self.span_of(first), self.span_of(name))
        else {
            return false;
        };
        let has_a_redirection_between = redirections
            .iter()
            .filter_map(|redirection| self.span_of(redirection))
            .any(|(start, _)| (start_of_the_first..start_of_the_name).contains(&start));
        let before = without_continuations_at_the_end(&self.read().0[..start_of_the_name]);
        !before.ends_with(&[')']) && !has_a_redirection_between
    }

    /// `git[ "$a"`, where bash reads an array index up to a `]` that never comes.
    fn unclosed_index(&self, word: &Token, start_of_the_word: &str) -> Option<Refusal> {
        let name_length = start_of_the_word
            .find(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
            .unwrap_or(start_of_the_word.len());
        let is_a_name =
            name_length > 0 && !start_of_the_word.starts_with(|c: char| c.is_ascii_digit());
        if !is_a_name {
            return None;
        }
        let (start, end) = self.span_of(word)?;
        if !self.stands_apart(start) {
            return None;
        }
        let name = &start_of_the_word[..name_length];
        let bracket = self.end_of_unquoted(name, start)?;
        if self.read().0.get(bracket) == Some(&'[') {
            self.index_brackets.borrow_mut().insert(word.id(), bracket);
        }
        self.unclosed_bracket(bracket, end, &unclosed_index_of(name))
    }

    fn unclosed_bracket(
        &self,
        bracket: usize,
        end_of_the_word: usize,
        message: &str,
    ) -> Option<Refusal> {
        let (characters, offsets) = self.read();
        if bracket > self.end.get() || characters.get(bracket) != Some(&'[') {
            return None;
        }
        let end_of_a_substitution =
            |start: usize| Some(self.end_of_a_substitution(bracket + start)? - bracket);
        let end =
            match end_of_matched_pair(&characters[bracket..], Versions::All, end_of_a_substitution)
            {
                PairEnd::At(length) => Some(bracket + length),
                PairEnd::Unclear if characters[..end_of_the_word].ends_with(&[']']) => return None,
                PairEnd::Unclear => {
                    self.end.set(bracket);
                    Some(characters.len())
                }
                PairEnd::Never => None,
            };
        if let Some(end) = end {
            if end > end_of_the_word {
                if self.is_in_a_comment(bracket, end) {
                    self.misread.borrow_mut().push(end);
                }
                let word = offsets.byte_at(bracket)..offsets.byte_at(end);
                self.words_of_bash.borrow_mut().push(word);
            }
            return None;
        }
        self.end.set(bracket);
        let kind = ErrorKind::Unclosed {
            opening: "[",
            closing: "]",
        };
        Some(self.refusal(kind, (bracket, bracket + 1), characters.len(), message))
    }

    /// Whether the `]` of `a[1 # ]` ends an index in a comment of the parser that has more text.
    fn is_in_a_comment(&self, bracket: usize, end: usize) -> bool {
        let characters = &self.read().0;
        let last_line = characters[bracket..end].rsplit(|c| *c == '\n').next();
        let has_a_comment = last_line.is_some_and(|line| {
            line.windows(2)
                .any(|pair| matches!(pair, [' ' | '\t', '#']))
        });
        let mut rest = characters[end..].iter().take_while(|c| **c != '\n');
        has_a_comment && rest.any(|c| *c != ' ' && *c != '\t')
    }

    fn array_element(&self, element: &Token) -> Option<Refusal> {
        let (start_of_the_element, end_of_the_element) = self.span_of(element)?;
        if self.read().0.get(start_of_the_element) == Some(&'[') {
            self.index_brackets
                .borrow_mut()
                .insert(element.id(), start_of_the_element);
        }
        let unclosed = |end_of_the_index: usize| {
            self.unclosed_bracket(
                start_of_the_element,
                end_of_the_index,
                "Bash can't read this script: `[` starts an array index without a closing `]`.",
            )
        };
        let nested = match &*element.inner {
            InnerToken::T_Array(_) => element,
            InnerToken::T_IndexedElement { value, .. }
                if matches!(&*value.inner, InnerToken::T_Array(_)) =>
            {
                let (start_of_the_value, _) = self.span_of(value)?;
                if let Some(refusal) = unclosed(start_of_the_value) {
                    return Some(refusal);
                }
                value
            }
            _ => return unclosed(end_of_the_element),
        };
        let (start, _) = self.span_of(nested)?;
        let kind = ErrorKind::Unexpected {
            text: "(".to_string(),
        };
        let mut refusal = self.refusal(
            kind,
            (start, start + 1),
            start,
            "Bash refuses this assignment: an array can't hold another array.",
        );
        refusal.error.stops_the_shell = false;
        Some(refusal)
    }

    /// `[[ ! ! -a b ]]`, where `-a` is a unary operator and the parser reads `! !` as the left side
    /// of a binary one. In `[[ a == ! -a b ]]` the `!` is a word.
    fn ends_in_a_negation(&self, mut expression: &Token) -> bool {
        loop {
            expression = match &*expression.inner {
                InnerToken::TC_And { rhs, .. } | InnerToken::TC_Or { rhs, .. } => rhs,
                InnerToken::TC_Unary { op, token, .. } if op == "!" => token,
                InnerToken::TC_Nullary { token, .. } => return self.is_a_negation(token),
                _ => return false,
            };
        }
    }

    fn is_a_negation(&self, word: &Token) -> bool {
        self.unquoted_span_of(word, "!").is_some()
    }

    /// `[[ ! ! -v a ]]`, which the parser reads as `!`, an operator `-v` and `a`.
    fn is_a_negated_expression(&self, first: &Token, word: &str, next: &Token) -> bool {
        self.is_a_negation(first) && self.starts_an_expression(word, next)
    }

    fn starts_an_expression(&self, word: &str, next: &Token) -> bool {
        is_a_unary_operator(word) || self.compares_with(next)
    }

    /// Whether a word is an operator with an operand after it, as in `[[ -y == a ]]`, which compares
    /// the word `-y`. The `]]` of `[[ -y == ]]a ]]` starts an operand.
    fn compares_with(&self, word: &Token) -> bool {
        let (Some(operator), Some((_, end))) = (get_literal_string(word), self.span_of(word))
        else {
            return false;
        };
        if !BINARY_OPERATORS.contains(&operator.as_str()) {
            return false;
        }
        // bash reads `||` and `(` after `=~` as the expression.
        let closings: &[&str] = if operator == "=~" {
            &["]]"]
        } else {
            &["]]", "&&", "||", ")"]
        };
        let characters = &self.read().0;
        let next = characters.len() - without_blanks_at_the_start(&characters[end..]).len();
        let is_closing = |closing: &str| {
            let end = self.end_of_unquoted(closing, next);
            end.is_some_and(|end| closing != "]]" || self.ends_a_word(end))
        };
        !closings.iter().any(|closing| is_closing(closing))
    }

    fn unknown_operator(&self, test: &Token, operator: &str) -> Option<Refusal> {
        let (start, end) = self.span_of(test)?;
        // bash reads `>=b` as `>` and the word `=b`, and `-y=a` as one word.
        if !self.ends_a_word(end) {
            return None;
        }
        let kind = ErrorKind::Unexpected {
            text: operator.to_string(),
        };
        Some(self.refusal(
            kind,
            (start, end),
            start,
            &format!("Bash can't read this script: `{operator}` is not an operator in `[[ .. ]]`."),
        ))
    }

    /// `coproc f() { a; }`, where bash reads `f` as the name of the coprocess and `(` as the start
    /// of a subshell, and `coproc function f { a; }`.
    fn function_of_a_coprocess(&self, body: &Token) -> Option<Refusal> {
        let command = match &*body.inner {
            InnerToken::T_Redirecting { cmd, .. } => cmd,
            _ => body,
        };
        let InnerToken::T_Function { keyword, .. } = &*command.inner else {
            return None;
        };
        let (start, end) = self.span_of(command)?;
        let (text, stop) = if *keyword {
            ("function", start)
        } else {
            let characters = &self.read().0[start..end];
            (")", start + characters.iter().position(|&c| c == ')')?)
        };
        let kind = ErrorKind::Unexpected {
            text: text.to_string(),
        };
        let message = "Bash can't read this script: `coproc` can't define a function.";
        Some(self.refusal(kind, (start, end), stop, message))
    }

    /// Bash reads no line feed before the operand of an operator, nor after a word alone.
    fn line_feed_after(&self, token: &Token, reason: &str) -> Option<Refusal> {
        let (start, end) = self.span_of(token)?;
        let characters = &self.read().0;
        let next = after_blanks(characters, end, |c| " \t".contains(c));
        if !matches!(characters.get(next), Some('\n' | '#')) {
            return None;
        }
        let kind = ErrorKind::Unexpected {
            text: characters[start..end].iter().collect(),
        };
        let message = format!("Bash can't read this script: {reason}");
        Some(self.refusal(kind, (start, end), start, &message))
    }

    /// `for x { a; }` and `select x { a; }`, where bash reads the `{` as a word. ksh, mksh and zsh
    /// read the body.
    fn brace_after_the_name(&self, keyword: &Token) -> Option<Refusal> {
        let (_, end) = self.span_of(keyword)?;
        let characters = &self.read().0;
        let is_a_blank = |c| " \t".contains(c);
        let mut brace = after_blanks(characters, end, is_a_blank);
        while characters
            .get(brace)
            .is_some_and(|&c| c == '_' || c.is_ascii_alphanumeric())
        {
            brace = after_continuations(characters, brace + 1);
        }
        brace = after_blanks(characters, brace, is_a_blank);
        if characters.get(brace) != Some(&'{') {
            return None;
        }
        let kind = ErrorKind::Unexpected {
            text: "{".to_string(),
        };
        let message = "Bash can't read this script: a `{` after the name in a loop needs a `;` or a \
                       line feed before it.";
        Some(self.refusal(kind, (brace, brace + 1), brace, message))
    }

    fn place_of_a_child(&self, token: &Token, place: CommandPlace, child: &Token) -> CommandPlace {
        match &*token.inner {
            InnerToken::T_Pipeline { commands, .. } => {
                if commands
                    .first()
                    .is_some_and(|first| first.id() == child.id())
                {
                    place
                } else {
                    CommandPlace::Later
                }
            }
            InnerToken::T_Banged(_) => place,
            InnerToken::T_CoProc { .. } | InnerToken::T_CoProcBody(_) => {
                if place == CommandPlace::Arguments {
                    place
                } else {
                    CommandPlace::Later
                }
            }
            InnerToken::T_Redirecting { redirs, cmd } if cmd.id() == child.id() => {
                let name = match &*cmd.inner {
                    InnerToken::T_SimpleCommand { words, .. } => words.first(),
                    _ => return place,
                };
                let follows_a_redirection = name.is_some_and(|name| {
                    redirs
                        .iter()
                        .any(|redirection| self.start_of(redirection) < self.start_of(name))
                });
                if follows_a_redirection {
                    CommandPlace::Later
                } else {
                    place
                }
            }
            InnerToken::T_SimpleCommand { .. }
                if matches!(
                    &*child.inner,
                    InnerToken::T_Pipeline { .. } | InnerToken::T_Banged(_)
                ) =>
            {
                if place == CommandPlace::Start && self.times_a_pipeline(token) {
                    CommandPlace::Start
                } else {
                    CommandPlace::Arguments
                }
            }
            _ => CommandPlace::Start,
        }
    }

    fn first_byte_of(&self, token: &Token) -> Option<usize> {
        let (start, _) = self.span_of(token)?;
        Some(self.read().1.byte_at(start))
    }

    /// `time a`, `time -p a`, `time -- a` and `time -p -- a`. In `time -v a` bash runs a program
    /// named `-v`.
    fn times_a_pipeline(&self, command: &Token) -> bool {
        let InnerToken::T_SimpleCommand { assignments, words } = &*command.inner else {
            return false;
        };
        let [name, options @ .., _] = words.as_slice() else {
            return false;
        };
        let is = |word: &Token, text: &str| self.unquoted_span_of(word, text).is_some();
        let has_options_of_bash = match options {
            [] => true,
            [option] => is(option, "-p") || is(option, "--"),
            [first, second] => is(first, "-p") && is(second, "--"),
            _ => false,
        };
        assignments.is_empty() && is(name, "time") && has_options_of_bash
    }

    /// `time || a`. A line feed, `;` or `&` may follow a `time` without a command.
    fn time_without_a_command(&self, command: &Token) -> Option<Refusal> {
        let InnerToken::T_Redirecting { redirs, cmd } = &*command.inner else {
            return None;
        };
        let InnerToken::T_SimpleCommand { assignments, words } = &*cmd.inner else {
            return None;
        };
        let [name] = words.as_slice() else {
            return None;
        };
        let is_time = get_literal_string(name).as_deref() == Some("time");
        if !is_time || !redirs.is_empty() || !assignments.is_empty() {
            return None;
        }
        let (start, end) = self.unquoted_span_of(name, "time")?;
        let (characters, _) = self.read();
        let mut next = end;
        loop {
            match characters.get(next..)? {
                [' ' | '\t', ..] => next += 1,
                ['\\', '\n', ..] => next += 2,
                _ => break,
            }
        }
        let operator = match characters.get(next..)? {
            ['|', '|', ..] => "||",
            ['|', '&', ..] => "|&",
            ['|', ..] => "|",
            ['&', '&', ..] => "&&",
            [';', ';', ..] => ";;",
            [')', ..] => ")",
            _ => return None,
        };
        let kind = ErrorKind::MissingCommand { operator: "time" };
        Some(self.refusal(
            kind,
            (start, end),
            next,
            &format!("Bash can't read this script: `time` needs a command before `{operator}`."),
        ))
    }

    fn refusal(
        &self,
        kind: ErrorKind,
        (start, end): (usize, usize),
        stop: usize,
        message: &str,
    ) -> Refusal {
        let (_, offsets) = self.read();
        Refusal {
            note: ParseNote {
                start: self.file_position(start),
                end: self.file_position(end),
                severity: Severity::ErrorC,
                code: REFUSED_BY_BASH,
                message: message.to_string(),
            },
            error: SyntaxError {
                kind,
                byte_range: offsets.byte_at(start)..offsets.byte_at(end),
                stopped_at: offsets.byte_at(stop),
                open_constructs: Vec::new(),
                code: REFUSED_BY_BASH,
                stops_the_shell: true,
            },
        }
    }

    fn read(&self) -> &(Vec<char>, Offsets) {
        self.read.get_or_init(|| {
            let characters: Vec<char> = self.script.chars().collect();
            let offsets = Offsets::of(&characters, Position { line: 1, column: 1 });
            (characters, offsets)
        })
    }

    fn ends_of_substitutions(&self) -> &HashMap<usize, usize> {
        self.ends_of_substitutions.get_or_init(|| {
            let characters = &self.read().0;
            let mut ends = HashMap::new();
            let mut pending: Vec<&Token> = self.parsed.root.iter().collect();
            while let Some(token) = pending.pop() {
                if is_parsed_apart(token) {
                    continue;
                }
                let is_a_substitution = match &*token.inner {
                    InnerToken::T_DollarExpansion(_) => !self.is_something_else_in_bash(token),
                    InnerToken::T_ProcSub { .. } => true,
                    _ => false,
                };
                if is_a_substitution
                    && let Some((start, end)) = self.span_of(token)
                    && start + 2 < end
                    && characters.get(start + 1) == Some(&'(')
                    && characters.get(end - 1) == Some(&')')
                {
                    ends.insert(start, end);
                }
                token.inner.for_each_child(|child| pending.push(child));
            }
            ends
        })
    }

    fn end_of_a_substitution(&self, start: usize) -> Option<usize> {
        let in_the_tree = self.ends_of_substitutions().get(&start).copied();
        in_the_tree.or_else(|| self.end_of_a_hidden_substitution(start))
    }

    fn end_of_a_hidden_substitution(&self, start: usize) -> Option<usize> {
        let mut cached = self.parser.borrow_mut();
        let mut parser = cached.take().unwrap_or_else(|| {
            Parser::with_shell_flag("", self.script, true, Some(Dialect::DEFAULT.floor()))
        });
        parser.idx = start;
        let read = reblessive::Stack::new()
            .enter(async |stk| match parser.peek() {
                Some('$') => parser.read_dollar_expansion(stk).await,
                _ => parser.read_proc_sub(stk).await,
            })
            .finish();
        if read.is_err() || parser.has_committed_failure() || !parser.pending_heredocs.is_empty() {
            return None;
        }
        let end = parser.idx;
        *cached = Some(parser);
        Some(end)
    }

    fn start_of(&self, token: &Token) -> Option<&FilePosition> {
        self.parsed
            .positions
            .get(&token.id())
            .map(|(start, _)| start)
    }

    fn span_of(&self, token: &Token) -> Option<(usize, usize)> {
        let (start, end) = self.parsed.positions.get(&token.id())?;
        let (_, offsets) = self.read();
        let index_of = |position| offsets.index_of(Parser::local_pos(position));
        Some((index_of(start), index_of(end)))
    }

    /// The span of a word that the script writes without quotes or a backslash.
    fn unquoted_span_of(&self, token: &Token, word: &str) -> Option<(usize, usize)> {
        let (start, end) = self.unquoted_span(token)?;
        (self.end_of_unquoted(word, start) == Some(end)).then_some((start, end))
    }

    /// The span of a word without a quote or a backslash around it.
    fn unquoted_span(&self, token: &Token) -> Option<(usize, usize)> {
        let (start, end) = self.span_of(token)?;
        (self.stands_apart(start) && self.ends_a_word(end)).then_some((start, end))
    }

    /// Where a word ends that starts at an index, over the line continuations in and after it.
    fn end_of_unquoted(&self, word: &str, start: usize) -> Option<usize> {
        let characters = &self.read().0;
        let start = after_continuations(characters, start);
        let length = end_of_the_word(characters.get(start..)?, word)?;
        Some(after_continuations(characters, start + length))
    }

    /// Whether a word starts at an index. The span of `\then` starts after the backslash, and that
    /// of `!then` after the `!`.
    fn stands_apart(&self, index: usize) -> bool {
        let before = without_continuations_at_the_end(&self.read().0[..index]);
        before.last().is_none_or(|last| is_a_word_boundary(*last))
    }

    fn ends_a_word(&self, index: usize) -> bool {
        let characters = &self.read().0;
        characters
            .get(after_continuations(characters, index)..)
            .is_none_or(|rest| match rest {
                // `a<(b)` is one word.
                ['<' | '>', rest @ ..] => rest.get(after_continuations(rest, 0)) != Some(&'('),
                [character, ..] => is_a_word_boundary(*character),
                [] => true,
            })
    }

    fn file_position(&self, index: usize) -> FilePosition {
        let (_, offsets) = self.read();
        let Position { line, column } = offsets.position_at(index);
        let file = self
            .parsed
            .root
            .as_ref()
            .and_then(|root| self.start_of(root))
            .map_or_else(String::new, |start| start.file.clone());
        FilePosition { file, line, column }
    }
}

fn unclosed_index_of(name: &str) -> String {
    format!("Bash can't read this script: `{name}[` starts an array index without a closing `]`.")
}

/// The characters that end a word of bash. A carriage return, a no-break space and a backtick are
/// part of the word.
fn is_a_word_boundary(character: char) -> bool {
    " \t\n|&;()<>".contains(character)
}

pub(super) fn after_continuations(text: &[char], mut index: usize) -> usize {
    while text
        .get(index..)
        .is_some_and(|rest| rest.starts_with(&['\\', '\n']))
    {
        index += 2;
    }
    index
}

/// The next index that has no blank and no line continuation.
pub(super) fn after_blanks(
    text: &[char],
    mut index: usize,
    is_a_blank: impl Fn(char) -> bool,
) -> usize {
    loop {
        index = after_continuations(text, index);
        if !text.get(index).copied().is_some_and(&is_a_blank) {
            return index;
        }
        index += 1;
    }
}

/// Whether the line goes on with the end of a `[[ .. ]]` or with an operator of bash that needs an
/// operand before it.
pub(super) fn goes_on_behind_an_operand(text: &[char]) -> bool {
    let text = &text[after_blanks(text, 0, |c| " \t".contains(c))..];
    let stands_apart = |word: &str| {
        let next = end_of_the_word(text, word).map(|end| text.get(after_continuations(text, end)));
        next.is_some_and(|next| next.is_none_or(|c| is_a_word_boundary(*c)))
    };
    ["&&", "||", ")", "<", ">"]
        .iter()
        .any(|punctuation| end_of_the_word(text, punctuation).is_some())
        || BINARY_OPERATORS
            .iter()
            .chain(&["]]"])
            .any(|word| stands_apart(word))
}

/// Where a word ends that the text starts with, over the line continuations in it.
pub(super) fn end_of_the_word(text: &[char], word: &str) -> Option<usize> {
    let mut end = 0;
    for character in word.chars() {
        if end > 0 {
            end = after_continuations(text, end);
        }
        if text.get(end) != Some(&character) {
            return None;
        }
        end += 1;
    }
    Some(end)
}

/// Whether the text ends with a backslash that escapes the character after it.
fn ends_with_an_escape(text: &[char]) -> bool {
    let backslashes = text.iter().rev().take_while(|c| **c == '\\');
    backslashes.count() % 2 == 1
}

fn without_continuations_at_the_end(mut text: &[char]) -> &[char] {
    while let [rest @ .., '\n'] = text {
        if !ends_with_an_escape(rest) || ends_in_a_comment(rest) {
            break;
        }
        text = &rest[..rest.len() - 1];
    }
    text
}

/// Whether the last line has a comment, without quotes before it. A backslash joins no line to it.
fn ends_in_a_comment(text: &[char]) -> bool {
    let start = text.iter().rposition(|c| *c == '\n');
    let (before, line) = text.split_at(start.map_or(0, |at| at + 1));
    let is_joined = before
        .strip_suffix(&['\n'])
        .is_some_and(ends_with_an_escape);
    let mut starts = line.iter().enumerate().filter(|(_, c)| **c == '#');
    let comment = starts.find(|(at, _)| {
        let last = line[..*at].last();
        last.map_or(!is_joined, |last| is_a_word_boundary(*last))
    });
    comment.is_some_and(|(at, _)| !line[..at].iter().any(|c| matches!(c, '\'' | '"')))
}

/// The text after its first blanks, line continuations and comments.
fn without_blanks_at_the_start(mut text: &[char]) -> &[char] {
    loop {
        text = &text[after_blanks(text, 0, |c| " \t\n".contains(c))..];
        if text.first() != Some(&'#') {
            return text;
        }
        text = &text[text.iter().take_while(|c| **c != '\n').count()..];
    }
}

pub(super) fn is_a_unary_operator(operator: &str) -> bool {
    operator != "!" && UNARY_TEST_OPS.contains(&operator)
}

/// Where the `]` of an array index or the `}` of an expansion stands.
enum PairEnd {
    /// The length of the text up to and with it.
    At(usize),
    Never,
    /// The parser can't read a command substitution in the text, or the versions of bash differ.
    Unclear,
}

/// The versions of bash that a text is read for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Versions {
    All,
    /// Those that read `${ b; }` as text.
    Before5_3,
}

/// What `parse_matched_pair` of bash is inside of. Each kind opens other kinds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Opening {
    /// `a[`, and each `[` in it.
    Index,
    /// `$[`, and each `[` in it. bash reads `${` and `<(` in it as text.
    Arithmetic,
    /// `$((` or `((`, and each `(` in it, which is arithmetic too.
    Parentheses,
    /// `${`.
    Parameter,
    DoubleQuotes,
    Backticks,
}

/// The end of the pair that the `[`, the `((`, the quote or the `$` at the start of the text opens,
/// as `parse_matched_pair` of bash counts them.
fn end_of_matched_pair(
    text: &[char],
    versions: Versions,
    end_of_a_substitution: impl Fn(usize) -> Option<usize>,
) -> PairEnd {
    use Opening::Arithmetic;
    use Opening::Backticks;
    use Opening::DoubleQuotes;
    use Opening::Index;
    use Opening::Parameter;
    use Opening::Parentheses;
    let mut open: Vec<Opening> = Vec::new();
    let mut index = 0;
    let mut is_after_a_dollar = false;
    loop {
        let at = after_continuations(text, index);
        let Some(character) = text.get(at) else {
            break;
        };
        let after_it = after_continuations(text, at + 1);
        let next = text.get(after_it);
        let after_next = || text.get(after_continuations(text, after_it + 1));
        let has_escapes = is_after_a_dollar;
        is_after_a_dollar = *character == '$' && !has_escapes;
        let innermost = open.last().copied();
        index = at + 1;
        match (innermost, character, next) {
            (_, '\\', _) => index += 1,
            (Some(Backticks), '`', _)
            | (Some(DoubleQuotes), '"', _)
            | (Some(Index | Arithmetic), ']', _)
            | (Some(Parentheses), ')', _)
            | (Some(Parameter), '}', _) => {
                open.pop();
                if open.is_empty() {
                    return PairEnd::At(index);
                }
            }
            // bash 5.3 reads `${ b; }` in arithmetic, and older versions read it as text.
            (Some(Arithmetic | Parentheses), '$', Some('{'))
                if versions == Versions::All
                    && after_next().is_some_and(|c| " \t\n|".contains(*c)) =>
            {
                return PairEnd::Unclear;
            }
            (Some(Backticks), _, _) | (Some(Arithmetic | Parentheses), '$', Some('{')) => {}
            (_, '$', Some(opening @ ('(' | '{' | '['))) if !has_escapes => {
                is_after_a_dollar = false;
                if *opening == '(' && after_next() != Some(&'(') {
                    let Some(end) = end_of_a_substitution(at) else {
                        return PairEnd::Unclear;
                    };
                    index = end;
                    if open.is_empty() {
                        return PairEnd::At(index);
                    }
                    continue;
                }
                open.push(match opening {
                    '(' => Parentheses,
                    '{' => Parameter,
                    _ => Arithmetic,
                });
                index = after_it + 1;
            }
            (Some(Index | Parameter), '<' | '>', Some('(')) => {
                let Some(end) = end_of_a_substitution(at) else {
                    return PairEnd::Unclear;
                };
                index = end;
            }
            (_, '`', _) => open.push(Backticks),
            (Some(DoubleQuotes), _, _) => {}
            (_, '"', _) => open.push(DoubleQuotes),
            (_, '\'', _) => {
                let Some(end) = end_of_single_quotes(text, index, has_escapes) else {
                    return PairEnd::Never;
                };
                index = end + 1;
            }
            (None, '[', _) => open.push(Index),
            (None, '(', _) => open.push(Parentheses),
            (Some(kind @ (Index | Arithmetic)), '[', _) | (Some(kind @ Parentheses), '(', _) => {
                open.push(kind);
            }
            _ => {}
        }
    }
    if open.contains(&Parentheses) {
        PairEnd::Unclear
    } else {
        PairEnd::Never
    }
}

fn end_of_single_quotes(text: &[char], start: usize, has_escapes: bool) -> Option<usize> {
    let mut index = start;
    loop {
        match text.get(index)? {
            '\'' => return Some(index),
            '\\' if has_escapes => index += 2,
            _ => index += 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::SpansInOrder;

    #[test]
    fn the_last_span_around_a_byte_is_found() {
        let spans = vec![20..30, 0..10, 2..8, 4..5, 6..7, 22..23];
        let mut in_order = SpansInOrder::of(spans.clone());
        for byte in 0..40 {
            let around = spans.iter().filter(|span| span.contains(&byte));
            let last = around.map(|span| span.start).max();
            assert_eq!(in_order.last_start_around(byte), last, "{byte}");
        }
    }

    /// Looking at every span for every byte takes minutes here.
    #[test]
    fn many_spans_are_each_looked_at_once() {
        let mut spans = SpansInOrder::of((0..300_000).map(|at| at * 4..at * 4 + 2).collect());
        let found = (0..300_000).filter(|at| spans.has_text_at(at * 4 + 1, None));
        assert_eq!(found.count(), 300_000);
    }
}
