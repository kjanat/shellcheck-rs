//! `$(command > file)`, which gives no text.
//!
//! SC2327, SC2328

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::script::literals::get_literal_string;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_expansion_with_redirection(params: &Parameters, t: &Token, out: &mut Out) {
    let (InnerToken::T_DollarExpansion(list)
    | InnerToken::T_Backticked(list)
    | InnerToken::T_DollarBraceCommandExpansion { list, .. }) = &*t.inner
    else {
        return;
    };
    if list.len() == 1 {
        ewr_check(params, t.id(), &list[0], out);
    }
}

fn ewr_check(params: &Parameters, capture_id: Id, pipe: &Token, out: &mut Out) {
    if let InnerToken::T_Pipeline { commands, .. } = &*pipe.inner
        && let Some(last) = commands.last()
    {
        ewr_check_cmd(params, capture_id, last, out);
    }
}

enum EwrStep {
    Stop,
    Emit(Id, bool),
    Continue,
}

fn ewr_walk(t: &Token) -> EwrStep {
    if let InnerToken::T_FdRedirect { fd, target } = &*t.inner {
        // T_FdRedirect _ _ (T_IoDuplicate _ _ "1") -> stop
        if let InnerToken::T_IoDuplicate { num, .. } = &*target.inner
            && num == "1"
        {
            return EwrStep::Stop;
        }
        // T_FdRedirect id "1" (T_IoDuplicate _ _ _) -> stop
        if fd == "1"
            && let InnerToken::T_IoDuplicate { .. } = &*target.inner
        {
            return EwrStep::Stop;
        }
        // T_FdRedirect id "" (T_IoDuplicate _ op _) | op in [GREATAND, Greater] -> emit True
        if fd.is_empty()
            && let InnerToken::T_IoDuplicate { op, .. } = &*target.inner
            && matches!(&*op.inner, InnerToken::T_GREATAND | InnerToken::T_Greater)
        {
            return EwrStep::Emit(t.id(), true);
        }
        // T_FdRedirect id str (T_IoFile _ op file) | str in ["","1"] && op in [DGREAT, Greater]
        if (fd.is_empty() || fd == "1")
            && let InnerToken::T_IoFile { op, file } = &*target.inner
            && matches!(&*op.inner, InnerToken::T_DGREAT | InnerToken::T_Greater)
        {
            let suggest = get_literal_string(file).as_deref() != Some("/dev/null");
            return EwrStep::Emit(t.id(), suggest);
        }
    }
    EwrStep::Continue
}

fn ewr_check_cmd(_params: &Parameters, capture_id: Id, redir_cmd: &Token, out: &mut Out) {
    if let InnerToken::T_Redirecting { redirs, .. } = &*redir_cmd.inner {
        for r in redirs {
            match ewr_walk(r) {
                EwrStep::Stop => return,
                EwrStep::Emit(redir_id, suggest_tee) => {
                    warn(
                        out,
                        capture_id,
                        2327,
                        "This command substitution will be empty because the command's output gets redirected away.",
                    );
                    let msg = if suggest_tee {
                        "This redirection takes output away from the command substitution (use tee to duplicate)."
                    } else {
                        "This redirection takes output away from the command substitution."
                    };
                    err(out, redir_id, 2328, msg);
                    return;
                }
                EwrStep::Continue => {}
            }
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_expansion_with_redirection;
    use crate::test_support::emits;

    #[test]
    fn prop_checkExpansionWithRedirection1() {
        assert!(emits(check_expansion_with_redirection, "var=$(foo > bar)"));
    }

    #[test]
    fn prop_checkExpansionWithRedirection2() {
        assert!(emits(check_expansion_with_redirection, "var=`foo 1> bar`"));
    }

    #[test]
    fn prop_checkExpansionWithRedirection3() {
        assert!(emits(
            check_expansion_with_redirection,
            "var=${ foo >> bar; }"
        ));
    }

    #[test]
    fn prop_checkExpansionWithRedirection4() {
        assert!(emits(
            check_expansion_with_redirection,
            "var=$(foo | bar > baz)"
        ));
    }

    #[test]
    fn prop_checkExpansionWithRedirection5() {
        assert!(!emits(
            check_expansion_with_redirection,
            "stderr=$(foo 2>&1 > /dev/null)"
        ));
    }

    #[test]
    fn prop_checkExpansionWithRedirection6() {
        assert!(!emits(
            check_expansion_with_redirection,
            "var=$(foo; bar > baz)"
        ));
    }

    #[test]
    fn prop_checkExpansionWithRedirection7() {
        assert!(!emits(
            check_expansion_with_redirection,
            "var=$(foo > bar; baz)"
        ));
    }

    #[test]
    fn prop_checkExpansionWithRedirection8() {
        assert!(!emits(check_expansion_with_redirection, "var=$(cat <&3)"));
    }
}
