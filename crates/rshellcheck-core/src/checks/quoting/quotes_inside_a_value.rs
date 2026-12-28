//! Quotes in the value of a variable, which the shell does not read as quotes.
//!
//! SC2089, SC2090

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::places::is_param_to;
use crate::facts::variables::DataSource;
use crate::facts::variables::DataType;
use crate::facts::variables::StackData;
use crate::facts::words::is_quote_free;
use crate::regex_lib::mk_regex;
use crate::script::literals::oversimplify;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::feature::Feature;
use std::collections::HashMap;
use std::sync::LazyLock;

pub fn check_quotes_in_literals(params: &Parameters, _root: &Token, out: &mut Out) {
    let suggestion = if params.dialect.has(Feature::Arrays) {
        "Use an array."
    } else {
        "Rewrite using set/\"$@\" or functions."
    };
    let mut quote_map: HashMap<String, Id> = HashMap::new();

    for sd in &params.variable_flow {
        match sd {
            // writeF _ _ name (DataString (SourceFrom values))
            StackData::Assignment(
                _base,
                _place,
                name,
                DataType::DataString(DataSource::SourceFrom(values)),
            ) => {
                let quoted = values.iter().find_map(|v| for_token(&quote_map, v));
                match quoted {
                    Some(x) => {
                        quote_map.insert(name.clone(), x);
                    }
                    None => {
                        quote_map.remove(name);
                    }
                }
            }
            // writeF _ _ _ _ = return []  (no state change)
            StackData::Assignment(..) | StackData::StackScope(_) | StackData::StackScopeEnd => {}
            // readF _ expr name
            StackData::Reference(_base, expr, name) => {
                if let Some(&j) = quote_map.get(name)
                    && !is_param_to(params, "eval", expr)
                    && !is_quote_free(params, expr)
                    && !squashes_quotes(expr)
                {
                    warn(
                        out,
                        j,
                        2089,
                        &format!("Quotes/backslashes will be treated literally. {suggestion}"),
                    );
                    warn(
                        out,
                        expr.id(),
                        2090,
                        "Quotes/backslashes in this variable will not be respected.",
                    );
                }
            }
        }
    }
}

/// `containsQuotes`.
fn contains_quotes(s: &str) -> bool {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| mk_regex("\"|([/= ]|^)'|'( |$)|\\\\ "));
    RE.is_match(s)
}

/// `forToken quoteMap t`.
fn for_token(map: &HashMap<String, Id>, t: &Token) -> Option<Id> {
    // `msum (map (forToken quoteMap) tokens)`. The answer comes from the first
    // part that finds anything, depth-first and left to right.
    let mut pending = vec![t];
    while let Some(t) = pending.pop() {
        let found = match &*t.inner {
            // skip getBracedReference here to avoid false positives on PE
            InnerToken::T_DollarBraced { op, .. } => map.get(&oversimplify(op).concat()).copied(),
            InnerToken::T_DoubleQuoted(tokens) | InnerToken::T_NormalWord(tokens) => {
                pending.extend(tokens.iter().rev());
                None
            }
            _ => contains_quotes(&oversimplify(t).concat()).then(|| t.id()),
        };
        if found.is_some() {
            return found;
        }
    }
    None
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
