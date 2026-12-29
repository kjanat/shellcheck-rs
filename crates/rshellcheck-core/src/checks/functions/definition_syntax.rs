//! The word `function` in a definition.
//!
//! SC2111, SC2112, SC2113

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::feature::Feature;

pub fn check_function_declarations(params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_Function {
        keyword, parens, ..
    } = &*t.inner
    else {
        return;
    };
    let has_keyword = *keyword;
    let has_parens = *parens;
    let id = t.id();
    let dialect = params.dialect;
    if !has_keyword || has_parens && dialect.has(Feature::FunctionKeywordWithParentheses) {
        return;
    }
    match (dialect.has(Feature::FunctionKeyword), has_parens) {
        (true, false) => {}
        (true, true) => err(
            out,
            id,
            2111,
            &format!(
                "{} does not allow 'function' keyword and '()' at the same time.",
                dialect.name()
            ),
        ),
        (false, true) => warn(
            out,
            id,
            2112,
            "'function' keyword is non-standard. Delete it.",
        ),
        (false, false) => warn(
            out,
            id,
            2113,
            "'function' keyword is non-standard. Use 'foo()' instead of 'function foo'.",
        ),
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_function_declarations;
    use crate::test_support::emits;

    #[test]
    fn prop_checkFunctionDeclarations1() {
        assert!(emits(
            check_function_declarations,
            "#!/bin/ksh\nfunction foo() { command foo --lol \"$@\"; }"
        ));
    }

    #[test]
    fn prop_checkFunctionDeclarations2() {
        assert!(emits(
            check_function_declarations,
            "#!/bin/dash\nfunction foo { lol; }"
        ));
    }

    #[test]
    fn prop_checkFunctionDeclarations3() {
        assert!(!emits(check_function_declarations, "foo() { echo bar; }"));
    }
}
