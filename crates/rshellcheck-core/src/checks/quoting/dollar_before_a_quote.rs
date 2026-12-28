//! `$"(command)"` and `$"name"`, where the `$` belongs inside.
//!
//! SC2247, SC2256

use crate::checks::finding::Out;
use crate::checks::finding::fix_with;
use crate::checks::finding::replace_start;
use crate::checks::finding::warn_with_fix;
use crate::facts::context::Parameters;
use crate::facts::variables::StackData;
use crate::script::names::is_variable_char;
use crate::script::names::is_variable_name;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_dollar_quote_paren(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_DollarDoubleQuoted(list) = &*t.inner
        && let Some(first) = list.first()
        && let InnerToken::T_Literal(s) = &*first.inner
        && let Some(c) = s.chars().next()
        && (c == '(' || c == '{')
    {
        let fix = fix_with(vec![replace_start(params, t.id(), 2, "\"$")]);
        warn_with_fix(
            out,
            t.id(),
            2247,
            "Flip leading $ and \" if this should be a quoted substitution.",
            fix,
        );
    }
}

pub fn check_translated_string_variable(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_DollarDoubleQuoted(list) = &*t.inner
        && list.len() == 1
        && let InnerToken::T_Literal(s) = &*list[0].inner
        && s.chars().all(|c| is_variable_char(params.dialect, c))
        && translated_assignments(params).contains(s)
    {
        let fix = fix_with(vec![replace_start(params, t.id(), 2, "\"$")]);
        warn_with_fix(
            out,
            t.id(),
            2256,
            "This translated string is the name of a variable. Flip leading $ and \" if this should be a quoted substitution.",
            fix,
        );
    }
}

fn translated_assignments(params: &Parameters) -> std::collections::HashSet<String> {
    let mut set = std::collections::HashSet::new();
    for sd in &params.variable_flow {
        if let StackData::Assignment(_, _, name, _) = sd
            && is_variable_name(params.dialect, name)
        {
            set.insert(name.clone());
        }
    }
    set
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_dollar_quote_paren;
    use super::check_translated_string_variable;
    use crate::test_support::emits;

    #[test]
    fn prop_checkDollarQuoteParen1() {
        assert!(emits(check_dollar_quote_paren, "$\"(foo)\""));
    }

    #[test]
    fn prop_checkDollarQuoteParen2() {
        assert!(emits(check_dollar_quote_paren, "$\"{foo}\""));
    }

    #[test]
    fn prop_checkDollarQuoteParen3() {
        assert!(!emits(check_dollar_quote_paren, "\"$(foo)\""));
    }

    #[test]
    fn prop_checkDollarQuoteParen4() {
        assert!(!emits(check_dollar_quote_paren, "$\"..\""));
    }

    #[test]
    fn prop_checkTranslatedStringVariable1() {
        assert!(emits(
            check_translated_string_variable,
            "foo_bar2=val; $\"foo_bar2\""
        ));
    }

    #[test]
    fn prop_checkTranslatedStringVariable2() {
        assert!(!emits(check_translated_string_variable, "$\"foo_bar2\""));
    }

    #[test]
    fn prop_checkTranslatedStringVariable3() {
        assert!(!emits(check_translated_string_variable, "$\"..\""));
    }

    #[test]
    fn prop_checkTranslatedStringVariable4() {
        assert!(!emits(
            check_translated_string_variable,
            "var=val; $\"$var\""
        ));
    }

    #[test]
    fn prop_checkTranslatedStringVariable5() {
        assert!(!emits(
            check_translated_string_variable,
            "foo=var; bar=val2; $\"foo bar\""
        ));
    }
}
