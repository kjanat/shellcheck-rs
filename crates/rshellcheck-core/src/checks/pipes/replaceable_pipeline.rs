//! A pipeline that one command can do, or that breaks on file names.
//!
//! SC2000, SC2009, SC2010, SC2011, SC2012, SC2038, SC2126

use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::checks::finding::style;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::script::commands::get_all_flags;
use crate::script::commands::get_command;
use crate::script::commands::get_command_token_or_this;
use crate::script::literals::oversimplify;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_pipe_pitfalls(_params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_Pipeline { commands, .. } = &*t.inner else {
        return;
    };
    let names: Vec<String> = commands
        .iter()
        .map(|c| oversimplify(c).into_iter().next().unwrap_or_default())
        .collect();

    // for ["find", "xargs"] -> SC2038
    for n in index_of_sublists(&["find", "xargs"], &names) {
        let find = &commands[n];
        let xargs = &commands[n + 1];
        let mut args = oversimplify(xargs);
        args.extend(oversimplify(find));
        let ok = has_short_parameter(&args, '0')
            || has_parameter(&args, "null")
            || has_parameter(&args, "print0")
            || has_parameter(&args, "printf");
        if !ok {
            warn(
                out,
                find.id(),
                2038,
                "Use 'find .. -print0 | xargs -0 ..' or 'find .. -exec .. +' to allow non-alphanumeric filenames.",
            );
        }
    }

    // for ["ps", "grep"] -> SC2009
    for n in index_of_sublists(&["ps", "grep"], &names) {
        let ps = &commands[n];
        let ps_flags = command_flag_strings(get_command(ps));
        if !ps_flags
            .iter()
            .any(|f| matches!(f.as_str(), "p" | "pid" | "q" | "quick-pid"))
        {
            info(
                out,
                ps.id(),
                2009,
                "Consider using pgrep instead of grepping ps output.",
            );
        }
    }

    // for ["grep", "wc"] -> SC2126
    for n in index_of_sublists(&["grep", "wc"], &names) {
        check_grep_wc(&commands[n], &commands[n + 1], out);
    }

    // didLs: ls|grep (SC2010) and ls|xargs (SC2011)
    let mut did_ls = false;
    for n in index_of_sublists(&["ls", "grep"], &names) {
        let x = &commands[n];
        warn(
            out,
            get_command_token_or_this(x).id(),
            2010,
            "Don't use ls | grep. Use a glob or a for loop with a condition to allow non-alphanumeric filenames.",
        );
        did_ls = true;
    }
    for n in index_of_sublists(&["ls", "xargs"], &names) {
        let x = &commands[n];
        warn(
            out,
            get_command_token_or_this(x).id(),
            2011,
            "Use 'find .. -print0 | xargs -0 ..' or 'find .. -exec .. +' to allow non-alphanumeric filenames.",
        );
        did_ls = true;
    }

    // unless didLs: for ["ls", "?"] -> SC2012
    if !did_ls {
        for n in index_of_sublists(&["ls", "?"], &names) {
            let ls = &commands[n];
            if !has_short_parameter(&oversimplify(ls), 'N') {
                info(
                    out,
                    ls.id(),
                    2012,
                    "Use find instead of ls to better handle non-alphanumeric filenames.",
                );
            }
        }
    }
}

/// `hasShortParameter` from `checkPipePitfalls`.
fn has_short_parameter(args: &[String], ch: char) -> bool {
    args.iter().any(|x| x.starts_with('-') && x.contains(ch))
}

/// `hasParameter` from `checkPipePitfalls`.
fn has_parameter(args: &[String], string: &str) -> bool {
    args.iter()
        .any(|x| x.trim_start_matches('-').starts_with(string))
}

/// The `for ["grep", "wc"]` arm of `checkPipePitfalls` (SC2126).
fn check_grep_wc(grep: &Token, wc: &Token, out: &mut Out) {
    let flags_grep = command_flag_strings(get_command(grep));
    let flags_wc = command_flag_strings(get_command(wc));
    let grep_ok = flags_grep.iter().any(|f| {
        matches!(
            f.as_str(),
            "l" | "files-with-matches"
                | "L"
                | "files-without-matches"
                | "o"
                | "only-matching"
                | "r"
                | "R"
                | "recursive"
                | "A"
                | "after-context"
                | "B"
                | "before-context"
        )
    });
    let wc_ok = flags_wc.iter().any(|f| {
        matches!(
            f.as_str(),
            "m" | "chars" | "w" | "words" | "c" | "bytes" | "L" | "max-line-length"
        )
    });
    if !(grep_ok || wc_ok || flags_wc.is_empty()) {
        style(
            out,
            grep.id(),
            2126,
            "Consider using 'grep -c' instead of 'grep|wc -l'.",
        );
    }
}

