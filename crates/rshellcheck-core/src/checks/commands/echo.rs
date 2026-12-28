//! `echo`: escapes, spaces that collapse, and an `echo` that adds nothing.
//!
//! SC2005, SC2028, SC2116, SC2291

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Basename;
use crate::checks::commands::CommandName::Exactly;
use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::checks::finding::style;
use crate::facts::commands::arguments;
use crate::facts::commands::get_closest_command;
use crate::facts::commands::simple_command_words;
use crate::facts::context::Parameters;
use crate::facts::words::token_is_just_command_output;
use crate::regex_lib::mk_regex;
use crate::script::literals::get_literal_string;
use crate::script::literals::only_literal_string;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::feature::Feature;
use std::sync::OnceLock;

pub fn check_uuoe_var(_params: &Parameters, t: &Token, out: &mut Out) {
    let (id, cmds) = match &*t.inner {
        InnerToken::T_Backticked(cmds) | InnerToken::T_DollarExpansion(cmds) => (t.id(), cmds),
        _ => return,
    };
    // check id (T_Pipeline _ _ [T_Redirecting _ _ c]) = warnForEcho id c
    if cmds.len() != 1 {
        return;
    }
    let pipeline = &cmds[0];
    let commands = match &*pipeline.inner {
        InnerToken::T_Pipeline { commands, .. } if commands.len() == 1 => commands,
        _ => return,
    };
    let InnerToken::T_Redirecting { cmd: c, .. } = &*commands[0].inner else {
        return;
    };
    // checkUnqualifiedCommand "echo": first word literal (unqualified) == "echo".
    let words = match &*c.inner {
        InnerToken::T_SimpleCommand { words, .. } if !words.is_empty() => words,
        _ => return,
    };
    let Some(cmd_name) = get_literal_string(&words[0]) else {
        return;
    };
    if cmd_name != "echo" {
        return;
    }
    let vars = &words[1..];
    let Some((first, rest)) = vars.split_first() else {
        return;
    };
    let is_covered = rest.is_empty() && token_is_just_command_output(first);
    if is_covered || only_literal_string(first).starts_with('-') {
        return;
    }
    if vars.iter().all(could_be_optimized) {
        style(
            out,
            id,
            2116,
            "Useless echo? Instead of 'cmd $(echo foo)', just use 'cmd foo'.",
        );
    }
}

// Tests

/// `couldBeOptimized`: the argument won't be re-split/globbed if inlined.
fn could_be_optimized(t: &Token) -> bool {
    let mut pending = vec![t];
    while let Some(t) = pending.pop() {
        match &*t.inner {
            InnerToken::T_Glob(_)
            | InnerToken::T_Extglob { .. }
            | InnerToken::T_BraceExpansion(_) => return false,
            InnerToken::T_NormalWord(l) | InnerToken::T_DoubleQuoted(l) => pending.extend(l),
            _ => {}
        }
    }
    true
}

pub fn check_unused_echo_escapes() -> CommandCheck {
    CommandCheck::new(Basename("echo"), |params, t, out| {
        if params.dialect.has(Feature::EscapesInEcho) {
            return;
        }
        let Some(words) = simple_command_words(t) else {
            return;
        };
        let args = &words[1..];
        if has_e_flag(args) {
            return;
        }
        for token in args {
            let str = only_literal_string(token);
            if echo_escapes_re().is_match(&str) {
                info(
                    out,
                    token.id(),
                    2028,
                    "echo may not expand escape sequences. Use printf.",
                );
            }
        }
    })
}

pub fn check_uuoe_cmd() -> CommandCheck {
    CommandCheck::new(Exactly("echo"), |_params, t, out| {
        let Some(words) = simple_command_words(t) else {
            return;
        };
        if let Some(args) = echo_arguments(words)
            && args.len() == 1
            && token_is_just_command_output(&args[0])
        {
            style(
                out,
                args[0].id(),
                2005,
                "Useless echo? Instead of 'echo $(cmd)', just use 'cmd'.",
            );
        }
    })
}

