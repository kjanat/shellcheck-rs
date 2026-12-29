//! A command in `while read` that reads the input of the loop.
//!
//! SC2095

use crate::checks::finding::Out;
use crate::checks::finding::fix_with;
use crate::checks::finding::info;
use crate::checks::finding::replace_end;
use crate::checks::finding::warn_with_fix;
use crate::facts::context::Parameters;
use crate::facts::redirections::commands_with_the_input_of_the_loop;
use crate::interface::Fix;
use crate::script::commands::get_all_flags;
use crate::script::commands::get_command_basename;
use crate::script::commands::get_command_token_or_this;
use crate::script::commands::simple_command_words;
use crate::script::literals::get_literal_string;
use crate::script::tree::Id;
use crate::script::tree::Token;

pub fn check_while_read_pitfalls(params: &Parameters, t: &Token, out: &mut Out) {
    for command in commands_with_the_input_of_the_loop(t) {
        check_muncher_command(params, t.id(), command, out);
    }
}

#[derive(Clone, Copy)]
enum MunchCheck {
    HasFlag,
    HasArgument,
    Never,
}

#[derive(Clone, Copy)]
enum MunchFix {
    AddFlag,
    AddRedirect,
}

/// `munchers` map: command basename -> (check, fix, flag/redirect string).
fn muncher(name: &str) -> Option<(MunchCheck, MunchFix, &'static str)> {
    match name {
        "ssh" => Some((MunchCheck::HasFlag, MunchFix::AddFlag, "-n")),
        "ffmpeg" => Some((MunchCheck::HasArgument, MunchFix::AddFlag, "-nostdin")),
        "mplayer" => Some((
            MunchCheck::HasArgument,
            MunchFix::AddFlag,
            "-noconsolecontrols",
        )),
        "HandBrakeCLI" => Some((MunchCheck::Never, MunchFix::AddRedirect, "< /dev/null")),
        _ => None,
    }
}

/// Check the actual command of a pipeline in a `while read` loop body.
fn check_muncher_command(params: &Parameters, while_id: Id, cmd: &Token, out: &mut Out) {
    if let Some(name) = get_command_basename(cmd)
        && let Some((check, fixkind, flag)) = muncher(&name)
        && !run_munch_check(check, flag, cmd)
    {
        info(
            out,
            while_id,
            2095,
            &format!("{name} may swallow stdin, preventing this loop from working properly."),
        );
        let fix = build_munch_fix(params, fixkind, flag, cmd);
        warn_with_fix(
            out,
            cmd.id(),
            2095,
            &format!("Use {name} {flag} to prevent {name} from swallowing stdin."),
            fix,
        );
    }
}

fn run_munch_check(kind: MunchCheck, flag: &str, cmd: &Token) -> bool {
    match kind {
        // hasFlag ('-':flag) = elem flag . map snd . getAllFlags
        MunchCheck::HasFlag => {
            let f = flag.strip_prefix('-').unwrap_or(flag);
            get_all_flags(cmd).iter().any(|(_, s)| s == f)
        }
        // hasArgument arg = elem arg . mapMaybe getLiteralString . fromJust . getCommandArgv
        MunchCheck::HasArgument => simple_command_words(cmd).is_some_and(|argv| {
            argv.iter()
                .filter_map(get_literal_string)
                .any(|s| s == flag)
        }),
        MunchCheck::Never => false,
    }
}

fn build_munch_fix(params: &Parameters, fixkind: MunchFix, flag: &str, cmd: &Token) -> Fix {
    match fixkind {
        // addFlag: replaceEnd (getId $ getCommandTokenOrThis cmd) params 0 (' ':string)
        MunchFix::AddFlag => {
            let tok = get_command_token_or_this(cmd);
            fix_with(vec![replace_end(params, tok.id(), 0, &format!(" {flag}"))])
        }
        // addRedirect: replaceEnd (getId cmd) params 0 (' ':string)
        MunchFix::AddRedirect => {
            fix_with(vec![replace_end(params, cmd.id(), 0, &format!(" {flag}"))])
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_while_read_pitfalls;
    use crate::test_support::emits;

    #[test]
    fn prop_checkWhileReadPitfalls1() {
        assert!(emits(
            check_while_read_pitfalls,
            "while read foo; do ssh $foo uptime; done < file"
        ));
    }

    #[test]
    fn prop_checkWhileReadPitfalls2() {
        assert!(!emits(
            check_while_read_pitfalls,
            "while read -u 3 foo; do ssh $foo uptime; done 3< file"
        ));
    }

    #[test]
    fn prop_checkWhileReadPitfalls3() {
        assert!(!emits(
            check_while_read_pitfalls,
            "while true; do ssh host uptime; done"
        ));
    }

    #[test]
    fn prop_checkWhileReadPitfalls4() {
        assert!(!emits(
            check_while_read_pitfalls,
            "while read foo; do ssh $foo hostname < /dev/null; done"
        ));
    }

    #[test]
    fn prop_checkWhileReadPitfalls5() {
        assert!(!emits(
            check_while_read_pitfalls,
            "while read foo; do echo ls | ssh $foo; done"
        ));
    }

    #[test]
    fn prop_checkWhileReadPitfalls6() {
        assert!(!emits(
            check_while_read_pitfalls,
            "while read foo <&3; do ssh $foo; done 3< foo"
        ));
    }

    #[test]
    fn prop_checkWhileReadPitfalls7() {
        assert!(emits(
            check_while_read_pitfalls,
            "while read foo; do if true; then ssh $foo uptime; fi; done < file"
        ));
    }

    #[test]
    fn prop_checkWhileReadPitfalls8() {
        assert!(!emits(
            check_while_read_pitfalls,
            "while read foo; do ssh -n $foo uptime; done < file"
        ));
    }

    #[test]
    fn prop_checkWhileReadPitfalls9() {
        assert!(emits(
            check_while_read_pitfalls,
            "while read foo; do ffmpeg -i foo.mkv bar.mkv -an; done"
        ));
    }

    #[test]
    fn prop_checkWhileReadPitfalls10() {
        assert!(emits(
            check_while_read_pitfalls,
            "while read foo; do mplayer foo.ogv > file; done"
        ));
    }

    #[test]
    fn prop_checkWhileReadPitfalls11() {
        assert!(!emits(
            check_while_read_pitfalls,
            "while read foo; do mplayer foo.ogv <<< q; done"
        ));
    }

    #[test]
    fn prop_checkWhileReadPitfalls12() {
        assert!(!emits(
            check_while_read_pitfalls,
            "while read foo\ndo\nmplayer foo.ogv << EOF\nq\nEOF\ndone"
        ));
    }

    #[test]
    fn prop_checkWhileReadPitfalls13() {
        assert!(emits(
            check_while_read_pitfalls,
            "while read foo; do x=$(ssh host cmd); done"
        ));
    }

    #[test]
    fn prop_checkWhileReadPitfalls14() {
        assert!(emits(
            check_while_read_pitfalls,
            "while read foo; do echo $(ssh host cmd) < /dev/null; done"
        ));
    }

    #[test]
    fn prop_checkWhileReadPitfalls15() {
        assert!(emits(
            check_while_read_pitfalls,
            "while read foo; do ssh $foo cmd & done"
        ));
    }
}
