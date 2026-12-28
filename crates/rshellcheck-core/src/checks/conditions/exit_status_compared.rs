//! `$?` compared with 0, where the command can be the condition.
//!
//! SC2181

use crate::checks::finding::Out;
use crate::checks::finding::style;
use crate::facts::context::Parameters;
use crate::script::literals::get_literal_string;
use crate::script::literals::get_word_parts;
use crate::script::literals::oversimplify;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_return_against_zero(params: &Parameters, t: &Token, out: &mut Out) {
    use InnerToken::TA_Binary;
    use InnerToken::TA_Sequence;
    use InnerToken::TA_Unary;
    use InnerToken::TC_Binary;
    match &*t.inner {
        TC_Binary { op, lhs, rhs, .. } => rz_check(params, t, op, lhs, rhs, out),
        TA_Binary { op, lhs, rhs }
            if matches!(op.as_str(), ">" | "<" | ">=" | "<=" | "==" | "!=") =>
        {
            rz_check(params, t, op, lhs, rhs, out);
        }
        TA_Unary { op, operand } if op == "!" && is_exit_code(operand) => {
            rz_message(params, t, checks_success_lhs("!"), operand.id(), out);
        }
        TA_Sequence(v) if v.len() == 1 && is_exit_code(&v[0]) => {
            rz_message(params, t, false, v[0].id(), out);
        }
        _ => {}
    }
}

fn concat_strings(v: &[String]) -> String {
    v.concat()
}

fn is_zero(t: &Token) -> bool {
    get_literal_string(t).as_deref() == Some("0")
}

fn is_exit_code(t: &Token) -> bool {
    let parts = get_word_parts(t);
    if parts.len() == 1
        && let InnerToken::T_DollarBraced { op, .. } = &*parts[0].inner
    {
        return concat_strings(&oversimplify(op)) == "?";
    }
    false
}

fn checks_success_lhs(op: &str) -> bool {
    !matches!(op, "-gt" | "-ne" | "!=" | "!")
}

fn checks_success_rhs(op: &str) -> bool {
    !matches!(op, "-ne" | "!=")
}

fn is_only_test_in_command(params: &Parameters, t: &Token) -> bool {
    let mut cur = t;
    loop {
        let Some(p) = params.parent(cur) else {
            return false;
        };
        match &*p.inner {
            InnerToken::T_Condition { .. } | InnerToken::T_Arithmetic(_) => return true,
            InnerToken::TA_Sequence(v) if v.len() == 1 => {
                if let Some(gp) = params.parent(p)
                    && matches!(&*gp.inner, InnerToken::T_Arithmetic(_))
                {
                    return true;
                }
                cur = p;
            }
            InnerToken::TC_Unary { op, .. } | InnerToken::TA_Unary { op, .. } if op == "!" => {
                cur = p;
            }
            InnerToken::TC_Group { .. } | InnerToken::TA_Parenthesis(_) => cur = p,
            _ => return false,
        }
    }
}

fn get_first_command_in_function(mut t: &Token) -> &Token {
    use InnerToken::T_AndIf;
    use InnerToken::T_Annotation;
    use InnerToken::T_BraceGroup;
    use InnerToken::T_Function;
    use InnerToken::T_IfExpression;
    use InnerToken::T_OrIf;
    use InnerToken::T_Pipeline;
    use InnerToken::T_Redirecting;
    use InnerToken::T_Subshell;
    loop {
        t = match &*t.inner {
            T_Function { body, .. } => body,
            T_BraceGroup(cmds) | T_Subshell(cmds) if !cmds.is_empty() => &cmds[0],
            T_Annotation { token, .. } => token,
            T_AndIf { lhs, .. } | T_OrIf { lhs, .. } => lhs,
            T_Pipeline { commands, .. } if !commands.is_empty() => &commands[0],
            T_Redirecting { cmd, .. } if matches!(&*cmd.inner, T_IfExpression { .. }) => cmd,
            T_IfExpression { clauses, .. } if !clauses.is_empty() && !clauses[0].0.is_empty() => {
                &clauses[0].0[0]
            }
            _ => return t,
        };
    }
}

fn is_first_command_in_function(params: &Parameters, t: &Token) -> bool {
    // The innermost function around `t`, and the command in it that `t` belongs to. That is the body
    // itself in `f() [[ $? == 0 ]]`, where no `T_Redirecting` stands between them.
    let mut command = None;
    let mut c = t;
    loop {
        match &*c.inner {
            InnerToken::T_Redirecting { .. } => command = command.or(Some(c)),
            InnerToken::T_Function { body, .. } => {
                let command = command.unwrap_or(body);
                return command.id() == get_first_command_in_function(c).id();
            }
            _ => {}
        }
        match params.parent(c) {
            Some(parent) => c = parent,
            None => return false,
        }
    }
}

