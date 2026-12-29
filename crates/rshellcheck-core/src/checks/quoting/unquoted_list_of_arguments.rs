//! `$*` and `$@` without quotes.
//!
//! SC2048, SC2068

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::expansions::get_braced_modifier;
use crate::facts::expansions::is_quoted_alternative_reference;
use crate::facts::words::is_strictly_quote_free;
use crate::script::literals::is_array_expansion;
use crate::script::literals::oversimplify;
use crate::script::names::is_variable_char;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_dollar_star(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_NormalWord(parts) = &*t.inner {
        if parts.len() != 1 {
            return;
        }
        if let InnerToken::T_DollarBraced { op, .. } = &*parts[0].inner {
            if is_strictly_quote_free(params, t) {
                return;
            }
            let id = parts[0].id();
            let s = oversimplify(op).concat();
            if s.starts_with('*') {
                warn(
                    out,
                    id,
                    2048,
                    "Use \"$@\" (with quotes) to prevent whitespace problems.",
                );
            }
            let head = s.chars().next().unwrap_or('!');
            if get_braced_modifier(params.dialect, &s).starts_with("[*]")
                && is_variable_char(params.dialect, head)
            {
                warn(
                    out,
                    id,
                    2048,
                    "Use \"${array[@]}\" (with quotes) to prevent whitespace problems.",
                );
            }
        }
    }
}

pub fn check_unquoted_dollar_at(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_NormalWord(parts) = &*t.inner {
        if is_strictly_quote_free(params, t) {
            return;
        }
        if let Some(x) = parts.iter().find(|p| is_array_expansion(p))
            && !is_quoted_alternative_reference(params.dialect, x)
        {
            err(
                out,
                x.id(),
                2068,
                "Double quote array expansions to avoid re-splitting elements.",
            );
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_dollar_star;
    use super::check_unquoted_dollar_at;
    use crate::test_support::emits;

    #[test]
    fn prop_checkDollarStar() {
        assert!(emits(check_dollar_star, "for f in $*; do ..; done"));
    }

    #[test]
    fn prop_checkDollarStar2() {
        assert!(!emits(check_dollar_star, "a=$*"));
    }

    #[test]
    fn prop_checkDollarStar3() {
        assert!(!emits(check_dollar_star, "[[ $* = 'a b' ]]"));
    }

    #[test]
    fn prop_checkDollarStar4() {
        assert!(emits(check_dollar_star, "for f in ${var[*]}; do ..; done"));
    }

    #[test]
    fn prop_checkDollarStar5() {
        assert!(emits(check_dollar_star, "ls ${*//foo/bar}"));
    }

    #[test]
    fn prop_checkDollarStar6() {
        assert!(emits(check_dollar_star, "ls ${var[*]%%.*}"));
    }

    #[test]
    fn prop_checkDollarStar7() {
        assert!(emits(check_dollar_star, "ls ${*}"));
    }

    #[test]
    fn prop_checkDollarStar8() {
        assert!(!emits(check_dollar_star, "ls ${#*}"));
    }

    #[test]
    fn prop_checkDollarStar9() {
        assert!(emits(check_dollar_star, "ls ${arr[*]}"));
    }

    #[test]
    fn prop_checkDollarStar10() {
        assert!(!emits(check_dollar_star, "ls ${#arr[*]}"));
    }

    #[test]
    fn prop_checkUnquotedDollarAt() {
        assert!(emits(check_unquoted_dollar_at, "ls $@"));
    }

    #[test]
    fn prop_checkUnquotedDollarAt1() {
        assert!(!emits(check_unquoted_dollar_at, "ls ${#@}"));
    }

    #[test]
    fn prop_checkUnquotedDollarAt2() {
        assert!(emits(check_unquoted_dollar_at, "ls ${foo[@]}"));
    }

    #[test]
    fn prop_checkUnquotedDollarAt3() {
        assert!(!emits(check_unquoted_dollar_at, "ls ${#foo[@]}"));
    }

    #[test]
    fn prop_checkUnquotedDollarAt4() {
        assert!(!emits(check_unquoted_dollar_at, "ls \"$@\""));
    }

    #[test]
    fn prop_checkUnquotedDollarAt5() {
        assert!(!emits(check_unquoted_dollar_at, "ls ${foo/@/ at }"));
    }

    #[test]
    fn prop_checkUnquotedDollarAt6() {
        assert!(!emits(check_unquoted_dollar_at, "a=$@"));
    }

    #[test]
    fn prop_checkUnquotedDollarAt7() {
        assert!(emits(
            check_unquoted_dollar_at,
            "for f in ${var[@]}; do true; done"
        ));
    }

    #[test]
    fn prop_checkUnquotedDollarAt8() {
        assert!(!emits(
            check_unquoted_dollar_at,
            "echo \"${args[@]:+${args[@]}}\""
        ));
    }

    #[test]
    fn prop_checkUnquotedDollarAt9() {
        assert!(!emits(
            check_unquoted_dollar_at,
            "echo ${args[@]:+\"${args[@]}\"}"
        ));
    }

    #[test]
    fn prop_checkUnquotedDollarAt10() {
        assert!(!emits(check_unquoted_dollar_at, "echo ${@+\"$@\"}"));
    }
}
