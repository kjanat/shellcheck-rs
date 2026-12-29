//! Expansions and arithmetic that the shell reads and then refuses when the command runs, as in
//! `${a;b}` and `$((2 = a))`. Upstream has no code for them. The port has SC9004, SC9005 and SC9006.

use rshellcheck_core::facts::expansions::after_an_index;
use rshellcheck_core::facts::expansions::get_braced_modifier;
use rshellcheck_core::facts::expansions::get_braced_reference;
use rshellcheck_core::script::keywords::ARITHMETIC_BINARY_TEST_OPS;
use rshellcheck_core::script::tree::ConditionType;
use rshellcheck_core::script::tree::InnerToken;
use rshellcheck_core::script::tree::Token;
use rshellcheck_core::shells::dialect::Dialect;

use super::Lines;
use super::Span;
use super::interpreter;
use super::port_parameters;
use super::runs_in;
use super::times;
use crate::CommentKey;
use crate::oracle::Oracle;

const CODES: [i64; 3] = [9004, 9005, 9006];

/// The port's findings without those of [`CODES`] that the shell confirms: it runs a small script
/// without the text that the finding is about, and stops at the same one with it. That script holds
/// nothing of the script but names, numbers and operators, so it runs none of its commands. `None`
/// where none qualifies.
pub(super) fn without_errors(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    _runner: Option<&Oracle>,
) -> Option<Vec<CommentKey>> {
    let is_added = |k: &CommentKey| CODES.contains(&k.code) && !oracle.contains(k);
    if !port.iter().any(is_added) {
        return None;
    }
    let interpreter = interpreter(script, filename, shell)?;
    let refusals = refusals(script, filename, shell)?;
    let indices = indices_in_an_index(script, filename, shell)?;
    let stops_at = |fine: &str, wrong: &str| {
        runs_in(interpreter, fine) == Some(true) && runs_in(interpreter, wrong) == Some(false)
    };
    let is_confirmed = |key: &CommentKey| {
        match key.code {
            9004 | 9005 => refusals.iter().any(|refusal| {
                let [fine, wrong] = &refusal.commands;
                refusal.code == key.code
                    && is_finding(key, refusal.place, "error", &refusal.message)
                    && stops_at(fine, wrong)
            }),
            // The finding names the versions that stop there, so another one must run it.
            _ => {
                let Some(place) = indices.iter().find(|index| index.is_about(key)) else {
                    return false;
                };
                let arrays = "a=(1) b=(0) c=1;";
                let commands = if place.is_in_a_test {
                    ["[[ a[b] -gt 0 ]]\n", "[[ a[b[0]] -gt 0 ]]\n"]
                } else {
                    [": $((a[b[0]] + 1))\n", ": $((a[b[0]] + $c))\n"]
                };
                let [fine, wrong] = commands.map(|command| format!("{arrays} {command}"));
                let stops = "case $BASH_VERSION in 5.2.*|5.3.[0-2]\\(*) ;; *) exit 1 ;; esac\n";
                let runs = runs_in(interpreter, stops).map(|stops| !stops);
                interpreter == "bash"
                    && runs_in(interpreter, &fine) == Some(true)
                    && runs.is_some()
                    && runs_in(interpreter, &wrong) == runs
            }
        }
    };
    let rest: Vec<_> = port
        .iter()
        .filter(|key| !(is_added(key) && times(port, key) == 1 && is_confirmed(key)))
        .cloned()
        .collect();
    (rest.len() < port.len()).then_some(rest)
}

/// Whether the finding is this one, as a whole.
fn is_finding(key: &CommentKey, (start, end): Span, level: &str, message: &str) -> bool {
    (key.line, key.column) == start
        && (key.end_line, key.end_column) == end
        && key.level == level
        && key.message == message
        && key.fix.is_none()
}

/// What the shell can refuse, with the finding that it then gets.
struct Refusal {
    code: i64,
    place: Span,
    message: String,
    /// A script that runs, and the same one with the start of the refused text.
    commands: [String; 2],
}

/// Each assignment in arithmetic and each `${..}` with a text behind its name. An operand that could
/// run something is left out.
fn refusals(script: &str, filename: &str, shell: Option<&str>) -> Option<Vec<Refusal>> {
    let lines = Lines::of(script);
    let params = port_parameters(script, filename, shell)?;
    let place = |token: &Token| {
        let (start, end) = params.token_positions.get(&token.id())?;
        Some((lines.reported_place(start)?, lines.reported_place(end)?))
    };
    let text_of = |token: &Token| {
        let (start, end) = params.token_positions.get(&token.id())?;
        script.get(lines.byte_of(start)?..lines.byte_of(end)?)
    };
    let refusal = |token: &Token| match &*token.inner {
        InnerToken::TA_Assignment { lhs, .. } => {
            let runs_something =
                |text: &str| text.contains("$(") || text.contains(['`', '{', '\\', '<', '>']);
            let operand = text_of(lhs).filter(|text| !runs_something(text))?;
            Some(Refusal {
                code: 9004,
                place: place(token)?,
                message:
                    "Only a variable can be assigned to. Use == to compare, or ( ) around the \
                          assignment."
                        .to_string(),
                commands: [
                    ": $((a = 2))\n".to_string(),
                    format!("n=a; : $(({operand} = 2))\n"),
                ],
            })
        }
        InnerToken::T_DollarBraced { braced: true, .. } => {
            let content = text_of(token)?.strip_prefix("${")?;
            let name = get_braced_reference(params.dialect, content);
            Some(Refusal {
                code: 9005,
                place: place(token)?,
                message: format!(
                    "Shells can't expand this. Remove what is after `{name}`, or use an operator \
                     such as `:-`."
                ),
                commands: [
                    "a=1; : ${a}\n".to_string(),
                    with_the_same_start(params.dialect, content, &name)?,
                ],
            })
        }
        _ => None,
    };
    let mut found = Vec::new();
    params
        .root
        .visit_preorder(&mut |token| found.extend(refusal(token)));
    Some(found)
}