fn rz_check(params: &Parameters, t: &Token, op: &str, lhs: &Token, rhs: &Token, out: &mut Out) {
    if is_zero(rhs) && is_exit_code(lhs) {
        rz_message(params, t, checks_success_lhs(op), lhs.id(), out);
    } else if is_zero(lhs) && is_exit_code(rhs) {
        rz_message(params, t, checks_success_rhs(op), rhs.id(), out);
    }
}

fn rz_message(params: &Parameters, t: &Token, for_success: bool, id: Id, out: &mut Out) {
    if is_only_test_in_command(params, t) && !is_first_command_in_function(params, t) {
        let prefix = if for_success { "" } else { "! " };
        style(
            out,
            id,
            2181,
            &format!(
                "Check exit code directly with e.g. 'if {prefix}mycmd;', not indirectly with $?."
            ),
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_return_against_zero;
    use crate::test_support::emits;

    #[test]
    fn prop_checkReturnAgainstZero1() {
        assert!(emits(check_return_against_zero, "[ $? -eq 0 ]"));
    }

    #[test]
    fn prop_checkReturnAgainstZero2() {
        assert!(emits(check_return_against_zero, "[[ \"$?\" -gt 0 ]]"));
    }

    #[test]
    fn prop_checkReturnAgainstZero3() {
        assert!(emits(check_return_against_zero, "[[ 0 -ne $? ]]"));
    }

    #[test]
    fn prop_checkReturnAgainstZero4() {
        assert!(!emits(check_return_against_zero, "[[ $? -eq 4 ]]"));
    }

    #[test]
    fn prop_checkReturnAgainstZero5() {
        assert!(emits(check_return_against_zero, "[[ 0 -eq $? ]]"));
    }

    #[test]
    fn prop_checkReturnAgainstZero6() {
        assert!(!emits(check_return_against_zero, "[[ $R -eq 0 ]]"));
    }

    #[test]
    fn prop_checkReturnAgainstZero7() {
        assert!(emits(check_return_against_zero, "(( $? == 0 ))"));
    }

    #[test]
    fn prop_checkReturnAgainstZero8() {
        assert!(emits(check_return_against_zero, "(( $? ))"));
    }

    #[test]
    fn prop_checkReturnAgainstZero9() {
        assert!(emits(check_return_against_zero, "(( ! $? ))"));
    }

    #[test]
    fn prop_checkReturnAgainstZero10() {
        assert!(!emits(check_return_against_zero, "x=$(( $? > 0 ))"));
    }

    #[test]
    fn prop_checkReturnAgainstZero11() {
        assert!(emits(check_return_against_zero, "(( ! ! ! $? ))"));
    }

    #[test]
    fn prop_checkReturnAgainstZero12() {
        assert!(emits(check_return_against_zero, "[ ! $? -eq 0 ]"));
    }

    #[test]
    fn prop_checkReturnAgainstZero13() {
        assert!(!emits(check_return_against_zero, "(( ! $? && $? > 42))"));
    }

    #[test]
    fn prop_checkReturnAgainstZero14() {
        assert!(!emits(
            check_return_against_zero,
            "[[ -e foo || $? -eq 0 ]]"
        ));
    }

    #[test]
    fn prop_checkReturnAgainstZero15() {
        assert!(!emits(check_return_against_zero, "(( $?, n=1 ))"));
    }

    #[test]
    fn prop_checkReturnAgainstZero16() {
        assert!(!emits(check_return_against_zero, "(( $? || $? == 4 ))"));
    }

    #[test]
    fn prop_checkReturnAgainstZero17() {
        assert!(!emits(check_return_against_zero, "(( $? + 0 ))"));
    }

    #[test]
    fn prop_checkReturnAgainstZero18() {
        assert!(!emits(
            check_return_against_zero,
            "f() { if [ $? -eq 0 ]; then :; fi; }"
        ));
    }

    #[test]
    fn prop_checkReturnAgainstZero19() {
        assert!(!emits(
            check_return_against_zero,
            "f() ( [ $? -eq 0 ] || exit 42; )"
        ));
    }

    #[test]
    fn prop_checkReturnAgainstZero20() {
        assert!(emits(
            check_return_against_zero,
            "f() { if :; then x; [ $? -eq 0 ] && exit; fi; }"
        ));
    }

    #[test]
    fn prop_checkReturnAgainstZero21() {
        assert!(emits(check_return_against_zero, "(( ( $? ) ))"));
    }

    #[test]
    fn prop_checkReturnAgainstZero22() {
        assert!(emits(check_return_against_zero, "[[ ( $? -eq 0 ) ]]"));
    }
}
