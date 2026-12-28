//! A brace expansion that the shell leaves as it is.
//!
//! SC2051, SC2175

use crate::checks::finding::Out;
use crate::checks::finding::style;
use crate::checks::finding::warn;
use crate::checks::registry::ForShell;
use crate::facts::context::Parameters;
use crate::facts::places::get_closest_command;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::feature::Feature;

/// The shells with `{1..3}` that take no variable in it: ksh93 and zsh do.
pub fn check_brace_expansion_vars() -> ForShell {
    ForShell::new(
        |shell| shell.has(Feature::BraceRanges) && !shell.has(Feature::VariablesInABraceRange),
        brace_expansion_vars,
    )
}

fn brace_expansion_vars(p: &Parameters, t: &Token, out: &mut Out) {
    brace_expansion_vars_where(p, t, out, |list, element| {
        list.len() == 1 || has_range_with_an_expansion(element)
    });
}

/// Whether an element of a list in braces has an expansion next to a `..`.
#[must_use]
pub fn has_range_with_an_expansion(element: &Token) -> bool {
    let s = brace_element_to_string(element, EXPANSION);
    s.contains("\0..") || s.contains("..\0")
}

/// SC2051 and SC2175 for the elements of `t` that `is_reported` picks.
pub fn brace_expansion_vars_where(
    p: &Parameters,
    t: &Token,
    out: &mut Out,
    is_reported: impl Fn(&[Token], &Token) -> bool,
) {
    if let InnerToken::T_BraceExpansion(list) = &*t.inner {
        let id = t.id();
        for element in list {
            let s = brace_element_to_string(element, "$");
            if (s.contains("$..") || s.contains("..$")) && is_reported(list, element) {
                if is_evaled(p, element) {
                    style(
                        out,
                        id,
                        2175,
                        "Quote this invalid brace expansion since it should be passed literally to eval.",
                    );
                } else {
                    warn(
                        out,
                        id,
                        2051,
                        "Bash doesn't support variables in brace range expansions.",
                    );
                }
            }
        }
    }
}

/// What stands for an expansion where a `$` in the text must not look like one.
const EXPANSION: &str = "\0";

/// `toString`: `getLiteralStringExt literalExt` where `literalExt` yields `expansion`, "$" in
/// ShellCheck, for `$`-expansions and "-" for anything else non-literal.
fn brace_element_to_string(t: &Token, expansion: &str) -> String {
    use InnerToken::T_DollarArithmetic;
    use InnerToken::T_DollarBraced;
    use InnerToken::T_DollarExpansion;
    crate::script::literals::get_literal_string_ext(t, &|part| {
        Some(match part {
            T_DollarBraced { .. } | T_DollarExpansion(_) | T_DollarArithmetic(_) => {
                expansion.to_string()
            }
            _ => "-".to_string(),
        })
    })
    .unwrap_or_default()
}

/// `isEvaled`: the closest enclosing command is an unqualified `eval`.
fn is_evaled(p: &Parameters, t: &Token) -> bool {
    get_closest_command(p, t).is_some_and(|cmd| {
        crate::script::commands::get_command_name(cmd).as_deref() == Some("eval")
    })
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::brace_expansion_vars;
    use crate::test_support::emits_for_sh;

    #[test]
    fn prop_checkBraceExpansionVars1() {
        assert!(emits_for_sh(brace_expansion_vars, "echo {1..$n}"));
    }

    #[test]
    fn prop_checkBraceExpansionVars2() {
        assert!(!emits_for_sh(brace_expansion_vars, "echo {1,3,$n}"));
    }

    #[test]
    fn prop_checkBraceExpansionVars3() {
        assert!(emits_for_sh(
            brace_expansion_vars,
            "eval echo DSC{0001..$n}.jpg"
        ));
    }

    /// Bash prints the `$` in each of the first list, and makes no range of the text around it.
    #[test]
    fn a_dollar_that_is_text_in_a_brace_list_is_no_variable_in_a_range() {
        for script in [
            "echo {a,'$..2'}",
            "echo {a,1..'$'}",
            "echo {a,\\$..2}",
            "echo {a,$..2}",
            "echo {a,\"\\$..2\"}",
            "echo {a,$'$..2'}",
            "eval echo {a,'$..2'}",
        ] {
            assert!(!emits_for_sh(brace_expansion_vars, script), "{script}");
        }
        for script in [
            "echo {a,1..$n}",
            "echo {a,\"$n\"..2}",
            "echo {'$..2',1..$n}",
        ] {
            assert!(emits_for_sh(brace_expansion_vars, script), "{script}");
        }
    }

    #[test]
    fn prop_checkBraceExpansionVars4() {
        assert!(emits_for_sh(brace_expansion_vars, "echo {$i..100}"));
    }
}
