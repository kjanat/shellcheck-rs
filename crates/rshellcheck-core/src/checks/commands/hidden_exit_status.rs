//! A command whose failure stays unnoticed, also with `set -e`.
//!
//! SC2310, SC2311, SC2312

use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::facts::context::Parameters;
use crate::facts::errexit::WithoutErrexit;
use crate::facts::errexit::calls_without_errexit;
use crate::facts::unread_status::commands_with_a_hidden_status;
use crate::facts::unread_status::has_a_fallback;
use crate::facts::unread_status::is_part_of_a_declaration;
use crate::script::commands::get_command_basename;
use crate::script::tree::Token;

/// `checkExtraMaskedReturns` (optional: `check-extra-masked-returns`): a
/// command whose exit status is thrown away because something else's status is
/// what the shell keeps.
pub fn check_extra_masked_returns(params: &Parameters, root: &Token, out: &mut Out) {
    for t in commands_with_a_hidden_status(params, root) {
        // `time` is gone from this copy. The path helpers need the original.
        let Some(original) = params.id_map.get(&t.id()) else {
            continue;
        };
        if hardly_ever_fails(&t)
            || is_part_of_a_declaration(params, original)
            || has_a_fallback(params, original)
        {
            continue;
        }
        info(
            out,
            t.id(),
            2312,
            "Consider invoking this command separately to avoid masking its return value (or use '|| true' to ignore).",
        );
    }
}

fn hardly_ever_fails(t: &Token) -> bool {
    const HARMLESS: [&str; 6] = ["echo", "basename", "dirname", "printf", "set", "shopt"];
    get_command_basename(t).is_some_and(|b| HARMLESS.contains(&b.as_str()))
}

