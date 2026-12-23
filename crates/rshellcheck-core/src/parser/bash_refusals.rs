//! Scripts that ShellCheck's grammar accepts and bash refuses to run (SC9003).
//!
//! The parser reads what ShellCheck reads, so its tree also covers text that ends a bash script
//! with a syntax error. This walk over the tree finds the forms that are known, and compares the
//! text of the script where the tree does not keep it.
//!
//! bash parses backticks and the text of a here document when the command runs. A sourced file is
//! another script. The walk skips all three.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::ops::Range;

use super::located_syntax_error::Offsets;
use super::syntax_errors::openings_of;
use super::{ParseNote, ParseOutput, Parser, Position};
use crate::ast::{ConditionType, InnerToken, Token};
use crate::ast_lib::{get_literal_string, is_annotation_ignoring_code};
use crate::interface::{Position as FilePosition, Severity};
use crate::syntax_error::{ErrorKind, SyntaxError};

const REFUSED_BY_BASH: i64 = 9003;

/// `[[ a ]`, `{a`, and `if[`, `if#`, `if!` and `if:`. The parser reads the test or the
/// keyword that the author meant, and bash reads other commands from there on.
const READ_AS_MEANT: [i64; 6] = [1033, 1054, 1069, 1099, 1129, 1130];

const BINARY_OPERATORS: [&str; 15] = [
    "=", "==", "!=", "=~", "<", ">", "-eq", "-ne", "-lt", "-le", "-gt", "-ge", "-nt", "-ot", "-ef",
];

/// The letters of the unary operators, and `!`, which the tree holds as one.
const UNARY_OPERATORS: &str = "abcdefghknoprstuvwxzGLNORS";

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
pub fn refusals_of_bash(script: &str, parsed: &ParseOutput) -> Vec<Refusal> {
    let Some(root) = &parsed.root else {
        return Vec::new();
    };
    let text = Text {
        script,
        parsed,
        read: OnceCell::new(),
        ends_of_substitutions: OnceCell::new(),
        end: Cell::new(usize::MAX),
        words_of_bash: RefCell::new(Vec::new()),
    };
    let mut refusals = Vec::new();
    let mut pending = vec![(
        root,
        Place {
            command: CommandPlace::Start,
            substitution: None,
        },
    )];
    while let Some((token, place)) = pending.pop() {
        if is_left_out(token) {
            continue;
        }
        let is_a_list_of_words = place.command == CommandPlace::Arguments
            && matches!(&*token.inner, InnerToken::T_Condition { .. });
        if is_a_list_of_words || text.is_something_else_in_bash(token) {
            let substitutions = text.substitutions_below(token).into_iter();
            pending.extend(substitutions.map(|substitution| (substitution, place)));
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
                pending.push((
                    child,
                    Place {
                        command,
                        substitution,
                    },
                ));
            }
        });
        pending[children..].reverse();
    }
    let words_of_bash = text.words_of_bash.take();
    let is_text_of_a_word = |refusal: &Refusal, place: Place| {
        words_of_bash.iter().any(|word| {
            word.contains(&refusal.error.byte_range.start)
                && !place
                    .substitution
                    .is_some_and(|start| word.contains(&start))
        })
    };
    let mut refusals: Vec<Refusal> = refusals
        .into_iter()
        .filter(|(refusal, place)| !is_text_of_a_word(refusal, *place))
        .map(|(refusal, _)| refusal)
        .collect();
    if let Some(misread) = text.first_misread_byte() {
        refusals.retain(|refusal| refusal.error.byte_range.start <= misread);
    }
    refusals.sort_by_key(|refusal| refusal.error.byte_range.start);
    let takes_the_rest =
        |refusal: &Refusal| matches!(refusal.error.kind, ErrorKind::Unclosed { .. });
    if let Some(last) = refusals.iter().position(takes_the_rest) {
        refusals.truncate(last + 1);
    }
    refusals
}

fn is_left_out(token: &Token) -> bool {
    is_annotation_ignoring_code(REFUSED_BY_BASH, token) || is_parsed_apart(token)
}

fn is_parsed_apart(token: &Token) -> bool {
    matches!(
        &*token.inner,
        InnerToken::T_Backticked(_) | InnerToken::T_HereDoc { .. } | InnerToken::T_Include(_)
    )
}

/// The script with its characters and offsets, which the walk needs only for a suspect.
struct Text<'a> {
    script: &'a str,
    parsed: &'a ParseOutput,
    read: OnceCell<(Vec<char>, Offsets)>,
    /// The end of each `$(..)`, `$((..))` and `<(..)` in the tree, by its start.
    ends_of_substitutions: OnceCell<HashMap<usize, usize>>,
    /// Where bash starts to read an index without an end, which takes the rest of the script.
    end: Cell<usize>,
    /// The bytes that bash reads as an array index and this parser as more than one word.
    words_of_bash: RefCell<Vec<Range<usize>>>,
}

