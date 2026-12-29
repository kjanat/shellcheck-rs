//! Quotes in the value of a variable, which the shell does not read as quotes.
//!
//! SC2089, SC2090

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::places::is_param_to;
use crate::facts::quotes_in_values::references_to_quotes;
use crate::facts::words::is_quote_free;
use crate::script::literals::oversimplify;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::feature::Feature;

pub fn check_quotes_in_literals(params: &Parameters, _root: &Token, out: &mut Out) {
    let suggestion = if params.dialect.has(Feature::Arrays) {
        "Use an array."
    } else {
        "Rewrite using set/\"$@\" or functions."
    };
    for (quotes, reference) in references_to_quotes(params) {
        if is_param_to(params, "eval", reference)
            || is_quote_free(params, reference)
            || squashes_quotes(reference)
        {
            continue;
        }
        warn(
            out,
            quotes,
            2089,
            &format!("Quotes/backslashes will be treated literally. {suggestion}"),
        );
        warn(
            out,
            reference.id(),
            2090,
            "Quotes/backslashes in this variable will not be respected.",
        );
    }
}

/// `squashesQuotes t`: a `${#...}` length reference.
fn squashes_quotes(t: &Token) -> bool {
    if let InnerToken::T_DollarBraced { op, .. } = &*t.inner {
        oversimplify(op).concat().starts_with('#')
    } else {
        false
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_quotes_in_literals;
    use crate::test_support::tree_emits;

    #[test]
    fn prop_checkQuotesInLiterals1() {
        assert!(tree_emits(
            check_quotes_in_literals,
            "param='--foo=\"bar\"'; app $param"
        ));
    }

    #[test]
    fn prop_checkQuotesInLiterals1a() {
        assert!(tree_emits(
            check_quotes_in_literals,
            "param=\"--foo='lolbar'\"; app $param"
        ));
    }

    #[test]
    fn prop_checkQuotesInLiterals2() {
        assert!(!tree_emits(
            check_quotes_in_literals,
            "param='--foo=\"bar\"'; app \"$param\""
        ));
    }

    #[test]
    fn prop_checkQuotesInLiterals3() {
        assert!(!tree_emits(
            check_quotes_in_literals,
            "param=('--foo='); app \"${param[@]}\""
        ));
    }

    #[test]
    fn prop_checkQuotesInLiterals4() {
        assert!(!tree_emits(
            check_quotes_in_literals,
            "param=\"don't bother with this one\"; app $param"
        ));
    }

    #[test]
    fn prop_checkQuotesInLiterals5() {
        assert!(!tree_emits(
            check_quotes_in_literals,
            "param=\"--foo='lolbar'\"; eval app $param"
        ));
    }

    #[test]
    fn prop_checkQuotesInLiterals6() {
        assert!(tree_emits(
            check_quotes_in_literals,
            "param='my\\ file'; cmd=\"rm $param\"; $cmd"
        ));
    }

    #[test]
    fn prop_checkQuotesInLiterals6a() {
        assert!(!tree_emits(
            check_quotes_in_literals,
            "param='my\\ file'; cmd=\"rm ${#param}\"; $cmd"
        ));
    }

    #[test]
    fn prop_checkQuotesInLiterals7() {
        assert!(tree_emits(
            check_quotes_in_literals,
            "param='my\\ file'; rm $param"
        ));
    }

    #[test]
    fn prop_checkQuotesInLiterals8() {
        assert!(tree_emits(
            check_quotes_in_literals,
            "param=\"/foo/'bar baz'/etc\"; rm $param"
        ));
    }

    #[test]
    fn prop_checkQuotesInLiterals9() {
        assert!(!tree_emits(
            check_quotes_in_literals,
            "param=\"/foo/'bar baz'/etc\"; rm ${#param}"
        ));
    }
}
