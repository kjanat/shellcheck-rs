//! `${..}` that the shell can't expand.
//!
//! SC2082, SC2296, SC2297, SC2298, SC2299, SC2300, SC2301

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::facts::context::Parameters;
use crate::facts::expansions::is_unmodified_parameter_expansion;
use crate::script::literals::e4m;
use crate::script::literals::is_command_substitution;
use crate::script::names::is_special_variable_char;
use crate::script::names::is_variable_char;
use crate::script::names::is_variable_name;
use crate::script::names::is_variable_start_char;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;

pub fn check_bad_parameter_substitution(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_DollarBraced { op, .. } = &*t.inner
        && let InnerToken::T_NormalWord(contents) = &*op.inner
        && let Some(first) = contents.first()
    {
        if bps_is_indirection(params.dialect, contents) {
            err(
                out,
                t.id(),
                2082,
                "To expand via indirection, use arrays, ${!name} or (for sh only) eval.",
            );
        } else {
            bps_check_first(params.dialect, first, out);
        }
    }
}

fn bps_is_indirection_part(dialect: Dialect, t: &Token) -> Option<bool> {
    match &*t.inner {
        InnerToken::T_DollarExpansion(_)
        | InnerToken::T_Backticked(_)
        | InnerToken::T_DollarBraced { .. }
        | InnerToken::T_DollarArithmetic(_) => Some(true),
        InnerToken::T_Literal(s) => {
            if s.chars().all(|c| is_variable_char(dialect, c)) {
                None
            } else {
                Some(false)
            }
        }
        _ => Some(false),
    }
}

pub fn bps_is_indirection(dialect: Dialect, vars: &[Token]) -> bool {
    let list: Vec<bool> = vars
        .iter()
        .filter_map(|part| bps_is_indirection_part(dialect, part))
        .collect();
    !list.is_empty() && list.iter().all(|&b| b)
}

fn bps_is_variable(dialect: Dialect, str: &str) -> bool {
    let chars: Vec<char> = str.chars().collect();
    if chars.len() == 1 {
        let c = chars[0];
        is_variable_start_char(dialect, c) || is_special_variable_char(c) || c.is_ascii_digit()
    } else {
        is_variable_name(dialect, str)
    }
}

fn bps_name(t: &Token) -> &'static str {
    match &*t.inner {
        InnerToken::T_SingleQuoted(_) | InnerToken::T_DoubleQuoted(_) => "quotes",
        _ => "syntax",
    }
}

fn bps_check_first(dialect: Dialect, first: &Token, out: &mut Out) {
    match &*first.inner {
        // One without text comes from a line continuation.
        InnerToken::T_Literal(s) if !s.is_empty() => {
            if let Some(c) = s.chars().next()
                && !(is_variable_char(dialect, c) || is_special_variable_char(c))
            {
                err(
                    out,
                    first.id(),
                    2296,
                    &format!(
                        "Parameter expansions can't start with {}. Double check syntax.",
                        e4m(&c.to_string())
                    ),
                );
            }
        }
        InnerToken::T_ParamSubSpecialChar(_) => {}
        InnerToken::T_DoubleQuoted(list)
            if list.len() == 1
                && matches!(&*list[0].inner, InnerToken::T_Literal(s) if bps_is_variable(dialect, s)) =>
        {
            err(
                out,
                first.id(),
                2297,
                "Double quotes must be outside ${}: ${\"invalid\"} vs \"${valid}\".",
            );
        }
        InnerToken::T_DollarBraced { braced, .. }
            if is_unmodified_parameter_expansion(dialect, first) =>
        {
            let msg = if *braced {
                "${${x}} is invalid. For expansion, use ${x}. For indirection, use arrays, ${!x} or (for sh) eval."
            } else {
                "${$x} is invalid. For expansion, use ${x}. For indirection, use arrays, ${!x} or (for sh) eval."
            };
            err(out, first.id(), 2298, msg);
        }
        InnerToken::T_DollarBraced { .. } => {
            err(
                out,
                first.id(),
                2299,
                "Parameter expansions can't be nested. Use temporary variables.",
            );
        }
        _ if is_command_substitution(first) => {
            err(
                out,
                first.id(),
                2300,
                "Parameter expansion can't be applied to command substitutions. Use temporary variables.",
            );
        }
        _ => {
            err(
                out,
                first.id(),
                2301,
                &format!(
                    "Parameter expansion starts with unexpected {}. Double check syntax.",
                    bps_name(first)
                ),
            );
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_bad_parameter_substitution;
    use crate::test_support::emits;
    use crate::test_support::message_of;

    /// `e4m` escapes the character that SC2296 quotes.
    #[test]
    fn sc2296_escapes_its_character() {
        assert_eq!(
            message_of("${\\v}", 2296),
            "Parameter expansions can't start with \\\\. Double check syntax."
        );
    }

    #[test]
    fn a_parameter_expansion_starts_with_nothing_but_a_line_continuation() {
        for start in ["\\\n", "\\\r\n"] {
            assert_eq!(
                message_of(&format!("${{{start}\"bar\"}}"), 2301),
                "Parameter expansion starts with unexpected syntax. Double check syntax."
            );
        }
    }

    // SC2010 — ls | grep

    #[test]
    fn prop_checkBadParameterSubstitution1() {
        assert!(emits(check_bad_parameter_substitution, "${foo$n}"));
    }

    #[test]
    fn prop_checkBadParameterSubstitution2() {
        assert!(!emits(check_bad_parameter_substitution, "${foo//$n/lol}"));
    }

    #[test]
    fn prop_checkBadParameterSubstitution3() {
        assert!(emits(check_bad_parameter_substitution, "${$#}"));
    }

    #[test]
    fn prop_checkBadParameterSubstitution4() {
        assert!(emits(
            check_bad_parameter_substitution,
            "${var${n}_$((i%2))}"
        ));
    }

    #[test]
    fn prop_checkBadParameterSubstitution5() {
        assert!(!emits(check_bad_parameter_substitution, "${bar}"));
    }

    #[test]
    fn prop_checkBadParameterSubstitution6() {
        assert!(emits(check_bad_parameter_substitution, "${\"bar\"}"));
    }

    #[test]
    fn prop_checkBadParameterSubstitution7() {
        assert!(emits(check_bad_parameter_substitution, "${{var}"));
    }

    #[test]
    fn prop_checkBadParameterSubstitution8() {
        assert!(emits(check_bad_parameter_substitution, "${$(x)//x/y}"));
    }

    #[test]
    fn prop_checkBadParameterSubstitution9() {
        assert!(!emits(
            check_bad_parameter_substitution,
            "$# ${#} $! ${!} ${!#} ${#!}"
        ));
    }

    #[test]
    fn prop_checkBadParameterSubstitution10() {
        assert!(emits(check_bad_parameter_substitution, "${'foo'}"));
    }

    #[test]
    fn prop_checkBadParameterSubstitution11() {
        assert!(emits(check_bad_parameter_substitution, "${${x%.*}##*/}"));
    }
}