/// `checkSetESuppressed` (optional: `check-set-e-suppressed`): calling a
/// function where `set -e` does not apply — in a condition, or inside a command
/// substitution that does not inherit errexit.
pub fn check_set_e_suppressed(params: &Parameters, root: &Token, out: &mut Out) {
    if !params.has_set_e() {
        return;
    }
    for (call, place) in calls_without_errexit(params, root) {
        match place {
            WithoutErrexit::Condition(kind) => info(
                out,
                call,
                2310,
                &format!(
                    "This function is invoked in {kind} so set -e will be disabled. \
                     Invoke separately if failures should cause the script to exit."
                ),
            ),
            WithoutErrexit::Substitution => info(
                out,
                call,
                2311,
                "Bash implicitly disabled set -e for this function invocation because it's \
                 inside a command substitution. Add set -e; before it or enable inherit_errexit.",
            ),
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_extra_masked_returns;
    use super::check_set_e_suppressed;
    use crate::test_support::tree_emits;

    #[test]
    fn prop_checkSetESuppressed1() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed2() {
        assert!(!tree_emits(check_set_e_suppressed, "f(){ :; }; x=$(f)"));
    }

    #[test]
    fn prop_checkSetESuppressed3() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; x=$(set -e; f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed4() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; baz=$(set -e; f) || :"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed5() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; baz=$(echo \"\") || :"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed6() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; f && echo"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed7() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; f || echo"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed8() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; echo && f"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed9() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; echo || f"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed10() {
        assert!(tree_emits(check_set_e_suppressed, "set -e; f(){ :; }; ! f"));
    }

    #[test]
    fn prop_checkSetESuppressed11() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; if f; then :; fi"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed12() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; if set -e; f; then :; fi"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed13() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; while f; do :; done"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed14() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; while set -e; f; do :; done"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed15() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; until f; do :; done"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed16() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; until set -e; f; do :; done"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed17() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; g(){ :; }; g f"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed18() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; shopt -s inherit_errexit; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed19() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; set -o posix; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed20() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; set -o pipefail; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed21() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; set +o inherit_errexit; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed22() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; set -o vi; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed23() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; set -o noglob; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed24() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; shopt -s inherit_errexit; set -o pipefail; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed24B() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "builtin set -e; builtin shopt -s inherit_errexit; builtin set -o pipefail; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed25() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; shopt -u inherit_errexit; set -o pipefail; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed26() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; set -euo pipefail; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed27() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "builtin set -e; builtin set -euo pipefail; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn extra_masked_returns_harmless_wrapper_and_deliberate_masks() {
        // `isHarmlessCommand` is about the *masked* command, so `echo $(false)`
        // still reports: it is `false`'s status that is lost.
        assert!(tree_emits(check_extra_masked_returns, "echo \"$(false)\""));
        for s in [
            // `local` is SC2155's business, `|| true` is a deliberate mask.
            "local x=\"$(false)\"",
            "x=\"$(false || true)\"",
        ] {
            assert!(!tree_emits(check_extra_masked_returns, s), "{s}");
        }
    }

    #[test]
    fn prop_checkExtraMaskedReturns1() {
        assert!(tree_emits(check_extra_masked_returns, "cat < <(ls)"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns2() {
        assert!(tree_emits(check_extra_masked_returns, "read -ra arr <(ls)"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns3() {
        assert!(tree_emits(check_extra_masked_returns, "ls >(cat)"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns4() {
        assert!(tree_emits(check_extra_masked_returns, "false | true"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns5() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "set -o pipefail; false | true"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns6() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "false | true || true"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns7() {
        assert!(tree_emits(check_extra_masked_returns, "true $(false)"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns8() {
        assert!(tree_emits(check_extra_masked_returns, "x=$(false)$(true)"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns9() {
        assert!(!tree_emits(check_extra_masked_returns, "x=$(false)true"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns10() {
        assert!(tree_emits(check_extra_masked_returns, "x=`false``false`"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns11() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "x=\"$(false)$(true)\""
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns12() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "x=\"$(false)\"\"$(true)\""
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns13() {
        assert!(tree_emits(check_extra_masked_returns, "true <<<$(false)"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns14() {
        assert!(!tree_emits(check_extra_masked_returns, "echo asdf | false"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns15() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "readonly x=$(false)"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns16() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "readarray -t files < <(ls)"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns17() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "x=( $(false) false )"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns18() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "x=( $(false) $(false) )"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns19() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "x=( $(false) [4]=false )"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns20() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "x=( $(false) [4]=$(false) )"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns21() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "cat << foo\n $(false)\nfoo"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns22() {
        assert!(tree_emits(check_extra_masked_returns, "[[ $(false) ]]"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns23() {
        assert!(!tree_emits(check_extra_masked_returns, "x=$(false) y=z"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns24() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "x=$(( $(date +%s) ))"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns25() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "echo $(( $(date +%s) ))"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns26() {
        assert!(!tree_emits(check_extra_masked_returns, "x=( $(false) )"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns27() {
        assert!(tree_emits(check_extra_masked_returns, "x=$(false) false"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns28() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "x=$(false) y=$(false)"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns29() {
        assert!(!tree_emits(check_extra_masked_returns, "false < <(set -e)"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns30() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "false < <(shopt -s cdspell)"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns31() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "false < <(dirname \"${BASH_SOURCE[0]}\")"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns32() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "false < <(basename \"${BASH_SOURCE[0]}\")"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns33() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "{ false || true; } | true"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns34() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "{ false || :; } | true"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns35() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "f() { local -r x=$(false); }"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns36() {
        assert!(!tree_emits(check_extra_masked_returns, "time false"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns37() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "time $(time false)"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns38() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "x=$(time time time false) time $(time false)"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns39() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            r#"eval "$(false || echo exit 42)""#
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns40() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            r#"eval "$(git rev-parse --parseopt -- "$@" || echo exit $?)""#
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns41() {
        assert!(tree_emits(
            check_extra_masked_returns,
            r#"true "$(false || cat)""#
        ));
    }
}
