//! Syntax errors where the port reads on further than the oracle.

use super::FATAL_PARSE_CODES;
use super::agree_or_explain;
use super::answer_in_the_dialect;
use super::classes::Deviation;
use super::dialects::port_dialect;
use super::dialects::shell_accepts;
use super::function_names::with_function_names;
use super::lines::Lines;
use crate::CommentKey;
use crate::oracle::Oracle;
use rshellcheck_core::Dialect;
use rshellcheck_core::Shell;

/// Whether both tools refuse a script, and only the port stops where the shell does. The evidence is
/// that the shell refuses the script, and reads it as far as the port does: up to the port's stop, it
/// misses nothing but the rest. The two must find the same before the construct that the oracle
/// can't read. A script that the shell accepts has no such stop, so there the difference stands.
pub fn stops_later(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<bool> {
    let lines = Lines::of(script);
    // A refused script has no tree, so its shebang or the option names the shell.
    let dialect = port_dialect(script, filename, shell);
    if dialect.is_added() {
        return None;
    }
    let place_of = |keys: &[CommentKey], code: i64| {
        let mut found = keys.iter().filter(|k| k.code == code);
        found.next().map(|k| (k.line, k.column))
    };
    let (ours, theirs) = (place_of(port, 1072), place_of(oracle, 1072)?);
    // The port gives one of these where a script goes on behind its last command.
    let ours = ours
        .or_else(|| place_of(port, 1088))
        .or_else(|| place_of(port, 1089))?;
    let construct = place_of(oracle, 1073).unwrap_or(theirs).min(theirs);
    let before = |keys: &[CommentKey]| -> Vec<CommentKey> {
        let is_before = |k: &&CommentKey| {
            !FATAL_PARSE_CODES.contains(&k.code) && (k.line, k.column) < construct
        };
        keys.iter().filter(is_before).cloned().collect()
    };
    let is_the_answer = crate::port_keys(script, filename, shell).ok()? == port;
    // Behind the last command, the port still has a tree and checks it. Its answer for the lines
    // above the construct must be explained on its own.
    let explains_the_lines_above = || -> Option<bool> {
        let above = script.get(..lines.byte_at(construct.0, 1)?)?;
        let keys = crate::port_keys(above, filename, shell).ok()?;
        let answer = answer_in_the_dialect(classes, above, filename, shell, runner?)?;
        let is_kept = before(oracle).iter().all(|k| answer.contains(k));
        let is_equal = keys == before(port) && is_kept;
        agree_or_explain(classes, above, filename, shell, &keys, &answer, runner)?;
        Some(is_equal)
    };
    let is_equal_before = before(port) == before(oracle)
        || place_of(port, 1072).is_none() && explains_the_lines_above() == Some(true);
    if ours <= theirs || !is_equal_before || !is_the_answer {
        return Some(false);
    }
    // Dash and busybox refuse a function for its name alone, and neither tool stops there.
    let renamed = match dialect.floor() {
        Shell::Bash => None,
        _ => Some(with_function_names(script)),
    };
    let script = renamed.as_deref().unwrap_or(script);
    let read = script.get(..Lines::of(script).byte_at(ours.0, ours.1)?)?;
    // The port stops behind the letters of a word where it wants a keyword, as in `case a i`, or behind
    // the blanks there, and behind a `&>` where it wants a command. The shell stops in front of them.
    let read = read.trim_end_matches([' ', '\t']);
    let read = read.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let read = read.strip_suffix("&>").unwrap_or(read);
    // Both answers must come from the same options: `extglob` changes what bash reads.
    let in_the_shell = |interpreter| {
        let is_refused = shell_accepts(script, interpreter) == Some(false);
        let reads_on = crate::syntax_errors::reads_to_the_end(interpreter, read)?;
        Some((is_refused, reads_on))
    };
    let (is_refused, reads_on) = match dialect.floor() {
        Shell::Bash => (
            crate::syntax_errors::bash_refusal(script).ok()?.is_some(),
            crate::syntax_errors::bash_reads_to_the_end(read)?,
        ),
        Shell::Sh | Shell::Dash => in_the_shell("dash")?,
        Shell::Ksh => in_the_shell("ksh")?,
        Shell::BusyboxSh => in_the_shell("busybox")?,
    };
    Some(is_refused && reads_on)
}

/// Whether zsh refuses a script where the port does. The oracle's answer is that for the floor, and
/// that shell can read the script or stop somewhere else, as at the `}` of `a}`. The two must find the
/// same before the construct that one of them can't read.
pub fn stops_in_zsh(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
) -> Option<bool> {
    let lines = Lines::of(script);
    if port_dialect(script, filename, shell) != Dialect::Zsh
        || crate::port_keys(script, filename, shell).ok()? != port
    {
        return None;
    }
    // Behind the last command that the tool can read.
    let is_a_rest = |k: &CommentKey| matches!(k.code, 1070 | 1088 | 1089);
    let is_fatal = |k: &&CommentKey| FATAL_PARSE_CODES.contains(&k.code) || is_a_rest(k);
    let place = |k: &CommentKey| (k.line, k.column);
    let construct = port
        .iter()
        .chain(oracle)
        .filter(is_fatal)
        .map(place)
        .min()?;
    let ends_before =
        |k: &CommentKey| (k.end_line, k.end_column) <= construct && place(k) < construct;
    let before = |keys: &[CommentKey]| -> Vec<CommentKey> {
        let keys = keys.iter().filter(|k| ends_before(k));
        keys.cloned().collect()
    };
    let stop = port.iter().filter(is_fatal).map(place).max()?;
    let read = script.get(..lines.byte_at(stop.0, stop.1)?)?;
    let is_a_note = |k: &CommentKey| ends_before(k) || (1000..2000).contains(&k.code);
    Some(
        before(port) == before(oracle)
            && port.iter().all(is_a_note)
            && shell_accepts(script, "zsh") == Some(false)
            && crate::syntax_errors::zsh_reads_to_the_end(read)?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deviations::sanctioned;
    use crate::deviations::testing::assert_a_later_stop;
    use crate::deviations::testing::both;
    use crate::deviations::testing::ids;

    /// The shell must refuse the script, and read all in front of the port's stop. Where it accepts
    /// the script, the port has no reason to stop, however ShellCheck does.
    #[test]
    fn a_stop_in_a_script_that_the_shell_accepts_is_a_difference() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        assert_a_later_stop(&runner, "bash", "echo $x\n((o$", (2, 5));
        assert_a_later_stop(&runner, "bash", "!;done", (1, 3));
        // Bash stops in front of the word, and the port behind it.
        let script = "select a do b; done\ncase a in b) c; do ";
        assert_a_later_stop(&runner, "bash", script, (2, 20));
        assert_a_later_stop(&runner, "bash", "select a do b; done\ncase a i", (2, 9));
        assert_a_later_stop(
            &runner,
            "bash",
            "select a do b; done\ncase a in\n&>",
            (3, 3),
        );
        let script = "#!/bin/bash\n! # comment\necho $x\nfi\n";
        assert_a_later_stop(&runner, "bash", script, (4, 1));
        // Busybox refuses the name too, and neither tool stops there.
        let script = "Σ(){<<E\n`<<E<''\n``\nE";
        assert_a_later_stop(&runner, "busybox", script, (4, 1));
        for (script, class) in [
            // Bash accepts this one, and only refuses the command in it when it runs that.
            ("`!;done`", "upstream-false-parse-error"),
            ("for o\nin\\\n", "split-keyword"),
        ] {
            let (port, oracle) = both(script, Some("bash"), &runner);
            let found = sanctioned(script, "-", Some("bash"), &port, &oracle, Some(&runner));
            assert_eq!(ids(&found), [class], "{script}");
        }
        for shell in ["bash", "dash", "sh"] {
            // The two stop at different places, and the shell reads on behind both.
            let script = "f&time [b {d}>f";
            let interpreter = if shell == "bash" { shell } else { "dash" };
            assert_eq!(shell_accepts(script, interpreter), Some(true));
            let (port, oracle) = both(script, Some(shell), &runner);
            if port != oracle {
                let found = sanctioned(script, "-", Some(shell), &port, &oracle, Some(&runner));
                assert_eq!(ids(&found), [""; 0], "{shell}");
            }
        }
        // Bash refuses the first line only without `extglob`, and accepts the second.
        let pattern = "f() if true; then echo !(a); fi\n";
        let script = format!("{pattern}[ -n a\n");
        let (port, oracle) = both(&script, Some("bash"), &runner);
        let found = sanctioned(&script, "-", Some("bash"), &port, &oracle, Some(&runner));
        assert_ne!(port, oracle);
        assert_eq!(ids(&found), [""; 0]);
        assert_a_later_stop(&runner, "bash", &format!("{pattern}!;\ndone"), (3, 1));
        // The loop is no function.
        assert_eq!(with_function_names("for((i; for ((j"), "for((i; for ((j");
        assert_eq!(with_function_names("a-b() (c)"), "fff() (c)");
        // Bash stops in front of the backtick, at the second `(`.
        let script = "for x in \"\" do for((i`";
        let (port, oracle) = both(script, Some("bash"), &runner);
        assert_ne!(port, oracle);
        let found = sanctioned(script, "-", Some("bash"), &port, &oracle, Some(&runner));
        assert_eq!(ids(&found), [""; 0]);
    }
}