pub fn check_echo_wc(_params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_Pipeline { commands, .. } = &*t.inner else {
        return;
    };
    if commands.len() != 2 {
        return;
    }
    let acmd = oversimplify(&commands[0]);
    let bcmd = oversimplify(&commands[1]);
    if acmd == ["echo", "${VAR}"] && (bcmd == ["wc", "-c"] || bcmd == ["wc", "-m"]) {
        style(
            out,
            t.id(),
            2000,
            "See if you can use ${#variable} instead.",
        );
    }
}

/// The flag strings of a command (`map snd . getAllFlags`), given a command token.
fn command_flag_strings(cmd: Option<&Token>) -> Vec<String> {
    cmd.map_or_else(Vec::new, |c| {
        get_all_flags(c).into_iter().map(|(_, s)| s).collect()
    })
}

/// `indexOfSublists sub list` with "?" wildcard matching any element.
fn index_of_sublists(sub: &[&str], list: &[String]) -> Vec<usize> {
    fn matches_at(sub: &[&str], list: &[String]) -> bool {
        sub.len() <= list.len() && sub.iter().zip(list).all(|(x, y)| *x == "?" || *x == y)
    }
    let mut out = vec![];
    for n in 0..list.len() {
        if matches_at(sub, &list[n..]) {
            out.push(n);
        }
    }
    out
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_echo_wc;
    use super::check_pipe_pitfalls;
    use crate::test_support::emits;

    #[test]
    fn prop_checkEchoWc3() {
        assert!(emits(check_echo_wc, "n=$(echo $foo | wc -c)"));
    }

    #[test]
    fn prop_checkPipePitfalls3() {
        assert!(emits(check_pipe_pitfalls, "ls | grep -v mp3"));
    }

    #[test]
    fn prop_checkPipePitfalls4() {
        assert!(!emits(check_pipe_pitfalls, "find . -print0 | xargs -0 foo"));
    }

    #[test]
    fn prop_checkPipePitfalls5() {
        assert!(!emits(check_pipe_pitfalls, "ls -N | foo"));
    }

    #[test]
    fn prop_checkPipePitfalls6() {
        assert!(emits(check_pipe_pitfalls, "find . | xargs foo"));
    }

    #[test]
    fn prop_checkPipePitfalls7() {
        assert!(!emits(
            check_pipe_pitfalls,
            "find . -printf '%s\\n' | xargs foo"
        ));
    }

    #[test]
    fn prop_checkPipePitfalls8() {
        assert!(emits(check_pipe_pitfalls, "foo | grep bar | wc -l"));
    }

    #[test]
    fn prop_checkPipePitfalls9() {
        assert!(!emits(check_pipe_pitfalls, "foo | grep -o bar | wc -l"));
    }

    #[test]
    fn prop_checkPipePitfalls10() {
        assert!(!emits(check_pipe_pitfalls, "foo | grep -o bar | wc"));
    }

    #[test]
    fn prop_checkPipePitfalls11() {
        assert!(!emits(check_pipe_pitfalls, "foo | grep bar | wc"));
    }

    #[test]
    fn prop_checkPipePitfalls12() {
        assert!(!emits(check_pipe_pitfalls, "foo | grep -o bar | wc -c"));
    }

    #[test]
    fn prop_checkPipePitfalls13() {
        assert!(!emits(check_pipe_pitfalls, "foo | grep bar | wc -c"));
    }

    #[test]
    fn prop_checkPipePitfalls14() {
        assert!(!emits(check_pipe_pitfalls, "foo | grep -o bar | wc -cmwL"));
    }

    #[test]
    fn prop_checkPipePitfalls15() {
        assert!(!emits(check_pipe_pitfalls, "foo | grep bar | wc -cmwL"));
    }

    #[test]
    fn prop_checkPipePitfalls16() {
        assert!(!emits(check_pipe_pitfalls, "foo | grep -r bar | wc -l"));
    }

    #[test]
    fn prop_checkPipePitfalls17() {
        assert!(!emits(check_pipe_pitfalls, "foo | grep -l bar | wc -l"));
    }

    #[test]
    fn prop_checkPipePitfalls18() {
        assert!(!emits(check_pipe_pitfalls, "foo | grep -L bar | wc -l"));
    }

    #[test]
    fn prop_checkPipePitfalls19() {
        assert!(!emits(check_pipe_pitfalls, "foo | grep -A2 bar | wc -l"));
    }

    #[test]
    fn prop_checkPipePitfalls20() {
        assert!(!emits(check_pipe_pitfalls, "foo | grep -B999 bar | wc -l"));
    }

    #[test]
    fn prop_checkPipePitfalls21() {
        assert!(!emits(
            check_pipe_pitfalls,
            "foo | grep --after-context 999 bar | wc -l"
        ));
    }

    #[test]
    fn prop_checkPipePitfalls22() {
        assert!(!emits(
            check_pipe_pitfalls,
            "foo | grep -B 1 --after-context 999 bar | wc -l"
        ));
    }

    #[test]
    fn prop_checkPipePitfalls23() {
        assert!(!emits(
            check_pipe_pitfalls,
            "ps -o pid,args -p $(pgrep java) | grep -F net.shellcheck.Test"
        ));
    }
}