impl Text<'_> {
    fn first_misread_byte(&self) -> Option<usize> {
        let file = &self.start_of(self.parsed.root.as_ref()?)?.file;
        let notes = self.parsed.notes.iter();
        let misread =
            notes.filter(|note| READ_AS_MEANT.contains(&note.code) && note.start.file == *file);
        misread
            .map(|note| {
                let (_, offsets) = self.read();
                offsets.byte_at(offsets.index_of(Parser::local_pos(&note.start)))
            })
            .min()
    }

    /// The outermost command substitutions in a token. bash parses them wherever they stand.
    fn substitutions_below<'t>(&self, token: &'t Token) -> Vec<&'t Token> {
        let mut found = Vec::new();
        let mut parents = vec![token];
        while let Some(parent) = parents.pop() {
            parent.inner.for_each_child(|child| match &*child.inner {
                _ if is_left_out(child) || self.is_in_single_quotes(parent, child) => {}
                InnerToken::T_DollarExpansion(_) | InnerToken::T_ProcSub { .. } => {
                    found.push(child);
                }
                _ => parents.push(child),
            });
        }
        found
    }

    fn refusals_at(&self, token: &Token, place: CommandPlace) -> Vec<Refusal> {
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
            InnerToken::T_Array(elements) => elements
                .iter()
                .filter_map(|element| self.array_element(element))
                .collect(),
            InnerToken::TC_Binary {
                typ: ConditionType::DoubleBracket,
                op,
                rhs,
                ..
            } if !BINARY_OPERATORS.contains(&op.as_str())
                && !self.is_a_negated_expression(token, op, rhs) =>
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
                ..
            }
            | InnerToken::TC_Or {
                typ: ConditionType::DoubleBracket,
                op,
                ..
            } if op.starts_with('-') && !self.follows_a_negation(token) => {
                self.unknown_operator(token, op).into_iter().collect()
            }
            _ => Vec::new(),
        }
    }

    /// `(( a[$i ))` and `$((a) b)`, which this parser reads as subshells where bash reads
    /// arithmetic, and `[[[ a ]]` and `!a`, whose first word is an ordinary command.
    fn is_something_else_in_bash(&self, token: &Token) -> bool {
        let starts_with = |opening: &str| {
            self.span_of(token).filter(|(start, _)| {
                self.read().0[*start..]
                    .iter()
                    .copied()
                    .take(opening.len())
                    .eq(opening.chars())
            })
        };
        match &*token.inner {
            InnerToken::T_Subshell(_) => starts_with("((").is_some(),
            InnerToken::T_DollarExpansion(_) => starts_with("$((").is_some(),
            InnerToken::T_Banged(_) => {
                starts_with("!").is_some_and(|(start, _)| !self.ends_a_word(start + 1))
            }
            InnerToken::T_Condition {
                typ: ConditionType::DoubleBracket,
                ..
            } => starts_with("[[").is_some_and(|(start, _)| {
                !self.stands_apart(start) || !self.ends_a_word(start + "[[".len())
            }),
            _ => false,
        }
    }

    /// `let 'a[$(b)]'`, whose argument the parser reads without its quotes, as bash does when the
    /// command runs. bash reads a command substitution in double quotes with the script.
    fn is_in_single_quotes(&self, command: &Token, argument: &Token) -> bool {
        let (InnerToken::T_SimpleCommand { words, .. }, InnerToken::TA_Sequence(_)) =
            (&*command.inner, &*argument.inner)
        else {
            return false;
        };
        let before = words
            .iter()
            .take_while(|word| word.id() != argument.id())
            .last();
        let (Some((_, from)), Some((to, _))) = (
            before.and_then(|word| self.span_of(word)),
            self.span_of(argument),
        ) else {
            return false;
        };
        if from > to {
            return false;
        }
        let mut quote = None;
        let mut characters = self.read().0[from..to].iter();
        while let Some(character) = characters.next() {
            match (quote, character) {
                (None | Some('"'), '\\') => {
                    characters.next();
                }
                (Some(open), _) if open == *character => quote = None,
                (None, '\'' | '"') => quote = Some(*character),
                _ => {}
            }
        }
        quote == Some('\'')
    }

    fn command(&self, redirections: &[Token], command: &Token) -> Option<Refusal> {
        let InnerToken::T_SimpleCommand { assignments, words } = &*command.inner else {
            return None;
        };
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
        if parts.len() > 1 || !is_first {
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
        let mut before = &self.read().0[..start_of_the_name];
        while let Some(joined) = before.strip_suffix(&['\\', '\n']) {
            before = joined;
        }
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
        let bracket = start + name_length;
        let name = &start_of_the_word[..name_length];
        self.unclosed_bracket(
            bracket,
            end,
            &format!("Bash can't read this script: `{name}[` starts an array index without a closing `]`."),
        )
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
        let end_of_a_substitution = |start: usize| {
            let end = self.ends_of_substitutions().get(&(bracket + start))?;
            Some(end - bracket)
        };
        let end = match end_of_the_index(&characters[bracket..], end_of_a_substitution) {
            IndexEnd::At(length) => Some(bracket + length),
            IndexEnd::Unclear if characters[..end_of_the_word].ends_with(&[']']) => return None,
            IndexEnd::Unclear => Some(characters.len()),
            IndexEnd::Never => None,
        };
        if let Some(end) = end {
            if end > end_of_the_word {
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

    fn array_element(&self, element: &Token) -> Option<Refusal> {
        let nested = match &*element.inner {
            InnerToken::T_Array(_) => element,
            InnerToken::T_IndexedElement { value, .. }
                if matches!(&*value.inner, InnerToken::T_Array(_)) =>
            {
                value
            }
            _ => {
                let (start, end) = self.span_of(element)?;
                return self.unclosed_bracket(
                    start,
                    end,
                    "Bash can't read this script: `[` starts an array index without a closing `]`.",
                );
            }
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

    /// `[[ ! ! -a b ]]`, where `-a` is a unary operator. In `[[ a == ! -a b ]]` the `!` is a word.
    fn follows_a_negation(&self, token: &Token) -> bool {
        let Some((start, _)) = self.span_of(token) else {
            return false;
        };
        let mut before = without_blanks_at_the_end(&self.read().0[..start]);
        if !before.ends_with(&['!']) {
            return false;
        }
        while let Some(rest) = before.strip_suffix(&['!']) {
            let is_a_word = rest
                .last()
                .is_some_and(|last| last.is_whitespace() || "(&|".contains(*last));
            if !is_a_word {
                return false;
            }
            before = without_blanks_at_the_end(rest);
        }
        [&['('][..], &['[', '['], &['&', '&'], &['|', '|']]
            .iter()
            .any(|opening| before.ends_with(opening))
    }

    /// `[[ ! ! -v a ]]`, which the parser reads as `!`, an operator `-v` and `a`.
    fn is_a_negated_expression(&self, token: &Token, word: &str, next: &Token) -> bool {
        self.follows_a_negation(token) && self.starts_an_expression(word, next)
    }

    fn starts_an_expression(&self, word: &str, next: &Token) -> bool {
        is_a_unary_operator(word) || self.compares_with(next)
    }

    /// Whether a word is an operator with an operand after it, as in `[[ -y == a ]]`, which compares
    /// the word `-y`.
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
        let rest = &self.read().0[end..];
        let blanks = rest
            .iter()
            .take_while(|character| character.is_whitespace())
            .count();
        let ends_the_test = closings.iter().any(|closing| {
            rest[blanks..]
                .iter()
                .copied()
                .take(closing.len())
                .eq(closing.chars())
        });
        !ends_the_test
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
                [' ' | '\t' | '\r', ..] => next += 1,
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
                    InnerToken::T_DollarArithmetic(_) | InnerToken::T_ProcSub { .. } => true,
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

    fn slice(&self, start: usize, end: usize) -> String {
        let (characters, _) = self.read();
        characters[start..end].iter().collect()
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
        let (start, end) = self.span_of(token)?;
        let is_unquoted = self.stands_apart(start) && self.slice(start, end) == word;
        is_unquoted.then_some((start, end))
    }

    /// Whether a word starts at an index. The span of `\then` starts after the backslash, and that
    /// of `!then` after the `!`.
    fn stands_apart(&self, index: usize) -> bool {
        index == 0 || self.ends_a_word(index - 1)
    }

    fn ends_a_word(&self, index: usize) -> bool {
        self.read()
            .0
            .get(index)
            .is_none_or(|character| character.is_whitespace() || "|&;()<>`".contains(*character))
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

/// The text without its last blanks and line continuations.
const fn without_blanks_at_the_end(mut text: &[char]) -> &[char] {
    loop {
        text = match text {
            [rest @ .., '\\', '\n'] => rest,
            [rest @ .., last] if last.is_whitespace() => rest,
            _ => return text,
        };
    }
}

fn is_a_unary_operator(operator: &str) -> bool {
    operator
        .strip_prefix('-')
        .is_some_and(|letter| letter.len() == 1 && UNARY_OPERATORS.contains(letter))
}

/// Where the `]` of an array index stands.
enum IndexEnd {
    /// The length of the text up to and with the `]`.
    At(usize),
    Never,
    /// The patterns of a `case` and the text of a here document hide which `)` closes a command
    /// substitution, and `((` can start arithmetic or two subshells.
    Unclear,
}

/// What `parse_matched_pair` of bash is inside of. Each kind opens other kinds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Opening {
    /// `a[`, and each `[` in it.
    Index,
    /// `$[`, and each `[` in it. bash reads `${` and `<(` in it as text.
    Arithmetic,
    /// `$(`, `<(` or `>(`, and each `(` in it.
    Substitution,
    /// `${`.
    Parameter,
    DoubleQuotes,
    Backticks,
}

/// The `]` for the `[` at the start of the text, as `parse_matched_pair` of bash counts them.
/// The scan reads a substitution itself only where the parser saw none, as in `a[ # $(b)`.
fn end_of_the_index(
    text: &[char],
    end_of_a_substitution: impl Fn(usize) -> Option<usize>,
) -> IndexEnd {
    use Opening::{Arithmetic, Backticks, DoubleQuotes, Index, Parameter, Substitution};
    let mut open: Vec<Opening> = Vec::new();
    let mut index = 0;
    let mut is_after_a_dollar = false;
    let mut has_arithmetic = false;
    let mut before = None;
    while let Some(character) = text.get(index) {
        let next = text.get(index + 1);
        let has_escapes = is_after_a_dollar;
        is_after_a_dollar = *character == '$' && !has_escapes;
        let innermost = open.last().copied();
        index += 1;
        let previous = before.replace(*character);
        match (innermost, character, next) {
            (_, '\\', _) => {
                index += 1;
                if next == Some(&'\n') {
                    before = previous;
                }
            }
            (Some(Backticks), '`', _) | (Some(DoubleQuotes), '"', _) => {
                open.pop();
            }
            // bash 5.3 reads `${ b; }` in arithmetic, and older versions read it as text.
            (Some(Arithmetic), '$', Some('{'))
                if text.get(index + 1).is_some_and(|c| " \t\n|".contains(*c)) =>
            {
                return IndexEnd::Unclear;
            }
            (Some(Backticks), _, _) | (Some(Arithmetic), '$', Some('{')) => {}
            (_, '$', Some('(' | '{' | '[')) if !has_escapes => {
                is_after_a_dollar = false;
                if let Some(end) = end_of_a_substitution(index - 1) {
                    index = end;
                    before = Some(')');
                    continue;
                }
                has_arithmetic |= text[index..].starts_with(&['(', '(']);
                before = Some(text[index]);
                open.push(match text[index] {
                    '(' => Substitution,
                    '{' => Parameter,
                    _ => Arithmetic,
                });
                index += 1;
            }
            (Some(Index | Substitution | Parameter), '<' | '>', Some('(')) => {
                if let Some(end) = end_of_a_substitution(index - 1) {
                    index = end;
                    before = Some(')');
                    continue;
                }
                before = Some('(');
                open.push(Substitution);
                index += 1;
            }
            (_, '`', _) => open.push(Backticks),
            (Some(DoubleQuotes), _, _) => {}
            (_, '"', _) => open.push(DoubleQuotes),
            (_, '\'', _) => {
                let Some(end) = end_of_single_quotes(text, index, has_escapes) else {
                    return IndexEnd::Never;
                };
                index = end + 1;
            }
            (Some(Index | Arithmetic), ']', _)
            | (Some(Substitution), ')', _)
            | (Some(Parameter), '}', _) => {
                open.pop();
                if open.is_empty() {
                    return IndexEnd::At(index);
                }
            }
            (None, '[', _) => open.push(Index),
            (Some(kind @ (Index | Arithmetic)), '[', _) | (Some(kind @ Substitution), '(', _) => {
                open.push(kind);
            }
            (Some(Substitution), 'c', _)
                if text[index - 1..].starts_with(&['c', 'a', 's', 'e']) =>
            {
                return IndexEnd::Unclear;
            }
            (Some(Substitution), '<', Some('<')) => return IndexEnd::Unclear,
            (Some(Substitution), '#', _) if text[..index - 1].ends_with(&['(', '(']) => {
                return IndexEnd::Unclear;
            }
            (Some(Substitution), '#', _) if previous.is_some_and(|c| " \t\n(;|&".contains(c)) => {
                index += text[index..]
                    .iter()
                    .take_while(|character| **character != '\n')
                    .count();
            }
            _ => {}
        }
    }
    if has_arithmetic && open.contains(&Substitution) {
        IndexEnd::Unclear
    } else {
        IndexEnd::Never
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
