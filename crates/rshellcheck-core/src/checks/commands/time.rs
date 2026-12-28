//! `time`: options of the program, and pipelines.
//!
//! SC2023, SC2176, SC2177

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Exactly;
use crate::checks::finding::info;
use crate::checks::finding::warn;
use crate::script::commands::simple_command_words;
use crate::script::commands::word_args;
use crate::script::literals::oversimplify_concat;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::feature::Feature;

pub fn check_time_parameters() -> CommandCheck {
    CommandCheck::new(Exactly("time"), |p, t, out| {
        let Some(words) = simple_command_words(t) else {
            return;
        };
        // f (T_SimpleCommand _ _ (cmd:args:_))
        if words.len() < 2 {
            return;
        }
        if p.dialect.has(Feature::TimeProgramForOptions) {
            return;
        }
        let cmd = &words[0];
        let s = oversimplify_concat(&words[1]);
        if s.starts_with('-') && s != "-p" {
            info(
                out,
                cmd.id(),
                2023,
                "The shell may override 'time' as seen in man time(1). Use 'command time ..' for that one.",
            );
        }
    })
}

pub fn check_timed_command() -> CommandCheck {
    CommandCheck::new(Exactly("time"), |p, t, out| {
        let Some(words) = simple_command_words(t) else {
            return;
        };
        // f (T_SimpleCommand _ _ (c:args@(_:_)))
        // "time" is parsed with a command as argument
        let Some(cmd) = word_args(words).last() else {
            return;
        };
        if p.dialect.has(Feature::TimeKeyword) {
            return;
        }
        let c = &words[0];
        if timed_is_piped(cmd) {
            warn(
                out,
                c.id(),
                2176,
                "'time' is undefined for pipelines. time single stage or bash -c instead.",
            );
        }
        if timed_is_simple(cmd) == Some(false) {
            warn(
                out,
                cmd.id(),
                2177,
                "'time' is undefined for compound commands, time sh -c instead.",
            );
        }
    })
}

fn timed_is_piped(cmd: &Token) -> bool {
    matches!(&*cmd.inner, InnerToken::T_Pipeline { commands, .. } if commands.len() >= 2)
}

fn timed_get_command(cmd: &Token) -> Option<&Token> {
    match &*cmd.inner {
        InnerToken::T_Pipeline { commands, .. } if !commands.is_empty() => {
            match &*commands[0].inner {
                InnerToken::T_Redirecting { cmd: inner, .. } => Some(inner),
                _ => None,
            }
        }
        _ => None,
    }
}

fn timed_is_simple(cmd: &Token) -> Option<bool> {
    let inner = timed_get_command(cmd)?;
    Some(matches!(&*inner.inner, InnerToken::T_SimpleCommand { .. }))
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_time_parameters;
    use super::check_timed_command;
    use crate::interface::Shell;
    use crate::test_support::emits_shell;

    #[test]
    fn prop_checkTimeParameters1() {
        assert!(emits_shell(
            check_time_parameters(),
            "time -f lol sleep 10",
            Shell::Bash
        ));
    }

    #[test]
    fn prop_checkTimeParameters2() {
        assert!(!emits_shell(
            check_time_parameters(),
            "time sleep 10",
            Shell::Bash
        ));
    }

    #[test]
    fn prop_checkTimeParameters3() {
        assert!(!emits_shell(
            check_time_parameters(),
            "time -p foo",
            Shell::Bash
        ));
    }

    #[test]
    fn prop_checkTimeParameters4() {
        assert!(!emits_shell(
            check_time_parameters(),
            "command time -f lol sleep 10",
            Shell::Bash
        ));
    }

    #[test]
    fn prop_checkTimedCommand1() {
        assert!(emits_shell(
            check_timed_command(),
            "#!/bin/sh\ntime -p foo | bar",
            Shell::Sh
        ));
    }

    #[test]
    fn prop_checkTimedCommand2() {
        assert!(emits_shell(
            check_timed_command(),
            "#!/bin/dash\ntime ( foo; bar; )",
            Shell::Dash
        ));
    }

    #[test]
    fn prop_checkTimedCommand3() {
        assert!(!emits_shell(
            check_timed_command(),
            "#!/bin/sh\ntime sleep 1",
            Shell::Sh
        ));
    }
}
