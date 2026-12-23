//! Scripts that ShellCheck's grammar accepts and bash refuses to run (SC9003).
//!
//! The parser reads what ShellCheck reads, so its tree also covers text that ends a bash script
//! with a syntax error. This walk over the tree finds the forms that are known, and compares the
//! text of the script where the tree does not keep it.
//!
//! bash parses backticks and the text of a here document when the command runs. A sourced file is
//! another script. The walk skips all three.

use std::cell::{Cell, OnceCell};

use super::located_syntax_error::Offsets;
use super::syntax_errors::openings_of;
use super::{ParseNote, ParseOutput, Parser, Position};
use crate::ast::{ConditionType, InnerToken, Token};
use crate::ast_lib::{get_literal_string, is_annotation_ignoring_code};
use crate::interface::{Position as FilePosition, Severity};
use crate::syntax_error::{ErrorKind, SyntaxError};

const REFUSED_BY_BASH: i64 = 9003;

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

/// What bash refuses in a script that this parser accepts, in the order of the script.
pub fn refusals_of_bash(script: &str, parsed: &ParseOutput) -> Vec<Refusal> {
    let Some(root) = &parsed.root else {
        return Vec::new();
    };
    let text = Text {
        script,
        parsed,
        read: OnceCell::new(),
        end: Cell::new(usize::MAX),
    };
    let mut refusals = Vec::new();
    let mut pending = vec![root];
    while let Some(token) = pending.pop() {
        if is_annotation_ignoring_code(REFUSED_BY_BASH, token)
            || matches!(
                &*token.inner,
                InnerToken::T_Backticked(_)
                    | InnerToken::T_HereDoc { .. }
                    | InnerToken::T_Include(_)
            )
            || text.is_something_else_in_bash(token)
        {
            continue;
        }
        refusals.extend(text.refusals_at(token));
        let children = pending.len();
        token.inner.for_each_child(|child| {
            if !text.is_a_single_quoted_let_argument(token, child) {
                pending.push(child);
            }
        });
        pending[children..].reverse();
    }
    refusals.sort_by_key(|refusal| refusal.error.byte_range.start);
    let takes_the_rest =
        |refusal: &Refusal| matches!(refusal.error.kind, ErrorKind::Unclosed { .. });
    if let Some(last) = refusals.iter().position(takes_the_rest) {
        refusals.truncate(last + 1);
    }
    refusals
}

/// The script with its characters and offsets, which the walk needs only for a suspect.
struct Text<'a> {
    script: &'a str,
    parsed: &'a ParseOutput,
    read: OnceCell<(Vec<char>, Offsets)>,
    /// Where bash starts to read an index without an end, which takes the rest of the script.
    end: Cell<usize>,
}

impl Text<'_> {
    fn refusals_at(&self, token: &Token) -> Vec<Refusal> {
        match &*token.inner {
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
                ..
            } if !BINARY_OPERATORS.contains(&op.as_str()) => {
                self.unknown_operator(token, op).into_iter().collect()
            }
            InnerToken::TC_Unary {
                typ: ConditionType::DoubleBracket,
                op,
                ..
            } if op != "!" && !is_a_unary_operator(op) => {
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
            } if op.starts_with('-') => self.unknown_operator(token, op).into_iter().collect(),
            _ => Vec::new(),
        }
    }

    /// `(( a[$i ))` and `$((a) b)`, which this parser reads as subshells where bash reads
    /// arithmetic, and `[[[ a ]]`, whose first word is an ordinary command.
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
    fn is_a_single_quoted_let_argument(&self, command: &Token, argument: &Token) -> bool {
        let is_an_expression = matches!(&*command.inner, InnerToken::T_SimpleCommand { .. })
            && matches!(&*argument.inner, InnerToken::TA_Sequence(_));
        let (true, Some((from, _)), Some((to, _))) = (
            is_an_expression,
            self.span_of(command),
            self.span_of(argument),
        ) else {
            return false;
        };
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
        if let Some(refusal) = self.unclosed_index(name, start_of_the_name) {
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
        let (start, _) = self.span_of(word)?;
        if !self.stands_apart(start) {
            return None;
        }
        let bracket = start + name_length;
        let name = &start_of_the_word[..name_length];
        self.unclosed_bracket(
            bracket,
            &format!("Bash can't read this script: `{name}[` starts an array index without a closing `]`."),
        )
    }

    fn unclosed_bracket(&self, bracket: usize, message: &str) -> Option<Refusal> {
        let (characters, _) = self.read();
        if bracket > self.end.get()
            || characters.get(bracket) != Some(&'[')
            || closes_or_is_unclear(&characters[bracket..])
        {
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
                let (start, _) = self.span_of(element)?;
                return self.unclosed_bracket(
                    start,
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

    fn unknown_operator(&self, test: &Token, operator: &str) -> Option<Refusal> {
        let (start, end) = self.span_of(test)?;
        // bash reads `>=b` as `>` and the word `=b`.
        if operator.starts_with(['<', '>']) && !self.ends_a_word(end) {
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

fn is_a_unary_operator(operator: &str) -> bool {
    operator
        .strip_prefix('-')
        .is_some_and(|letter| letter.len() == 1 && UNARY_OPERATORS.contains(letter))
}

/// Whether the `[` at the start of the text has its `]`, as `parse_matched_pair` of bash counts
/// them. The patterns of a `case` and the text of a here document hide which `)` closes a command
/// substitution, so a text with one of them counts as closed.
fn closes_or_is_unclear(text: &[char]) -> bool {
    let mut open = Vec::new();
    let mut index = 0;
    while let Some(character) = text.get(index) {
        let next = text.get(index + 1);
        let innermost = open.last().copied();
        index += 1;
        match (innermost, character, next) {
            (_, '\\', _) => index += 1,
            (Some('`'), '`', _) | (Some('"'), '"', _) => {
                open.pop();
            }
            (Some('`'), _, _) => {}
            (_, '$', Some('(' | '{' | '[')) | (Some('[' | '(' | '{'), '<' | '>', Some('(')) => {
                open.push(text[index]);
                index += 1;
            }
            (_, '`', _) => open.push('`'),
            (Some('"'), _, _) => {}
            (_, '"', _) => open.push('"'),
            (_, '\'', _) => {
                let has_escapes = index >= 2 && text[index - 2] == '$';
                let Some(end) = end_of_single_quotes(text, index, has_escapes) else {
                    return false;
                };
                index = end + 1;
            }
            (Some('['), ']', _) | (Some('('), ')', _) | (Some('{'), '}', _) => {
                open.pop();
                if open.is_empty() {
                    return true;
                }
            }
            (None | Some('['), '[', _) | (Some('('), '(', _) => open.push(*character),
            (Some('('), 'c', _) if text[index - 1..].starts_with(&['c', 'a', 's', 'e']) => {
                return true;
            }
            (Some('('), '<', Some('<')) => return true,
            (Some('('), '#', _) if " \t\n(;|&".contains(text[index - 2]) => {
                index += text[index..]
                    .iter()
                    .take_while(|character| **character != '\n')
                    .count();
            }
            _ => {}
        }
    }
    false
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