pub fn check_unquoted_echo_spaces() -> CommandCheck {
    CommandCheck::new(Basename("echo"), |params, t, out| {
        let args = arguments(t);
        let token_positions = &params.token_positions;

        let positions: Vec<(crate::interface::Position, crate::interface::Position)> = args
            .iter()
            .filter_map(|c| token_positions.get(&c.id()).cloned())
            .collect();
        if positions.len() < 2 {
            return;
        }

        let Some(redir) = get_closest_command(params, t) else {
            return;
        };
        let InnerToken::T_Redirecting {
            redirs: redir_tokens,
            ..
        } = &*redir.inner
        else {
            return;
        };
        let redir_positions: Vec<crate::interface::Position> = redir_tokens
            .iter()
            .filter_map(|c| token_positions.get(&c.id()).map(|(s, _)| s.clone()))
            .collect();

        let has_spaces_between =
            |first: &(crate::interface::Position, crate::interface::Position),
             second: &(crate::interface::Position, crate::interface::Position)|
             -> bool {
                let (a, b) = first;
                let (c, d) = second;
                a.line == d.line
                    && (c.column - b.column) >= 4
                    && !redir_positions.iter().any(|x| b < x && x < c)
            };

        let fires = positions
            .windows(2)
            .any(|w| has_spaces_between(&w[0], &w[1]));
        if fires {
            info(
                out,
                t.id(),
                2291,
                "Quote repeated spaces to avoid them collapsing into one.",
            );
        }
    })
}

/// Effective argument list of an `echo` command per the `CommandCheck` dispatch:
/// the first word literal must be exactly "echo" (no slash → `Basename`
/// dispatch, which is a different check), with a `builtin echo` re-dispatch.
fn echo_arguments(words: &[Token]) -> Option<&[Token]> {
    let (cmd, rest) = words.split_first()?;
    let name = get_literal_string(cmd)?;
    if name.contains('/') {
        return None; // dispatched via Basename, not Exactly "echo"
    }
    if name == "builtin" {
        let (h, tail) = rest.split_first()?;
        if only_literal_string(h) == "echo" {
            return Some(tail);
        }
        return None;
    }
    if name == "echo" {
        return Some(rest);
    }
    None
}

fn echo_escapes_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| mk_regex(r"\\([rntabefv\']|[0-7]{1,3}|x([0-9]|[A-F]|[a-f]){1,2})"))
}

