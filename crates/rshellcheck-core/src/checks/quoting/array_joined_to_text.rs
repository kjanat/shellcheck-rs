//! An array in a place for one word.
//!
//! SC2124, SC2125, SC2145

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::words::is_quote_free;
use crate::facts::words::will_become_multiple_args;
use crate::facts::words::will_concat_in_assignment;
use crate::script::literals::get_word_parts;
use crate::script::literals::is_array_expansion;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_array_as_string(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_Assignment { value, .. } = &*t.inner {
        if will_concat_in_assignment(value) {
            warn(
                out,
                value.id(),
                2124,
                "Assigning an array to a string! Assign as array, or use * instead of @ to concatenate.",
            );
        } else if will_become_multiple_args(value) {
            warn(
                out,
                value.id(),
                2125,
                "Brace expansions and globs are literal in assignments. Quote it or use an array.",
            );
        }
    }
}

pub fn check_concatenated_dollar_at(params: &Parameters, word: &Token, out: &mut Out) {
    if !matches!(&*word.inner, InnerToken::T_NormalWord(_)) {
        return;
    }
    // Escaped linefeeds can leave empty unquoted literals in the word.
    let has_content = |t: &&Token| !matches!(&*t.inner, InnerToken::T_Literal(s) if s.is_empty());
    let parts: Vec<&Token> = get_word_parts(word)
        .into_iter()
        .filter(has_content)
        .collect();
    // Guard: not quote-free AND more than one part.
    if is_quote_free(params, word) || parts.len() <= 1 {
        return;
    }
    if let Some(array) = parts.iter().find(|p| is_array_expansion(p)) {
        err(
            out,
            array.id(),
            2145,
            "Argument mixes string and array. Use * or separate argument.",
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_array_as_string;
    use super::check_concatenated_dollar_at;
    use crate::test_support::emits;

    #[test]
    fn prop_checkConcatenatedDollarAt1() {
        assert!(emits(check_concatenated_dollar_at, "echo \"foo$@\""));
    }

    #[test]
    fn prop_checkConcatenatedDollarAt2() {
        assert!(emits(check_concatenated_dollar_at, "echo ${arr[@]}lol"));
    }

    #[test]
    fn prop_checkConcatenatedDollarAt3() {
        assert!(emits(check_concatenated_dollar_at, "echo $a$@"));
    }

    #[test]
    fn prop_checkConcatenatedDollarAt4() {
        assert!(!emits(check_concatenated_dollar_at, "echo $@"));
    }

    #[test]
    fn prop_checkConcatenatedDollarAt5() {
        assert!(!emits(check_concatenated_dollar_at, "echo \"${arr[@]}\""));
    }

    #[test]
    fn prop_checkConcatenatedDollarAt6() {
        assert!(!emits(
            check_concatenated_dollar_at,
            "echo \"${@}\"\\\n    | cat\n"
        ));
    }

    #[test]
    fn prop_checkConcatenatedDollarAt7() {
        assert!(!emits(
            check_concatenated_dollar_at,
            "echo \"${arr[@]}\"\\\n    other\n"
        ));
    }

    #[test]
    fn prop_checkConcatenatedDollarAt8() {
        assert!(emits(check_concatenated_dollar_at, "echo \"$@\"''"));
    }

    #[test]
    fn prop_checkArrayAsString1() {
        assert!(emits(check_array_as_string, "a=$@"));
    }

    #[test]
    fn prop_checkArrayAsString2() {
        assert!(emits(check_array_as_string, "a=\"${arr[@]}\""));
    }

    #[test]
    fn prop_checkArrayAsString3() {
        assert!(emits(check_array_as_string, "a=*.png"));
    }

    #[test]
    fn prop_checkArrayAsString4() {
        assert!(emits(check_array_as_string, "a={1..10}"));
    }

    #[test]
    fn prop_checkArrayAsString5() {
        assert!(!emits(check_array_as_string, "a='*.gif'"));
    }

    #[test]
    fn prop_checkArrayAsString6() {
        assert!(!emits(check_array_as_string, "a=$*"));
    }

    #[test]
    fn prop_checkArrayAsString7() {
        assert!(!emits(check_array_as_string, "a=( $@ )"));
    }
}
