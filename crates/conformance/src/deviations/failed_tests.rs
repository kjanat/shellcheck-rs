//! Tests `[ .. ]` that both tools find wrong, where the oracle stops and the shell runs a command
//! with the name `[`.

use super::agree_or_explain;
use super::answer_in_the_dialect;
use super::classes::Deviation;
use super::empty_negations::moved_to;
use super::lines::Lines;
use super::spellings::Edit;
use super::spellings::Place;
use super::spellings::columns_after_edits;
use super::spellings::with_edits;
use super::times;
use crate::CommentKey;
use crate::oracle::Oracle;

/// SC1070 says that the parse stopped, and the port reads on.
const PARSING_STOPPED: i64 = 1070;
const STOPPED_PARSE: [i64; 2] = [PARSING_STOPPED, 1072];

const WORDS_BEHIND_A_TEST: [i64; 2] = [1139, 1140];
const OPEN_CONSTRUCT: [i64; 2] = [1009, 1073];

/// The oracle answers once for each test.
const MOST_TESTS: usize = 24;

/// How many brackets before the words behind a test can be the start of that test. The port answers
/// once for each. Between the two stand only the tests inside the words of that test.
const MOST_BRACKETS: usize = 24;

/// The classes of what else differs, where the oracle stops at a test that is wrong. The evidence
/// is the oracle's own: what it says of the test when every other one has `command ` before it, and
/// its answer for the twin with that before each wrong test, which it then reads as the shell does.
pub(super) fn read_on_after(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    if !oracle.iter().any(|k| STOPPED_PARSE.contains(&k.code)) {
        return None;
    }
    let tests = tests_by_word(script, filename, shell, port)?;
    if tests.is_empty() || tests.len() > MOST_TESTS {
        return None;
    }
    let before = |keep: &dyn Fn(Place) -> bool| -> Vec<Edit> {
        let tests = tests.iter().copied().filter(|at| keep(*at));
        tests.flat_map(|at| as_a_command(script, at)).collect()
    };
    let moved = |edits: &[Edit]| -> Vec<CommentKey> {
        let edits: Vec<&Edit> = edits.iter().collect();
        let columns = |start, end| columns_after_edits(&edits, start, end);
        let keys = port.iter();
        keys.map(|k| moved_to(k, columns, |_, _| 0)).collect()
    };
    let ask = |edits: &[Edit]| {
        let twin = with_edits(script, &edits.iter().collect::<Vec<_>>())?;
        let answer = answer_in_the_dialect(classes, &twin, filename, shell, runner?)?;
        Some((twin, answer))
    };
    if !has_the_errors(port, oracle) {
        return None;
    }
    // The tests that the oracle finds wrong as the port does, and which findings say so.
    let mut wrong = Vec::new();
    let mut is_an_error = vec![false; port.len()];
    for &test in &tests {
        let others = before(&|at| at != test);
        let ours = moved(&others);
        let (_, answer) = ask(&others)?;
        let has_stopped = answer.iter().any(|k| STOPPED_PARSE.contains(&k.code));
        if has_stopped && has_the_errors(&ours, &answer) {
            wrong.push(test);
            for (key, is_an_error) in ours.iter().zip(&mut is_an_error) {
                *is_an_error |= is_a_parse_error(key) && answer.contains(key);
            }
        }
    }
    if wrong.is_empty() {
        return None;
    }
    let edits = before(&|at| wrong.contains(&at));
    let (twin, answer) = ask(&edits)?;
    let keys = crate::port_keys(&twin, filename, shell).ok()?;
    let mut rest = keys.iter().peekable();
    for (key, is_an_error) in moved(&edits).iter().zip(is_an_error) {
        if rest.next_if(|k| *k == key).is_none() && !is_an_error {
            return None;
        }
    }
    if rest.next().is_some() {
        return None;
    }
    agree_or_explain(classes, &twin, filename, shell, &keys, &answer, runner)
}

/// Whether the port has each error of the oracle's parser. Where words follow a test, the oracle also
/// misses the end of what stands around the test there, such as the `then` of an `if`.
fn has_the_errors(port: &[CommentKey], oracle: &[CommentKey]) -> bool {
    let place = |k: &CommentKey| (k.line, k.column);
    let words = oracle
        .iter()
        .find(|k| WORDS_BEHIND_A_TEST.contains(&k.code) && port.contains(k));
    let is_the_end_of_another = |k: &CommentKey| {
        words.is_some_and(|words| {
            !WORDS_BEHIND_A_TEST.contains(&k.code) && place(k) == place(words)
                || OPEN_CONSTRUCT.contains(&k.code) && place(k) < place(words)
        })
    };
    oracle.iter().all(|k| {
        !is_a_parse_error(k) || times(oracle, k) <= times(port, k) || is_the_end_of_another(k)
    })
}

const fn is_a_parse_error(k: &CommentKey) -> bool {
    matches!(k.code, 1000..=1999) && k.code != PARSING_STOPPED
}