/// Does the command have short flag `e` (before `--`)?
fn has_e_flag(args: &[Token]) -> bool {
    for arg in args {
        let text = only_literal_string(arg);
        if text == "--" {
            break;
        }
        if text.starts_with("--") {
            // long option; not a short 'e'
        } else if let Some(short) = text.strip_prefix('-')
            && short.contains('e')
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_unquoted_echo_spaces;
    use super::check_unused_echo_escapes;
    use super::check_uuoe_cmd;
    use super::check_uuoe_var;
    use crate::test_support::emits;

    #[test]
    fn prop_checkUuoeVar1() {
        assert!(emits(
            check_uuoe_var,
            "for f in $(echo $tmp); do echo lol; done"
        ));
    }

    #[test]
    fn prop_checkUuoeVar2() {
        assert!(emits(check_uuoe_var, "date +`echo \"$format\"`"));
    }

    #[test]
    fn prop_checkUuoeVar3() {
        assert!(!emits(check_uuoe_var, "foo \"$(echo -e '\r')\""));
    }

    #[test]
    fn prop_checkUuoeVar4() {
        assert!(!emits(check_uuoe_var, "echo $tmp"));
    }

    #[test]
    fn prop_checkUuoeVar5() {
        assert!(emits(
            check_uuoe_var,
            "foo \"$(echo \"$(date) value:\" $value)\""
        ));
    }

    #[test]
    fn prop_checkUuoeVar6() {
        assert!(!emits(check_uuoe_var, "foo \"$(echo files: *.png)\""));
    }

    #[test]
    fn prop_checkUuoeVar7() {
        assert!(!emits(check_uuoe_var, "foo $(echo $(bar))"));
    }

    #[test]
    fn prop_checkUuoeVar8() {
        assert!(!emits(check_uuoe_var, "#!/bin/sh\nz=$(echo)"));
    }

    #[test]
    fn prop_checkUuoeVar9() {
        assert!(emits(check_uuoe_var, "foo $(echo $(<file))"));
    }

    #[test]
    fn uuoe_var_reports_backtick_arguments() {
        assert!(emits(check_uuoe_var, "foo \"$(echo '`')\""));
        assert!(emits(check_uuoe_var, "foo \"$(echo \\`bar\\`)\""));
    }

    #[test]
    fn prop_checkUuoeCmd1() {
        assert!(emits(check_uuoe_cmd(), "echo $(date)"));
    }

    #[test]
    fn prop_checkUuoeCmd2() {
        assert!(emits(check_uuoe_cmd(), "echo `date`"));
    }

    #[test]
    fn prop_checkUuoeCmd3() {
        assert!(emits(check_uuoe_cmd(), "echo \"$(date)\""));
    }

    #[test]
    fn prop_checkUuoeCmd4() {
        assert!(emits(check_uuoe_cmd(), "echo \"`date`\""));
    }

    #[test]
    fn prop_checkUuoeCmd5() {
        assert!(!emits(check_uuoe_cmd(), "echo \"The time is $(date)\""));
    }

    #[test]
    fn prop_checkUuoeCmd6() {
        assert!(!emits(check_uuoe_cmd(), "echo \"$(<file)\""));
    }

    // Regression guards for FIX B1: SC2005 must fire even when the `echo $(cmd)`
    // is itself nested inside a command substitution (the old command-sub
    // suppression guard was removed since inner spans are now correct).

    #[test]
    fn prop_checkUuoeCmd_nested_dollar_expansion() {
        assert!(emits(check_uuoe_cmd(), "foo $(echo $(bar))"));
    }

    #[test]
    fn prop_checkUuoeCmd_nested_backtick() {
        assert!(emits(check_uuoe_cmd(), "foo=`echo \\`expr 3+2\\``"));
    }

    #[test]
    fn prop_checkUnusedEchoEscapes1() {
        assert!(emits(check_unused_echo_escapes(), "echo 'foo\\nbar\\n'"));
    }

    #[test]
    fn prop_checkUnusedEchoEscapes2() {
        assert!(!emits(check_unused_echo_escapes(), "echo -e 'foi\\nbar'"));
    }

    #[test]
    fn prop_checkUnusedEchoEscapes3() {
        assert!(emits(check_unused_echo_escapes(), "echo \"n:\\t42\""));
    }

    #[test]
    fn prop_checkUnusedEchoEscapes4() {
        assert!(!emits(check_unused_echo_escapes(), "echo lol"));
    }

    #[test]
    fn prop_checkUnusedEchoEscapes5() {
        assert!(!emits(check_unused_echo_escapes(), "echo -n -e '\n'"));
    }

    #[test]
    fn prop_checkUnusedEchoEscapes6() {
        assert!(emits(check_unused_echo_escapes(), "echo '\\506'"));
    }

    #[test]
    fn prop_checkUnusedEchoEscapes7() {
        assert!(emits(check_unused_echo_escapes(), "echo '\\5a'"));
    }

    #[test]
    fn prop_checkUnusedEchoEscapes8() {
        assert!(!emits(check_unused_echo_escapes(), "echo '\\8a'"));
    }

    #[test]
    fn prop_checkUnusedEchoEscapes9() {
        assert!(!emits(check_unused_echo_escapes(), "echo '\\d5a'"));
    }

    #[test]
    fn prop_checkUnusedEchoEscapes10() {
        assert!(emits(check_unused_echo_escapes(), "echo '\\x4a'"));
    }

    #[test]
    fn prop_checkUnusedEchoEscapes11() {
        assert!(emits(check_unused_echo_escapes(), "echo '\\xat'"));
    }

    #[test]
    fn prop_checkUnusedEchoEscapes12() {
        assert!(!emits(check_unused_echo_escapes(), "echo '\\xth'"));
    }

    #[test]
    fn prop_checkUnquotedEchoSpaces1() {
        assert!(emits(check_unquoted_echo_spaces(), "echo foo         bar"));
    }

    #[test]
    fn prop_checkUnquotedEchoSpaces2() {
        assert!(!emits(check_unquoted_echo_spaces(), "echo       foo"));
    }

    #[test]
    fn prop_checkUnquotedEchoSpaces3() {
        assert!(!emits(check_unquoted_echo_spaces(), "echo foo  bar"));
    }

    #[test]
    fn prop_checkUnquotedEchoSpaces4() {
        assert!(!emits(
            check_unquoted_echo_spaces(),
            "echo 'foo          bar'"
        ));
    }

    #[test]
    fn prop_checkUnquotedEchoSpaces5() {
        assert!(!emits(
            check_unquoted_echo_spaces(),
            "echo a > myfile.txt b"
        ));
    }

    #[test]
    fn prop_checkUnquotedEchoSpaces6() {
        assert!(!emits(
            check_unquoted_echo_spaces(),
            "        echo foo\\\n        bar"
        ));
    }
}
