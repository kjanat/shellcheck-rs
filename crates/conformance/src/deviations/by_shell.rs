//! Findings about what one shell has and another lacks. ShellCheck takes busybox for dash with a few
//! exceptions, and keeps some of the differences between its shells out of its checks. The port asks
//! what each shell did when it was run.

use rshellcheck_core::Dialect;

use super::dialects::port_dialect;
use super::dialects::runs_in;
use super::equal_scripts::order;
use super::lines::Lines;
use super::oracle_on_a_twin;
use super::times;
use crate::CommentKey;
use crate::oracle::Oracle;

/// The codes that depend on the shell, beside SC3001 to SC3099. The tests of the port that run every
/// shell have an example of each.
const CODES: [i64; 32] = [
    1051, 1053, 1059, 1065, 2023, 2028, 2051, 2072, 2073, 2074, 2079, 2111, 2112, 2113, 2122, 2168,
    2170, 2176, 2180, 2206, 2207, 2240, 2245, 2255, 2257, 2317, 2325, 2326, 2332, 2338, 2339, 2341,
];

/// The shells of which both tools know something.
const SHELLS: [&str; 5] = ["sh", "bash", "dash", "ksh", "busybox"];

/// What either tool finds in the script for one of [`SHELLS`].
type Answer<'a> = &'a dyn Fn(&str) -> Option<Vec<CommentKey>>;

pub fn depends_on_the_shell(code: i64) -> bool {
    (3001..=3099).contains(&code) || CODES.contains(&code)
}

/// What a finding from SC3001 to SC3099 is about, without the shell that it names.
fn subject(key: &CommentKey) -> Option<&str> {
    let (_, rest) = key.message.strip_prefix("In ")?.split_once(", ")?;
    rest.strip_suffix(" not supported.")
        .or_else(|| rest.strip_suffix(" undefined."))
        .filter(|_| (3001..=3099).contains(&key.code))
}

/// The finding as the port words it for `dialect`.
pub fn worded_for(dialect: Dialect, key: &CommentKey) -> CommentKey {
    let Some(subject) = subject(key) else {
        return key.clone();
    };
    let is_posix = matches!(
        dialect,
        Dialect::Sh | Dialect::FreebsdSh | Dialect::NetbsdSh
    );
    let (level, message) = if is_posix {
        ("warning", format!("In POSIX sh, {subject} undefined."))
    } else {
        let name = dialect.name();
        ("error", format!("In {name}, {subject} not supported."))
    };
    CommentKey {
        level: level.to_string(),
        message,
        ..key.clone()
    }
}

