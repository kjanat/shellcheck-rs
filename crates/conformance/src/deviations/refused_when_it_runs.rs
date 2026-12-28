//! Expansions and arithmetic that the shell reads and then refuses when the command runs, as in
//! `${a;b}` and `$((2 = a))`. Upstream has no code for them. The port has SC9004, SC9005 and SC9006.

use rshellcheck_core::ast::InnerToken;
use rshellcheck_core::ast::Token;

use super::Lines;
use super::interpreter;
use super::port_parameters;
use super::runs_in;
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
    let operands = assigned_operands(script, filename, shell)?;
    let stops_at = |fine: &str, wrong: &str| {
        runs_in(interpreter, fine) == Some(true) && runs_in(interpreter, wrong) == Some(false)
    };
    let is_confirmed = |key: &CommentKey| {
        let start = (key.line, key.column);
        match key.code {
            9004 => operands.iter().any(|(place, operand)| {
                *place == start
                    && stops_at(": $((a = 2))\n", &format!("n=a; : $(({operand} = 2))\n"))
            }),
            9005 => between(script, start, (key.end_line, key.end_column))
                .and_then(with_the_same_start)
                .is_some_and(|wrong| stops_at("a=1; : ${a}\n", &wrong)),
            // The finding names the versions that stop there, so another one must run it.
            _ => {
                let fine = "a=(1) b=(0) c=1; : $((a[b[0]] + 1))\n";
                let wrong = "a=(1) b=(0) c=1; : $((a[b[0]] + $c))\n";
                let stops = "case $BASH_VERSION in 5.2.*|5.3.[0-2]\\(*) ;; *) exit 1 ;; esac\n";
                let runs = runs_in(interpreter, stops).map(|stops| !stops);
                interpreter == "bash"
                    && runs_in(interpreter, fine) == Some(true)
                    && runs.is_some()
                    && runs_in(interpreter, wrong) == runs
            }
        }
    };
    let rest: Vec<_> = port
        .iter()
        .filter(|key| !(is_added(key) && is_confirmed(key)))
        .cloned()
        .collect();
    (rest.len() < port.len()).then_some(rest)
}

/// What stands before the operator of each assignment in arithmetic, with the place of the
/// assignment. An operand that could run something is left out.
fn assigned_operands(
    script: &str,
    filename: &str,
    shell: Option<&str>,
) -> Option<Vec<((i64, i64), String)>> {
    let lines = Lines::of(script);
    let params = port_parameters(script, filename, shell)?;
    let span = |token: &Token| {
        let (start, end) = params.token_positions.get(&token.id())?;
        Some((lines.reported_place(start)?, lines.reported_place(end)?))
    };
    let mut operands = Vec::new();
    params.root.visit_preorder(&mut |token| {
        let InnerToken::TA_Assignment { lhs, .. } = &*token.inner else {
            return;
        };
        let runs_nothing =
            |text: &String| !text.contains("$(") && !text.contains(['`', '{', '\\', '<', '>']);
        let operand = span(lhs).and_then(|span| lines.text_of(span));
        if let (Some((start, _)), Some(operand)) = (span(token), operand.filter(runs_nothing)) {
            operands.push((start, operand));
        }
    });
    Some(operands)
}

/// A part of the script, which can have several lines.
fn between(script: &str, start: (i64, i64), end: (i64, i64)) -> Option<&str> {
    let lines = Lines::of(script);
    script.get(lines.byte_at(start.0, start.1)?..lines.byte_at(end.0, end.1)?)
}

/// `: ${a;b}` for an expansion such as `${name;$(command)}`: the first character behind the name and
/// its index decides, and whether `#` asks for the length or `!` for another name.
fn with_the_same_start(expansion: &str) -> Option<String> {
    let content = expansion.strip_prefix("${")?;
    let rest = content.strip_prefix(['#', '!']);
    let rest = rest.filter(|rest| !rest.starts_with('}'));
    let (sign, content) = content.split_at(rest.map_or(0, |_| 1));
    let is_in_a_name = |c: char| c == '_' || c.is_alphanumeric();
    let behind = content.trim_start_matches(is_in_a_name);
    let name = if behind.len() < content.len() {
        "a"
    } else {
        ""
    };
    let (_, behind) = match behind.strip_prefix('[') {
        // `${a]}` and `${a[0]b}`.
        Some(index) => index.split_once(']')?,
        None => ("", behind),
    };
    let first = behind.chars().next().filter(|c| *c != '}')?;
    let text = match first {
        '"' | '\'' | '`' => format!("{first}{first}"),
        '$' => "$b".to_string(),
        '\\' => "\\b".to_string(),
        _ => format!("{first}b"),
    };
    Some(format!("a=1; : ${{{sign}{name}{text}}}\n"))
}