/// An index in an index that bash 5.2 to 5.3.2 can't read.
struct IndexInAnIndex {
    start: (i64, i64),
    end: (i64, i64),
    is_in_a_test: bool,
}

impl IndexInAnIndex {
    fn is_about(&self, key: &CommentKey) -> bool {
        const MESSAGE: &str = "Bash 5.2 to 5.3.2 can't read an index in an index here. \
             Use $((..)) around the inner array.";
        is_finding(key, (self.start, self.end), "warning", MESSAGE)
    }
}

/// The `b[0]` of each `$((a[b[0]] + $c))`, and the `a[b[0]]` of each `[[ a[b[0]] -gt 1 ]]`. None where
/// the script gives the outer array words for keys.
fn indices_in_an_index(
    script: &str,
    filename: &str,
    shell: Option<&str>,
) -> Option<Vec<IndexInAnIndex>> {
    let lines = Lines::of(script);
    let params = port_parameters(script, filename, shell)?;
    let has_keys = |name: &str| params.associative_arrays().contains(name);
    let place = |token: &Token, is_in_a_test: bool| {
        let (start, end) = params.token_positions.get(&token.id())?;
        Some(IndexInAnIndex {
            start: lines.reported_place(start)?,
            end: lines.reported_place(end)?,
            is_in_a_test,
        })
    };
    let mut found = Vec::new();
    params
        .root
        .visit_preorder(&mut |token| match &*token.inner {
            InnerToken::TA_Variable { .. } | InnerToken::TA_Expansion(_) if has_an_index(token) => {
                let around = std::iter::successors(params.parent(token), |t| params.parent(t));
                let mut is_in_an_index = false;
                for t in around {
                    match &*t.inner {
                        InnerToken::TA_Variable { name, .. } => is_in_an_index |= !has_keys(name),
                        InnerToken::TA_Expansion(_) => is_in_an_index |= has_an_index(t),
                        InnerToken::T_DollarArithmetic(_)
                        | InnerToken::T_Arithmetic(_)
                        | InnerToken::T_DollarBracket(_)
                        | InnerToken::T_ForArithmetic { .. } => {
                            if is_in_an_index && expands_something(t) {
                                found.extend(place(token, false));
                            }
                            return;
                        }
                        _ => {}
                    }
                }
            }
            // Bash compares the text with the other operators, and in `[ .. ]`.
            InnerToken::TC_Binary {
                typ: ConditionType::DoubleBracket,
                op,
                lhs,
                rhs,
            } if ARITHMETIC_BINARY_TEST_OPS.contains(&op.as_str()) => {
                for operand in [lhs, rhs] {
                    let text = place(operand, true);
                    let text = text.and_then(|place| lines.text_of((place.start, place.end)));
                    let text = text.as_deref().map(|text| text.trim_start_matches('"'));
                    let index = text.and_then(|text| text.split_once('['));
                    if index.is_some_and(|(name, index)| index.contains('[') && !has_keys(name)) {
                        found.extend(place(operand, true));
                    }
                }
            }
            _ => {}
        });
    Some(found)
}

/// Whether it is the `a[0]` or the `${n}[0]` of an expression.
fn has_an_index(token: &Token) -> bool {
    match &*token.inner {
        InnerToken::TA_Variable { indices, .. } => !indices.is_empty(),
        InnerToken::TA_Expansion(pieces) => {
            let is_index = |piece: &Token| matches!(&*piece.inner, InnerToken::TA_Sequence(_));
            pieces.iter().any(is_index)
        }
        _ => false,
    }
}

/// Whether the shell expands something in an expression.
fn expands_something(expression: &Token) -> bool {
    let mut found = false;
    expression.visit_preorder(&mut |t| {
        found |= t.id() != expression.id()
            && matches!(
                &*t.inner,
                InnerToken::T_DollarBraced { .. }
                    | InnerToken::T_DollarExpansion(_)
                    | InnerToken::T_DollarBraceCommandExpansion { .. }
                    | InnerToken::T_Backticked(_)
                    | InnerToken::T_DollarArithmetic(_)
                    | InnerToken::T_DollarBracket(_)
            );
    });
    found
}

/// `: ${a;b}` for an expansion such as `${name;$(command)}`, from its text behind the `${`: the first
/// character behind the name and its index decides, and whether `#` asks for the length or `!` for
/// another name.
fn with_the_same_start(dialect: Dialect, content: &str, name: &str) -> Option<String> {
    let modifier = get_braced_modifier(dialect, content);
    let sign = content.strip_suffix(&modifier)?.strip_suffix(name)?;
    let is_a_word = name.starts_with(|c: char| c == '_' || c.is_alphanumeric());
    let name = if is_a_word { "a" } else { name };
    let first = after_an_index(&modifier).chars().next();
    let text = match first.filter(|c| *c != '}')? {
        quote @ ('"' | '\'' | '`') => format!("{quote}{quote}"),
        '$' => "$b".to_string(),
        '\\' => "\\b".to_string(),
        other => format!("{other}b"),
    };
    Some(format!("a=1; : ${{{sign}{name}{text}}}\n"))
}
