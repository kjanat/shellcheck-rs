//! `[ -n $x ]`, which is true without a value.
//!
//! SC2070

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::facts::context::Parameters;
use crate::facts::words::will_split;
use crate::script::literals::get_word_parts;
use crate::script::literals::is_array_expansion;
use crate::script::tree::ConditionType;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_unquoted_n(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::TC_Unary { typ, op, token } = &*t.inner
        && *typ == ConditionType::SingleBracket
        && op == "-n"
        && will_split(token)
        && !get_word_parts(token).iter().any(|p| is_array_expansion(p))
    {
        err(
            out,
            token.id(),
            2070,
            "-n doesn't work with unquoted arguments. Quote or use [[ ]].",
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_unquoted_n;
    use crate::test_support::emits;

    #[test]
    fn prop_checkUnquotedN() {
        assert!(emits(check_unquoted_n, "if [ -n $foo ]; then echo cow; fi"));
    }

    #[test]
    fn prop_checkUnquotedN2() {
        assert!(emits(check_unquoted_n, "[ -n $cow ]"));
    }

    #[test]
    fn prop_checkUnquotedN3() {
        assert!(!emits(check_unquoted_n, "[[ -n $foo ]] && echo cow"));
    }

    #[test]
    fn prop_checkUnquotedN4() {
        assert!(emits(check_unquoted_n, "[ -n $cow -o -t 1 ]"));
    }

    #[test]
    fn prop_checkUnquotedN5() {
        assert!(!emits(check_unquoted_n, "[ -n \"$@\" ]"));
    }
}