/// The port's and the oracle's findings without those that differ because the port asks the shell
/// itself. The evidence that both tools look at the same thing in the script is that the other tool
/// gives that very finding there for another shell. Where it gives it for none, the shell must take or
/// refuse the thing itself. The name of the shell in the oracle's findings becomes that of the
/// script. `None` where nothing changes, or without an oracle to ask.
pub(super) fn without_what_the_shell_decides(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<(Vec<CommentKey>, Vec<CommentKey>)> {
    let runner = runner?;
    let dialect = port_dialect(script, filename, shell);
    let worded = |keys: Vec<CommentKey>| -> Vec<CommentKey> {
        let mut keys: Vec<_> = keys.iter().map(|key| worded_for(dialect, key)).collect();
        // Of two findings at one place, the error comes before the warning.
        keys.sort_by(order);
        keys
    };
    let renamed = worded(oracle.to_vec());
    let of_the_oracle =
        |shell: &str| oracle_on_a_twin(runner, script, filename, Some(shell)).map(worded);
    let of_the_port = |shell: &str| {
        crate::port_keys(script, filename, Some(shell))
            .ok()
            .map(worded)
    };
    let answers = |key: &CommentKey, runs| {
        let answer = runs_what_is_reported(dialect, script, key);
        answer == Some(runs)
    };
    let port_rest = without_known(port, &[&renamed], &of_the_oracle, &|key| {
        answers(key, false)
    });
    // What the port gives for the shell of the script itself, that shell does not decide.
    let own = crate::port_keys(script, filename, shell).ok()?;
    let oracle_rest = without_known(&renamed, &[port, &own], &of_the_port, &|key| {
        answers(key, true)
    });
    (port_rest.len() < port.len() || oracle_rest != oracle).then_some((port_rest, oracle_rest))
}

/// The findings without those that depend on the shell, that each of `others` lacks, and that `answer` has as
/// often for one of the shells or `is_proven`.
fn without_known(
    keys: &[CommentKey],
    others: &[&[CommentKey]],
    answer: Answer,
    is_proven: &dyn Fn(&CommentKey) -> bool,
) -> Vec<CommentKey> {
    let is_open = |key: &CommentKey| {
        let is_lacking = |other: &&[CommentKey]| times(keys, key) > times(other, key);
        depends_on_the_shell(key.code) && others.iter().all(is_lacking)
    };
    let mut rest = keys.to_vec();
    rest.retain(|key| !(is_open(key) && times(keys, key) == 1 && is_proven(key)));
    for shell in SHELLS {
        if !rest.iter().any(is_open) {
            break;
        }
        let Some(answer) = answer(shell) else {
            continue;
        };
        rest.retain(|key| !(is_open(key) && times(&answer, key) >= times(keys, key)));
    }
    rest
}

/// What the shell answers on a small script with the thing that a finding is about. That script has
/// nothing of the checked one but an option of letters. `None` where there is no such script, or the
/// shell can't run the same without that thing.
fn runs_what_is_reported(dialect: Dialect, script: &str, key: &CommentKey) -> Option<bool> {
    let lines = Lines::of(script);
    let interpreter = match dialect {
        Dialect::Sh | Dialect::Dash => "dash",
        Dialect::BusyboxSh => "busybox",
        Dialect::Ksh => "ksh",
        Dialect::Bash => "bash",
        Dialect::Zsh => "zsh",
        _ => return None,
    };
    let start = lines.byte_at(key.line, key.column)?;
    let text = script.get(start..lines.byte_at(key.end_line, key.end_column)?)?;
    if !is_about_its_place(script, key, start, text) {
        return None;
    }
    // `set -o pipe\\fail` is `set -o pipefail`, also with a line feed behind the backslash.
    let text = text.replace(['\\', '"', '\'', '\n'], "");
    let is_of_letters =
        |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_alphabetic());
    let is_an_option = || text.strip_prefix(['-', '+']).is_some_and(is_of_letters);
    let (without, with) = match key.code {
        1051 => ("if :; then :; fi", "if :; then; :; fi".to_string()),
        1053 => (
            "if ! :; then :; else :; fi",
            "if ! :; then :; else; :; fi".to_string(),
        ),
        1059 => (
            "for i in 1; do :; done",
            "for i in 1; do; :; done".to_string(),
        ),
        // `+(a)` is a pattern to some shells, and to upstream the start of a function.
        1065 if starts_a_pattern(script, key) => (":", "+(:) || :".to_string()),
        // `[ b \> a ]` works in some shells and fails in others, as the message says.
        2073 if key.message.starts_with("Escape ") => (":", "! [ b \\> a ]".to_string()),
        2073 | 3012 => ("[ b = b ]", "[ b \\> a ]".to_string()),
        3003 => ("[ xa = xa ]", "[ x$'a' = xa ]".to_string()),
        3040 if is_of_letters(&text) => ("set -o errexit", format!("set -o {text}")),
        3041 if is_an_option() => ("set -e", format!("set {text}")),
        3045 if is_an_option() && key.message.contains(", read -") => {
            ("echo | read x", format!("echo | read {text} x"))
        }
        // Upstream looks for an index in `${a[1]}` alone, and the port in arithmetic too.
        3054 if text.ends_with(']') && text.split('[').next().is_some_and(is_a_name) => {
            ("a=1; : $((a))", "a=1; : $((a[0]))".to_string())
        }
        _ => return None,
    };
    runs_in(interpreter, &format!("{without}\n")).filter(|runs| *runs)?;
    runs_in(interpreter, &format!("{with}\n"))
}

/// Whether a finding says of `text`, which starts at `start`, what is wrong there.
fn is_about_its_place(script: &str, key: &CommentKey, start: usize, text: &str) -> bool {
    let is_error = |message: &str| key.level == "error" && key.message == message;
    let is_a_semicolon_behind = |word: &str| {
        let before = script[..start].trim_end_matches([' ', '\t']);
        let before = before.strip_suffix(word);
        let is_a_word = before.is_some_and(|before| !before.ends_with(is_in_a_name));
        text.is_empty() && script[start..].starts_with(';') && is_a_word
    };
    let without_quotes = text.replace(['\\', '"', '\'', '\n'], "");
    let subject = subject(key).unwrap_or_default();
    match key.code {
        1051 | 1053 => {
            let word = if key.code == 1051 { "then" } else { "else" };
            let message =
                format!("Semicolons directly after '{word}' are not allowed. Just remove it.");
            is_a_semicolon_behind(word) && is_error(&message)
        }
        1059 => {
            is_a_semicolon_behind("do")
                && is_error("Semicolon is not allowed directly after 'do'. You can just delete it.")
        }
        1065 => {
            text.is_empty()
                && is_error(
                    "Trying to declare parameters? Don't. Use () and refer to params as $1, $2..",
                )
        }
        2073 => {
            let operator = text.trim_start_matches('\\');
            matches!(operator, "<" | ">")
                && (key.message.starts_with(&format!("Escape \\{operator} "))
                    || key
                        .message
                        .starts_with(&format!("This {operator} redirects")))
        }
        3012 => subject == format!("lexicographical {text} is"),
        3003 => text.starts_with("$'") && subject == "$'..' is",
        3040 => subject == format!("set option {without_quotes} is"),
        3041 => subject.starts_with("set flag "),
        3054 => subject == "array references are",
        _ => true,
    }
}

/// Whether a finding stands behind the parenthesis of `+(`, `@(` or `?(`.
fn starts_a_pattern(script: &str, key: &CommentKey) -> bool {
    let lines = Lines::of(script);
    let start = lines.byte_at(key.line, key.column);
    let before = start.and_then(|start| script[..start].strip_suffix('('));
    before.is_some_and(|before| before.ends_with(['+', '@', '?']))
}

pub(super) fn is_a_name(text: &str) -> bool {
    !text.is_empty() && text.chars().all(is_in_a_name)
}

const fn is_in_a_name(c: char) -> bool {
    c == '_' || c.is_ascii_alphanumeric()
}
