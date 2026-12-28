//! The notation of a test that the user asked for.
//!
//! SC2243, SC2244, SC2292, SC2338

use crate::Dialect;
use crate::checks::finding::Out;
use crate::checks::finding::fix_with;
use crate::checks::finding::replace_end;
use crate::checks::finding::replace_start;
use crate::checks::finding::style;
use crate::checks::finding::style_with_fix;
use crate::facts::context::Parameters;
use crate::facts::words::is_constant;
use crate::script::literals::get_word_parts;
use crate::script::literals::is_command_substitution;
use crate::script::tree::ConditionType;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// `checkRequireDoubleBracket` (optional: `require-double-brackets`): a tree
/// check, since it does nothing at all outside the shells that have `[[ ]]`.
pub fn check_require_double_bracket(params: &Parameters, root: &Token, out: &mut Out) {
    // `isSimple`: operators like `<` and `-o` are not tagged well enough to
    // rewrite, so only the straightforward conditions get a fix.
    fn is_simple(mut t: &Token) -> bool {
        while let InnerToken::T_Condition { token, .. } = &*t.inner {
            t = token;
        }
        match &*t.inner {
            InnerToken::TC_Binary { op, .. } => !op.contains(['<', '>']),
            InnerToken::TC_Unary { .. } | InnerToken::TC_Nullary { .. } => true,
            _ => false,
        }
    }
    if !params.dialect.has_double_brackets() {
        return;
    }
    root.visit_preorder(&mut |t: &Token| {
        if let InnerToken::T_Condition {
            typ: ConditionType::SingleBracket,
            close,
            ..
        } = &*t.inner
        {
            let fix = if is_simple(t) {
                let mut replacements = vec![replace_start(params, t.id(), 0, "[")];
                // Don't add another ] if it was (wrongly) closed with ]] already
                if *close != ConditionType::DoubleBracket {
                    replacements.push(replace_end(params, t.id(), 0, "]"));
                }
                fix_with(replacements)
            } else {
                fix_with(Vec::new())
            };
            style_with_fix(
                out,
                t.id(),
                2292,
                "Prefer [[ ]] over [ ] for tests in Bash/Ksh/Busybox.",
                fix,
            );
        }
    });
}

/// `checkRequireDoubleEquals` (optional: `require-double-equals`): a tree
/// check, since it does nothing at all outside Bash.
pub fn check_require_double_equals(params: &Parameters, root: &Token, out: &mut Out) {
    if !matches!(
        params.dialect,
        Dialect::Bash | Dialect::Osh | Dialect::Brush
    ) {
        return;
    }
    root.visit_preorder(&mut |t: &Token| {
        if let InnerToken::TC_Binary { op, .. } = &*t.inner
            && op == "="
        {
            style(
                out,
                t.id(),
                2338,
                "Prefer == over = for string comparisons in Bash tests.",
            );
        }
    });
}

/// `checkNullaryExpansionTest` (optional: `avoid-nullary-conditions`).
pub fn check_nullary_expansion_test(params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::TC_Nullary { token: word, .. } = &*t.inner else {
        return;
    };
    let id = word.id();
    let fix = fix_with(vec![replace_start(params, id, 0, "-n ")]);
    let parts = get_word_parts(word);
    if let [only] = parts.as_slice()
        && is_command_substitution(only)
    {
        style_with_fix(
            out,
            id,
            2243,
            "Prefer explicit -n to check for output (or run command without [/[[ to check for success).",
            fix,
        );
        return;
    }
    // Constant operands are SC2157's business, not this one's.
    if !parts.is_empty() && !parts.iter().any(|p| is_constant(p)) {
        style_with_fix(
            out,
            id,
            2244,
            "Prefer explicit -n to check non-empty string (or use =/-ne to check boolean/integer).",
            fix,
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_nullary_expansion_test;
    use super::check_require_double_bracket;
    use super::check_require_double_equals;
    use crate::test_support::emits;
    use crate::test_support::tree_emits;

    #[test]
    fn prop_checkNullaryExpansionTest1() {
        assert!(emits(check_nullary_expansion_test, "[[ $(a) ]]"));
    }

    #[test]
    fn prop_checkNullaryExpansionTest2() {
        assert!(emits(check_nullary_expansion_test, "[[ $a ]]"));
    }

    #[test]
    fn prop_checkNullaryExpansionTest3() {
        assert!(!emits(check_nullary_expansion_test, "[[ $a=1 ]]"));
    }

    #[test]
    fn prop_checkNullaryExpansionTest4() {
        assert!(!emits(check_nullary_expansion_test, "[[ -n $(a) ]]"));
    }

    #[test]
    fn prop_checkNullaryExpansionTest5() {
        assert!(emits(check_nullary_expansion_test, "[[ \"$a$b\" ]]"));
    }

    #[test]
    fn prop_checkNullaryExpansionTest6() {
        assert!(emits(check_nullary_expansion_test, "[[ `x` ]]"));
    }

    #[test]
    fn prop_checkRequireDoubleBracket1() {
        assert!(tree_emits(check_require_double_bracket, "[ -x foo ]"));
    }

    #[test]
    fn prop_checkRequireDoubleBracket2() {
        assert!(tree_emits(check_require_double_bracket, "[ foo -o bar ]"));
    }

    #[test]
    fn prop_checkRequireDoubleBracket3() {
        assert!(!tree_emits(
            check_require_double_bracket,
            "#!/bin/sh\n[ -x foo ]"
        ));
    }

    #[test]
    fn prop_checkRequireDoubleBracket4() {
        assert!(!tree_emits(check_require_double_bracket, "[[ -x foo ]]"));
    }

    #[test]
    fn prop_checkRequireDoubleEquals1() {
        assert!(tree_emits(
            check_require_double_equals,
            "[[ \"$x\" = \"$y\" ]]"
        ));
    }

    #[test]
    fn prop_checkRequireDoubleEquals2() {
        assert!(tree_emits(
            check_require_double_equals,
            "[ \"$x\" = \"$y\" ]"
        ));
    }

    #[test]
    fn prop_checkRequireDoubleEquals3() {
        assert!(!tree_emits(
            check_require_double_equals,
            "[[ \"$x\" == \"$y\" ]]"
        ));
    }

    #[test]
    fn prop_checkRequireDoubleEquals4() {
        assert!(!tree_emits(
            check_require_double_equals,
            "#!/bin/sh\n[ \"$x\" = \"$y\" ]"
        ));
    }

    #[test]
    fn prop_checkRequireDoubleEquals5() {
        assert!(!tree_emits(
            check_require_double_equals,
            "#!/bin/ksh\n[[ \"$x\" = \"$y\" ]]"
        ));
    }
}
