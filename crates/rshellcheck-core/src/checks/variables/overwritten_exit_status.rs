//! `$?` of a test or an `echo`, where an earlier command was meant.
//!
//! SC2319, SC2320

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::places::get_closest_command;
use crate::script::commands::get_command_basename;
use crate::script::commands::get_command_name;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_overwritten_exit_code(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_DollarBraced { op, .. } = &*t.inner
        && crate::script::literals::get_literal_string(op).as_deref() == Some("?")
    {
        overwritten_check(params, t, out);
    }
}

fn overwritten_check(params: &Parameters, t: &Token, out: &mut Out) {
    let id = t.id();
    (|| {
        let cfga = params.cfg_analysis.as_ref()?;
        let state = cfga.get_incoming_state(id)?;
        let exit_code_ids = state.exit_codes();
        if exit_code_ids.is_empty() {
            return None;
        }
        // traverse (Map.lookup) — all must be present.
        let mut exit_code_tokens: Vec<Token> = Vec::new();
        for k in exit_code_ids {
            let tok = params.id_map.get(k)?;
            exit_code_tokens.push(tok.clone());
        }

        let in_assignment = is_in_assignment(params, t);
        let cond_has_dollar_q = condition_contains_dollar_question(id, &exit_code_tokens);
        let suppress = in_assignment && !cond_has_dollar_q;
        if exit_code_tokens.iter().all(is_condition)
            && !used_unconditionally(params, t, exit_code_ids)
            && !suppress
        {
            warn(
                out,
                id,
                2319,
                "This $? refers to a condition, not a command. Assign to a variable to avoid it being overwritten.",
            );
        }
        if exit_code_tokens.iter().all(|c| is_printing(params, c)) && !suppress {
            warn(
                out,
                id,
                2320,
                "This $? refers to echo/printf, not a previous command. Assign to variable to avoid it being overwritten.",
            );
        }
        Some(())
    })();
}

fn is_condition(t: &Token) -> bool {
    match &*t.inner {
        InnerToken::T_Condition { .. } => true,
        InnerToken::T_SimpleCommand { .. } => get_command_name(t).as_deref() == Some("test"),
        _ => false,
    }
}

fn used_unconditionally(params: &Parameters, t: &Token, test_ids: &im_rc::OrdSet<Id>) -> bool {
    let Some(cfga) = params.cfg_analysis.as_ref() else {
        return false;
    };
    test_ids.iter().all(|&c| cfga.does_post_dominate(t.id(), c))
}

fn is_printing(params: &Parameters, t: &Token) -> bool {
    if has_redirection(params, t) == Some(true) {
        // If the command writes somewhere, that's probably what the user wanted to check
        false
    } else {
        matches!(get_command_basename(t).as_deref(), Some("echo" | "printf"))
    }
}

fn has_redirection(params: &Parameters, simple_cmd: &Token) -> Option<bool> {
    // The CFG annotates exit statuses with their SimpleCommand, so we have to look up the surrounding Redircting:
    let InnerToken::T_Redirecting { redirs, .. } = &*get_closest_command(params, simple_cmd)?.inner
    else {
        return None;
    };
    Some(!redirs.is_empty())
}

fn is_in_assignment(params: &Parameters, token: &Token) -> bool {
    let mut cur = token;
    loop {
        if matches!(&*cur.inner, InnerToken::T_Assignment { .. }) {
            return true;
        }
        match params.parent(cur) {
            Some(parent) => cur = parent,
            None => return false,
        }
    }
}

/// `conditionContainsDollarQuestion`: another `$?` sits inside one of the
/// commands whose exit code this `$?` reads.
fn condition_contains_dollar_question(token_id: Id, cond_tokens: &[Token]) -> bool {
    cond_tokens.iter().any(|cond| {
        let mut found = false;
        cond.visit_preorder(&mut |tok| {
            if tok.id() != token_id
                && let InnerToken::T_DollarBraced { op, .. } = &*tok.inner
                && crate::script::literals::get_literal_string(op).as_deref() == Some("?")
            {
                found = true;
            }
        });
        found
    })
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_overwritten_exit_code;
    use crate::test_support::emits;

    #[test]
    fn prop_checkOverwrittenExitCode1() {
        assert!(emits(
            check_overwritten_exit_code,
            "x; [ $? -eq 1 ] || [ $? -eq 2 ]"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode2() {
        assert!(!(emits(check_overwritten_exit_code, "x; [ $? -eq 1 ]")));
    }

    #[test]
    fn prop_checkOverwrittenExitCode3() {
        assert!(emits(
            check_overwritten_exit_code,
            "x; echo \"Exit is $?\"; [ $? -eq 0 ]"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode4() {
        assert!(
            !(emits(
                check_overwritten_exit_code,
                "x; [ $? -eq 0 ] && echo Success"
            ))
        );
    }

    #[test]
    fn prop_checkOverwrittenExitCode5() {
        assert!(emits(
            check_overwritten_exit_code,
            "x; if [ $? -eq 0 ]; then var=$?; fi"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode6() {
        assert!(emits(
            check_overwritten_exit_code,
            "x; [ $? -gt 0 ] && fail=$?"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode7() {
        assert!(!(emits(check_overwritten_exit_code, "[ 1 -eq 2 ]; status=$?")));
    }

    #[test]
    fn prop_checkOverwrittenExitCode8() {
        assert!(!(emits(check_overwritten_exit_code, "[ 1 -eq 2 ]; exit $?")));
    }

    #[test]
    fn prop_checkOverwrittenExitCode9() {
        assert!(!emits(
            check_overwritten_exit_code,
            "[[ -e \"./lockfile\" ]] || retval=$?"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode10() {
        assert!(!emits(
            check_overwritten_exit_code,
            "[ -e \"./lockfile\" ] || retval=$?"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode11() {
        assert!(!emits(
            check_overwritten_exit_code,
            "[ 1 -eq 2 ] && status=$?"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode12() {
        assert!(emits(
            check_overwritten_exit_code,
            "x; printf '%d' $?; [ $? -eq 0 ]"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode13() {
        assert!(!emits(
            check_overwritten_exit_code,
            "read -r x; [ $? -eq 0 ]"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode14() {
        assert!(!emits(
            check_overwritten_exit_code,
            "x; echo $! > pid; [ $? -eq 0 ]"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode15() {
        assert!(!emits(
            check_overwritten_exit_code,
            "x; printf \"%s\" \"$passwd\" >> /etc/passwd; [ $? -gt 0 ]"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode16() {
        assert!(!emits(
            check_overwritten_exit_code,
            "x & echo $! > /var/something/pid; [ $? -eq 0 ] || ..."
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode5a() {
        assert!(emits(
            check_overwritten_exit_code,
            "x; if [ $? -eq 0 ]; then exit $?; fi"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode6a() {
        assert!(emits(
            check_overwritten_exit_code,
            "x; [ $? -eq 0 ] && exit $?"
        ));
    }
}