/// `command [ -f x]` for `[-f x]`.
fn as_a_command(script: &str, at: Place) -> Vec<Edit> {
    let lines = Lines::of(script);
    let behind = (at.0, at.1 + 1);
    let is_a_word = lines.byte_at(behind.0, behind.1).is_none_or(|end| {
        script[end..].is_empty() || script[end..].starts_with([' ', '\t', '\r', '\n', '#'])
    });
    let space = (!is_a_word).then(|| Edit::new(behind, "", " "));
    // Both tools advise a space behind an `&` that stands right before a word.
    let is_behind_an_and = lines
        .byte_at(at.0, at.1)
        .is_some_and(|start| script[..start].ends_with('&'));
    let command = if is_behind_an_and {
        " command "
    } else {
        "command "
    };
    std::iter::once(Edit::before(at, command))
        .chain(space)
        .collect()
}

/// Where a bracket starts a test that the port finds wrong and reads as a command: with `command `
/// before it, the port has the same findings but for errors of the parser.
fn tests_by_word(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
) -> Option<Vec<Place>> {
    let mut brackets = Vec::new();
    for (line, number) in script.split('\n').zip(1..) {
        let mut before = ' ';
        for (character, column) in line.chars().zip(1..) {
            if character == '[' && " \t\r;&|()<>`".contains(before) {
                brackets.push((number, column));
            }
            before = character;
        }
    }
    let is_blamed = |index: usize, at: Place| {
        port.iter().any(|k| {
            let is_before = |bracket: &&Place| **bracket < (k.line, k.column);
            k.code == 1073 && (k.line, k.column) == at
                || WORDS_BEHIND_A_TEST.contains(&k.code)
                    && at < (k.line, k.column)
                    && brackets[index..].iter().take_while(is_before).count() <= MOST_BRACKETS
        })
    };
    let mut found = Vec::new();
    for (index, &at) in brackets.iter().enumerate() {
        if !is_blamed(index, at) {
            continue;
        }
        let edits = as_a_command(script, at);
        let edits: Vec<_> = edits.iter().collect();
        let twin = with_edits(script, &edits)?;
        let keys = crate::port_keys(&twin, filename, shell).ok()?;
        let columns = |start, end| columns_after_edits(&edits, start, end);
        let mut rest = keys.iter().peekable();
        let is_there_or_an_error = |key: &CommentKey| {
            rest.next_if(|k| **k == moved_to(key, columns, |_, _| 0))
                .is_some()
                || is_a_parse_error(key)
        };
        let is_wrong = keys.len() < port.len() && port.iter().all(is_there_or_an_error);
        if is_wrong && rest.next().is_none() {
            found.push(at);
        }
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::super::sanctioned;
    use super::*;

    fn ids(
        runner: &Oracle,
        script: &str,
        port: &[CommentKey],
        oracle: &[CommentKey],
    ) -> Vec<&'static str> {
        sanctioned(script, "-", Some("bash"), port, oracle, Some(runner))
            .iter()
            .map(|class| class.id)
            .collect()
    }

    #[test]
    fn what_follows_a_wrong_test_needs_the_oracles_answer_for_a_command() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "[ a b ]\necho $x\n",
            "[ a = b\necho $x\n",
            "[-f $x]\necho $x\n",
            "[*?]; echo $x\n",
            "[ a ] b; echo $x\n",
            "if [ $1 = 2 ] -a [ $2 ]; then echo $x; fi\n",
            "f() {\n\t[ a ] b\n\techo $x\n}\nf\n",
            "[ \"$( [ a b ]; echo $x )\" = c d ] && echo $x\n",
            "[ a b ]\n[ c (d) ]\n",
            "if [$(<e) \\\n] $x; then echo $x; fi\n",
        ] {
            let port = crate::port_keys(script, "-", Some("bash")).expect("port");
            let (comments, _) = runner.check_one(script, Some("bash")).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert_eq!(
                ids(&runner, script, &port, &oracle),
                ["read-on-after-a-test"],
                "{script}"
            );
            let unrelated = CommentKey {
                code: 9999,
                ..port[0].clone()
            };
            let with_unrelated =
                |keys: &[CommentKey]| [keys, std::slice::from_ref(&unrelated)].concat();
            let mut changed = vec![
                (with_unrelated(&port), oracle.clone()),
                (port.clone(), with_unrelated(&oracle)),
            ];
            for index in 0..port.len() {
                let mut shifted = port.clone();
                shifted[index].column += 1;
                let mut missing = port.clone();
                missing.remove(index);
                changed.extend([(shifted, oracle.clone()), (missing, oracle.clone())]);
            }
            for (port, oracle) in changed.iter().filter(|(port, oracle)| port != oracle) {
                assert_eq!(
                    ids(&runner, script, port, oracle),
                    [""; 0],
                    "{script}: {port:?}"
                );
            }
        }
    }
}
