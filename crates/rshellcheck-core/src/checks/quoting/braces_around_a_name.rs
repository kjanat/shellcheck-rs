//! `$x` without braces, for who wants them everywhere.
//!
//! SC2250

use crate::checks::finding::Out;
use crate::checks::finding::fix_with;
use crate::checks::finding::replace_end;
use crate::checks::finding::replace_start;
use crate::checks::finding::style_with_fix;
use crate::facts::context::Parameters;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// `unbracedVariables`: the names that never need braces -- the special
/// variables, and the single-digit positionals.
fn is_unbraced_variable(name: &str) -> bool {
    crate::shells::known_variables::is_special_variable_without_spaces(name)
        || name == "@"
        || name == "*"
        || (name.len() == 1 && name.chars().all(|c| c.is_ascii_digit()))
}

/// `checkVariableBraces` (optional: `require-variable-braces`).
pub fn check_variable_braces(params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_DollarBraced { braced: false, op } = &*t.inner else {
        return;
    };
    let name = crate::facts::expansions::get_braced_reference(
        params.dialect,
        &crate::script::literals::oversimplify(op).concat(),
    );
    if is_unbraced_variable(&name)
        || crate::checks::quoting::unquoted_variable::quotes_may_conflict_with_sc2281(params, t)
    {
        return;
    }
    let fix = fix_with(vec![
        replace_start(params, t.id(), 1, "${"),
        replace_end(params, t.id(), 0, "}"),
    ]);
    style_with_fix(
        out,
        t.id(),
        2250,
        "Prefer putting braces around variable references even when not strictly required.",
        fix,
    );
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_variable_braces;
    use crate::test_support::emits;

    #[test]
    fn prop_CheckVariableBraces1() {
        assert!(emits(check_variable_braces, "a='123'; echo $a"));
    }

    #[test]
    fn prop_CheckVariableBraces2() {
        assert!(!emits(check_variable_braces, "a='123'; echo ${a}"));
    }

    #[test]
    fn prop_CheckVariableBraces3() {
        assert!(!emits(
            check_variable_braces,
            "#shellcheck disable=SC2016\necho '$a'"
        ));
    }

    #[test]
    fn prop_CheckVariableBraces4() {
        assert!(!emits(check_variable_braces, "echo $* $1"));
    }

    #[test]
    fn prop_CheckVariableBraces5() {
        assert!(!emits(check_variable_braces, "$foo=42"));
    }
}
