//! `cp`, `mv` and `ln`: no destination, and `cp -r`.
//!
//! SC2224, SC2225, SC2226, SC2336

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Basename;
use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::fix_with;
use crate::checks::finding::replace_token;
use crate::checks::finding::warn;
use crate::checks::finding::warn_with_fix;
use crate::facts::context::Parameters;
use crate::facts::words::may_become_multiple_args;
use crate::script::commands::get_all_flags;
use crate::script::commands::is_unqualified_command;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_cp_legacy_r(params: &Parameters, t: &Token, out: &mut Out) {
    if !matches!(&*t.inner, InnerToken::T_SimpleCommand { .. }) || !is_unqualified_command(t, "cp")
    {
        return;
    }
    let flags = get_all_flags(t);
    if let Some((flag_token, _)) = flags.iter().find(|(_, s)| s == "r") {
        warn_with_fix(
            out,
            flag_token.id(),
            2336,
            "cp -r behavior is implementation-defined",
            fix_with(vec![replace_token(params, flag_token.id(), "-R")]),
        );
    }
}

pub fn check_mv_arguments() -> CommandCheck {
    CommandCheck::new(Basename("mv"), |_params, te, out| {
        missing_destination(te, out, |o, id| {
            err(
                o,
                id,
                2224,
                "This mv has no destination. Check the arguments.",
            );
        });
    })
}

pub fn check_cp_arguments() -> CommandCheck {
    CommandCheck::new(Basename("cp"), |_params, te, out| {
        missing_destination(te, out, |o, id| {
            err(
                o,
                id,
                2225,
                "This cp has no destination. Check the arguments.",
            );
        });
    })
}

pub fn check_ln_arguments() -> CommandCheck {
    CommandCheck::new(Basename("ln"), |_params, te, out| {
        missing_destination(te, out, |o, id| {
            warn(
                o,
                id,
                2226,
                "This ln has no destination. Check the arguments, or specify '.' explicitly.",
            );
        });
    })
}

fn missing_destination(te: &Token, out: &mut Out, handler: impl Fn(&mut Out, Id)) {
    let args = get_all_flags(te);
    let params_ops: Vec<&(&Token, String)> = args.iter().filter(|(_, x)| x.is_empty()).collect();
    let has_target = args
        .iter()
        .any(|(_, x)| !x.is_empty() && "target-directory".starts_with(x.as_str()));
    if params_ops.len() == 1 {
        let single: &Token = params_ops[0].0;
        if !(has_target || may_become_multiple_args(single)) {
            handler(out, te.id());
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_cp_legacy_r;
    use super::check_mv_arguments;
    use crate::test_support::emits;

    #[test]
    fn prop_checkCpLegacyR1() {
        assert!(emits(check_cp_legacy_r, "cp -r foo bar"));
    }

    #[test]
    fn prop_checkCpLegacyR2() {
        assert!(!emits(check_cp_legacy_r, "cp -R foo bar"));
    }

    #[test]
    fn prop_checkMvArguments1() {
        assert!(emits(check_mv_arguments(), "mv 'foo bar'"));
    }

    #[test]
    fn prop_checkMvArguments2() {
        assert!(!emits(check_mv_arguments(), "mv foo bar"));
    }

    #[test]
    fn prop_checkMvArguments3() {
        assert!(!emits(check_mv_arguments(), "mv 'foo bar'{,bak}"));
    }

    #[test]
    fn prop_checkMvArguments4() {
        assert!(!emits(check_mv_arguments(), "mv \"$@\""));
    }

    #[test]
    fn prop_checkMvArguments5() {
        assert!(!emits(check_mv_arguments(), "mv -t foo bar"));
    }

    #[test]
    fn prop_checkMvArguments6() {
        assert!(!emits(
            check_mv_arguments(),
            "mv --target-directory=foo bar"
        ));
    }

    #[test]
    fn prop_checkMvArguments7() {
        assert!(!emits(check_mv_arguments(), "mv --target-direc=foo bar"));
    }

    #[test]
    fn prop_checkMvArguments8() {
        assert!(!emits(check_mv_arguments(), "mv --version"));
    }

    #[test]
    fn prop_checkMvArguments9() {
        assert!(!emits(check_mv_arguments(), "mv \"${!var}\""));
    }
}
